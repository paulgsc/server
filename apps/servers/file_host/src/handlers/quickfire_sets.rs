//! Handlers for Quickfire (paulgsc/some-ui#4472, epic #4469):
//! `routes::quickfire_sets`' validate-and-answer half.
//!
//! **The set is the routine's, the pick the owner's.** The mailbox pass keeps
//! a set only when it reads as one and says nothing the format does not
//! (`rust_round_repo::quickfire::read`), so what [`get_set`] serves holds no
//! answer, and nothing here knows one: a pick is refused only for what its
//! set and home's clock say.
//!
//! **A set's record** is every card with every pick made on it, the one that
//! stands, and the voice notes said for it and not set aside, whether or not the set has
//! closed. Nothing becomes final: a pick after `due` is kept, and the record
//! and the mailbox's index (`mailbox::index::quickfire`) say so.
//!
//! **Everything is the caller's,** as with the interview week
//! (`handlers::interview_weeks`): a [`Paired`] phone reads and writes only
//! under its subject, and no body, choice or path reaches a log line
//! (docs/identity.md invariants 6, 9 and 28).

use crate::handlers::rust_rounds::{mailbox_failure, now, tagged, WeekEntry};
use crate::handlers::rust_week_record::{change_word, refused};
use crate::subject::Paired;
use crate::FileHostError;
use axum::{
	body::Bytes,
	extract::{Path, State},
	http::HeaderMap,
	response::{IntoResponse, Response},
	Json,
};
use rust_round_repo::quickfire::{self, Kind, Set, StoredPick, PICKED_TWICE};
use rust_round_repo::{instant_order, LIST_LIMIT};
use serde::Serialize;
use serde_json::value::RawValue;
use sqlx::{SqliteConnection, SqlitePool};
use std::cmp::Ordering;
use tracing::instrument;

/// `GET /quickfire-sets`
#[derive(Debug, Serialize)]
pub(crate) struct SetList {
	/// The sets home holds, newest week first, then by id, at most
	/// [`LIST_LIMIT`].
	pub sets: Vec<WeekEntry>,
}

/// `GET /quickfire-sets/:id`
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HeldSet {
	pub id: String,
	pub sha256: String,
	pub received_at: String,
	/// The set, byte for byte as the routine put it.
	pub set: Box<RawValue>,
}

/// `PUT /quickfire-sets/:id/picks/:card/:at`
#[derive(Debug, Serialize)]
pub(crate) struct PickWritten {
	/// `added` or `unchanged`.
	pub change: &'static str,
}

/// `GET /quickfire-sets/:id/record`. The mailbox's Quickfire index carries
/// sets in this shape.
#[derive(Debug, Serialize)]
pub(crate) struct SetRecord {
	pub set: String,
	/// When the set opened and when it was due, as it writes them.
	pub opens: String,
	pub due: String,
	/// Home's clock is past `due`. A pick is still taken.
	pub closed: bool,
	/// Every card, in the set's order.
	pub cards: Vec<CardRecord>,
}

/// One card of a set's record.
#[derive(Debug, Serialize)]
pub(crate) struct CardRecord {
	pub card: String,
	pub kind: Kind,
	/// The pick that stands, the latest; null when none was made.
	pub pick: Option<StoredPick>,
	/// Every pick made, in the order they were made.
	pub picks: Vec<StoredPick>,
	/// Each reason said for it, in the order they were recorded.
	pub takes: Vec<TakeSaid>,
}

/// A reason said for a card, by its voice note's id.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TakeSaid {
	pub take: String,
	/// When the phone recorded it.
	pub recorded_at: String,
}

/// `body` as the set its name says, `id`, or `None`, logged by kind. The
/// mailbox pass keeps no other, so this is one a build from before Quickfire
/// kept as a plain file: a good one it kept reads here like any.
pub(crate) fn reads_as_named(id: &str, body: &[u8]) -> Option<Set> {
	// Not an error: nothing can replace the file, so it would say so on every
	// read of it, and each `error!` counts against the alert. The problems are
	// home's own words for each field, never the set's.
	match quickfire::read(body) {
		Ok(set) if set.id == id => Some(set),
		Ok(_) => {
			tracing::warn!(kind = "misnamed", "a file held under a Quickfire set's name is another set; left out");
			None
		}
		Err(problems) => {
			tracing::warn!(kind = "unreadable", ?problems, "a file held under a Quickfire set's name is no set; left out");
			None
		}
	}
}

/// The set `id` under `subject`, with its file, or a `404`.
async fn held_set(conn: &mut SqliteConnection, subject: &str, id: &str) -> Result<(Set, mailbox_repo::WeekFile), FileHostError> {
	if !quickfire::is_set_id(id) {
		return Err(FileHostError::NotFound);
	}
	let held = mailbox_repo::rust_week(conn, subject, &quickfire::mailbox_name(id))
		.await
		.map_err(mailbox_failure)?
		.ok_or(FileHostError::NotFound)?;
	let set = reads_as_named(id, &held.body).ok_or(FileHostError::NotFound)?;
	Ok((set, held))
}

/// Whether home's clock, at `now`, is past `set`'s `due`.
fn is_closed(set: &Set, now: &str) -> bool {
	instant_order(now, &set.window.due) == Some(Ordering::Greater)
}

/// `GET /quickfire-sets`: the sets home holds under the caller's subject.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "quickfire_sets", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn list_sets(paired: Paired, State(db): State<SqlitePool>) -> Result<Json<SetList>, FileHostError> {
	let mut conn = db.acquire().await?;
	let held = mailbox_repo::quickfire_sets(&mut conn, paired.subject.as_str(), "", LIST_LIMIT)
		.await
		.map_err(mailbox_failure)?;
	let sets = held
		.into_iter()
		.filter(|held| reads_as_named(&held.id, &held.body).is_some())
		.map(|held| WeekEntry {
			id: held.id,
			sha256: held.sha256,
			received_at: held.pulled_at,
		})
		.collect();
	Ok(Json(SetList { sets }))
}

/// `GET /quickfire-sets/:id`: the set as home keeps it, under an `ETag` of
/// its hash; `If-None-Match` answers `304`.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a set the caller's
/// subject does not hold, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "quickfire_set", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_set(paired: Paired, State(db): State<SqlitePool>, headers: HeaderMap, Path(id): Path<String>) -> Result<Response, FileHostError> {
	let mut conn = db.acquire().await?;
	let (set, held) = held_set(&mut conn, paired.subject.as_str(), &id).await?;
	let held = HeldSet {
		id: set.id,
		sha256: held.sha256,
		received_at: held.pulled_at,
		set: serde_json::from_slice(&held.body)?,
	};
	// Disallowed for tracing; this is the response body itself, hashed for
	// its tag.
	#[allow(clippy::disallowed_methods)]
	let body = serde_json::to_vec(&held)?;
	tagged(&headers, body)
}

/// `PUT /quickfire-sets/:id/picks/:card/:at`, the body being the choice.
///
/// # Errors
/// 401 without a session, 403 for a browser's or from an untrusted origin,
/// 404 for a set the caller's subject does not hold, 422 naming each refused
/// field, 409 for another choice on the card at the same moment, 500 for a
/// storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "quickfire_pick_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_pick(
	paired: Paired,
	State(db): State<SqlitePool>,
	Path((id, card, at)): Path<(String, String, String)>,
	body: Bytes,
) -> Result<Response, FileHostError> {
	let subject = paired.subject.as_str();
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	// Read once the write lock is held, so `receivedAt` is when it was kept.
	let now = now();
	let (set, _) = held_set(&mut tx, subject, &id).await?;
	let pick = quickfire::read_pick(&body, &set, (&card, &at), &now).map_err(FileHostError::unprocessable_entity)?;
	let change = quickfire::put_pick(&mut tx, subject, &set.id, &pick, &now)
		.await
		.map_err(|err| refused(err, PICKED_TWICE))?;
	tx.commit().await?;
	let (status, change) = change_word(change);
	Ok((status, Json(PickWritten { change })).into_response())
}

/// `GET /quickfire-sets/:id/record`: every pick on the set and every reason
/// said for it.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a set the caller's
/// subject does not hold, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "quickfire_record", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_record(paired: Paired, State(db): State<SqlitePool>, Path(id): Path<String>) -> Result<Json<SetRecord>, FileHostError> {
	let subject = paired.subject.as_str();
	let mut conn = db.acquire().await?;
	let (set, _) = held_set(&mut conn, subject, &id).await?;
	Ok(Json(set_record(&mut conn, subject, set, &now()).await?))
}

/// `set`'s record for `subject` with home's clock at `now`.
///
/// # Errors
/// Any `sqlx` failure.
pub(crate) async fn set_record(conn: &mut SqliteConnection, subject: &str, set: Set, now: &str) -> Result<SetRecord, sqlx::Error> {
	let picks = quickfire::picks(&mut *conn, subject, &set.id).await?;
	let reasons = voice_repo::quickfire::reasons(&mut *conn, subject, &set.id).await?;
	let closed = is_closed(&set, now);
	let cards = set
		.cards
		.into_iter()
		.map(|card| {
			let picks: Vec<StoredPick> = picks.iter().filter(|pick| pick.card == card.id).cloned().collect();
			CardRecord {
				kind: card.kind,
				pick: picks.last().cloned(),
				picks,
				takes: reasons
					.iter()
					.filter(|reason| reason.card == card.id)
					.map(|reason| TakeSaid {
						take: reason.take.clone(),
						recorded_at: reason.recorded_at.clone(),
					})
					.collect(),
				card: card.id,
			}
		})
		.collect();
	Ok(SetRecord {
		set: set.id,
		opens: set.window.opens,
		due: set.window.due,
		closed,
		cards,
	})
}

#[cfg(test)]
pub(crate) mod tests {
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
	use chrono::{Days, NaiveDate, TimeZone, Weekday};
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

	impl FromRef<TestState> for AuthContext {
		fn from_ref(state: &TestState) -> Self {
			state.auth.clone()
		}
	}

	fn module() -> Module<TestState> {
		crate::routes::quickfire_sets::quickfire_sets()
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
		let body = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };
		(status, etag, body)
	}

	/// The set `id`: a knowledge card of four choices, then a decision, its
	/// window the week its id names.
	pub(crate) fn set_body(id: &str) -> Value {
		let first = id.strip_suffix("-2").unwrap_or(id);
		let (week, topic) = first.rsplit_once('-').unwrap();
		let (year, number) = week.split_once("-w").unwrap();
		let monday = NaiveDate::from_isoywd_opt(year.parse().unwrap(), number.parse().unwrap(), Weekday::Mon).unwrap();
		let at = |day: NaiveDate, (hour, minute): (u32, u32)| {
			let at = day.and_hms_opt(hour, minute, 0).unwrap();
			chrono_tz::America::Los_Angeles.from_local_datetime(&at).unwrap().to_rfc3339()
		};
		json!({
			"schema": "some-ui.quickfire-set/1", "id": id, "topic": topic, "by": "claude-routine",
			"opens": at(monday, (0, 0)), "due": at(monday + Days::new(6), (23, 59)),
			"cards": [
				{
					"kind": "knowledge", "id": "q1", "question": "Which hook keeps a value and renders nothing?", "subject": topic, "level": "everyday",
					"choices": [{ "id": "A", "text": "useMemo" }, { "id": "B", "text": "useRef" }, { "id": "C", "text": "useState" }, { "id": "D", "text": "useEffect" }],
				},
				{ "kind": "decision", "id": "q2", "question": "Where does this live?", "choices": [{ "id": "A", "text": "The URL" }, { "id": "B", "text": "A store" }] },
			],
		})
	}

	/// The set `id`, kept in `subject`'s `brief` as the mailbox pass keeps one.
	async fn hold_set(pool: &SqlitePool, subject: &str, seq: i64, id: &str) {
		let body = set_body(id).to_string();
		let sha256 = rust_round_repo::content_hash(body.as_bytes());
		let name = rust_round_repo::quickfire::mailbox_name(id);
		let item = mailbox_repo::ItemIn {
			folder: "brief",
			name: &name,
			seq,
			sha256: &sha256,
			body: body.as_bytes(),
		};
		mailbox_repo::keep_item(&mut pool.acquire().await.unwrap(), subject, item, "2026-01-05T08:00:00.000Z")
			.await
			.unwrap();
	}

	/// Every route answers only a paired phone: no session is `401`, and a
	/// browser's cookie session `403`.
	#[tokio::test]
	async fn every_route_answers_a_paired_phone_only() {
		let state = state().await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let app = module().into_table_router().with_state(state);
		assert_eq!(module().descriptors().count(), 4);
		for (method, path) in [
			(Method::GET, "/quickfire-sets"),
			(Method::GET, "/quickfire-sets/2026-w02-react"),
			(Method::PUT, "/quickfire-sets/2026-w02-react/picks/q1/2026-01-06T10:00:00Z"),
			(Method::GET, "/quickfire-sets/2026-w02-react/record"),
		] {
			assert_eq!(call(&app, method.clone(), path, None, None, b"{}").await.0, StatusCode::UNAUTHORIZED, "{method} {path}");
			assert_eq!(
				call(&app, method.clone(), path, Some(&browser), None, b"{}").await.0,
				StatusCode::FORBIDDEN,
				"{method} {path}"
			);
		}
	}

	/// The sets list newest week first, then by topic; one reads back as the
	/// routine put it under an `ETag`; another subject's is a `404`.
	#[tokio::test]
	async fn a_set_reads_back_as_the_routine_put_it_and_only_for_its_subject() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let theirs = session(&state, B, Carrier::Bearer).await;
		for (seq, id) in [(1, "2026-w02-react"), (2, "2026-w03-typescript"), (3, "2026-w03-rust")] {
			hold_set(&state.pool, A, seq, id).await;
		}
		// One with an answer, as a home from before Quickfire kept any file.
		let mut told = set_body("2026-w04-react");
		told["cards"][0]["answer"] = json!("B");
		let told = told.to_string();
		let item = mailbox_repo::ItemIn {
			folder: "brief",
			name: "quickfire-set-2026-w04-react.json",
			seq: 4,
			sha256: &rust_round_repo::content_hash(told.as_bytes()),
			body: told.as_bytes(),
		};
		mailbox_repo::keep_item(&mut state.pool.acquire().await.unwrap(), A, item, "2026-01-05T08:00:00.000Z")
			.await
			.unwrap();
		let app = module().into_table_router().with_state(state);
		let (status, _, list) = call(&app, Method::GET, "/quickfire-sets", Some(&phone), None, b"").await;
		assert_eq!(status, StatusCode::OK);
		let ids: Vec<&str> = list["sets"].as_array().unwrap().iter().map(|set| set["id"].as_str().unwrap()).collect();
		assert_eq!(ids, ["2026-w03-rust", "2026-w03-typescript", "2026-w02-react"]);
		let (status, etag, held) = call(&app, Method::GET, "/quickfire-sets/2026-w02-react", Some(&phone), None, b"").await;
		assert_eq!((status, &held["set"]), (StatusCode::OK, &set_body("2026-w02-react")));
		let (status, _, _) = call(
			&app,
			Method::GET,
			"/quickfire-sets/2026-w02-react",
			Some(&phone),
			Some((IF_NONE_MATCH, &etag.unwrap())),
			b"",
		)
		.await;
		assert_eq!(status, StatusCode::NOT_MODIFIED);
		assert_eq!(call(&app, Method::GET, "/quickfire-sets", Some(&theirs), None, b"").await.2, json!({ "sets": [] }));
		for path in ["/quickfire-sets/2026-w02-react", "/quickfire-sets/2026-w02-react/record"] {
			assert_eq!(call(&app, Method::GET, path, Some(&theirs), None, b"").await.0, StatusCode::NOT_FOUND, "{path}");
		}
		assert_eq!(
			call(&app, Method::GET, "/quickfire-sets/2026-w04-react", Some(&phone), None, b"").await.0,
			StatusCode::NOT_FOUND,
			"never served"
		);
		let pick = "/quickfire-sets/2026-w02-react/picks/q1/2026-01-06T10:00:00Z";
		assert_eq!(call(&app, Method::PUT, pick, Some(&theirs), None, br#"{"choice":"A"}"#).await.0, StatusCode::NOT_FOUND);
		assert_eq!(call(&app, Method::GET, "/quickfire-sets/2026-w02", Some(&phone), None, b"").await.0, StatusCode::NOT_FOUND);
	}

	/// Every choice of a card is answered alike, whichever is right; each pick
	/// is kept, the latest stands, and one made after `due` is taken.
	#[tokio::test]
	async fn a_pick_is_kept_and_nothing_says_whether_it_was_right() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		hold_set(&state.pool, A, 1, "2026-w02-react").await;
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'late', 'quickfire', '2026-w02-react:q1', '2026-01-06T12:00:00.000Z', 'audio/webm', 1, 's', 'now'),
			        (?1, 'early', 'quickfire', '2026-w02-react:q1', '2026-01-06T11:00:00.000Z', 'audio/webm', 1, 's', 'now'),
			        (?1, 'aside', 'quickfire', '2026-w02-react:q1', '2026-01-06T11:30:00.000Z', 'audio/webm', 1, 's', 'now'),
			        (?1, 'other', 'quickfire', '2026-w02-rust:q1', '2026-01-06T11:00:00.000Z', 'audio/webm', 1, 's', 'now'),
			        (?2, 'theirs', 'quickfire', '2026-w02-react:q1', '2026-01-06T11:00:00.000Z', 'audio/webm', 1, 's', 'now')",
		)
		.bind(A)
		.bind(B)
		.execute(&state.pool)
		.await
		.unwrap();
		sqlx::query("INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, 'aside', 'then', 'now')")
			.bind(A)
			.execute(&state.pool)
			.await
			.unwrap();
		let app = module().into_table_router().with_state(state);
		let put = |card: &str, at: &str, body: &str| {
			let path = ["/quickfire-sets/2026-w02-react/picks/", card, "/", at].concat();
			let (app, phone, body) = (app.clone(), phone.clone(), body.to_owned());
			async move {
				let (status, _, answer) = call(&app, Method::PUT, &path, Some(&phone), None, body.as_bytes()).await;
				(status, answer)
			}
		};
		for (choice, minute) in [("A", "00"), ("B", "01"), ("C", "02"), ("D", "03")] {
			let at = ["2026-01-06T10:", minute, ":00-08:00"].concat();
			let body = json!({ "choice": choice }).to_string();
			assert_eq!(put("q1", &at, &body).await, (StatusCode::CREATED, json!({ "change": "added" })), "{choice}");
			assert_eq!(put("q1", &at, &body).await, (StatusCode::OK, json!({ "change": "unchanged" })), "{choice}");
		}
		assert_eq!(put("q1", "2026-01-06T18:03:00Z", r#"{"choice":"A"}"#).await.0, StatusCode::CONFLICT);
		for (card, at, body, field) in [
			("q3", "2026-01-06T10:00:00Z", r#"{"choice":"A"}"#, "card"),
			("q2", "2026-01-06T10:00:00Z", r#"{"choice":"A"}"#, "card"),
			("q1", "2026-01-06T10:00:00Z", r#"{"choice":"E"}"#, "choice"),
			("q1", "2100-01-06T10:00:00Z", r#"{"choice":"A"}"#, "at"),
			("q1", "2026-01-06T10:00:00Z", r#"{"choice":"A","right":true}"#, "body"),
		] {
			let (status, answer) = put(card, at, body).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
			assert!(answer["error"]["details"][field].is_array(), "{field}: {answer}");
		}
		assert_eq!(put("q1", "2026-03-01T10:00:00Z", r#"{"choice":"B"}"#).await.0, StatusCode::CREATED, "after due");
		let (status, _, record) = call(&app, Method::GET, "/quickfire-sets/2026-w02-react/record", Some(&phone), None, b"").await;
		assert_eq!((status, &record["closed"]), (StatusCode::OK, &json!(true)));
		let first = &record["cards"][0];
		let picked: Vec<&str> = first["picks"].as_array().unwrap().iter().map(|pick| pick["choice"].as_str().unwrap()).collect();
		assert_eq!(picked, ["A", "B", "C", "D", "B"]);
		let received = &first["pick"]["receivedAt"];
		assert_eq!(
			first["pick"],
			json!({ "choice": "B", "at": "2026-03-01T10:00:00Z", "receivedAt": received }),
			"and nothing else"
		);
		assert_eq!(
			first["takes"],
			json!([{ "take": "early", "recordedAt": "2026-01-06T11:00:00.000Z" }, { "take": "late", "recordedAt": "2026-01-06T12:00:00.000Z" }])
		);
		assert_eq!(record["cards"][1], json!({ "card": "q2", "kind": "decision", "pick": null, "picks": [], "takes": [] }));
	}
}
