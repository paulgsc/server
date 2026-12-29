//! Handlers for `routes::rust_rounds`: the validate-and-answer half.
//!
//! What a round must be to be kept, and the store's rules (append-only, programs
//! queued once, runs keyed to bytes and toolchain), are `rust_round_repo`'s.
//!
//! **Nothing here compiles, runs or asks the runner** (EX1, RP1). A `PUT`
//! stores the round and queues its programs in one transaction and answers;
//! `rust_rounds`' background pass records them, and a `GET` reads what it
//! kept. No request waits on a compile.
//!
//! **Refusals.** A round home cannot keep or run is a `422` naming each field
//! and why; another body under an id home holds is a `409`. Both write
//! nothing.
//!
//! **A round is its putter's; the code is nobody's** (docs/identity.md
//! invariant 28). Every handler takes a [`Paired`] phone, and reads and
//! writes rounds only under its subject: another subject's round under the
//! same id is a `404` to read and a round of its own to put. A round's runs
//! are found by its programs' bytes, so two subjects whose rounds share a
//! program share its run, which holds only what rustc printed. The
//! [`Paired`] extractor holds off account deletion while a handler runs, as
//! every subject-scoped write does (invariant 9). Neither a round nor a
//! program reaches a log line: the spans skip every argument.

use crate::handlers::db::activities::{etag_value, if_none_match_hits, not_modified};
use crate::subject::Paired;
use crate::FileHostError;
use axum::{
	body::{Body, Bytes},
	extract::{Path, State},
	http::{
		header::{CONTENT_TYPE, ETAG},
		HeaderMap, HeaderValue, StatusCode,
	},
	response::{IntoResponse, Response},
	Json,
};
use chrono::{SecondsFormat, Utc};
use rust_round_repo::week::Language;
use rust_round_repo::{content_hash, Change, RoundEntry, RoundError, StoredRun, LIST_LIMIT, REWRITTEN};
use serde::Serialize;
use serde_json::value::RawValue;
use sqlx::SqlitePool;
use tracing::instrument;

/// `GET /rust-rounds`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RoundList {
	/// The caller's newest rounds, newest first, at most
	/// [`LIST_LIMIT`].
	pub rounds: Vec<RoundEntry>,
}

/// `PUT /rust-rounds/:id`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoundWritten {
	/// `added` or `unchanged`.
	pub change: &'static str,
	pub id: String,
	/// The hex SHA-256 of the round as home keeps it, which the phone
	/// compares with what it sent.
	pub content_hash: String,
}

/// `GET /rust-rounds/:id`
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoundWithRuns {
	pub id: String,
	pub content_hash: String,
	pub received_at: String,
	/// The round, byte for byte as home keeps it.
	pub round: Box<RawValue>,
	/// Each read and variant card's program, in card order, and every run
	/// kept for it.
	pub programs: Vec<ProgramRuns>,
}

/// One card's program and its runs.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProgramRuns {
	pub card: String,
	/// The hex SHA-256 of the program as the runner is sent it.
	pub source_hash: String,
	/// Every run kept for these bytes, under any toolchain, in the order
	/// kept; empty until the pass records it.
	pub runs: Vec<RunKept>,
}

/// How one recording of a program ended.
///
/// Never when: a run is shared by every round that holds its program, whoever put it, so when it was kept
/// would tell one subject when another first put that program
/// (docs/identity.md invariant 28).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunKept {
	/// The runner's toolchain, `rustc -V` and the profile.
	pub toolchain: String,
	/// `recorded`; `refused` when the runner refused the program's request;
	/// `runner-lost` when the runner went away, or did not answer in time,
	/// while holding it, as many times as the pass allows (RP3).
	pub ended: String,
	/// For `refused`: the runner's reason (`malformed`, `too-large`).
	pub refusal: Option<String>,
	/// What rustc did, as some-ui's `RustcRunSchema` (RR1) reads it: for
	/// `refused` and `runner-lost`, a `stopped` run (`exit`).
	pub rustc: Box<RawValue>,
}

pub(crate) fn now() -> String {
	// Fixed width, as `handlers::voice`'.
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn unreadable() -> FileHostError {
	FileHostError::OperationError(String::from("a stored round or week does not read back"))
}

/// `GET /rust-rounds`
///
/// # Errors
/// 401 without a session, 403 for a browser's, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_rounds", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn list_rounds(paired: Paired, State(db): State<SqlitePool>) -> Result<Json<RoundList>, FileHostError> {
	let mut conn = db.acquire().await?;
	let rounds = rust_round_repo::rounds(&mut conn, paired.subject.as_str(), LIST_LIMIT).await?;
	Ok(Json(RoundList { rounds }))
}

/// `GET /rust-rounds/:id`: the round as home keeps it, and every run kept
/// for each of its programs. The `ETag` is the hash of the body, so it
/// changes when a run is kept; `If-None-Match` answers `304`.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for an id the caller's
/// subject does not hold (another subject's included), 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_round", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_round(paired: Paired, State(db): State<SqlitePool>, headers: HeaderMap, Path(id): Path<String>) -> Result<Response, FileHostError> {
	let mut conn = db.acquire().await?;
	let stored = rust_round_repo::round(&mut conn, paired.subject.as_str(), &id).await?.ok_or(FileHostError::NotFound)?;
	let read = rust_round_repo::round::read(stored.text.as_bytes()).map_err(|_| unreadable())?;
	let mut programs = Vec::with_capacity(read.programs.len());
	for program in read.programs {
		let (source_hash, runs) = runs_of(&mut conn, &program.source).await?;
		programs.push(ProgramRuns {
			card: program.card,
			source_hash,
			runs,
		});
	}
	let round = RoundWithRuns {
		id: stored.id,
		content_hash: stored.content_hash,
		received_at: stored.received_at,
		round: RawValue::from_string(stored.text).map_err(|_| unreadable())?,
		programs,
	};
	// Disallowed for tracing; this is the response body itself, hashed for
	// its tag.
	#[allow(clippy::disallowed_methods)]
	let body = serde_json::to_vec(&round)?;
	tagged(&headers, body)
}

/// The hash of `source` and every run kept for it, under any toolchain, in
/// the order kept: what a round's card, a week's ticket and an academy's
/// starter each show.
async fn runs_of(conn: &mut sqlx::SqliteConnection, source: &str) -> Result<(String, Vec<RunKept>), FileHostError> {
	let source_hash = content_hash(source.as_bytes());
	let runs = rust_round_repo::runs(conn, &source_hash)
		.await?
		.into_iter()
		.map(|run: StoredRun| {
			Ok(RunKept {
				toolchain: run.toolchain,
				ended: run.ended,
				refusal: run.refusal,
				rustc: RawValue::from_string(run.rustc).map_err(|_| unreadable())?,
			})
		})
		.collect::<Result<Vec<_>, FileHostError>>()?;
	Ok((source_hash, runs))
}

/// A JSON body with its `ETag`, the hash of the body, or `304` when
/// `If-None-Match` names it.
pub(crate) fn tagged(headers: &HeaderMap, body: Vec<u8>) -> Result<Response, FileHostError> {
	let etag = etag_value(&content_hash(&body))?;
	if if_none_match_hits(headers, &etag) {
		return Ok(not_modified(etag));
	}
	let mut response = Response::new(Body::from(body));
	response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
	response.headers_mut().insert(ETAG, etag);
	Ok(response)
}

/// `GET /rust-weeks`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct WeekList {
	/// The weeks home holds, newest week first, at most [`LIST_LIMIT`]: the
	/// first is the current one. A file under a week's name that is not that
	/// week is left out.
	pub weeks: Vec<WeekEntry>,
}

/// A week home holds, as the list names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WeekEntry {
	/// The ISO week it opens, `2026-w46`.
	pub id: String,
	/// The hex SHA-256 of the week as home keeps it.
	pub sha256: String,
	/// When home read it from the mailbox.
	pub received_at: String,
}

/// `GET /rust-weeks/:id`
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WeekWithRuns {
	pub id: String,
	pub sha256: String,
	pub received_at: String,
	/// The week, byte for byte as the routine put it.
	pub week: Box<RawValue>,
	/// Each ticket's program, in ticket order, and every run kept for it.
	pub tickets: Vec<TicketRuns>,
	/// A `/2` week's academy (RR25, paulgsc/some-ui#3249): each exercise's
	/// starter, ticket by ticket in exercise order, and every run kept for
	/// it. Left out of a `/1` week's answer, which is as it was.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub academy: Vec<StarterRuns>,
}

/// One ticket's program and its runs.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TicketRuns {
	/// The ticket's key, `QM-311`.
	pub ticket: String,
	/// The hex SHA-256 of the program's bytes, exactly as the week holds them.
	pub source_hash: String,
	/// Every run kept for these bytes, under any toolchain, in the order
	/// kept; empty until the pass records it, and always for one that is not
	/// Rust.
	pub runs: Vec<RunKept>,
}

/// One academy exercise's starter and its runs.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StarterRuns {
	/// `<ticket>/academy/<n>`, `TB-101/academy/1`: never a ticket's key, so
	/// one map of runs by key holds a week's tickets and its exercises.
	pub key: String,
	/// The ticket whose academy holds it, `TB-101`.
	pub ticket: String,
	/// Its place in that academy, from 1.
	pub exercise: usize,
	/// The hex SHA-256 of the starter's bytes, exactly as the week holds them.
	pub source_hash: String,
	/// Every run kept for these bytes, under any toolchain, in the order
	/// kept; empty until the pass records it, and always for one that is not
	/// Rust.
	pub runs: Vec<RunKept>,
}

/// `GET /rust-weeks`: the weeks the routine put in the mailbox and home
/// read, under the caller's subject, newest first.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_weeks", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn list_weeks(paired: Paired, State(db): State<SqlitePool>) -> Result<Json<WeekList>, FileHostError> {
	let mut conn = db.acquire().await?;
	let held = mailbox_repo::rust_weeks(&mut conn, paired.subject.as_str()).await.map_err(mailbox_failure)?;
	let weeks = current_weeks(held)
		.into_iter()
		.map(|(held, _)| held)
		.take(usize::try_from(LIST_LIMIT).unwrap_or(usize::MAX))
		.map(|held| WeekEntry {
			id: held.id,
			sha256: held.sha256,
			received_at: held.pulled_at,
		})
		.collect();
	Ok(Json(WeekList { weeks }))
}

/// `body` as the week its name says, `id`, or `None`, logged: a file under a
/// week's name that is not one is kept as any `brief` file is, and its
/// programs were never queued (`mailbox::pass::keep`), so it is no week.
/// Said by kind, never by body: what the routine put is the routine's.
pub(crate) fn reads_as_named(id: &str, body: &[u8]) -> Option<rust_round_repo::week::Week> {
	match rust_round_repo::week::read(body) {
		Ok(week) if week.id == id => Some(week),
		read => {
			let kind = if read.is_ok() { "misnamed" } else { "unreadable" };
			tracing::error!(kind, "a file held under a week's name is not that week; left out");
			None
		}
	}
}

/// Each week of Rust Rounds among `held` (every revision of each, as
/// `mailbox_repo::rust_weeks` gives them) as it stands, with what home read
/// of it, newest week first.
///
/// A week stands as its newest revision that reads as the week and follows
/// the revision standing before it (`rust_round_repo::week::follows`, C2565):
/// one that does not leaves the week as it stood, and is kept
/// (`mailbox_repo::current_revisions`). Every reader of a week goes through
/// here, so the list, the phone's read, the record, the index and the essay
/// all answer the same revision.
pub(crate) fn current_weeks(held: Vec<mailbox_repo::HeldWeek>) -> Vec<(mailbox_repo::HeldWeek, rust_round_repo::week::Week)> {
	mailbox_repo::current_revisions(
		held,
		|held| {
			if held.revision == 1 {
				return reads_as_named(&held.id, &held.body);
			}
			// A revision that does not read, or does not follow the week as
			// it stood, was counted once when it was kept (`mailbox::pass`'s
			// `keep`, #1175), and is read past silently here, on every read.
			match rust_round_repo::week::read(&held.body) {
				Ok(week) => (week.id == held.id).then_some(week),
				Err(_) => None,
			}
		},
		|before, after| rust_round_repo::week::follows(&before.body, &after.body),
	)
}

/// The week `id` as `subject` holds it now, with what home read of it
/// ([`current_weeks`], RR34 C2564), or `None` for a week the subject holds no
/// file of that reads.
///
/// # Errors
/// Any storage failure.
pub(crate) async fn current_week(
	conn: &mut sqlx::SqliteConnection,
	subject: &str,
	id: &str,
) -> Result<Option<(mailbox_repo::HeldWeek, rust_round_repo::week::Week)>, mailbox_repo::MailboxError> {
	if !rust_round_repo::week::is_week_id(id) {
		return Ok(None);
	}
	let revisions = mailbox_repo::rust_week_revisions(conn, subject, id).await?;
	Ok(current_weeks(revisions).into_iter().next())
}

/// `GET /rust-weeks/:id`: the week as home keeps it, and every run kept
/// for each of its programs.
///
/// Each ticket's program and, in a `/2` week, each academy starter; one that
/// is not Rust is never recorded, so its runs are always empty
/// (paulgsc/some-ui#4475). The `ETag` is the hash of the body, so it changes
/// when a run is kept; `If-None-Match` answers `304`.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a week the caller's
/// subject does not hold (a file under the week's name that is not that week
/// included), 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_week", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_week(paired: Paired, State(db): State<SqlitePool>, headers: HeaderMap, Path(id): Path<String>) -> Result<Response, FileHostError> {
	if !rust_round_repo::week::is_week_id(&id) {
		return Err(FileHostError::NotFound);
	}
	let mut conn = db.acquire().await?;
	let body = week_with_runs(&mut conn, paired.subject.as_str(), &id).await?.ok_or(FileHostError::NotFound)?;
	tagged(&headers, body)
}

/// [`runs_of`] a week's program, or its hash and no runs when home does not
/// record `language`: the same bytes may be held as a Rust program, whose runs
/// say nothing of this one.
async fn week_runs(conn: &mut sqlx::SqliteConnection, language: Language, source: &str) -> Result<(String, Vec<RunKept>), FileHostError> {
	if language.is_recorded() {
		runs_of(conn, source).await
	} else {
		Ok((content_hash(source.as_bytes()), Vec::new()))
	}
}

/// The body `GET /rust-weeks/:id` answers `subject` for week `id`, or `None`
/// for a week the subject does not hold (a file under the week's name that
/// is not that week included).
///
/// The route's only serializer: what home gives the render worker beside a
/// Rust Rounds essay (`rust_essays`, `week.json`, RR31) is these bytes, so
/// the recorder reads the week exactly as the phone does.
///
/// # Errors
/// A storage failure, or a held week or run that does not read back.
pub(crate) async fn week_with_runs(conn: &mut sqlx::SqliteConnection, subject: &str, id: &str) -> Result<Option<Vec<u8>>, FileHostError> {
	if !rust_round_repo::week::is_week_id(id) {
		return Ok(None);
	}
	let Some((held, read)) = current_week(conn, subject, id).await.map_err(mailbox_failure)? else {
		return Ok(None);
	};
	let mut tickets = Vec::with_capacity(read.programs.len());
	for program in read.programs {
		let (source_hash, runs) = week_runs(conn, program.language, &program.source).await?;
		tickets.push(TicketRuns {
			ticket: program.ticket,
			source_hash,
			runs,
		});
	}
	let mut academy = Vec::with_capacity(read.academy.len());
	for starter in read.academy {
		let (source_hash, runs) = week_runs(conn, starter.language, &starter.source).await?;
		academy.push(StarterRuns {
			key: starter.key,
			ticket: starter.ticket,
			exercise: starter.exercise,
			source_hash,
			runs,
		});
	}
	let text = String::from_utf8(held.body).map_err(|_| unreadable())?;
	let week = WeekWithRuns {
		id: read.id,
		sha256: held.sha256,
		received_at: held.pulled_at,
		week: RawValue::from_string(text).map_err(|_| unreadable())?,
		tickets,
		academy,
	};
	// Disallowed for tracing; this is the response body itself, hashed for
	// its tag.
	#[allow(clippy::disallowed_methods)]
	let body = serde_json::to_vec(&week)?;
	Ok(Some(body))
}

pub(crate) fn mailbox_failure(err: mailbox_repo::MailboxError) -> FileHostError {
	match err {
		mailbox_repo::MailboxError::Storage(err) => FileHostError::Sqlite(err),
		mailbox_repo::MailboxError::Rewritten => unreadable(),
	}
}

/// `PUT /rust-rounds/:id`, the body being the round's JSON as the tutor
/// wrote it: stored with its programs queued for the pass, in one
/// `BEGIN IMMEDIATE` transaction.
///
/// # Errors
/// 401 without a session, 403 for a browser's or from an untrusted origin,
/// 422 naming each refused field (`body`, `schema`, `id`, `cards`, a card's
/// field, and `id` when the path's id is not the round's), 409 for another
/// body under an id the caller's subject holds, 413 for a body longer than
/// one byte past `ROUND_CEILING` (refused before it is read whole, by the
/// route's `DefaultBodyLimit`), 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_round_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_round(paired: Paired, State(db): State<SqlitePool>, Path(id): Path<String>, body: Bytes) -> Result<Response, FileHostError> {
	let round = rust_round_repo::round::read(&body).map_err(FileHostError::unprocessable_entity)?;
	if round.id != id {
		return Err(FileHostError::unprocessable_entity([("id", "must be the id in the path")]));
	}
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let change = rust_round_repo::put_round(&mut tx, paired.subject.as_str(), &round, &now())
		.await
		.map_err(|err| match err {
			RoundError::Rewritten => FileHostError::Conflict(REWRITTEN),
			RoundError::Storage(err) => FileHostError::Sqlite(err),
		})?;
	tx.commit().await?;
	let (status, change) = match change {
		Change::Added => (StatusCode::CREATED, "added"),
		Change::Unchanged => (StatusCode::OK, "unchanged"),
	};
	let written = RoundWritten {
		change,
		content_hash: content_hash(round.text.as_bytes()),
		id: round.id,
	};
	Ok((status, Json(written)).into_response())
}

#[cfg(test)]
mod tests {
	use crate::auth::{
		cookie::{Carrier, SessionToken},
		now, AuthContext,
	};
	use crate::routes::table::Module;
	use axum::{
		body::Body,
		extract::FromRef,
		http::{
			header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, ETAG, IF_NONE_MATCH},
			HeaderName, Method, Request, StatusCode,
		},
		Router,
	};
	use rust_rounds_wire::protocol::{AskError, Request as Ask, Response as Answer};
	use rust_rounds_wire::recording::{CompileRecord, Outcome, Recording, RunRecord};
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use std::sync::Arc;
	use std::time::Duration;
	use tokio_util::sync::CancellationToken;
	use tower::ServiceExt;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const B: &str = "subject-b";
	const ROUND: &str = "/rust-rounds/indexing-01";
	const WEEK: &str = "/rust-weeks/2026-w46";

	#[derive(Clone)]
	struct TestState {
		pool: SqlitePool,
		auth: AuthContext,
	}

	impl FromRef<TestState> for SqlitePool {
		fn from_ref(state: &TestState) -> Self {
			state.pool.clone()
		}
	}

	impl FromRef<TestState> for AuthContext {
		fn from_ref(state: &TestState) -> Self {
			state.auth.clone()
		}
	}

	/// No mailbox in these tests: filing wakes nothing.
	impl FromRef<TestState> for crate::mailbox::Outbox {
		fn from_ref(_: &TestState) -> Self {
			Self::default()
		}
	}

	fn module() -> Module<TestState> {
		crate::routes::rust_rounds::rust_rounds()
	}

	async fn state() -> TestState {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			pool,
		}
	}

	async fn session(state: &TestState, subject: &str, carrier: Carrier) -> (HeaderName, String) {
		sqlx::query("INSERT OR IGNORE INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(subject)
			.bind(subject.as_bytes())
			.execute(&state.pool)
			.await
			.unwrap();
		let token = SessionToken::mint();
		let now = now();
		assert!(state.auth.repository().create_session(&token.hash(carrier), subject, now + 3_600, now).await.unwrap());
		match carrier {
			Carrier::Bearer => (AUTHORIZATION, String::from("Bearer ") + &token.encoded()),
			Carrier::Cookie => (COOKIE, token.set_cookie(3_600).to_str().unwrap().split(';').next().unwrap().to_owned()),
		}
	}

	async fn call(
		app: &Router,
		method: Method,
		path: &str,
		auth: Option<&(HeaderName, String)>,
		extra: Option<(HeaderName, &str)>,
		body: &[u8],
	) -> (StatusCode, Option<String>, Value) {
		let mut request = Request::builder().method(method).uri(path).header(CONTENT_TYPE, "application/json");
		if let Some((name, value)) = auth {
			request = request.header(name, value);
		}
		if let Some((name, value)) = extra {
			request = request.header(name, value);
		}
		let response = app.clone().oneshot(request.body(Body::from(body.to_vec())).unwrap()).await.unwrap();
		let status = response.status();
		let etag = response.headers().get(ETAG).map(|value| value.to_str().unwrap().to_owned());
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, etag, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	fn round(id: &str, program: &str) -> Vec<u8> {
		json!({
			"schema": "some-ui.rust-round/1",
			"id": id,
			"by": "claude-routine",
			"concept": "indexing",
			"edges": [],
			"cards": [
				{ "kind": "read", "id": "a", "program": program, "ask": "?", "choices": [], "expect": { "outcome": "panics" } },
				{ "kind": "variant", "id": "b", "of": "a", "hunk": { "line": 1, "replace": "fn main() { println!(\"b\"); }" } },
				{ "kind": "refine", "id": "c", "note": "n1", "nudge": "x", "aim": "apply", "say": "y" }
			]
		})
		.to_string()
		.into_bytes()
	}

	/// Every route answers only a paired phone: no session is `401`, and a
	/// browser's cookie session `403`.
	#[tokio::test]
	async fn every_route_answers_a_paired_phone_only() {
		let state = state().await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let app = module().into_table_router().with_state(state);
		assert_eq!(module().descriptors().count(), 16);
		let body = round("indexing-01", "fn main() {}\n");
		for (method, path) in [
			(Method::GET, "/rust-rounds"),
			(Method::GET, ROUND),
			(Method::PUT, ROUND),
			(Method::GET, "/rust-weeks"),
			(Method::GET, WEEK),
			(Method::PUT, "/rust-weeks/2026-w46/sent"),
			(Method::PUT, "/rust-weeks/2026-w46/pastes/2026-11-10T08:00:00.000Z"),
			(Method::GET, "/rust-weeks/2026-w46/record"),
			(Method::GET, "/rust-weeks/2026-w46/replies"),
			(Method::PUT, "/rust-round-log/sessions/s1"),
			(Method::GET, "/rust-round-log/sessions"),
			(Method::GET, "/rust-round-log/sessions/s1"),
			(Method::GET, "/rust-round-log/played"),
			(Method::POST, "/rust-work-spans/start"),
			(Method::POST, "/rust-work-spans/close"),
			(Method::GET, "/rust-work-spans?week=2026-w47"),
		] {
			assert_eq!(call(&app, method.clone(), path, None, None, &body).await.0, StatusCode::UNAUTHORIZED, "{method} {path}");
			assert_eq!(
				call(&app, method.clone(), path, Some(&browser), None, &body).await.0,
				StatusCode::FORBIDDEN,
				"{method} {path}"
			);
		}
	}

	/// `201` for a new round, `200` for the same bytes again, `409` for
	/// another body under its id, and `422` naming why for one home cannot
	/// keep; the first stays as it was.
	#[tokio::test]
	async fn a_put_answers_new_identical_rewritten_and_refused() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		let first = round("indexing-01", "fn main() {}\n");

		let (status, _, added) = call(&app, Method::PUT, ROUND, Some(&phone), None, &first).await;
		assert_eq!(status, StatusCode::CREATED);
		assert_eq!(added["change"], "added");
		assert_eq!(added["contentHash"], rust_round_repo::content_hash(&first));
		let (status, _, same) = call(&app, Method::PUT, ROUND, Some(&phone), None, &first).await;
		assert_eq!((status, same["change"].as_str()), (StatusCode::OK, Some("unchanged")));

		let (status, _, rewritten) = call(&app, Method::PUT, ROUND, Some(&phone), None, &round("indexing-01", "fn main() { }\n")).await;
		assert_eq!(status, StatusCode::CONFLICT, "{rewritten}");

		let (status, _, refused) = call(&app, Method::PUT, "/rust-rounds/other-01", Some(&phone), None, &first).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(refused.to_string().contains("must be the id in the path"), "{refused}");
		let mut wrong = round("indexing-02", "fn main() {}\n");
		wrong.extend(b"trailing");
		let (status, _, refused) = call(&app, Method::PUT, "/rust-rounds/indexing-02", Some(&phone), None, &wrong).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(refused.to_string().contains("is not one JSON object"), "{refused}");
		let bad_hunk = String::from_utf8(round("indexing-03", "fn main() {}\n")).unwrap().replace("\"line\":1", "\"line\":9");
		let (status, _, refused) = call(&app, Method::PUT, "/rust-rounds/indexing-03", Some(&phone), None, bad_hunk.as_bytes()).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(refused.to_string().contains("cards[1].hunk.line"), "{refused}");
		let ceiling = rust_round_repo::round::ROUND_CEILING;
		let (status, _, refused) = call(&app, Method::PUT, "/rust-rounds/big", Some(&phone), None, &vec![b' '; ceiling + 1]).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "one byte past the ceiling is read, and named");
		assert!(refused.to_string().contains("larger than 32 KiB"), "{refused}");
		let (status, _, _) = call(&app, Method::PUT, "/rust-rounds/big", Some(&phone), None, &vec![b' '; ceiling + 2]).await;
		assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "past it, the body is refused before it is buffered");

		let (_, _, listed) = call(&app, Method::GET, "/rust-rounds", Some(&phone), None, b"").await;
		assert_eq!(listed["rounds"].as_array().unwrap().len(), 1, "only the stored round is listed");
		let (_, _, got) = call(&app, Method::GET, ROUND, Some(&phone), None, b"").await;
		assert_eq!(got["round"], serde_json::from_slice::<Value>(&first).unwrap(), "the first stays");
	}

	/// The runner, in memory: it records every program as printing `ok`.
	struct Prints;
	impl crate::rust_rounds::pass::Runner for Prints {
		fn exchange(&self, request: &Ask, _: Duration) -> Result<Answer, AskError> {
			let toolchain = String::from("rustc 1.97.0 (2d8144b78 2026-07-07); --edition 2024 -C opt-level=0");
			let Ask::Record { .. } = request else {
				return Ok(Answer::Toolchain { toolchain });
			};
			let recording = Recording {
				key: String::new(),
				toolchain,
				outcome: Outcome::Ok,
				note: None,
				compile: CompileRecord {
					diagnostics: Vec::new(),
					rendered: String::new(),
					rendered_bytes: 0,
					timed_out: false,
					exit_code: Some(0),
					signal: None,
				},
				run: Some(RunRecord {
					stdout: String::from("ok\n"),
					stdout_bytes: 3,
					stderr: String::new(),
					stderr_bytes: 0,
					cut: false,
					exit_code: Some(0),
					signal: None,
					milliseconds: 1,
					contended: false,
				}),
			};
			Ok(Answer::Recorded {
				rustc: recording.rustc_run(),
				recording: Box::new(recording),
			})
		}
	}

	/// A round reads back with its programs, each with no runs until the pass
	/// records it; the `ETag` answers `304` until a run is kept, and changes
	/// then.
	#[tokio::test]
	async fn a_round_reads_back_with_its_runs_under_an_etag() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		let body = round("indexing-01", "fn main() {}\n");
		call(&app, Method::PUT, ROUND, Some(&phone), None, &body).await;

		let (status, etag, got) = call(&app, Method::GET, ROUND, Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		let etag = etag.unwrap();
		assert_eq!(got["round"], serde_json::from_slice::<Value>(&body).unwrap());
		let cards: Vec<&str> = got["programs"].as_array().unwrap().iter().map(|program| program["card"].as_str().unwrap()).collect();
		assert_eq!(cards, ["a", "b"], "a refine card holds no program");
		assert!(got["programs"].as_array().unwrap().iter().all(|program| program["runs"] == json!([])));

		let (status, again, _) = call(&app, Method::GET, ROUND, Some(&phone), Some((IF_NONE_MATCH, &etag)), b"").await;
		assert_eq!((status, again.as_deref()), (StatusCode::NOT_MODIFIED, Some(etag.as_str())));

		let done = crate::rust_rounds::pass::run_once(
			&pool,
			&Arc::new(Prints),
			Duration::from_secs(600),
			crate::rust_rounds::pass::Waits::SERVER,
			&mut crate::contention::fake::guard(crate::contention::fake::State::Calm).0,
			&CancellationToken::new(),
			&|| String::from("now"),
		)
		.await
		.unwrap();
		assert_eq!(done.recorded, 2);

		let (status, newer, got) = call(&app, Method::GET, ROUND, Some(&phone), Some((IF_NONE_MATCH, &etag)), b"").await;
		assert_eq!(status, StatusCode::OK, "a kept run is a new tag");
		assert_ne!(newer.unwrap(), etag);
		let run = &got["programs"][1]["runs"][0];
		let keys: std::collections::BTreeSet<&str> = run.as_object().unwrap().keys().map(String::as_str).collect();
		assert_eq!(keys, ["ended", "refusal", "rustc", "toolchain"].into(), "a shared run says no time");
		assert_eq!((&run["ended"], &run["refusal"]), (&json!("recorded"), &json!(null)));
		assert_eq!(run["rustc"], json!({ "outcome": "prints", "toolchain": "1.97.0", "compileStderr": "", "stdout": "ok\n" }));
		assert_eq!(call(&app, Method::GET, "/rust-rounds/nope", Some(&phone), None, b"").await.0, StatusCode::NOT_FOUND);
	}

	/// RR34 (C2564, C2565): a week's revisions are each kept, and the list,
	/// the phone's read of the week and the week's record answer the newest
	/// that reads and follows the revision standing before it, not merely
	/// the file before it, by number (`-r10` after `-r9`). A newer one home
	/// cannot read, or one that rewrites a ticket, leaves the week as it
	/// stood; a name that is no revision (`-r1`, `-r02`) is never the week.
	#[tokio::test]
	async fn a_week_reads_back_as_its_newest_revision_that_stands() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		let revision = |programs: &[&str]| {
			let tickets: Vec<_> = programs
				.iter()
				.enumerate()
				.map(|(n, program)| json!({ "id": String::from("QM-31") + &n.to_string(), "program": program }))
				.collect();
			json!({ "schema": "some-ui.rust-week/1", "id": "2026-w46", "tickets": tickets })
		};
		let program = |n: u32| String::from("fn main() { ") + &n.to_string() + "; }\n";
		let mut programs = vec![program(1)];
		let first = revision(&[programs[0].as_str()]);
		hold_file(&pool, A, 1, &rust_round_repo::week::mailbox_name("2026-w46"), &first.to_string()).await;
		let mut current = first;
		for (seq, n) in [(2, 2), (3, 9), (4, 10)] {
			programs.push(program(n));
			let names: Vec<&str> = programs.iter().map(String::as_str).collect();
			current = revision(&names);
			hold_file(&pool, A, seq, &rust_round_repo::week::revision_name("2026-w46", n), &current.to_string()).await;
		}
		// r11 extends r10 but home cannot read it; r12 extends r10, not r11,
		// and stands, as it follows the week as it stood; r13 rewrites a
		// started ticket, and does not.
		let mut unread = current.clone();
		unread["schema"] = json!("some-ui.rust-week/9");
		unread["tickets"].as_array_mut().unwrap().push(json!({ "id": "QM-398", "program": "fn main() {}\n" }));
		hold_file(&pool, A, 5, "rust-week-2026-w46-r11.json", &unread.to_string()).await;
		current["tickets"].as_array_mut().unwrap().push(json!({ "id": "QM-397", "program": "fn main() { 12; }\n" }));
		hold_file(&pool, A, 6, "rust-week-2026-w46-r12.json", &current.to_string()).await;
		let mut rewritten = current.clone();
		rewritten["tickets"][0]["program"] = json!("fn main() { 0; }\n");
		rewritten["tickets"].as_array_mut().unwrap().push(json!({ "id": "QM-399", "program": "fn main() {}\n" }));
		hold_file(&pool, A, 11, "rust-week-2026-w46-r13.json", &rewritten.to_string()).await;
		hold_file(&pool, A, 7, "rust-week-2026-w46-r1.json", &revision(&["fn main() { 1; }\n"]).to_string()).await;
		hold_file(&pool, A, 8, "rust-week-2026-w46-r02.json", &revision(&["fn main() { 99; }\n"]).to_string()).await;
		hold_week(&pool, A, 9, "2026-w45", &["fn main() { 45; }\n"]).await;

		let (status, _, list) = call(&app, Method::GET, "/rust-weeks", Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		let ids: Vec<&str> = list["weeks"].as_array().unwrap().iter().map(|entry| entry["id"].as_str().unwrap()).collect();
		assert_eq!(ids, ["2026-w46", "2026-w45"], "a week once, however many revisions it has");
		assert_eq!(list["weeks"][0]["sha256"], rust_round_repo::content_hash(current.to_string().as_bytes()));

		let (status, _, got) = call(&app, Method::GET, WEEK, Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(got["week"], current);
		let tickets: Vec<&str> = got["tickets"].as_array().unwrap().iter().map(|ticket| ticket["ticket"].as_str().unwrap()).collect();
		assert_eq!(tickets, ["QM-310", "QM-311", "QM-312", "QM-313", "QM-397"]);

		let mut conn = pool.acquire().await.unwrap();
		let (held, week) = super::current_week(&mut conn, A, "2026-w46").await.unwrap().unwrap();
		assert_eq!((held.revision, week.programs.len()), (12, 5));
		let revisions: Vec<i64> = mailbox_repo::rust_week_revisions(&mut conn, A, "2026-w46")
			.await
			.unwrap()
			.iter()
			.map(|held| held.revision)
			.collect();
		assert_eq!(revisions, [13, 12, 11, 10, 9, 2, 1], "every revision kept, newest first; no name that is no revision");
		assert!(super::current_week(&mut conn, A, "2026-w47").await.unwrap().is_none());
		assert!(super::current_week(&mut conn, B, "2026-w46").await.unwrap().is_none(), "another subject holds no such week");

		// A week of mock interview is never revised: a `-r2` name is no week.
		drop(conn);
		let interview = r#"{"schema":"some-ui.interview-week/1","id":"2026-w46"}"#;
		hold_file(&pool, A, 10, "interview-week-2026-w46-r2.json", interview).await;
		let mut conn = pool.acquire().await.unwrap();
		assert!(mailbox_repo::interview_weeks(&mut conn, A, -1).await.unwrap().is_empty());
	}

	/// A week as the mailbox pass keeps it for `subject`: in `brief`, its
	/// programs queued in the same transaction.
	async fn hold_week(pool: &SqlitePool, subject: &str, seq: i64, id: &str, programs: &[&str]) -> Value {
		let tickets: Vec<_> = programs
			.iter()
			.enumerate()
			.map(|(n, program)| json!({ "id": String::from("QM-31") + &n.to_string(), "program": program, "speakTo": ["a", "b"] }))
			.collect();
		let week = json!({ "schema": "some-ui.rust-week/1", "id": id, "company": { "name": "Quillmoss" }, "tickets": tickets });
		let body = week.to_string();
		hold_file(pool, subject, seq, &rust_round_repo::week::mailbox_name(id), &body).await;
		let mut conn = pool.acquire().await.unwrap();
		let read = rust_round_repo::week::read(body.as_bytes()).unwrap();
		rust_round_repo::queue_week(&mut conn, &read, "2026-11-09T08:00:00.000Z").await.unwrap();
		week
	}

	/// A file kept in `subject`'s `brief`, as the mailbox pass keeps one.
	async fn hold_file(pool: &SqlitePool, subject: &str, seq: i64, name: &str, body: &str) {
		let sha256 = rust_round_repo::content_hash(body.as_bytes());
		let item = mailbox_repo::ItemIn {
			folder: "brief",
			name,
			seq,
			sha256: &sha256,
			body: body.as_bytes(),
		};
		mailbox_repo::keep_item(&mut pool.acquire().await.unwrap(), subject, item, "2026-11-09T08:00:00.000Z")
			.await
			.unwrap();
	}

	/// What `GET /rust-weeks/:id` answers is [`week_with_runs`]' bytes, runs
	/// and all: the body home gives the render worker beside a Rust Rounds
	/// essay as `week.json` (RR31, server#1049) is the route's own.
	#[tokio::test]
	async fn the_route_answers_exactly_the_bytes_the_render_worker_is_given() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_week(&pool, A, 1, "2026-w46", &["fn main() {}\n", "fn main() { 1; }\n"]).await;
		crate::rust_rounds::pass::run_once(
			&pool,
			&Arc::new(Prints),
			Duration::from_secs(600),
			crate::rust_rounds::pass::Waits::SERVER,
			&mut crate::contention::fake::guard(crate::contention::fake::State::Calm).0,
			&CancellationToken::new(),
			&|| String::from("now"),
		)
		.await
		.unwrap();

		let request = Request::builder().method(Method::GET).uri(WEEK).header(&phone.0, &phone.1).body(Body::empty()).unwrap();
		let response = app.oneshot(request).await.unwrap();
		assert_eq!(response.status(), StatusCode::OK);
		let served = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		let given = super::week_with_runs(&mut pool.acquire().await.unwrap(), A, "2026-w46").await.unwrap().unwrap();
		assert_eq!(served.as_ref(), given.as_slice());
		let read: Value = serde_json::from_slice(&given).unwrap();
		assert_eq!(read["tickets"][1]["runs"][0]["rustc"]["stdout"], "ok\n", "with the runs kept");

		let mut conn = pool.acquire().await.unwrap();
		assert!(
			super::week_with_runs(&mut conn, B, "2026-w46").await.unwrap().is_none(),
			"another subject holds no such week"
		);
		assert!(super::week_with_runs(&mut conn, A, "2026-w47").await.unwrap().is_none());
		assert!(super::week_with_runs(&mut conn, A, "indexing-01").await.unwrap().is_none());
	}

	/// The weeks home holds list newest first; one reads back with each
	/// ticket's program and its runs under an `ETag` that changes when a run
	/// is kept. Another subject's week, an unknown week and an id that is not
	/// a week are `404`s.
	#[tokio::test]
	async fn a_week_reads_back_with_each_tickets_runs_and_only_for_its_subject() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let theirs = session(&state, B, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_week(&pool, A, 1, "2026-w45", &["fn main() {}\n"]).await;
		let week = hold_week(&pool, A, 2, "2026-w46", &["fn main() {}\n", "fn main() { 1; }\n"]).await;
		// Kept as the pass keeps any `brief` file, but no week: unreadable,
		// and one whose body is another week's.
		hold_file(&pool, A, 3, "rust-week-2026-w49.json", r#"{"schema":"some-ui.rust-week/1","id":"2026-w49","tickets":[]}"#).await;
		let other = json!({ "schema": "some-ui.rust-week/1", "id": "2026-w48", "tickets": [{ "id": "QM-1", "program": "x" }] });
		hold_file(&pool, A, 4, "rust-week-2026-w47.json", &other.to_string()).await;

		let (status, _, list) = call(&app, Method::GET, "/rust-weeks", Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		let ids: Vec<&str> = list["weeks"].as_array().unwrap().iter().map(|entry| entry["id"].as_str().unwrap()).collect();
		assert_eq!(ids, ["2026-w46", "2026-w45"], "newest week first, no file that is not its week");
		assert_eq!(list["weeks"][0]["receivedAt"], "2026-11-09T08:00:00.000Z");

		let (status, etag, got) = call(&app, Method::GET, WEEK, Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		let etag = etag.unwrap();
		assert_eq!(got["week"], week);
		let tickets: Vec<&str> = got["tickets"].as_array().unwrap().iter().map(|ticket| ticket["ticket"].as_str().unwrap()).collect();
		assert_eq!(tickets, ["QM-310", "QM-311"]);
		assert!(got["tickets"].as_array().unwrap().iter().all(|ticket| ticket["runs"] == json!([])));
		assert!(got.get("academy").is_none(), "a /1 week's answer is as it was: no academy");

		let done = crate::rust_rounds::pass::run_once(
			&pool,
			&Arc::new(Prints),
			Duration::from_secs(600),
			crate::rust_rounds::pass::Waits::SERVER,
			&mut crate::contention::fake::guard(crate::contention::fake::State::Calm).0,
			&CancellationToken::new(),
			&|| String::from("now"),
		)
		.await
		.unwrap();
		assert_eq!(done.recorded, 2, "the two weeks hold two programs between them");

		let (status, newer, got) = call(&app, Method::GET, WEEK, Some(&phone), Some((IF_NONE_MATCH, &etag)), b"").await;
		assert_eq!(status, StatusCode::OK, "a kept run is a new tag");
		assert_ne!(newer.unwrap(), etag);
		assert_eq!(got["tickets"][1]["runs"][0]["rustc"]["stdout"], "ok\n");

		assert_eq!(call(&app, Method::GET, WEEK, Some(&theirs), None, b"").await.0, StatusCode::NOT_FOUND);
		assert_eq!(call(&app, Method::GET, "/rust-weeks", Some(&theirs), None, b"").await.2, json!({ "weeks": [] }));
		assert_eq!(call(&app, Method::GET, "/rust-weeks/2026-w47", Some(&phone), None, b"").await.0, StatusCode::NOT_FOUND);
		assert_eq!(call(&app, Method::GET, "/rust-weeks/indexing-01", Some(&phone), None, b"").await.0, StatusCode::NOT_FOUND);
		for not_a_week in ["/rust-weeks/2026-w49", "/rust-weeks/2026-w47"] {
			assert_eq!(call(&app, Method::GET, not_a_week, Some(&phone), None, b"").await.0, StatusCode::NOT_FOUND, "{not_a_week}");
		}
	}

	/// A `/2` week reads back with each ticket's program and runs, as a `/1`
	/// week does, and each academy starter under its key, recorded by the
	/// same pass after the tickets' programs (RR25, paulgsc/some-ui#3249).
	#[tokio::test]
	async fn a_v2_week_reads_back_with_each_starters_runs_under_its_key() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		let exercise = |starter: &str| json!({ "title": "t", "starter": starter, "expect": { "outcome": "prints" } });
		let week = json!({ "schema": "some-ui.rust-week/2", "id": "2026-w46", "tickets": [
			{ "id": "TB-101", "program": "fn main() {}\n", "forks": [], "academy": [exercise("fn main() { 1; }\n"), exercise("fn main() { 2; }\n")] },
			// A starter that is the other ticket's program is that one program.
			{ "id": "TB-102", "program": "fn main() { 3; }\n", "academy": [exercise("fn main() {}\n")] },
		] });
		let body = week.to_string();
		hold_file(&pool, A, 1, "rust-week-2026-w46.json", &body).await;
		let read = rust_round_repo::week::read(body.as_bytes()).unwrap();
		rust_round_repo::queue_week(&mut pool.acquire().await.unwrap(), &read, "2026-11-09T08:00:00.000Z")
			.await
			.unwrap();

		let (status, _, got) = call(&app, Method::GET, WEEK, Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(got["week"], week);
		let tickets: Vec<&str> = got["tickets"].as_array().unwrap().iter().map(|ticket| ticket["ticket"].as_str().unwrap()).collect();
		assert_eq!(tickets, ["TB-101", "TB-102"], "the tickets as a /1 week's");
		let academy: Vec<(&str, &str, u64)> = got["academy"]
			.as_array()
			.unwrap()
			.iter()
			.map(|starter| (starter["key"].as_str().unwrap(), starter["ticket"].as_str().unwrap(), starter["exercise"].as_u64().unwrap()))
			.collect();
		assert_eq!(
			academy,
			[("TB-101/academy/1", "TB-101", 1), ("TB-101/academy/2", "TB-101", 2), ("TB-102/academy/1", "TB-102", 1)]
		);
		assert_eq!(got["academy"][0]["sourceHash"], rust_round_repo::content_hash(b"fn main() { 1; }\n"));
		assert_eq!(got["academy"][2]["sourceHash"], got["tickets"][0]["sourceHash"]);
		assert!(got["academy"].as_array().unwrap().iter().all(|starter| starter["runs"] == json!([])));

		let done = crate::rust_rounds::pass::run_once(
			&pool,
			&Arc::new(Prints),
			Duration::from_secs(600),
			crate::rust_rounds::pass::Waits::SERVER,
			&mut crate::contention::fake::guard(crate::contention::fake::State::Calm).0,
			&CancellationToken::new(),
			&|| String::from("now"),
		)
		.await
		.unwrap();
		assert_eq!(done.recorded, 4, "two tickets' programs and two starters of their own");

		let (_, _, got) = call(&app, Method::GET, WEEK, Some(&phone), None, b"").await;
		for starter in got["academy"].as_array().unwrap() {
			assert_eq!(starter["runs"][0]["ended"], "recorded", "{starter}");
			assert_eq!(starter["runs"][0]["rustc"]["stdout"], "ok\n");
		}
		assert_eq!(got["tickets"][1]["runs"][0]["ended"], "recorded");
	}

	/// paulgsc/some-ui#4475: a week's TypeScript ticket and starter are listed
	/// where they stand, with their hashes and no runs, even when the same
	/// bytes are recorded as a Rust program; the Rust ones carry their runs.
	#[tokio::test]
	async fn a_typescript_program_is_listed_with_its_hash_and_no_runs() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		let week = json!({ "schema": "some-ui.rust-week/2", "id": "2026-w46", "tickets": [
			{ "id": "TB-101", "program": "fn main() {}\n", "academy": [
				{ "starter": "fn main() { 1; }\n" },
				{ "starter": "fn main() { 1; }\n", "language": "typescript" },
				{ "starter": "fn main() { 3; }\n" },
			] },
			{ "id": "TB-102", "program": "fn main() {}\n", "language": "typescript", "academy": [{ "kind": "tour" }] },
		] });
		let body = week.to_string();
		hold_file(&pool, A, 1, "rust-week-2026-w46.json", &body).await;
		let read = rust_round_repo::week::read(body.as_bytes()).unwrap();
		rust_round_repo::queue_week(&mut pool.acquire().await.unwrap(), &read, "2026-11-09T08:00:00.000Z")
			.await
			.unwrap();
		let done = crate::rust_rounds::pass::run_once(
			&pool,
			&Arc::new(Prints),
			Duration::from_secs(600),
			crate::rust_rounds::pass::Waits::SERVER,
			&mut crate::contention::fake::guard(crate::contention::fake::State::Calm).0,
			&CancellationToken::new(),
			&|| String::from("now"),
		)
		.await
		.unwrap();
		assert_eq!(done.recorded, 3, "the Rust ticket's program and the two Rust starters");

		let (status, _, got) = call(&app, Method::GET, WEEK, Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(got["week"], week);
		let listed = |list: &Value, name: &str| -> Vec<(String, String, usize)> {
			list
				.as_array()
				.unwrap()
				.iter()
				.map(|each| {
					let text = |field: &str| each[field].as_str().unwrap().to_owned();
					(text(name), text("sourceHash"), each["runs"].as_array().unwrap().len())
				})
				.collect()
		};
		let entry = |name: &str, source: &str, runs: usize| (name.to_owned(), rust_round_repo::content_hash(source.as_bytes()), runs);
		assert_eq!(
			listed(&got["tickets"], "ticket"),
			[entry("TB-101", "fn main() {}\n", 1), entry("TB-102", "fn main() {}\n", 0)]
		);
		assert_eq!(
			listed(&got["academy"], "key"),
			[
				entry("TB-101/academy/1", "fn main() { 1; }\n", 1),
				entry("TB-101/academy/2", "fn main() { 1; }\n", 0),
				entry("TB-101/academy/3", "fn main() { 3; }\n", 1),
			]
		);
	}

	/// A round is its putter's: another subject lists none of it, reads its
	/// id as a `404`, and puts its own round under the same id; deleting an
	/// account takes its rounds and leaves the other's, with the run they
	/// share.
	#[tokio::test]
	async fn each_subject_sees_only_its_own_rounds_and_an_account_takes_its_own() {
		let state = state().await;
		let pool = state.pool.clone();
		let auth = state.auth.clone();
		let mine = session(&state, A, Carrier::Bearer).await;
		let theirs = session(&state, B, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		let my_round = round("indexing-01", "fn main() {}\n");
		let their_round = round("indexing-01", "fn main() { let _ = 1; }\n");

		assert_eq!(call(&app, Method::PUT, ROUND, Some(&mine), None, &my_round).await.0, StatusCode::CREATED);
		let (_, _, listed) = call(&app, Method::GET, "/rust-rounds", Some(&theirs), None, b"").await;
		assert_eq!(listed["rounds"], json!([]), "another subject lists none of it");
		let (status, _, _) = call(&app, Method::GET, ROUND, Some(&theirs), None, b"").await;
		assert_eq!(status, StatusCode::NOT_FOUND, "another subject's id is not there");
		let (status, _, put) = call(&app, Method::PUT, ROUND, Some(&theirs), None, &their_round).await;
		assert_eq!((status, put["change"].as_str()), (StatusCode::CREATED, Some("added")), "its own round, not a 409");
		let (_, _, got) = call(&app, Method::GET, ROUND, Some(&theirs), None, b"").await;
		assert_eq!(got["round"], serde_json::from_slice::<Value>(&their_round).unwrap());
		let (_, _, got) = call(&app, Method::GET, ROUND, Some(&mine), None, b"").await;
		assert_eq!(got["round"], serde_json::from_slice::<Value>(&my_round).unwrap());

		let done = crate::rust_rounds::pass::run_once(
			&pool,
			&Arc::new(Prints),
			Duration::from_secs(600),
			crate::rust_rounds::pass::Waits::SERVER,
			&mut crate::contention::fake::guard(crate::contention::fake::State::Calm).0,
			&CancellationToken::new(),
			&|| String::from("now"),
		)
		.await
		.unwrap();
		assert_eq!(done.recorded, 3, "card b's program is one program for both");

		crate::handlers::auth::delete_subject(&auth, A).await.unwrap();
		let rounds: Vec<String> = sqlx::query_scalar("SELECT subject_id FROM rust_round").fetch_all(&pool).await.unwrap();
		assert_eq!(rounds, [B], "the account took its rounds, and only its own");
		let runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rust_round_run").fetch_one(&pool).await.unwrap();
		assert_eq!(runs, 3, "the runs, which are nobody's, stay");
		let (_, _, got) = call(&app, Method::GET, ROUND, Some(&theirs), None, b"").await;
		assert_eq!(got["programs"][1]["runs"][0]["ended"], "recorded", "the shared run still reads for the other subject");
	}

	/// A week with its window, as the routine writes one: tickets `QM-1`,
	/// `QM-2` and `QM-3`.
	async fn hold_dated_week(pool: &SqlitePool, subject: &str, seq: i64, id: &str, opens: &str, due: &str) {
		hold_week_of(pool, subject, seq, id, opens, due, None).await;
	}

	/// A week with an opening of two questions at version 1
	/// (paulgsc/some-ui#3269).
	async fn hold_opening_week(pool: &SqlitePool, subject: &str, seq: i64, id: &str, opens: &str, due: &str) {
		let exchange = json!({ "ask": "Why?", "script": "paulgsc here." });
		hold_week_of(pool, subject, seq, id, opens, due, Some(json!({ "version": 1, "exchanges": [exchange, exchange] }))).await;
	}

	async fn hold_week_of(pool: &SqlitePool, subject: &str, seq: i64, id: &str, opens: &str, due: &str, opening: Option<Value>) {
		let ticket = |key: &str| json!({ "id": key, "program": "fn main() {}\n" });
		let mut week = json!({
			"schema": "some-ui.rust-week/1", "id": id, "opens": opens, "due": due,
			"tickets": [ticket("QM-1"), ticket("QM-2"), ticket("QM-3")],
		});
		if let Some(opening) = opening {
			week["opening"] = opening;
		}
		let body = week.to_string();
		hold_file(pool, subject, seq, &rust_round_repo::week::mailbox_name(id), &body).await;
		let read = rust_round_repo::week::read(body.as_bytes()).unwrap();
		rust_round_repo::queue_week(&mut pool.acquire().await.unwrap(), &read, "2026-09-28T08:00:00.000Z")
			.await
			.unwrap();
	}

	/// One of the phone's ticket opens: `week-ticket` left at `place`.
	async fn opened(pool: &SqlitePool, subject: &str, id: &str, at: &str, place: &str) {
		let event = json!({
			"family": "engagement", "id": id, "at": at, "build": null, "kind": "left",
			"pipeline": "rust-rounds", "affordance": "week-ticket", "surface": "apk",
			"startedAt": at, "place": place,
		});
		app_event_repo::put_event(&mut pool.acquire().await.unwrap(), subject, id, event.to_string().as_bytes(), at)
			.await
			.unwrap();
	}

	fn sent(at: &str) -> Vec<u8> {
		sent_of("2026-w40", at)
	}

	fn sent_of(week: &str, at: &str) -> Vec<u8> {
		json!({
			"week": week, "at": at,
			"answers": [{ "ticket": "QM-1", "take": "2026-w40:QM-1", "recordedAt": "2026-10-01T18:00:00.000Z" }],
			"passed": ["QM-2", "QM-3"],
		})
		.to_string()
		.into_bytes()
	}

	/// A week's send is a draft until its deadline and final at it, and none
	/// is taken once home's clock is past it; the record
	/// names each ticket answered or not, how often it was opened in the
	/// week, and the pastes; silence is a record too, and another subject's
	/// week is a `404`.
	#[tokio::test]
	async fn a_weeks_record_says_each_ticket_answered_or_not_and_how_often_opened() {
		const SENT: &str = "/rust-weeks/2026-w40/sent";
		const RECORD: &str = "/rust-weeks/2026-w40/record";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let theirs = session(&state, B, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_dated_week(&pool, A, 1, "2026-w40", "2026-09-28T00:00:00-07:00", "2026-10-04T23:59:00-07:00").await;
		hold_dated_week(&pool, A, 2, "2026-w41", "2026-10-05T00:00:00-07:00", "2026-10-11T23:59:00-07:00").await;
		hold_dated_week(&pool, A, 3, "2026-w53", "2026-10-12T00:00:00-07:00", "2099-12-31T23:59:00-08:00").await;

		let late = sent("2026-10-05T07:00:00.000Z");
		let (status, _, refused) = call(&app, Method::PUT, SENT, Some(&phone), None, &late).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "after 23:59 Pacific doesn't count");
		assert!(refused["error"]["details"]["at"].is_array(), "{refused}");
		// Sent before the deadline: the week's draft, as a send then left it.
		let on_time = sent("2026-10-05T06:58:00.000Z");
		sqlx::query(
			"INSERT INTO rust_week_draft (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w40', '2026-10-05T06:58:00.000Z', ?2, '2026-10-05T06:58:01.000Z')",
		)
		.bind(A)
		.bind(String::from_utf8(on_time.clone()).unwrap())
		.execute(&pool)
		.await
		.unwrap();
		let (status, _, refused) = call(&app, Method::PUT, SENT, Some(&phone), None, &sent("2026-10-05T06:59:00.000Z")).await;
		assert_eq!(
			status,
			StatusCode::UNPROCESSABLE_ENTITY,
			"home's clock is past the deadline: no grace, even pressed before it"
		);
		assert!(refused["error"]["details"]["week"].is_array(), "{refused}");
		let finals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rust_week_final").fetch_one(&pool).await.unwrap();
		assert_eq!(finals, 1, "the refused send made the week final first");
		assert_eq!(
			call(&app, Method::PUT, SENT, Some(&theirs), None, &on_time).await.0,
			StatusCode::NOT_FOUND,
			"B holds no such week"
		);

		let paste = json!({ "at": "2026-10-02T09:00:00.000Z", "text": "error[E0502]: cannot borrow", "note": null }).to_string();
		let path = "/rust-weeks/2026-w40/pastes/2026-10-02T09%3A00%3A00.000Z";
		let (status, _, put) = call(&app, Method::PUT, path, Some(&phone), None, paste.as_bytes()).await;
		assert_eq!(
			(status, &put),
			(StatusCode::CREATED, &json!({ "change": "added", "paste": serde_json::from_str::<Value>(&paste).unwrap() }))
		);
		assert_eq!(call(&app, Method::PUT, path, Some(&phone), None, paste.as_bytes()).await.0, StatusCode::OK);

		opened(&pool, A, "o1", "2026-09-29T09:00:00.000Z", "ticket-1").await;
		opened(&pool, A, "o2", "2026-10-01T09:00:00.000Z", "ticket-1").await;
		opened(&pool, A, "o3", "2026-10-01T09:05:00.000Z", "ticket-3").await;
		opened(&pool, A, "o4", "2026-10-06T09:00:00.000Z", "ticket-2").await;
		opened(&pool, B, "o5", "2026-10-01T09:00:00.000Z", "ticket-2").await;

		let (status, _, record) = call(&app, Method::GET, RECORD, Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(
			record,
			json!({
				"week": "2026-w40", "opens": "2026-09-28T00:00:00-07:00", "due": "2026-10-04T23:59:00-07:00",
				"closed": true,
				"sent": { "at": "2026-10-05T06:58:00.000Z", "receivedAt": "2026-10-05T06:58:01.000Z", "draft": false },
				"tickets": [
					{ "ticket": "QM-1", "answered": true, "take": "2026-w40:QM-1", "recordedAt": "2026-10-01T18:00:00.000Z", "points": [], "decisions": [], "opens": 2 },
					{ "ticket": "QM-2", "answered": false, "take": null, "recordedAt": null, "points": [], "decisions": [], "opens": 0 },
					{ "ticket": "QM-3", "answered": false, "take": null, "recordedAt": null, "points": [], "decisions": [], "opens": 1 },
				],
				"opening": [],
				"unanswered": ["QM-2", "QM-3"],
				"pastes": [{ "at": "2026-10-02T09:00:00.000Z", "text": "error[E0502]: cannot borrow", "note": null, "receivedAt": record["pastes"][0]["receivedAt"] }],
				"friction": [],
				"focus": [],
				"reflections": [],
			}),
			"the open after the deadline and B's are not counted"
		);

		let (_, _, silent) = call(&app, Method::GET, "/rust-weeks/2026-w41/record", Some(&phone), None, b"").await;
		assert_eq!((silent["closed"].as_bool(), &silent["sent"]), (Some(true), &Value::Null));
		assert_eq!(silent["unanswered"], json!(["QM-1", "QM-2", "QM-3"]), "nothing sent: every ticket a silence");
		let (_, _, open) = call(&app, Method::GET, "/rust-weeks/2026-w53/record", Some(&phone), None, b"").await;
		assert_eq!((&open["closed"], &open["sent"]), (&json!(false), &Value::Null));

		assert_eq!(call(&app, Method::GET, RECORD, Some(&theirs), None, b"").await.0, StatusCode::NOT_FOUND);
		assert_eq!(
			call(&app, Method::GET, "/rust-weeks/2026-w44/record", Some(&phone), None, b"").await.0,
			StatusCode::NOT_FOUND
		);
	}

	/// paulgsc/some-ui#3269, C736: a week's record plays, for each question
	/// of its opening, the newest kept take of its answer from that week or
	/// an earlier one: a question not said again this week reuses the last
	/// take, and deleting a take gives way to the next older. A send's
	/// opening take held as said for anything but its question is refused.
	#[tokio::test]
	async fn a_weeks_record_plays_the_newest_kept_take_of_each_opening_answer() {
		const SENT: &str = "/rust-weeks/2026-w53/sent";
		const RECORD: &str = "/rust-weeks/2026-w53/record";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_opening_week(&pool, A, 1, "2026-w52", "2026-10-05T00:00:00-07:00", "2026-10-11T23:59:00-07:00").await;
		hold_opening_week(&pool, A, 2, "2026-w53", "2026-10-12T00:00:00-07:00", "2099-12-31T23:59:00-08:00").await;
		let take = |n: u8, take: &str, at: &str| json!({ "n": n, "take": take, "recordedAt": at, "version": 1, "ms": 24_000 });
		// Last week's final said both answers.
		let w52 = json!({ "week": "2026-w52", "at": "2026-10-07T09:00:00.000Z", "passed": ["QM-2", "QM-3"],
			"answers": [{ "ticket": "QM-1", "take": "w52-qm1", "recordedAt": "2026-10-07T08:00:00.000Z" }],
			"opening": [take(1, "w52-1", "2026-10-06T09:00:00.000Z"), take(2, "w52-2", "2026-10-06T09:05:00.000Z")] });
		sqlx::query("INSERT INTO rust_week_final (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w52', 'then', ?2, 'then')")
			.bind(A)
			.bind(w52.to_string())
			.execute(&pool)
			.await
			.unwrap();
		for (note, of_ref) in [("w52-1", "2026-w52:opening:1"), ("w53-1", "2026-w53:opening:1"), ("take-2", "2026-w53:QM-2")] {
			hold_note(&pool, A, note, of_ref).await;
		}
		let send = |at: &str, opening: Value| {
			json!({
				"week": "2026-w53", "at": at,
				"answers": [{ "ticket": "QM-1", "take": "w53-qm1", "recordedAt": "2026-10-13T18:00:00.000Z" }],
				"passed": ["QM-2", "QM-3"], "opening": opening,
			})
			.to_string()
			.into_bytes()
		};

		let (_, _, before) = call(&app, Method::GET, RECORD, Some(&phone), None, b"").await;
		assert_eq!(
			before["opening"],
			json!([
				{ "n": 1, "take": "w52-1", "recordedAt": "2026-10-06T09:00:00.000Z", "week": "2026-w52", "version": 1, "ms": 24_000 },
				{ "n": 2, "take": "w52-2", "recordedAt": "2026-10-06T09:05:00.000Z", "week": "2026-w52", "version": 1, "ms": 24_000 },
			]),
			"nothing sent this week yet: last week's takes, one not yet held at home among them"
		);
		let (status, _, refused) = call(
			&app,
			Method::PUT,
			SENT,
			Some(&phone),
			None,
			&send("2026-10-14T09:00:00.000Z", json!([take(2, "take-2", "2026-10-13T17:00:00.000Z")])),
		)
		.await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "take-2 was said for QM-2");
		assert!(refused["error"]["details"]["opening[0].take"].is_array(), "{refused}");
		let (status, _, _) = call(
			&app,
			Method::PUT,
			SENT,
			Some(&phone),
			None,
			&send("2026-10-14T09:01:00.000Z", json!([take(1, "w53-1", "2026-10-13T17:00:00.000Z")])),
		)
		.await;
		assert_eq!(status, StatusCode::CREATED);
		let (_, _, record) = call(&app, Method::GET, RECORD, Some(&phone), None, b"").await;
		let plays = |record: &Value| -> Vec<(Value, Value)> {
			record["opening"]
				.as_array()
				.unwrap()
				.iter()
				.map(|take| (take["take"].clone(), take["week"].clone()))
				.collect()
		};
		assert_eq!(
			plays(&record),
			[(json!("w53-1"), json!("2026-w53")), (json!("w52-2"), json!("2026-w52"))],
			"question 1 said again, question 2 reused"
		);

		let (_, _, earlier) = call(&app, Method::GET, "/rust-weeks/2026-w52/record", Some(&phone), None, b"").await;
		assert_eq!(plays(&earlier).len(), 2, "a later week's take never reaches an earlier week");
		assert_eq!(plays(&earlier)[0].0, json!("w52-1"));
		delete_note(&pool, A, "w53-1").await;
		let (_, _, record) = call(&app, Method::GET, RECORD, Some(&phone), None, b"").await;
		assert_eq!(
			plays(&record),
			[(json!("w52-1"), json!("2026-w52")), (json!("w52-2"), json!("2026-w52"))],
			"deleted: the next older take"
		);
	}

	/// some-ui#3304, the owner's rule ("fall back"): a newer opening take home
	/// couldn't hear gives way to the last one it did; until it is judged, it
	/// is the one played.
	#[tokio::test]
	async fn an_opening_take_home_couldnt_hear_gives_way_to_the_last_heard() {
		const RECORD: &str = "/rust-weeks/2026-w53/record";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_opening_week(&pool, A, 1, "2026-w52", "2026-10-05T00:00:00-07:00", "2026-10-11T23:59:00-07:00").await;
		hold_opening_week(&pool, A, 2, "2026-w53", "2026-10-12T00:00:00-07:00", "2099-12-31T23:59:00-08:00").await;
		let take = |n: u8, take: &str, at: &str| json!({ "n": n, "take": take, "recordedAt": at, "version": 1 });
		let w52 = json!({ "week": "2026-w52", "at": "2026-10-07T09:00:00.000Z", "passed": ["QM-2", "QM-3"],
			"answers": [{ "ticket": "QM-1", "take": "w52-qm1", "recordedAt": "2026-10-07T08:00:00.000Z" }],
			"opening": [take(1, "w52-1", "2026-10-06T09:00:00.000Z")] });
		sqlx::query("INSERT INTO rust_week_final (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w52', 'then', ?2, 'then')")
			.bind(A)
			.bind(w52.to_string())
			.execute(&pool)
			.await
			.unwrap();
		hold_note(&pool, A, "w53-1-again", "2026-w53:opening:1").await;
		let sent = json!({
			"week": "2026-w53", "at": "2026-10-14T10:00:00.000Z",
			"answers": [{ "ticket": "QM-1", "take": "w53-qm1", "recordedAt": "2026-10-13T18:00:00.000Z" }],
			"passed": ["QM-2", "QM-3"], "opening": [take(1, "w53-1-again", "2026-10-14T09:30:00.000Z")],
		});
		let (status, _, _) = call(&app, Method::PUT, "/rust-weeks/2026-w53/sent", Some(&phone), None, sent.to_string().as_bytes()).await;
		assert_eq!(status, StatusCode::CREATED);
		let first = |record: &Value| record["opening"][0]["take"].clone();
		let (_, _, record) = call(&app, Method::GET, RECORD, Some(&phone), None, b"").await;
		assert_eq!(first(&record), json!("w53-1-again"), "not judged yet: played");
		sqlx::query(
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, 'w53-1-again', 'm', 'e', 1, 'heard', 'en', 0.9, 1000, 'words', 1, 'then')",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at)
			 VALUES (?1, 'w53-1-again', 'm', 1, 'heard-1', 'garbled', 'low_confidence', 1000, 'then')",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
		let (_, _, record) = call(&app, Method::GET, RECORD, Some(&phone), None, b"").await;
		assert_eq!(first(&record), json!("w52-1"), "garbled: the last take home heard");
	}

	/// A Rust Rounds voice note home holds, said for `of_ref`.
	async fn hold_note(pool: &SqlitePool, subject: &str, note: &str, of_ref: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'rust-round', ?3, 'then', 'audio/ogg', 4, 's', 'now')",
		)
		.bind(subject)
		.bind(note)
		.bind(of_ref)
		.execute(pool)
		.await
		.unwrap();
	}

	/// `note` deleted from My data: gone, with its receipt.
	async fn delete_note(pool: &SqlitePool, subject: &str, note: &str) {
		sqlx::query("DELETE FROM voice_note WHERE subject_id = ?1 AND note_id = ?2")
			.bind(subject)
			.bind(note)
			.execute(pool)
			.await
			.unwrap();
		sqlx::query(
			"INSERT INTO voice_note_deletion (subject_id, note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed)
			 VALUES (?1, ?2, 'rust-round', 'then', 4, 'then', 'now', '[]', '[]')",
		)
		.bind(subject)
		.bind(note)
		.execute(pool)
		.await
		.unwrap();
	}

	/// RR24: an answer's ticket and point are its take's own `ref`. A send
	/// naming a held take for another ticket is refused; one naming a take
	/// home does not hold yet, or the take's own ticket, is kept.
	#[tokio::test]
	async fn a_send_names_the_ticket_its_take_was_said_for() {
		const SENT: &str = "/rust-weeks/2026-w53/sent";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_dated_week(&pool, A, 3, "2026-w53", "2026-10-12T00:00:00-07:00", "2099-12-31T23:59:00-08:00").await;
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'take-2', 'rust-round', '2026-w53:QM-2', 'then', 'audio/ogg', 4, 's', 'now')",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
		let send = |at: &str, take: &str| {
			json!({
				"week": "2026-w53", "at": at,
				"answers": [{ "ticket": "QM-1", "take": take, "recordedAt": "2026-10-13T18:00:00.000Z" }],
				"passed": ["QM-2", "QM-3"],
			})
			.to_string()
			.into_bytes()
		};
		let (status, _, refused) = call(&app, Method::PUT, SENT, Some(&phone), None, &send("2026-10-14T09:00:00.000Z", "take-2")).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "take-2 was said for QM-2");
		assert!(refused["error"]["details"]["answers[0].take"].is_array(), "{refused}");
		let (status, _, _) = call(&app, Method::PUT, SENT, Some(&phone), None, &send("2026-10-14T09:01:00.000Z", "not-yet")).await;
		assert_eq!(status, StatusCode::CREATED, "a take home does not hold yet is not refused");
	}

	/// A Rust Rounds voice note home holds, said for `of_ref` and recorded
	/// `at`.
	async fn hold_note_at(pool: &SqlitePool, subject: &str, note: &str, of_ref: &str, at: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'rust-round', ?3, ?4, 'audio/ogg', 4, 's', 'now')",
		)
		.bind(subject)
		.bind(note)
		.bind(of_ref)
		.bind(at)
		.execute(pool)
		.await
		.unwrap();
	}

	/// RR33 (paulgsc/some-ui#4055, C2551): a friction take is never an
	/// answer. A send naming one for the ticket and point its `ref` names is
	/// refused as a take said elsewhere, and nothing is drafted; the week's
	/// record lists it all the same, from the voice notes.
	#[tokio::test]
	async fn a_friction_take_is_refused_as_an_answer_and_listed_on_the_record() {
		const SENT: &str = "/rust-weeks/2026-w53/sent";
		const RECORD: &str = "/rust-weeks/2026-w53/record";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		// QM-1 has two speak-to points, so its point 1 is an answer a send may name.
		let ticket = |key: &str| json!({ "id": key, "program": "fn main() {}\n", "speakTo": ["a", "b"] });
		let week = json!({
			"schema": "some-ui.rust-week/1", "id": "2026-w53", "opens": "2026-10-12T00:00:00-07:00", "due": "2099-12-31T23:59:00-08:00",
			"tickets": [ticket("QM-1"), ticket("QM-2"), ticket("QM-3")],
		})
		.to_string();
		hold_file(&pool, A, 3, &rust_round_repo::week::mailbox_name("2026-w53"), &week).await;
		let read = rust_round_repo::week::read(week.as_bytes()).unwrap();
		rust_round_repo::queue_week(&mut pool.acquire().await.unwrap(), &read, "2026-09-28T08:00:00.000Z")
			.await
			.unwrap();
		hold_note_at(&pool, A, "stuck", "2026-w53:QM-1:voice:friction", "2026-10-13T18:00:00.000Z").await;
		let send = json!({
			"week": "2026-w53", "at": "2026-10-14T09:00:00.000Z",
			"answers": [{ "ticket": "QM-1", "point": 1, "take": "stuck", "recordedAt": "2026-10-13T18:00:00.000Z" }],
			"passed": ["QM-2", "QM-3"],
		})
		.to_string();
		let (status, _, refused) = call(&app, Method::PUT, SENT, Some(&phone), None, send.as_bytes()).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "friction is never scored");
		assert_eq!(refused["error"]["details"]["answers[0].take"], json!([rust_round_repo::sent::TAKE_ELSEWHERE]), "{refused}");
		let drafts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rust_week_draft").fetch_one(&pool).await.unwrap();
		assert_eq!(drafts, 0, "a refused send drafts nothing");
		// RR34: a focus take is never an answer either.
		hold_note_at(&pool, A, "next", "2026-w53:FOCUS:2026-10-13T19:00:00.000Z", "2026-10-13T19:00:00.000Z").await;
		let focus = send.replace("\"stuck\"", "\"next\"");
		let (status, _, refused) = call(&app, Method::PUT, SENT, Some(&phone), None, focus.as_bytes()).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "focus is never scored");
		assert_eq!(refused["error"]["details"]["answers[0].take"], json!([rust_round_repo::sent::TAKE_ELSEWHERE]), "{refused}");
		// RR40: nor is a reflection on a reading, whose reading is no point.
		hold_note_at(&pool, A, "thought", "2026-w53:QM-1:reading:1:2026-10-13T20:00:00.000Z", "2026-10-13T20:00:09.000Z").await;
		let reflection = send.replace("\"stuck\"", "\"thought\"");
		let (status, _, refused) = call(&app, Method::PUT, SENT, Some(&phone), None, reflection.as_bytes()).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "a reflection is never scored");
		assert_eq!(refused["error"]["details"]["answers[0].take"], json!([rust_round_repo::sent::TAKE_ELSEWHERE]), "{refused}");
		let (status, _, record) = call(&app, Method::GET, RECORD, Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(record["sent"], Value::Null);
		assert_eq!(
			record["reflections"],
			json!([{ "ticket": "QM-1", "reading": 1, "at": "2026-10-13T20:00:00.000Z", "take": "thought", "recordedAt": "2026-10-13T20:00:09.000Z" }])
		);
		assert_eq!(
			record["friction"],
			json!([{ "ticket": "QM-1", "step": "voice", "take": "stuck", "recordedAt": "2026-10-13T18:00:00.000Z" }])
		);
		assert_eq!(
			record["focus"],
			json!([{ "at": "2026-10-13T19:00:00.000Z", "take": "next", "recordedAt": "2026-10-13T19:00:00.000Z" }])
		);
	}

	/// RR33: a closed week's record lists every friction take its subject
	/// holds said in it, in recorded order, said after the deadline or not,
	/// and none deleted from My data, of another week, or of another
	/// subject; the week's final is what it was.
	#[tokio::test]
	async fn a_closed_weeks_record_lists_its_friction_from_the_voice_notes() {
		const RECORD: &str = "/rust-weeks/2026-w40/record";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_dated_week(&pool, A, 1, "2026-w40", "2026-09-28T00:00:00-07:00", "2026-10-04T23:59:00-07:00").await;
		hold_note_at(&pool, A, "after", "2026-w40:QM-3:academy:friction", "2026-10-06T09:00:00.000Z").await;
		hold_note_at(&pool, A, "before", "2026-w40:QM-1:read:friction", "2026-10-02T09:00:00.000Z").await;
		hold_note_at(&pool, A, "gone", "2026-w40:QM-2:voice:friction", "2026-10-03T09:00:00.000Z").await;
		delete_note(&pool, A, "gone").await;
		hold_note_at(&pool, A, "next-week", "2026-w41:QM-1:read:friction", "2026-10-06T09:00:00.000Z").await;
		hold_note_at(&pool, A, "answer", "2026-w40:QM-1:1", "2026-10-02T08:00:00.000Z").await;
		hold_note_at(&pool, B, "theirs", "2026-w40:QM-1:read:friction", "2026-10-02T09:00:00.000Z").await;
		hold_note_at(&pool, A, "focus-late", "2026-w40:FOCUS:2026-10-07T09:00:00.000Z", "2026-10-07T09:00:00.000Z").await;
		hold_note_at(&pool, B, "focus-theirs", "2026-w40:FOCUS:2026-10-03T09:00:00.000Z", "2026-10-03T09:00:00.000Z").await;
		let late = "2026-w40:QM-2:reading:3:2026-10-07T10:00:00.000Z";
		hold_note_at(&pool, A, "thought-late", late, "2026-10-07T10:00:00.000Z").await;
		hold_note_at(&pool, A, "thought-gone", "2026-w40:QM-2:reading:1:2026-10-03T10:00:00.000Z", "2026-10-03T10:00:00.000Z").await;
		delete_note(&pool, A, "thought-gone").await;
		hold_note_at(&pool, B, "thought-theirs", "2026-w40:QM-2:reading:1:2026-10-03T10:00:00.000Z", "2026-10-03T10:00:00.000Z").await;
		let (status, _, record) = call(&app, Method::GET, RECORD, Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!((&record["closed"], &record["sent"]), (&json!(true), &Value::Null));
		assert_eq!(
			record["reflections"],
			json!([{ "ticket": "QM-2", "reading": 3, "at": "2026-10-07T10:00:00.000Z", "take": "thought-late", "recordedAt": "2026-10-07T10:00:00.000Z" }]),
			"one said after the deadline is listed; one deleted and B's are not"
		);
		assert_eq!(
			record["friction"],
			json!([
				{ "ticket": "QM-1", "step": "read", "take": "before", "recordedAt": "2026-10-02T09:00:00.000Z" },
				{ "ticket": "QM-3", "step": "academy", "take": "after", "recordedAt": "2026-10-06T09:00:00.000Z" },
			])
		);
		assert_eq!(
			record["focus"],
			json!([{ "at": "2026-10-07T09:00:00.000Z", "take": "focus-late", "recordedAt": "2026-10-07T09:00:00.000Z" }]),
			"focus said after the deadline is listed; B's is not"
		);
		assert_eq!(record["unanswered"], json!(["QM-1", "QM-2", "QM-3"]), "friction, focus and reflections answer nothing");
	}

	/// RR40 (paulgsc/some-ui#4156): a held ask about a reflection and the
	/// routine's answer to it, held in `brief`, are read back as the week's
	/// replies: the caller's own only, none
	/// before an answer, and a `404` for a week home doesn't hold.
	#[tokio::test]
	async fn a_weeks_replies_are_what_the_routine_answered_its_reflections() {
		const REPLIES: &str = "/rust-weeks/2026-w40/replies";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_dated_week(&pool, A, 1, "2026-w40", "2026-09-28T00:00:00-07:00", "2026-10-04T23:59:00-07:00").await;
		hold_dated_week(&pool, B, 1, "2026-w40", "2026-09-28T00:00:00-07:00", "2026-10-04T23:59:00-07:00").await;
		let of_ref = "2026-w40:QM-1:reading:2:2026-10-01T09:00:00.000Z";
		let ask = json!({ "stamp": "rust-20261001T090100000Z", "ask": "reading", "due": "2026-10-02T13:00:00.000Z", "ref": of_ref });
		let now = "2026-10-01T09:02:00.000Z".parse().unwrap();
		drama_prompt_repo::put_prompt(&mut pool.acquire().await.unwrap(), A, "rust-20261001T090100000Z", ask.to_string().as_bytes(), now)
			.await
			.unwrap();
		let none = json!({ "week": "2026-w40", "replies": [] });
		let (status, _, replies) = call(&app, Method::GET, REPLIES, Some(&phone), None, b"").await;
		assert_eq!((status, &replies), (StatusCode::OK, &none), "asked, not answered yet");
		let answer = json!({
			"schema": "some-ui.rust-answer/1", "prompt": "rust-20261001T090100000Z", "at": "2026-10-02T13:04:00.000Z",
			"outcome": "replied", "reply": ["You had the drop order right.", "The borrow ends at its last use."],
		});
		hold_file(&pool, A, 2, "rust-answer-20261001T090100000Z.json", &answer.to_string()).await;
		let (status, _, replies) = call(&app, Method::GET, REPLIES, Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(
			replies,
			json!({ "week": "2026-w40", "replies": [
				{ "ref": of_ref, "at": "2026-10-02T13:04:00.000Z", "outcome": "replied", "reply": ["You had the drop order right.", "The borrow ends at its last use."] },
			] })
		);
		assert_eq!(call(&app, Method::GET, REPLIES, Some(&other), None, b"").await.2, none, "another subject's are not B's");
		assert_eq!(call(&app, Method::GET, REPLIES, None, None, b"").await.0, StatusCode::UNAUTHORIZED);
		for missing in ["/rust-weeks/2026-w41/replies", "/rust-weeks/nope/replies"] {
			assert_eq!(call(&app, Method::GET, missing, Some(&phone), None, b"").await.0, StatusCode::NOT_FOUND, "{missing}");
		}
	}

	/// Before the deadline every send is a draft: a later one replaces it, an
	/// earlier one leaves it, the same value again is no change, another body
	/// at its moment is a `409`, and the record reads the draft as one.
	#[tokio::test]
	async fn a_weeks_send_is_a_draft_until_its_deadline() {
		const OPEN_SENT: &str = "/rust-weeks/2026-w53/sent";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_dated_week(&pool, A, 1, "2026-w53", "2026-10-12T00:00:00-07:00", "2099-12-31T23:59:00-08:00").await;

		let first = sent_of("2026-w53", "2026-10-20T09:00:00.000Z");
		let later = sent_of("2026-w53", "2026-10-21T09:00:00.000Z");
		let (status, _, put) = call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, &first).await;
		assert_eq!(
			(status, &put),
			(StatusCode::CREATED, &json!({ "change": "added", "sent": serde_json::from_slice::<Value>(&first).unwrap() }))
		);
		let (status, _, put) = call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, &later).await;
		assert_eq!((status, put["change"].as_str()), (StatusCode::OK, Some("replaced")));
		let (status, _, put) = call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, &first).await;
		assert_eq!((status, put["change"].as_str()), (StatusCode::OK, Some("superseded")), "a late retry");
		assert_eq!(put["sent"], serde_json::from_slice::<Value>(&later).unwrap(), "answered with the draft that stands");
		let held: Value = serde_json::from_slice(&later).unwrap();
		let reordered = String::from("{ \"passed\": ")
			+ &held["passed"].to_string()
			+ ",\n \"answers\": "
			+ &held["answers"].to_string()
			+ ", \"at\": \"2026-10-21T09:00:00.000Z\", \"week\": \"2026-w53\" }";
		let (status, _, put) = call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, reordered.as_bytes()).await;
		assert_eq!((status, put["change"].as_str()), (StatusCode::OK, Some("unchanged")), "the same value, keys reordered");
		let mut changed = held.clone();
		changed["answers"][0]["take"] = json!("2026-w53:QM-1:redo");
		assert_eq!(
			call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, changed.to_string().as_bytes()).await.0,
			StatusCode::CONFLICT,
			"another body at the draft's moment"
		);
		let (_, _, open) = call(&app, Method::GET, "/rust-weeks/2026-w53/record", Some(&phone), None, b"").await;
		assert_eq!(
			(&open["sent"]["at"], &open["sent"]["draft"], &open["closed"]),
			(&json!("2026-10-21T09:00:00.000Z"), &json!(true), &json!(false))
		);
		assert_eq!(open["unanswered"], json!(["QM-2", "QM-3"]), "read from the draft");

		// A send that waited out a finalization finds the week final, never a
		// draft written beside it.
		sqlx::query("INSERT INTO rust_week_final (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w53', '2026-10-21T09:00:00.000Z', ?2, 'then')")
			.bind(A)
			.bind(held.to_string())
			.execute(&pool)
			.await
			.unwrap();
		let newest = sent_of("2026-w53", "2026-10-22T09:00:00.000Z");
		let (status, _, refused) = call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, &newest).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(refused["error"]["details"]["week"].is_array(), "{refused}");
		let (_, _, record) = call(&app, Method::GET, "/rust-weeks/2026-w53/record", Some(&phone), None, b"").await;
		assert_eq!(record["sent"]["draft"], json!(false), "the final stands");
	}

	/// A send that names the draft it was joined over is kept only over that
	/// one: over another, `412` with the draft that stands, whole, and nothing
	/// written (paulgsc/server#1653). A send whose first answer was lost is
	/// still `unchanged`, and a final week is refused as before.
	#[tokio::test]
	async fn a_send_joined_over_another_draft_is_answered_with_the_one_that_stands() {
		const OPEN_SENT: &str = "/rust-weeks/2026-w53/sent";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_dated_week(&pool, A, 1, "2026-w53", "2026-10-12T00:00:00-07:00", "2099-12-31T23:59:00-08:00").await;
		let over = |at: &str| String::from(OPEN_SENT) + "?over=" + at;
		let (first_at, second_at, third_at) = ("2026-10-20T09:00:00.000Z", "2026-10-21T09:00:00.000Z", "2026-10-22T09:00:00.000Z");
		let [first, second, third] = [first_at, second_at, third_at].map(|at| sent_of("2026-w53", at));
		let value = |body: &[u8]| serde_json::from_slice::<Value>(body).unwrap();

		let (status, _, put) = call(&app, Method::PUT, &over(first_at), Some(&phone), None, &first).await;
		assert_eq!((status, &put["sent"]), (StatusCode::PRECONDITION_FAILED, &Value::Null), "home holds none");
		let (status, _, put) = call(&app, Method::PUT, &over("none"), Some(&phone), None, &first).await;
		assert_eq!((status, &put["change"]), (StatusCode::CREATED, &json!("added")));
		// The draft's moment at another offset, its `+` and `:` encoded.
		let (status, _, put) = call(&app, Method::PUT, &over("2026-10-20T10%3A00%3A00%2B01%3A00"), Some(&phone), None, &second).await;
		assert_eq!((status, &put["change"]), (StatusCode::OK, &json!("replaced")), "{put}");
		let (status, _, put) = call(&app, Method::PUT, &over(first_at), Some(&phone), None, &second).await;
		assert_eq!((status, &put["change"]), (StatusCode::OK, &json!("unchanged")), "its first answer was lost");
		for joined in ["none", first_at] {
			let (status, _, put) = call(&app, Method::PUT, &over(joined), Some(&phone), None, &third).await;
			assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{put}");
			assert_eq!((&put["error"]["code"], &put["sent"]), (&json!("precondition_failed"), &value(&second)));
			let (_, _, record) = call(&app, Method::GET, "/rust-weeks/2026-w53/record", Some(&phone), None, b"").await;
			assert_eq!(record["sent"]["at"], json!(second_at), "nothing was written");
		}
		let (status, _, refused) = call(&app, Method::PUT, &over(""), Some(&phone), None, &third).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(refused["error"]["details"]["over"].is_array(), "{refused}");
		let (status, _, put) = call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, &third).await;
		assert_eq!((status, &put["change"]), (StatusCode::OK, &json!("replaced")), "a phone that does not say");
		// Without `over`, both answers that write nothing carry the draft that
		// stands, whole: the phone's way to read it (paulgsc/some-ui#4049).
		for (body, change) in [(&first, "superseded"), (&third, "unchanged")] {
			let (status, _, put) = call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, body).await;
			assert_eq!((status, &put["change"], &put["sent"]), (StatusCode::OK, &json!(change), &value(&third)));
		}

		sqlx::query("INSERT INTO rust_week_final (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w53', ?2, ?3, 'then')")
			.bind(A)
			.bind(third_at)
			.bind(value(&third).to_string())
			.execute(&pool)
			.await
			.unwrap();
		let (status, _, refused) = call(&app, Method::PUT, &over("none"), Some(&phone), None, &second).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
		assert!(refused["error"]["details"]["week"].is_array(), "{refused}");
	}

	/// RR35 (paulgsc/some-ui#4057): a send's hand-offs are kept with it and
	/// read back on the week's record under their ticket, oldest first, each
	/// with its return; a ticket never handed off has no `handOffs`, and a
	/// hand-off answers nothing.
	#[tokio::test]
	async fn a_weeks_record_lists_each_tickets_hand_offs() {
		const OPEN_SENT: &str = "/rust-weeks/2026-w53/sent";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		hold_dated_week(&pool, A, 1, "2026-w53", "2026-10-12T00:00:00-07:00", "2099-12-31T23:59:00-08:00").await;

		let mut body: Value = serde_json::from_slice(&sent_of("2026-w53", "2026-10-20T09:00:00.000Z")).unwrap();
		body["handOffs"] = json!([
			{ "ticket": "QM-2", "purpose": "partner", "at": "2026-10-20T08:00:00.000Z" },
			{ "ticket": "QM-2", "purpose": "partner", "at": "2026-10-19T08:00:00.000Z",
				"cameBack": { "with": "gemini", "at": "2026-10-19T08:30:00.000Z" } },
		]);
		let (status, _, put) = call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, body.to_string().as_bytes()).await;
		assert_eq!((status, &put["sent"]), (StatusCode::CREATED, &body), "kept as sent");
		let (_, _, record) = call(&app, Method::GET, "/rust-weeks/2026-w53/record", Some(&phone), None, b"").await;
		assert_eq!(
			record["tickets"][1]["handOffs"],
			json!([
				{ "at": "2026-10-19T08:00:00.000Z", "cameBack": { "with": "gemini", "at": "2026-10-19T08:30:00.000Z" } },
				{ "at": "2026-10-20T08:00:00.000Z" },
			])
		);
		assert!(record["tickets"][0].get("handOffs").is_none(), "{record}");
		assert_eq!(record["unanswered"], json!(["QM-2", "QM-3"]), "a hand-off is no answer");

		let mut refused = body.clone();
		refused["handOffs"][0]["ticket"] = json!("QM-9");
		let (status, _, error) = call(&app, Method::PUT, OPEN_SENT, Some(&phone), None, refused.to_string().as_bytes()).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(error["error"]["details"]["handOffs[0].ticket"].is_array(), "{error}");
	}

	/// A card-era session is kept as sent and read back byte for byte; it
	/// grows by revisions, and one that rewrites it is a `409`.
	#[tokio::test]
	async fn the_card_era_log_is_kept_as_sent_and_grows_by_revisions() {
		const PATH: &str = "/rust-round-log/sessions/s1";
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let theirs = session(&state, B, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		let session_body = |cards: usize| {
			let card = |n: usize| {
				json!({ "round": "indexing-01", "card": String::from("c") + &n.to_string(), "at": "2026-10-30T08:00:00.000Z",
					"picked": null, "note": null, "refines": null, "skipped": true, "rustc": null })
			};
			let session = json!({
				"schema": "some-ui.rust-round-log/1", "id": "s1", "startedAt": "2026-10-30T07:59:00.000Z",
				"cards": (0..cards).map(card).collect::<Vec<_>>(), "pinned": [], "fromMyDesk": [], "tutorGuessedWrong": [],
			});
			session.to_string().replace(",\"", ", \"").into_bytes()
		};
		let (status, _, put) = call(&app, Method::PUT, PATH, Some(&phone), None, &session_body(1)).await;
		assert_eq!((status, &put), (StatusCode::CREATED, &json!({ "change": "added", "id": "s1", "revision": 1 })));
		let (status, _, put) = call(&app, Method::PUT, PATH, Some(&phone), None, &session_body(2)).await;
		assert_eq!((status, &put), (StatusCode::CREATED, &json!({ "change": "extended", "id": "s1", "revision": 2 })));
		assert_eq!(call(&app, Method::PUT, PATH, Some(&phone), None, &session_body(2)).await.0, StatusCode::OK);
		assert_eq!(call(&app, Method::PUT, PATH, Some(&phone), None, &session_body(1)).await.0, StatusCode::CONFLICT);
		assert_eq!(
			call(&app, Method::PUT, "/rust-round-log/sessions/s2", Some(&phone), None, &session_body(1)).await.0,
			StatusCode::UNPROCESSABLE_ENTITY,
			"the path names another session"
		);

		let request = Request::builder().uri(PATH).header(phone.0.clone(), phone.1.clone()).body(Body::empty()).unwrap();
		let response = app.clone().oneshot(request).await.unwrap();
		assert_eq!(response.status(), StatusCode::OK);
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		assert_eq!(bytes.as_ref(), session_body(2).as_slice(), "read back byte for byte");
		let (_, _, list) = call(&app, Method::GET, "/rust-round-log/sessions", Some(&phone), None, b"").await;
		assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
		assert_eq!(list["sessions"][0]["revision"], json!(2));
		assert_eq!(list["sessions"][0]["sha256"], json!(rust_round_repo::content_hash(&session_body(2))));
		let (_, _, other) = call(&app, Method::GET, "/rust-round-log/sessions", Some(&theirs), None, b"").await;
		assert_eq!(other["sessions"], json!([]));
		assert_eq!(call(&app, Method::GET, PATH, Some(&theirs), None, b"").await.0, StatusCode::NOT_FOUND);
	}

	/// What the sessions say was played, once each, with a tag that a phone
	/// that has it sends back for a `304`, until a session grows.
	#[tokio::test]
	async fn what_was_played_is_folded_from_the_log_and_tagged() {
		const PATH: &str = "/rust-round-log/played";
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let theirs = session(&state, B, Carrier::Bearer).await;
		let app = module().into_table_router().with_state(state);
		let empty = json!({ "cards": [], "notes": [], "pastes": [] });
		let (status, none, answer) = call(&app, Method::GET, PATH, Some(&phone), None, b"").await;
		assert_eq!((status, &answer), (StatusCode::OK, &empty));
		let card =
			|at: &str, note: Option<&str>| json!({ "round": "indexing-01", "card": "c1", "at": at, "picked": null, "note": note, "refines": null, "skipped": false, "rustc": null });
		let put = |cards: Value| {
			json!({
				"schema": "some-ui.rust-round-log/1", "id": "s1", "startedAt": "2026-10-30T07:59:00.000Z",
				"cards": cards, "pinned": [], "tutorGuessedWrong": [],
				"fromMyDesk": [{ "at": "2026-10-30T08:05:00.000Z", "pasted": "error[E0502]", "note": null }],
			})
			.to_string()
		};
		let first = card("2026-10-30T08:00:00.000Z", Some("n-2"));
		call(&app, Method::PUT, "/rust-round-log/sessions/s1", Some(&phone), None, put(json!([first])).as_bytes()).await;
		let (_, tag, answer) = call(&app, Method::GET, PATH, Some(&phone), None, b"").await;
		assert_eq!(
			answer,
			json!({
				"cards": [{ "round": "indexing-01", "card": "c1", "lastAt": "2026-10-30T08:00:00.000Z" }],
				"notes": ["n-2"], "pastes": ["2026-10-30T08:05:00.000Z"],
			})
		);
		assert_ne!(tag, none);
		let tag = tag.unwrap();
		let (status, same, _) = call(&app, Method::GET, PATH, Some(&phone), Some((IF_NONE_MATCH, &tag)), b"").await;
		assert_eq!((status, same.as_deref()), (StatusCode::NOT_MODIFIED, Some(tag.as_str())));

		let grown = put(json!([first, card("2026-10-31T08:00:00.000Z", Some("n-1"))]));
		call(&app, Method::PUT, "/rust-round-log/sessions/s1", Some(&phone), None, grown.as_bytes()).await;
		let (status, _, answer) = call(&app, Method::GET, PATH, Some(&phone), Some((IF_NONE_MATCH, &tag)), b"").await;
		assert_eq!(
			(status, &answer["notes"], &answer["cards"][0]["lastAt"]),
			(StatusCode::OK, &json!(["n-1", "n-2"]), &json!("2026-10-31T08:00:00.000Z"))
		);
		assert_eq!(
			call(&app, Method::GET, PATH, Some(&theirs), None, b"").await.2,
			empty,
			"another subject's log says nothing of it"
		);
	}

	/// paulgsc/server#1584: a paste that arrives after the `try` ask naming
	/// it is filed for the mailbox's `prompt` folder beside the ask, once.
	#[tokio::test]
	async fn a_paste_a_held_ask_names_is_filed_for_it() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		hold_week_of(&pool, A, 1, "2026-w40", "2026-09-28T00:00:00-07:00", "2026-10-04T23:59:00-07:00", None).await;
		let stamp = "rust-20261002T090100000Z";
		sqlx::query("INSERT INTO drama_prompt (subject_id, stamp, text, ask, due, ref, written_at) VALUES (?1, ?2, '', 'try', '2026-10-02T10:00:00.000Z', '2026-w40:PASTE:2026-10-02T09:00:00.000Z', 'now')")
			.bind(A)
			.bind(stamp)
			.execute(&pool)
			.await
			.unwrap();
		let app = module().into_table_router().with_state(state);
		let paste = json!({ "at": "2026-10-02T09:00:00.000Z", "text": "error[E0502]: cannot borrow", "note": null }).to_string();
		let path = "/rust-weeks/2026-w40/pastes/2026-10-02T09%3A00%3A00.000Z";
		assert_eq!(call(&app, Method::PUT, path, Some(&phone), None, paste.as_bytes()).await.0, StatusCode::CREATED);
		assert_eq!(call(&app, Method::PUT, path, Some(&phone), None, paste.as_bytes()).await.0, StatusCode::OK);
		// The same instant written another way, with other words: kept, and
		// the paste first filed for the ask stands.
		let other = json!({ "at": "2026-10-02T11:00:00.000+02:00", "text": "error[E0499]", "note": null }).to_string();
		let other_path = "/rust-weeks/2026-w40/pastes/2026-10-02T11%3A00%3A00.000%2B02%3A00";
		assert_eq!(call(&app, Method::PUT, other_path, Some(&phone), None, other.as_bytes()).await.0, StatusCode::CREATED);
		let mut conn = pool.acquire().await.unwrap();
		let pending = mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap();
		assert_eq!(pending.len(), 1, "once");
		assert_eq!((pending[0].folder.as_str(), pending[0].name.as_str()), ("prompt", "rust-20261002T090100000Z.paste.json"));
		let file: Value = serde_json::from_slice(&pending[0].body).unwrap();
		assert_eq!(
			file,
			json!({ "schema": "some-ui.rust-paste/1", "prompt": stamp, "ref": "2026-w40:PASTE:2026-10-02T09:00:00.000Z", "text": "error[E0502]: cannot borrow" })
		);
	}
}
