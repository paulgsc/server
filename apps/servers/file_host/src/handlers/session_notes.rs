//! Handlers for `routes::session_notes`: the validate-and-answer half. The
//! record's own rules (append-only, its ceilings, how little of a body is
//! read) are `session_note_repo`'s.
//!
//! **Refusals.** A write with an unknown kind, a key that kind does not have
//! or a body that is not that session's note is a `422` naming each field and
//! why, and a changed note at its last revision is a `409`. Neither writes
//! anything, so the phone keeps what home did not take.
//!
//! **The deletion hold.** Each handler takes a [`Paired`] first and keeps its
//! subject until it returns, so a write holds off `DELETE /auth/account`
//! (docs/identity.md, invariant 9).
//!
//! **No other caller.** [`put_note`] is the only caller of
//! `session_note_repo::put` and [`get_notes`] of `::after`: nothing hands a
//! note to the Jobs mailbox or a routine (docs/identity.md, invariant 43).

use crate::subject::Paired;
use crate::FileHostError;
use axum::{
	body::Bytes,
	extract::{Path, Query, State},
	Json,
};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use session_note_repo::{Entry, Kind, Page, SessionNoteError};
use sqlx::SqlitePool;
use tracing::instrument;

/// `PUT /session-notes/:kind/:key`
#[derive(Debug, Serialize)]
pub(crate) struct Written {
	/// `added`, `replaced` or `unchanged`: `session_note_repo::Change`.
	pub change: &'static str,
	/// The note as it now stands, which the phone compares with what it sent
	/// before it counts it as held.
	pub entry: Entry,
}

/// `GET /session-notes/:kind`
#[derive(Debug, Deserialize)]
pub(crate) struct Since {
	/// The last read's `next`; none reads from the start.
	#[serde(default)]
	pub after: i64,
}

fn refusal(err: SessionNoteError) -> FileHostError {
	match err {
		SessionNoteError::Invalid(problems) => FileHostError::unprocessable_entity(problems),
		SessionNoteError::Full => FileHostError::Conflict("home holds as many revisions of this note as it keeps, and kept none of this one"),
		SessionNoteError::Unreadable(_) => FileHostError::OperationError(err.to_string()),
		SessionNoteError::Storage(err) => FileHostError::Sqlite(err),
	}
}

/// `GET /session-notes/:kind?after=<next>`.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a kind that is not one
/// of `session_note_repo::Kind`'s, 400 for an `after` that is not a number,
/// and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "session_notes", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_notes(paired: Paired, State(db): State<SqlitePool>, Path(kind): Path<String>, Query(since): Query<Since>) -> Result<Json<Page>, FileHostError> {
	let kind = Kind::named(&kind).ok_or(FileHostError::NotFound)?;
	let mut conn = db.acquire().await?;
	session_note_repo::after(&mut conn, paired.subject.as_str(), kind, since.after)
		.await
		.map(Json)
		.map_err(refusal)
}

/// `PUT /session-notes/:kind/:key`, the request body being the note itself.
///
/// # Errors
/// 401 without a session, 403 for a browser's or from an untrusted origin,
/// 409 for a changed note at its last revision, 422 naming each refused
/// field, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "session_note_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_note(paired: Paired, State(db): State<SqlitePool>, Path((kind, key)): Path<(String, String)>, body: Bytes) -> Result<Json<Written>, FileHostError> {
	// `BEGIN IMMEDIATE`, so the read that decides and the write see one
	// snapshot. The time is fixed width, as `handlers::aph`'s.
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
	let (change, entry) = session_note_repo::put(&mut tx, paired.subject.as_str(), &kind, &key, &body, &now).await.map_err(refusal)?;
	tx.commit().await?;
	Ok(Json(Written { change: change.as_str(), entry }))
}

#[cfg(test)]
mod tests {
	//! Through the real router, with a real phone session (a bearer token, as
	//! a paired phone sends) and a browser's.

	use crate::auth::{
		cookie::{Carrier, SessionToken},
		now, AuthContext,
	};
	use crate::routes::table::Module;
	use axum::{
		body::Body,
		extract::FromRef,
		http::{
			header::{AUTHORIZATION, CONTENT_TYPE, COOKIE},
			HeaderName, Method, Request, StatusCode,
		},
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

	impl FromRef<TestState> for AuthContext {
		fn from_ref(state: &TestState) -> Self {
			state.auth.clone()
		}
	}

	fn module() -> Module<TestState> {
		crate::routes::session_notes::session_notes()
	}

	async fn state() -> TestState {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			pool,
		}
	}

	/// An account for `subject` and a live session on it, carried as `carrier`
	/// carries it: the header a request sends it in.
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

	fn app(state: TestState) -> Router {
		module().into_table_router().with_state(state)
	}

	async fn call(app: &Router, method: Method, path: &str, auth: Option<&(HeaderName, String)>, body: &str) -> (StatusCode, Value) {
		let mut request = Request::builder().method(method).uri(path).header(CONTENT_TYPE, "application/json");
		if let Some((name, value)) = auth {
			request = request.header(name, value);
		}
		let response = app.clone().oneshot(request.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		let json = if bytes.starts_with(b"{") {
			serde_json::from_slice(&bytes).unwrap()
		} else {
			Value::Null
		};
		(status, json)
	}

	const SESSION: &str = "0b5e8a52-5c1c-4d3e-9d37-6f2f3a1f7a10";

	fn answers(difficulty: &str) -> Value {
		json!({ "sessionId": SESSION, "sessionCreatedAt": "2026-12-23T18:40:00.000Z", "createdAt": "t", "atMs": null, "answers": { "difficulty": difficulty } })
	}

	#[tokio::test]
	async fn only_a_paired_phone_reads_or_writes_a_note() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let app = app(state);
		let routes: Vec<(Method, String)> = module()
			.descriptors()
			.map(|route| {
				(
					Method::from_bytes(route.method.as_bytes()).unwrap(),
					route.path.replace(":kind", "answers").replace(":key", SESSION),
				)
			})
			.collect();
		assert_eq!(routes.len(), 2, "no route deletes: {routes:?}");
		let body = answers("right").to_string();
		for (method, path) in routes {
			assert_eq!(call(&app, method.clone(), &path, None, &body).await.0, StatusCode::UNAUTHORIZED, "{method} {path}");
			assert_eq!(call(&app, method.clone(), &path, Some(&browser), &body).await.0, StatusCode::FORBIDDEN, "{method} {path}");
			assert_eq!(call(&app, method.clone(), &path, Some(&phone), &body).await.0, StatusCode::OK, "{method} {path}");
		}
	}

	/// The phone's whole round: a note added, sent again, changed, and read
	/// back from where the last read ended.
	#[tokio::test]
	async fn a_paired_phone_keeps_its_notes_and_reads_what_changed_since() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		let path = String::from("/session-notes/answers/") + SESSION;
		let list = "/session-notes/answers";
		assert_eq!(
			call(&app, Method::GET, list, Some(&phone), "").await,
			(StatusCode::OK, json!({ "entries": [], "next": 0, "more": false }))
		);

		let (status, added) = call(&app, Method::PUT, &path, Some(&phone), &answers("right").to_string()).await;
		assert_eq!((status, &added["change"], &added["entry"]["revision"]), (StatusCode::OK, &json!("added"), &json!(1)));
		assert_eq!((&added["entry"]["key"], &added["entry"]["body"]), (&json!(SESSION), &answers("right")));
		assert!(added["entry"]["writtenAt"].is_string());
		assert_eq!(call(&app, Method::PUT, &path, Some(&phone), &answers("right").to_string()).await.1["change"], "unchanged");

		let read = call(&app, Method::GET, list, Some(&phone), "").await.1;
		assert_eq!(read["entries"], json!([added["entry"]]));
		let since = String::from(list) + "?after=" + &read["next"].to_string();
		assert_eq!(
			call(&app, Method::GET, &since, Some(&phone), "").await.1,
			json!({ "entries": [], "next": read["next"], "more": false })
		);

		let changed = call(&app, Method::PUT, &path, Some(&phone), &answers("hard").to_string()).await.1;
		assert_eq!((&changed["change"], &changed["entry"]["revision"]), (&json!("replaced"), &json!(2)));
		assert_eq!(
			call(&app, Method::GET, &since, Some(&phone), "").await.1["entries"],
			json!([changed["entry"]]),
			"a changed note comes again after the cursor"
		);

		assert_eq!(
			call(&app, Method::GET, list, Some(&other), "").await.1["entries"],
			json!([]),
			"another account reads none of it"
		);
		assert_eq!(call(&app, Method::GET, "/session-notes/reasons", Some(&phone), "").await.0, StatusCode::NOT_FOUND);
		assert_eq!(
			call(&app, Method::GET, "/session-notes/answers?after=soon", Some(&phone), "").await.0,
			StatusCode::BAD_REQUEST
		);
	}

	#[tokio::test]
	async fn a_refused_note_names_its_fields_and_a_full_one_is_a_conflict() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let named = |answer: (StatusCode, Value)| {
			assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.1);
			let mut fields: Vec<String> = answer.1["error"]["details"].as_object().unwrap().keys().cloned().collect();
			fields.sort();
			fields
		};
		assert_eq!(named(call(&app, Method::PUT, "/session-notes/reasons/x", Some(&phone), "[]").await), ["body", "kind"]);
		assert_eq!(
			named(call(&app, Method::PUT, "/session-notes/stop/x", Some(&phone), &answers("right").to_string()).await),
			["key"]
		);

		sqlx::query("INSERT INTO session_note (subject_id, kind, note_key, revision, body, sha256, written_at) VALUES (?1, 'answers', ?2, ?3, '{}', 'h', 'then')")
			.bind(A)
			.bind(SESSION)
			.bind(session_note_repo::MAX_REVISIONS)
			.execute(&pool)
			.await
			.unwrap();
		let path = String::from("/session-notes/answers/") + SESSION;
		assert_eq!(call(&app, Method::PUT, &path, Some(&phone), &answers("right").to_string()).await.0, StatusCode::CONFLICT);
		let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session_note").fetch_one(&pool).await.unwrap();
		assert_eq!(rows, 1, "nothing refused was written");
	}
}
