//! Handlers for `routes::routine`: what the reflections routine left for the
//! phone through the Jobs mailbox.
//!
//! Its files and the record of each of its runs, as home keeps them
//! (`mailbox_item`, docs/identity.md invariant 19).
//!
//! **Read only, but for which were opened.** The `mailbox` poller is the
//! files' one writer. `PUT /routine/opened` files the names of the routine's
//! lessons the phone has opened, and nothing else, with home's outbox
//! (`mailbox_outgoing`), which the poller hands to the mailbox's `opened`
//! folder: the routine keeps three lessons not opened (docs/identity.md
//! invariant 19).
//!
//! **The owner's written reflections.** `PUT /routine/reflections/:id` keeps
//! each typed line the phone sends home (`reflection_repo`, docs/identity.md
//! invariant 29), append-only, and in the same transaction files what the
//! reflections routine reads of it for the mailbox's `reflection` folder
//! (`mailbox::pass::reflection_file`): its text, its session and when.
//! `GET /routine/reflections` reads them back to the owner's paired phones.
//!
//! **The owner's drama prompts.** `PUT /routine/prompts/:stamp` keeps each
//! next scene's prompt the phone asks for (`drama_prompt_repo`,
//! docs/identity.md invariant 31), append-only, and in the same transaction
//! files what the reflections routine reads of it for the mailbox's `prompt`
//! folder (`mailbox::pass::prompt_file`): its stamp and its markdown.
//! Nothing typed reaches a log: each handler here records only `otel.kind`.

use crate::mailbox::index::reflections::UNOPENED_DAYS;
use crate::subject::{Paired, SubjectId};
use crate::FileHostError;
use axum::{
	body::Bytes,
	extract::{Path, State},
	Json,
};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest as _, Sha256};
use sqlx::SqlitePool;
use tracing::instrument;

/// The most files one answer holds: what one look at the phone's "From the
/// routine" list can show.
pub(crate) const FILES_PER_ANSWER: i64 = 20;

/// The most run records one answer holds: a month of daily runs, so a phone
/// away from home that long still learns of every one.
pub(crate) const RUNS_PER_ANSWER: i64 = 31;

/// `GET /routine/files`
#[derive(Debug, Serialize)]
pub(crate) struct RoutineFiles {
	/// Newest first.
	pub files: Vec<HeldFile>,
	/// What each of the routine's runs found and added, newest first. No
	/// other routine's: the jobs routine's are served by `GET /jobs/runs`.
	pub runs: Vec<HeldFile>,
	/// Which of `files` a phone of the caller's has opened, each
	/// `<folder>/<name>`, as every phone told `PUT /routine/opened`.
	pub opened: Vec<String>,
	/// The stamp of the caller's newest ask for a next scene
	/// (`drama-<moment>`), from whichever phone; never its text. Null when
	/// home holds none.
	pub asked: Option<String>,
	/// When home answered (ISO-8601 UTC): the phone keeps the runs it saw,
	/// and tells a routine that went quiet from a look made before it was due.
	pub at: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct HeldFile {
	/// `scene` (a word set pair), `drama` or `run` (one run's record).
	pub folder: String,
	/// Its name in the mailbox, which the phone remembers once opened.
	pub name: String,
	/// The file as the mailbox held it, verbatim.
	pub file: Box<RawValue>,
}

/// `GET /routine/files`: the reflections routine's newest files and runs.
///
/// Its word sets and dramas home holds for the caller, newest first, at
/// most [`FILES_PER_ANSWER`], and its run records, at most
/// [`RUNS_PER_ANSWER`].
///
/// A held file that does not read back as JSON is left out and logged, so
/// one bad file never hides the rest.
///
/// # Errors
/// 401 without a session, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "routine_files", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_files(subject: SubjectId, State(db): State<SqlitePool>) -> Result<Json<RoutineFiles>, FileHostError> {
	// One snapshot, so a lesson the poller keeps meanwhile can't move the
	// twenty between the reads.
	let mut conn = db.begin().await?;
	let files = mailbox_repo::routine_files(&mut conn, subject.as_str(), FILES_PER_ANSWER).await?;
	let runs = mailbox_repo::runs(&mut conn, subject.as_str(), mailbox_repo::Routine::Reflections, RUNS_PER_ANSWER).await?;
	// What any phone opened of the lessons since the oldest one listed came,
	// less any the answer does not list.
	let mut opened = match mailbox_repo::oldest_listed(&mut conn, subject.as_str(), FILES_PER_ANSWER).await? {
		Some(oldest) => mailbox_repo::opened_since(&mut conn, subject.as_str(), &oldest).await?,
		None => Vec::new(),
	};
	opened.retain(|key| files.iter().any(|file| key.split_once('/') == Some((file.folder.as_str(), file.name.as_str()))));
	let asked = drama_prompt_repo::newest_scene_ask(&mut conn, subject.as_str()).await?;
	Ok(Json(RoutineFiles {
		files: readable(files),
		runs: readable(runs),
		opened,
		asked,
		at: crate::mailbox::pass::now(),
	}))
}

/// The held files that read back as JSON, in order.
fn readable(held: Vec<mailbox_repo::RoutineFile>) -> Vec<HeldFile> {
	held
		.into_iter()
		.filter_map(|held| {
			// The poller kept only JSON (invariant 19), so a body that fails
			// here was written some other way: say so, by kind, never by body.
			let file = String::from_utf8(held.body)
				.map_err(|_| "utf8")
				.and_then(|text| RawValue::from_string(text).map_err(|_| "json"));
			match file {
				Ok(file) => Some(HeldFile {
					folder: held.folder,
					name: held.name,
					file,
				}),
				Err(kind) => {
					tracing::error!(folder = %held.folder, kind, "a held routine file does not read back; left out");
					None
				}
			}
		})
		.collect()
}

/// The most names a phone tells at once: every file one answer lists, and
/// more. The list filed may hold more, those of earlier lists after them.
pub(crate) const OPENED_PER_FILING: usize = 100;

/// `PUT /routine/opened`: the routine's lessons the phone has opened.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Opened {
	/// Each `<folder>/<name>`, as `GET /routine/files` names it: `scene` or
	/// `drama`, and the file's name.
	pub opened: Vec<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Filed {
	/// `added`, or `unchanged` for the same names filed again in the same
	/// millisecond.
	pub change: &'static str,
}

/// Whether `key` names one of the routine's lessons: `scene/` or `drama/`,
/// then a mailbox name of letters, digits, `.`, `_` and `-` ending `.json`.
fn names_a_lesson(key: &str) -> bool {
	let Some((folder, name)) = key.split_once('/') else {
		return false;
	};
	matches!(folder, "scene" | "drama")
		&& name.len() <= 100
		&& name.rsplit_once('.').is_some_and(|(stem, extension)| !stem.is_empty() && extension == "json")
		&& name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// `PUT /routine/opened`: which of the routine's lessons the phone opened.
///
/// Filed with home's outbox as one `opened-<stamp>.json`, for the poller to
/// hand to the mailbox. The routine and its index read the newest list alone,
/// so each names what this phone opened and, after it, every lesson the index
/// still counts that an earlier list names, whichever phone filed it. No
/// earlier list is changed. Names only: nothing of the lessons, and no time but
/// home's own when it filed them.
///
/// # Errors
/// 401 without a session, 422 for a name that is not a lesson's or more
/// than [`OPENED_PER_FILING`] of them, 409 when the stamp's name already
/// holds other names, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "routine_opened", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_opened(
	subject: SubjectId,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	Json(body): Json<Opened>,
) -> Result<Json<Filed>, FileHostError> {
	if body.opened.len() > OPENED_PER_FILING {
		return Err(FileHostError::unprocessable_entity([("opened", "over 100 names")]));
	}
	if !body.opened.iter().all(|key| names_a_lesson(key)) {
		return Err(FileHostError::unprocessable_entity([("opened", "a name that is not one of the routine's lessons")]));
	}
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	// Read once the write lock is held, so of two phones telling at once the
	// later list is the later named, and it has read the earlier.
	let at = Utc::now();
	let since = (at - chrono::Duration::days(UNOPENED_DAYS)).to_rfc3339_opts(SecondsFormat::Millis, true);
	let mut opened = body.opened;
	for earlier in mailbox_repo::opened_since(&mut tx, subject.as_str(), &since).await? {
		if !opened.contains(&earlier) {
			opened.push(earlier);
		}
	}
	let name = at.format("opened-%Y%m%dT%H%M%S%3fZ.json").to_string();
	let file = serde_json::json!({
		"schema": "some-ui.routine-opened/1",
		"opened": opened,
		"at": at.to_rfc3339_opts(SecondsFormat::Millis, true),
	});
	let bytes = file.to_string().into_bytes();
	let sha256 = hex::encode(Sha256::digest(&bytes));
	let change = mailbox_repo::file_outgoing(
		&mut tx,
		subject.as_str(),
		"opened",
		&name,
		&sha256,
		&bytes,
		&at.to_rfc3339_opts(SecondsFormat::Millis, true),
	)
	.await
	.map_err(|err| match err {
		mailbox_repo::MailboxError::Rewritten => FileHostError::Conflict("this moment already holds other names: try again"),
		mailbox_repo::MailboxError::Storage(err) => FileHostError::Sqlite(err),
	})?;
	let change = match change {
		mailbox_repo::Change::Added => "added",
		mailbox_repo::Change::Unchanged => "unchanged",
		// `SubjectId` found the account, so this is not reachable; if it
		// were, nothing was written.
		mailbox_repo::Change::NoAccount => return Err(FileHostError::OperationError("the account is gone".to_owned())),
	};
	tx.commit().await?;
	if change == "added" {
		outbox.filed();
	}
	Ok(Json(Filed { change }))
}

/// `GET /routine/reflections`
#[derive(Debug, Serialize)]
pub(crate) struct Reflections {
	/// Newest first, at most `reflection_repo::REFLECTIONS_LISTED`, each as
	/// the phone that wrote it keeps it.
	pub reflections: Vec<reflection_repo::Reflection>,
}

/// `GET /routine/reflections`: the caller's written reflections, for another
/// of their phones to show.
///
/// # Errors
/// 401 without a session, 403 for a browser's, and 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "routine_reflections", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_reflections(paired: Paired, State(db): State<SqlitePool>) -> Result<Json<Reflections>, FileHostError> {
	let mut conn = db.acquire().await?;
	let reflections = reflection_repo::reflections(&mut conn, paired.subject.as_str()).await?;
	Ok(Json(Reflections { reflections }))
}

/// `PUT /routine/reflections/:id`
#[derive(Debug, Serialize)]
pub(crate) struct ReflectionWritten {
	/// `added` or `unchanged` — `reflection_repo::Change`.
	pub change: &'static str,
	/// The reflection as home holds it, which the phone compares with what it
	/// sent before it counts it as home's.
	pub reflection: reflection_repo::Reflection,
}

fn reflection_refusal(err: reflection_repo::ReflectionError) -> FileHostError {
	match err {
		reflection_repo::ReflectionError::Invalid(problems) => FileHostError::unprocessable_entity(problems),
		reflection_repo::ReflectionError::Rewritten => FileHostError::Conflict(reflection_repo::REWRITTEN),
		reflection_repo::ReflectionError::Storage(err) => FileHostError::Sqlite(err),
	}
}

/// `PUT /routine/reflections/:id`, the request body being the written
/// reflection itself, in the phone's shape.
///
/// Kept in `written_reflection`, and, when it is new, filed in the same
/// `BEGIN IMMEDIATE` transaction for the mailbox's `reflection` folder, so a
/// reflection home holds is always on its way to the routine and none is
/// filed twice. The same reflection again changes nothing.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 naming each
/// refused field (a spoken reflection or the one-tap answers among them),
/// 409 for a different reflection under a held id, and 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "routine_reflection_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_reflection(
	subject: SubjectId,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	Path(id): Path<String>,
	body: Bytes,
) -> Result<Json<ReflectionWritten>, FileHostError> {
	let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let (change, reflection) = reflection_repo::put_reflection(&mut tx, subject.as_str(), &id, &body, &now)
		.await
		.map_err(reflection_refusal)?;
	if change == reflection_repo::Change::Added {
		let (name, bytes) = crate::mailbox::pass::reflection_file(&reflection);
		let sha256 = hex::encode(Sha256::digest(&bytes));
		let filed = mailbox_repo::file_outgoing(&mut tx, subject.as_str(), mailbox_repo::REFLECTION, &name, &sha256, &bytes, &now)
			.await
			.map_err(|err| match err {
				mailbox_repo::MailboxError::Rewritten => FileHostError::Conflict("the mailbox's copy of this reflection already holds other words"),
				mailbox_repo::MailboxError::Storage(err) => FileHostError::Sqlite(err),
			})?;
		if filed == mailbox_repo::Change::NoAccount {
			// `SubjectId` found the account, so this is not reachable; if it
			// were, the transaction is dropped and nothing is written.
			return Err(FileHostError::OperationError("the account is gone".to_owned()));
		}
	}
	tx.commit().await?;
	if change == reflection_repo::Change::Added {
		outbox.filed();
	}
	Ok(Json(ReflectionWritten {
		change: change.as_str(),
		reflection,
	}))
}

/// `PUT /routine/prompts/:stamp`
#[derive(Debug, Serialize)]
pub(crate) struct PromptKept {
	/// `added` or `unchanged` — `drama_prompt_repo::Change`.
	pub change: &'static str,
	/// The prompt or ask as home holds it, which the phone compares with
	/// what it sent before it counts it as home's.
	pub prompt: drama_prompt_repo::Asked,
}

fn prompt_refusal(err: drama_prompt_repo::PromptError) -> FileHostError {
	match err {
		drama_prompt_repo::PromptError::Invalid(problems) => FileHostError::unprocessable_entity(problems),
		drama_prompt_repo::PromptError::Rewritten => FileHostError::Conflict(drama_prompt_repo::REWRITTEN),
		drama_prompt_repo::PromptError::Storage(err) => FileHostError::Sqlite(err),
	}
}

/// Files `(name, bytes)` for the mailbox's `prompt` folder, in the caller's
/// transaction: a drama prompt, a Rust Rounds ask, or the paste a `try` ask
/// names. The same bytes again are nothing new.
///
/// # Errors
/// 409 when the name is filed with other bytes, 500 for a storage failure or
/// an account gone.
pub(crate) async fn file_for_prompt(conn: &mut sqlx::SqliteConnection, subject: &str, (name, bytes): (String, Vec<u8>), at: &str) -> Result<(), FileHostError> {
	let sha256 = hex::encode(Sha256::digest(&bytes));
	let filed = mailbox_repo::file_outgoing(conn, subject, mailbox_repo::PROMPT, &name, &sha256, &bytes, at)
		.await
		.map_err(|err| match err {
			mailbox_repo::MailboxError::Rewritten => FileHostError::Conflict("the mailbox's copy of this prompt already holds other words"),
			mailbox_repo::MailboxError::Storage(err) => FileHostError::Sqlite(err),
		})?;
	if filed == mailbox_repo::Change::NoAccount {
		// `SubjectId` found the account, so this is not reachable; if it
		// were, the transaction is dropped and nothing is written.
		return Err(FileHostError::OperationError("the account is gone".to_owned()));
	}
	Ok(())
}

/// `PUT /routine/prompts/:stamp`, the request body being the drama prompt
/// itself, `{ stamp, text }`, or, under a `rust-` stamp, the Rust Rounds ask,
/// `{ stamp, ask, due, ref }` (paulgsc/server#1584), in the phone's shape.
///
/// Kept in `drama_prompt`, and, when it is new, filed in the same
/// `BEGIN IMMEDIATE` transaction for the mailbox's `prompt` folder, so a
/// prompt or ask home holds is always on its way to the routine and none is
/// filed twice. The same bytes again change nothing. Once an ask is
/// committed, or found held, the ring marker is written afresh when its
/// asks changed (`routine_ring::ring`), so the ringer starts the on-call
/// routine when it is due. A marker that cannot be written is counted and the answer is
/// still 200, the ask held: the next `PUT` of an ask, or the next start,
/// writes it; a repeat mends a write lost with a dropped request.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 naming each
/// refused field (a stamp that is no moment, a blank text, one the mailbox
/// would refuse as audio or a Drive link; an ask's stamp more than 5 minutes
/// ahead of home's clock, an ask that is not `try`, `focus` or `reading`, a `due`
/// outside its 28 days, a `ref` of the wrong shape), 409 for anything else
/// under a held stamp, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "routine_prompt_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_prompt(
	subject: SubjectId,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	Path(stamp): Path<String>,
	body: Bytes,
) -> Result<Json<PromptKept>, FileHostError> {
	let now = Utc::now();
	let filed_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let (change, prompt) = drama_prompt_repo::put_prompt(&mut tx, subject.as_str(), &stamp, &body, now).await.map_err(prompt_refusal)?;
	if change == drama_prompt_repo::Change::Added {
		file_for_prompt(&mut tx, subject.as_str(), crate::mailbox::pass::prompt_file(&prompt), &filed_at).await?;
		// A `try` ask's paste goes with it when home holds it already;
		// otherwise `PUT /rust-weeks/:id/pastes/:at` files it on arrival.
		if let drama_prompt_repo::Asked::Rust(ask) = &prompt {
			if let Some(text) = drama_prompt_repo::paste_for(&mut tx, subject.as_str(), ask).await? {
				file_for_prompt(&mut tx, subject.as_str(), crate::mailbox::pass::paste_file(ask, &text), &filed_at).await?;
			}
		}
	}
	tx.commit().await?;
	if change == drama_prompt_repo::Change::Added {
		outbox.filed();
	}
	// A repeat too: a phone retries when the first answer was lost, and the
	// marker write that request owed may have been lost with it.
	if matches!(prompt, drama_prompt_repo::Asked::Rust(_)) {
		crate::routine_ring::ring(&db).await;
	}
	Ok(Json(PromptKept { change: change.as_str(), prompt }))
}

#[cfg(test)]
mod tests {
	use crate::auth::{
		cookie::{Carrier, SessionToken},
		now, AuthContext,
	};
	use axum::{
		body::Body,
		extract::FromRef,
		http::{header::AUTHORIZATION, Method, Request, StatusCode},
		Router,
	};
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use tower::ServiceExt;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const B: &str = "subject-b";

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

	/// No mailbox in these tests: filing wakes nothing.
	impl FromRef<TestState> for crate::mailbox::Outbox {
		fn from_ref(_: &TestState) -> Self {
			Self::default()
		}
	}

	impl FromRef<TestState> for AuthContext {
		fn from_ref(state: &TestState) -> Self {
			state.auth.clone()
		}
	}

	async fn state() -> TestState {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			pool,
		}
	}

	async fn session(state: &TestState, subject: &str) -> String {
		sqlx::query("INSERT OR IGNORE INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(subject)
			.bind(subject.as_bytes())
			.execute(&state.pool)
			.await
			.unwrap();
		let token = SessionToken::mint();
		let now = now();
		assert!(state
			.auth
			.repository()
			.create_session(&token.hash(Carrier::Bearer), subject, now + 3_600, now)
			.await
			.unwrap());
		String::from("Bearer ") + &token.encoded()
	}

	async fn hold(state: &TestState, subject: &str, folder: &str, seq: i64, file: &Value) {
		let of = if folder == mailbox_repo::RUN { "run-reflections" } else { folder };
		let name = String::from(of) + "-" + &seq.to_string() + ".json";
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, ?2, ?3, ?4, 's', 0, ?5, 'now')")
			.bind(subject)
			.bind(folder)
			.bind(name)
			.bind(seq)
			.bind(file.to_string().into_bytes())
			.execute(&state.pool)
			.await
			.unwrap();
	}

	async fn get(state: TestState, auth: Option<&str>) -> (StatusCode, Value) {
		get_at(state, "/routine/files", auth).await
	}

	async fn get_at(state: TestState, path: &str, auth: Option<&str>) -> (StatusCode, Value) {
		let app: Router = crate::routes::routine::routine().into_table_router().with_state(state);
		let mut request = Request::builder().method(Method::GET).uri(path);
		if let Some(auth) = auth {
			request = request.header(AUTHORIZATION, auth);
		}
		let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap())
	}

	#[tokio::test]
	async fn files_need_a_session() {
		assert_eq!(get(state().await, None).await.0, StatusCode::UNAUTHORIZED);
	}

	/// Only the routine's word sets and dramas, only the caller's, newest
	/// first, each verbatim; its run records apart, the same way.
	#[tokio::test]
	async fn files_answer_the_callers_own_scenes_and_dramas_newest_first() {
		let state = state().await;
		let phone = session(&state, A).await;
		let scene = json!({ "schema": "some-ui.routine-scene/1", "decks": [] });
		let drama = json!({ "schema": "some-ui.routine-drama/1", "tree": {} });
		hold(&state, A, "scene", 3, &scene).await;
		hold(&state, A, "drama", 5, &drama).await;
		hold(&state, A, "brief", 9, &json!({ "schema": "some-ui.job-digest/1" })).await;
		hold(&state, B, "scene", 7, &scene).await;
		let run = json!({ "schema": "some-ui.routine-run/1", "added": [] });
		hold(&state, A, "run", 4, &run).await;
		hold(&state, A, "run", 6, &run).await;
		hold(&state, B, "run", 8, &run).await;
		let (status, mut answer) = get(state, Some(&phone)).await;
		assert_eq!(status, StatusCode::OK);
		let at = answer.as_object_mut().unwrap().remove("at").unwrap();
		assert!(chrono::DateTime::parse_from_rfc3339(at.as_str().unwrap()).is_ok(), "{at}");
		assert_eq!(
			answer,
			json!({
				"files": [
					{ "folder": "drama", "name": "drama-5.json", "file": drama },
					{ "folder": "scene", "name": "scene-3.json", "file": scene },
				],
				"runs": [
					{ "folder": "run", "name": "run-reflections-6.json", "file": run },
					{ "folder": "run", "name": "run-reflections-4.json", "file": run },
				],
				"opened": [],
				"asked": null,
			})
		);
	}

	#[tokio::test]
	async fn a_file_that_does_not_read_back_is_left_out() {
		let state = state().await;
		let phone = session(&state, A).await;
		hold(&state, A, "scene", 1, &json!({ "ok": 1 })).await;
		for (seq, body) in [(2, &b"\xff"[..]), (3, &b"not json"[..])] {
			sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'drama', ?2, ?3, 's', 1, ?4, 'now')")
				.bind(A)
				.bind(String::from("bad-") + &seq.to_string() + ".json")
				.bind(seq)
				.bind(body)
				.execute(&state.pool)
				.await
				.unwrap();
		}
		let (status, answer) = get(state, Some(&phone)).await;
		assert_eq!(
			(status, &answer["files"][0]["name"], answer["files"].as_array().unwrap().len()),
			(StatusCode::OK, &json!("scene-1.json"), 1)
		);
	}

	#[tokio::test]
	async fn files_answer_at_most_twenty() {
		let state = state().await;
		let phone = session(&state, A).await;
		for seq in 1..=25 {
			hold(&state, A, "scene", seq, &json!({ "seq": seq })).await;
		}
		let (_, answer) = get(state, Some(&phone)).await;
		let files = answer["files"].as_array().unwrap();
		assert_eq!(files.len(), 20);
		assert_eq!((files[0]["file"]["seq"].as_i64(), files[19]["file"]["seq"].as_i64()), (Some(25), Some(6)));
	}

	#[tokio::test]
	async fn runs_answer_at_most_a_month_apart_from_files() {
		let state = state().await;
		let phone = session(&state, A).await;
		hold(&state, A, "scene", 1, &json!({ "seq": 1 })).await;
		for seq in 2..=40 {
			hold(&state, A, "run", seq, &json!({ "seq": seq })).await;
		}
		let (_, answer) = get(state, Some(&phone)).await;
		let runs = answer["runs"].as_array().unwrap();
		assert_eq!(runs.len(), 31);
		assert_eq!((runs[0]["file"]["seq"].as_i64(), runs[30]["file"]["seq"].as_i64()), (Some(40), Some(10)));
		assert_eq!(answer["files"].as_array().unwrap().len(), 1, "runs take no file's place");
	}

	/// The jobs routine's records are served by `GET /jobs/runs`, and those of a
	/// routine home does not know by nothing, so a month of either never crowds the
	/// reflections routine's runs out of these.
	#[tokio::test]
	async fn runs_leave_out_every_other_routines() {
		let state = state().await;
		let phone = session(&state, A).await;
		hold(&state, A, "run", 1, &json!({ "routine": "reflections" })).await;
		for seq in 2..=80 {
			let routine = if seq % 2 == 0 { "jobs" } else { "chores" };
			sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'run', ?2, ?3, 's', 0, ?4, 'now')")
				.bind(A)
				.bind(String::from("run-") + routine + "-" + &seq.to_string() + ".json")
				.bind(seq)
				.bind(json!({ "routine": routine }).to_string().into_bytes())
				.execute(&state.pool)
				.await
				.unwrap();
		}
		let (_, answer) = get(state, Some(&phone)).await;
		assert_eq!(
			answer["runs"],
			json!([{ "folder": "run", "name": "run-reflections-1.json", "file": { "routine": "reflections" } }])
		);
	}

	/// The files say which any of the caller's phones opened, and the newest scene ask by its
	/// stamp, never its text.
	#[tokio::test]
	async fn files_say_what_either_phone_opened_and_last_asked() {
		let state = state().await;
		let (one, two, theirs) = (session(&state, A).await, session(&state, A).await, session(&state, B).await);
		for (folder, seq) in [("scene", 1), ("drama", 2), ("scene", 3)] {
			let name = String::from(folder) + "-" + &seq.to_string() + ".json";
			sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, ?2, ?3, ?4, 's', 0, ?5, '2026-12-01T08:00:00.000Z')")
				.bind(A)
				.bind(folder)
				.bind(name)
				.bind(seq)
				.bind(json!({}).to_string().into_bytes())
				.execute(&state.pool)
				.await
				.unwrap();
		}
		// Two filings in one millisecond would share a name.
		for (phone, opened) in [
			(&one, json!(["scene/scene-1.json", "scene/gone.json"])),
			(&two, json!(["drama/drama-2.json"])),
			(&theirs, json!(["scene/scene-3.json"])),
		] {
			assert_eq!(put(state.clone(), Some(phone), &json!({ "opened": opened })).await.0, StatusCode::OK);
			tokio::time::sleep(std::time::Duration::from_millis(2)).await;
		}
		for stamp in ["drama-20261101T081500000Z", "drama-20261102T081500000Z"] {
			let ask = json!({ "stamp": stamp, "text": "Write the next scene." });
			assert_eq!(put_prompt(state.clone(), Some(&one), stamp, &ask).await.0, StatusCode::OK);
		}
		// A later ask of Rust Rounds, whose stamp sorts after every scene's.
		let rust = json!({ "stamp": "rust-20261103T081500000Z", "ask": "focus", "due": "2026-11-04T14:00:00.000Z", "ref": "2026-w45:FOCUS:2026-11-03T08:14:00.000Z" });
		assert_eq!(put_prompt(state.clone(), Some(&one), "rust-20261103T081500000Z", &rust).await.0, StatusCode::OK);
		let (status, answer) = get(state.clone(), Some(&two)).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(answer["opened"], json!(["drama/drama-2.json", "scene/scene-1.json"]));
		assert_eq!(answer["asked"], json!("drama-20261102T081500000Z"));
		assert!(!answer.to_string().contains("Write the next scene."), "never its text");
		let (_, answer) = get(state, Some(&theirs)).await;
		assert_eq!((&answer["opened"], &answer["asked"]), (&json!([]), &Value::Null), "another subject's are theirs");
	}

	/// What was opened is read back as far as the oldest file listed, from a
	/// list filed before phones' lists were joined, and names no file past the
	/// twenty listed.
	#[tokio::test]
	async fn opened_reaches_the_oldest_file_listed_and_no_further() {
		let state = state().await;
		let phone = session(&state, A).await;
		// Scenes 0 and 1 are past the twenty, 1 taken in at the same moment as
		// the oldest listed, scene 2.
		for seq in 0..=21_i64 {
			let day = if seq == 1 { 2 } else { seq.max(1) };
			sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'scene', ?2, ?3, 's', 0, x'7b7d', ?4)")
				.bind(A)
				.bind(String::from("scene-") + &seq.to_string() + ".json")
				.bind(seq)
				.bind(String::from("2026-12-") + if day < 10 { "0" } else { "" } + &day.to_string() + "T08:00:00.000Z")
				.execute(&state.pool)
				.await
				.unwrap();
		}
		for (name, opened) in [
			// Before scene 2 came: not read.
			("opened-20261201T090000000Z.json", json!(["scene/scene-3.json"])),
			("opened-20261202T090000000Z.json", json!(["scene/scene-1.json", "scene/scene-2.json"])),
			("opened-20261221T090000000Z.json", json!(["scene/scene-21.json", "scene/scene-1.json"])),
		] {
			sqlx::query("INSERT INTO mailbox_outgoing (subject_id, folder, name, sha256, body, filed_at) VALUES (?1, 'opened', ?2, 's', ?3, 'then')")
				.bind(A)
				.bind(name)
				.bind(json!({ "opened": opened }).to_string().into_bytes())
				.execute(&state.pool)
				.await
				.unwrap();
		}
		let (_, answer) = get(state, Some(&phone)).await;
		assert_eq!(answer["files"].as_array().unwrap().len(), 20);
		assert_eq!(answer["opened"], json!(["scene/scene-2.json", "scene/scene-21.json"]));
	}

	/// docs/identity.md invariant 29: a written reflection reads back whole
	/// to another of the owner's paired phones, and to no browser, nor to
	/// anyone else.
	#[tokio::test]
	async fn written_reflections_read_back_to_the_owners_phones_only() {
		const PATH: &str = "/routine/reflections";
		let state = state().await;
		let (one, two, theirs) = (session(&state, A).await, session(&state, A).await, session(&state, B).await);
		let sent = typed("r1", "The second scene felt slow.");
		assert_eq!(put_reflection(state.clone(), Some(&one), "r1", &sent).await.0, StatusCode::OK);
		assert_eq!(get_at(state.clone(), PATH, Some(&two)).await, (StatusCode::OK, json!({ "reflections": [sent] })));
		assert_eq!(get_at(state.clone(), PATH, Some(&theirs)).await, (StatusCode::OK, json!({ "reflections": [] })));
		assert_eq!(get_at(state.clone(), PATH, None).await.0, StatusCode::UNAUTHORIZED);
		let cookie = SessionToken::mint();
		let now = now();
		assert!(state.auth.repository().create_session(&cookie.hash(Carrier::Cookie), A, now + 3_600, now).await.unwrap());
		let app: Router = crate::routes::routine::routine().into_table_router().with_state(state);
		let request = Request::builder()
			.uri(PATH)
			.header(axum::http::header::COOKIE, cookie.set_cookie(3_600).to_str().unwrap().split(';').next().unwrap())
			.body(Body::empty())
			.unwrap();
		assert_eq!(app.oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN, "a paired phone's only");
	}

	async fn put(state: TestState, auth: Option<&str>, body: &Value) -> (StatusCode, Value) {
		let app: Router = crate::routes::routine::routine().into_table_router().with_state(state);
		let mut request = Request::builder()
			.method(Method::PUT)
			.uri("/routine/opened")
			.header(axum::http::header::CONTENT_TYPE, "application/json");
		if let Some(auth) = auth {
			request = request.header(AUTHORIZATION, auth);
		}
		let response = app.oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	/// Names only, filed for the mailbox's `opened` folder under home's stamp.
	#[tokio::test]
	async fn opened_names_are_filed_for_the_mailbox() {
		let state = state().await;
		let phone = session(&state, A).await;
		let names = json!({ "opened": ["scene/scene-2026-10-13_morning_session-.json", "drama/drama-20261013T145200123Z.json"] });
		let (status, answer) = put(state.clone(), Some(&phone), &names).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "change": "added" })));
		let mut conn = state.pool.acquire().await.unwrap();
		let pending = mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap();
		assert_eq!(pending.len(), 1);
		assert_eq!(pending[0].folder, "opened");
		assert!(pending[0].name.starts_with("opened-") && pending[0].name.ends_with("Z.json"), "{}", pending[0].name);
		let file: Value = serde_json::from_slice(&pending[0].body).unwrap();
		assert_eq!(file["schema"], "some-ui.routine-opened/1");
		assert_eq!(file["opened"], names["opened"]);
	}

	/// The newest list names what either phone opened, whichever filed last
	/// and however often, so the routine, which reads it alone, never counts a
	/// lesson the other phone opened as waiting. Earlier lists stay as filed,
	/// and a lesson the index no longer counts is not carried on.
	#[tokio::test]
	async fn the_newest_opened_list_names_what_either_phone_opened() {
		const ONE: &str = "scene/scene-1.json";
		const TWO: &str = "drama/drama-2.json";
		for first_is_one in [true, false] {
			let state = state().await;
			let (one, two, theirs) = (session(&state, A).await, session(&state, A).await, session(&state, B).await);
			let held = |days: i64| (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
			for (folder, name, seq, at) in [
				("scene", "scene-1.json", 1, held(2)),
				("drama", "drama-2.json", 2, held(1)),
				("scene", "scene-old.json", 3, held(40)),
			] {
				sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, ?2, ?3, ?4, 's', 0, x'7b7d', ?5)")
					.bind(A)
					.bind(folder)
					.bind(name)
					.bind(seq)
					.bind(at)
					.execute(&state.pool)
					.await
					.unwrap();
			}
			let (first, then) = if first_is_one { ((&one, ONE), (&two, TWO)) } else { ((&two, TWO), (&one, ONE)) };
			let filings = [
				(first.0, json!([first.1, "scene/scene-old.json"])),
				(&theirs, json!(["scene/theirs.json"])),
				(then.0, json!([then.1])),
				(then.0, json!([then.1])),
				(first.0, json!([first.1])),
			];
			for (phone, opened) in filings {
				assert_eq!(put(state.clone(), Some(phone), &json!({ "opened": opened })).await.0, StatusCode::OK);
				// A list is named for its millisecond.
				tokio::time::sleep(std::time::Duration::from_millis(2)).await;
			}
			let bodies: Vec<Vec<u8>> = sqlx::query_scalar("SELECT body FROM mailbox_outgoing WHERE subject_id = ?1 AND folder = 'opened' ORDER BY name")
				.bind(A)
				.fetch_all(&state.pool)
				.await
				.unwrap();
			let lists: Vec<Value> = bodies.iter().map(|body| serde_json::from_slice::<Value>(body).unwrap()["opened"].clone()).collect();
			assert_eq!(
				lists,
				[
					json!([first.1, "scene/scene-old.json"]),
					json!([then.1, first.1]),
					json!([then.1, first.1]),
					json!([first.1, then.1]),
				],
				"first is one: {first_is_one}"
			);
		}
	}

	/// Every list of the thirty days is read, not the newest alone: those
	/// phones filed before lists were joined each name only their own. A
	/// lesson nobody opened is never named, nor one only another subject's
	/// phone says it opened.
	#[tokio::test]
	async fn a_filing_joins_every_earlier_list_of_its_own_subject() {
		let state = state().await;
		let phone = session(&state, A).await;
		let ago = |days: i64| chrono::Utc::now() - chrono::Duration::days(days);
		for seq in 1..=4 {
			sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'scene', ?2, ?3, 's', 0, x'7b7d', ?4)")
				.bind(A)
				.bind(String::from("scene-") + &seq.to_string() + ".json")
				.bind(seq)
				.bind(ago(9).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
				.execute(&state.pool)
				.await
				.unwrap();
		}
		for (subject, days, opened) in [(A, 8, "scene/scene-1.json"), (A, 7, "scene/scene-2.json"), (B, 6, "scene/scene-4.json")] {
			sqlx::query("INSERT INTO mailbox_outgoing (subject_id, folder, name, sha256, body, filed_at) VALUES (?1, 'opened', ?2, 's', ?3, 'then')")
				.bind(subject)
				.bind(ago(days).format("opened-%Y%m%dT%H%M%S%3fZ.json").to_string())
				.bind(json!({ "schema": "some-ui.routine-opened/1", "opened": [opened] }).to_string().into_bytes())
				.execute(&state.pool)
				.await
				.unwrap();
		}
		assert_eq!(put(state.clone(), Some(&phone), &json!({ "opened": ["scene/scene-3.json"] })).await.0, StatusCode::OK);
		let newest: Vec<u8> = sqlx::query_scalar("SELECT body FROM mailbox_outgoing WHERE subject_id = ?1 AND folder = 'opened' ORDER BY name DESC LIMIT 1")
			.bind(A)
			.fetch_one(&state.pool)
			.await
			.unwrap();
		let newest: Value = serde_json::from_slice(&newest).unwrap();
		assert_eq!(newest["opened"], json!(["scene/scene-3.json", "scene/scene-1.json", "scene/scene-2.json"]));
	}

	#[tokio::test]
	async fn opened_refuses_anything_but_lesson_names() {
		let state = state().await;
		let phone = session(&state, A).await;
		assert_eq!(put(state.clone(), None, &json!({ "opened": [] })).await.0, StatusCode::UNAUTHORIZED);
		for body in [
			json!({ "opened": ["brief/digest-2026-10-22.json"] }),
			json!({ "opened": ["scene/../x.json"] }),
			json!({ "opened": ["scene/a.m4a"] }),
			json!({ "opened": [], "note": "more" }),
			json!({ "opened": vec!["scene/a.json"; 101] }),
		] {
			let status = put(state.clone(), Some(&phone), &body).await.0;
			assert!(status.is_client_error() && status != StatusCode::UNAUTHORIZED, "{body}: {status}");
		}
		let mut conn = state.pool.acquire().await.unwrap();
		assert!(mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap().is_empty());
	}

	async fn put_reflection(state: TestState, auth: Option<&str>, id: &str, body: &Value) -> (StatusCode, Value) {
		let app: Router = crate::routes::routine::routine().into_table_router().with_state(state);
		let mut request = Request::builder()
			.method(Method::PUT)
			.uri(String::from("/routine/reflections/") + id)
			.header(axum::http::header::CONTENT_TYPE, "application/json");
		if let Some(auth) = auth {
			request = request.header(AUTHORIZATION, auth);
		}
		let response = app.oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	fn typed(id: &str, text: &str) -> Value {
		json!({ "id": id, "sessionId": "s-7f3a91c2", "createdAt": "2026-11-01T08:15:00.000Z", "atMs": 61_000, "body": { "kind": "text", "text": text } })
	}

	/// docs/identity.md invariant 29: kept once, answered as the phone keeps
	/// it, filed once for the mailbox as the routine's minimum, and never
	/// replaced.
	#[tokio::test]
	async fn a_written_reflection_is_kept_once_and_filed_once_as_text() {
		let state = state().await;
		let phone = session(&state, A).await;
		let sent = typed("r1", "The second scene felt slow.");
		assert_eq!(
			put_reflection(state.clone(), Some(&phone), "r1", &sent).await,
			(StatusCode::OK, json!({ "change": "added", "reflection": sent }))
		);
		assert_eq!(
			put_reflection(state.clone(), Some(&phone), "r1", &sent).await,
			(StatusCode::OK, json!({ "change": "unchanged", "reflection": sent }))
		);
		let (status, _) = put_reflection(state.clone(), Some(&phone), "r1", &typed("r1", "Other words.")).await;
		assert_eq!(status, StatusCode::CONFLICT, "a different reflection under a held id");

		let mut conn = state.pool.acquire().await.unwrap();
		let pending = mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap();
		assert_eq!(pending.len(), 1, "filed once");
		assert_eq!((pending[0].folder.as_str(), pending[0].name.as_str()), ("reflection", "reflection-r1.json"));
		let file: Value = serde_json::from_slice(&pending[0].body).unwrap();
		assert_eq!(
			file,
			json!({ "schema": "some-ui.reflection/1", "reflection": "r1", "session": "s-7f3a91c2", "at": "2026-11-01T08:15:00.000Z", "text": "The second scene felt slow." })
		);
		assert!(mailbox_repo::pending_outgoing(&mut conn, B, "", 10).await.unwrap().is_empty(), "only the caller's");
	}

	#[tokio::test]
	async fn a_spoken_reflection_or_the_answers_are_refused_and_nothing_is_filed() {
		let state = state().await;
		let phone = session(&state, A).await;
		assert_eq!(put_reflection(state.clone(), None, "r1", &typed("r1", "x")).await.0, StatusCode::UNAUTHORIZED);
		let voice = json!({ "id": "r2", "sessionId": "s", "createdAt": "2026-11-01T08:15:00.000Z", "atMs": 0, "body": { "kind": "voice", "durationMs": 4000, "mimeType": "audio/webm", "bytes": 512 } });
		let answers =
			json!({ "id": "r3", "sessionId": "s", "createdAt": "2026-11-01T08:15:00.000Z", "atMs": null, "body": { "kind": "answers", "answers": { "difficulty": "right" } } });
		for (id, body) in [("r2", voice), ("r3", answers), ("r4", typed("r4", " "))] {
			assert_eq!(put_reflection(state.clone(), Some(&phone), id, &body).await.0, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
		}
		let mut conn = state.pool.acquire().await.unwrap();
		assert!(mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap().is_empty());
		drop(conn);
		let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM written_reflection").fetch_one(&state.pool).await.unwrap();
		assert_eq!(held, 0);
	}

	async fn put_prompt(state: TestState, auth: Option<&str>, stamp: &str, body: &Value) -> (StatusCode, Value) {
		let app: Router = crate::routes::routine::routine().into_table_router().with_state(state);
		let mut request = Request::builder()
			.method(Method::PUT)
			.uri(String::from("/routine/prompts/") + stamp)
			.header(axum::http::header::CONTENT_TYPE, "application/json");
		if let Some(auth) = auth {
			request = request.header(AUTHORIZATION, auth);
		}
		let response = app.oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	const STAMP: &str = "drama-20261101T081500000Z";

	/// docs/identity.md invariant 31: kept once, answered as the phone wrote
	/// it, filed once for the mailbox as the routine's minimum, and never
	/// replaced.
	#[tokio::test]
	async fn a_drama_prompt_is_kept_once_and_filed_once_as_text() {
		let state = state().await;
		let phone = session(&state, A).await;
		let sent = json!({ "stamp": STAMP, "text": "> **For an agent:** follow the prompt below.\n\nWrite the next scene." });
		assert_eq!(
			put_prompt(state.clone(), Some(&phone), STAMP, &sent).await,
			(StatusCode::OK, json!({ "change": "added", "prompt": sent }))
		);
		assert_eq!(
			put_prompt(state.clone(), Some(&phone), STAMP, &sent).await,
			(StatusCode::OK, json!({ "change": "unchanged", "prompt": sent }))
		);
		let (status, _) = put_prompt(state.clone(), Some(&phone), STAMP, &json!({ "stamp": STAMP, "text": "Other words." })).await;
		assert_eq!(status, StatusCode::CONFLICT, "a different prompt under a held stamp");

		let mut conn = state.pool.acquire().await.unwrap();
		let pending = mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap();
		assert_eq!(pending.len(), 1, "filed once");
		assert_eq!((pending[0].folder.as_str(), pending[0].name.as_str()), ("prompt", "drama-20261101T081500000Z.prompt.json"));
		let file: Value = serde_json::from_slice(&pending[0].body).unwrap();
		assert_eq!(
			file,
			json!({ "schema": "some-ui.drama-prompt/1", "prompt": STAMP, "text": "> **For an agent:** follow the prompt below.\n\nWrite the next scene." })
		);
		assert!(mailbox_repo::pending_outgoing(&mut conn, B, "", 10).await.unwrap().is_empty(), "only the caller's");
	}

	#[tokio::test]
	async fn a_prompt_the_mailbox_would_refuse_is_refused_and_nothing_is_filed() {
		let state = state().await;
		let phone = session(&state, A).await;
		assert_eq!(
			put_prompt(state.clone(), None, STAMP, &json!({ "stamp": STAMP, "text": "x" })).await.0,
			StatusCode::UNAUTHORIZED
		);
		for (stamp, body) in [
			(STAMP, json!({ "stamp": STAMP, "text": "here data:audio/webm;base64,GkXfo59ChoEB" })),
			(STAMP, json!({ "stamp": STAMP, "text": "see https://drive.google.com/file/d/1AbC/view" })),
			(STAMP, json!({ "stamp": STAMP, "text": " " })),
			("drama-20261399T000000000Z", json!({ "stamp": "drama-20261399T000000000Z", "text": "x" })),
		] {
			assert_eq!(put_prompt(state.clone(), Some(&phone), stamp, &body).await.0, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
		}
		let mut conn = state.pool.acquire().await.unwrap();
		assert!(mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap().is_empty());
		drop(conn);
		let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM drama_prompt").fetch_one(&state.pool).await.unwrap();
		assert_eq!(held, 0);
	}

	/// A `rust-` stamp for now, as the phone makes one, and an instant
	/// `minutes` after it, in the form a `due` takes.
	fn rust_now(minutes: i64) -> (String, String) {
		let now = chrono::Utc::now();
		let stamp = String::from("rust-") + &now.format("%Y%m%dT%H%M%S%3fZ").to_string();
		let moment = chrono::NaiveDateTime::parse_from_str(&stamp["rust-".len()..stamp.len() - 1], "%Y%m%dT%H%M%S%3f")
			.unwrap()
			.and_utc();
		let due = (moment + chrono::Duration::minutes(minutes)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
		(stamp, due)
	}

	/// paulgsc/server#1584: an ask is kept once, answered as the phone sent
	/// it, filed once for the mailbox's `prompt` folder as the routine's
	/// minimum, and never replaced.
	#[tokio::test]
	async fn a_rust_ask_is_kept_once_and_filed_once() {
		let state = state().await;
		let phone = session(&state, A).await;
		let (stamp, due) = rust_now(60);
		let paste = "2026-w51:PASTE:2026-12-20T20:00:00.000Z";
		let sent = json!({ "stamp": stamp, "ask": "try", "due": due, "ref": paste });
		assert_eq!(
			put_prompt(state.clone(), Some(&phone), &stamp, &sent).await,
			(StatusCode::OK, json!({ "change": "added", "prompt": sent }))
		);
		assert_eq!(
			put_prompt(state.clone(), Some(&phone), &stamp, &sent).await,
			(StatusCode::OK, json!({ "change": "unchanged", "prompt": sent }))
		);
		let other = json!({ "stamp": stamp, "ask": "focus", "due": due, "ref": "2026-w51:FOCUS:2026-12-20T20:00:00.000Z" });
		assert_eq!(
			put_prompt(state.clone(), Some(&phone), &stamp, &other).await.0,
			StatusCode::CONFLICT,
			"other bytes under a held stamp"
		);

		let mut conn = state.pool.acquire().await.unwrap();
		let pending = mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap();
		assert_eq!(pending.len(), 1, "filed once");
		assert_eq!((pending[0].folder.as_str(), pending[0].name.clone()), ("prompt", stamp.clone() + ".prompt.json"));
		let file: Value = serde_json::from_slice(&pending[0].body).unwrap();
		assert_eq!(file, json!({ "schema": "some-ui.rust-ask/1", "prompt": stamp, "ask": "try", "due": due, "ref": paste }));
	}

	/// RR40 (paulgsc/some-ui#4156): an ask about a reflection is kept and
	/// filed as the others are, naming it by its `ref` alone.
	#[tokio::test]
	async fn a_reading_ask_is_kept_and_filed_by_its_ref() {
		let state = state().await;
		let phone = session(&state, A).await;
		let (stamp, due) = rust_now(60);
		let of_ref = "2026-w51:RR-101:reading:2:2026-12-20T20:00:00.000Z";
		let sent = json!({ "stamp": stamp, "ask": "reading", "due": due, "ref": of_ref });
		assert_eq!(
			put_prompt(state.clone(), Some(&phone), &stamp, &sent).await,
			(StatusCode::OK, json!({ "change": "added", "prompt": sent }))
		);
		let mut conn = state.pool.acquire().await.unwrap();
		let pending = mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap();
		assert_eq!(pending.len(), 1, "the ask alone");
		let file: Value = serde_json::from_slice(&pending[0].body).unwrap();
		assert_eq!(
			file,
			json!({ "schema": "some-ui.rust-ask/1", "prompt": stamp, "ask": "reading", "due": due, "ref": of_ref })
		);
	}

	#[tokio::test]
	async fn an_ask_home_would_not_keep_is_refused_and_nothing_is_filed() {
		let state = state().await;
		let phone = session(&state, A).await;
		let (stamp, due) = rust_now(60);
		let paste = "2026-w51:PASTE:2026-12-20T20:00:00.000Z";
		let (_, late) = rust_now(28 * 24 * 60 + 1);
		let ahead = String::from("rust-") + &(chrono::Utc::now() + chrono::Duration::minutes(6)).format("%Y%m%dT%H%M%S%3fZ").to_string();
		for (path, body, field) in [
			(stamp.as_str(), json!({ "stamp": stamp, "ask": "nudge", "due": due, "ref": paste }), "ask"),
			(stamp.as_str(), json!({ "stamp": stamp, "ask": "focus", "due": due, "ref": paste }), "ref"),
			(stamp.as_str(), json!({ "stamp": stamp, "ask": "try", "due": late, "ref": paste }), "due"),
			(ahead.as_str(), json!({ "stamp": ahead, "ask": "try", "due": due, "ref": paste }), "stamp"),
			(stamp.as_str(), json!({ "stamp": stamp, "text": "x" }), "body"),
		] {
			let (status, answer) = put_prompt(state.clone(), Some(&phone), path, &body).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
			let fields: Vec<&String> = answer["error"]["details"].as_object().unwrap().keys().collect();
			assert_eq!(fields, [field], "{answer}");
		}
		let mut conn = state.pool.acquire().await.unwrap();
		assert!(mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap().is_empty());
	}

	/// paulgsc/server#1584: a `try` ask whose paste home holds already is
	/// filed with it, `<stamp>.paste.json`, in the same transaction.
	#[tokio::test]
	async fn a_try_ask_files_the_paste_home_holds() {
		let state = state().await;
		let phone = session(&state, A).await;
		sqlx::query("INSERT INTO rust_week_paste (subject_id, week_id, at, text, note_id, received_at) VALUES (?1, '2026-w51', '2026-12-20T20:00:00.000Z', 'error[E0382]: use of moved value', NULL, 'now')")
			.bind(A)
			.execute(&state.pool)
			.await
			.unwrap();
		let (stamp, due) = rust_now(60);
		let paste = "2026-w51:PASTE:2026-12-20T20:00:00.000Z";
		let sent = json!({ "stamp": stamp, "ask": "try", "due": due, "ref": paste });
		assert_eq!(put_prompt(state.clone(), Some(&phone), &stamp, &sent).await.0, StatusCode::OK);
		assert_eq!(put_prompt(state.clone(), Some(&phone), &stamp, &sent).await.0, StatusCode::OK);
		let mut conn = state.pool.acquire().await.unwrap();
		let pending = mailbox_repo::pending_outgoing(&mut conn, A, "", 10).await.unwrap();
		let names: Vec<&str> = pending.iter().map(|file| file.name.as_str()).collect();
		assert_eq!(names, [stamp.clone() + ".prompt.json", stamp.clone() + ".paste.json"], "each once, in the order filed");
		let file: Value = serde_json::from_slice(&pending[1].body).unwrap();
		assert_eq!(
			file,
			json!({ "schema": "some-ui.rust-paste/1", "prompt": stamp, "ref": paste, "text": "error[E0382]: use of moved value" })
		);
	}
}
