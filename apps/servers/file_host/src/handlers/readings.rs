//! Handlers for `routes::readings`. The record's own rules (append-only, a
//! name's shape, how many) are `reading_mark_repo`'s.
//!
//! **What was read reaches no log line:** the spans skip every argument.
//!
//! **The deletion hold.** Each handler takes a [`SubjectId`] first and keeps
//! it until it returns, so a write holds off `DELETE /auth/account`
//! (docs/identity.md, invariant 9).
//!
//! **No other writer.** [`put_mark`] is the only caller of
//! `reading_mark_repo::mark`.

use crate::subject::SubjectId;
use crate::FileHostError;
use axum::{
	extract::{Path, State},
	Json,
};
use chrono::{SecondsFormat, Utc};
use reading_mark_repo::{Kind, MarkError, ReadMark, FULL, NOT_A_NAME};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tracing::instrument;

/// `GET /readings`.
#[derive(Debug, Serialize)]
pub(crate) struct Read {
	/// Those that stand as read, by name.
	pub read: Vec<ReadMark>,
	/// Those whose page the owner says is saved on their computer, by name.
	pub saved: Vec<ReadMark>,
}

/// What `PUT /readings/:name` takes, and answers as it stands: one of
/// `{ "read": bool }` and `{ "saved": bool }`, and nothing beside it.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mark {
	Read(bool),
	Saved(bool),
}

/// `PUT /readings/:name`.
#[derive(Debug, Serialize)]
pub(crate) struct Marked {
	/// `added` or `unchanged`.
	pub change: &'static str,
	/// How it stands now, as it was sent.
	#[serde(flatten)]
	pub mark: Mark,
}

fn refusal(err: MarkError) -> FileHostError {
	match err {
		MarkError::NotAName => FileHostError::unprocessable_entity([("name", NOT_A_NAME)]),
		MarkError::Full => FileHostError::Conflict(FULL),
		MarkError::Storage(err) => FileHostError::Sqlite(err),
	}
}

/// `GET /readings`: which readings the caller has read, and which they saved.
///
/// # Errors
/// 401 without a session, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "readings_read", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_read(subject: SubjectId, State(db): State<SqlitePool>) -> Result<Json<Read>, FileHostError> {
	let mut conn = db.acquire().await?;
	let read = reading_mark_repo::standing(&mut conn, subject.as_str(), Kind::Read).await?;
	let saved = reading_mark_repo::standing(&mut conn, subject.as_str(), Kind::Saved).await?;
	Ok(Json(Read { read, saved }))
}

/// `PUT /readings/:name`: marks one read or saved, or takes that back. `BEGIN IMMEDIATE`, so the
/// read that decides and the write see one snapshot.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 for a name that
/// is none, axum's own 400 or 422 for a body that isn't one [`Mark`], 409 for a
/// mark that isn't an undo once home holds the most marks it may, 500 for a
/// storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "reading_mark", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_mark(subject: SubjectId, State(db): State<SqlitePool>, Path(name): Path<String>, Json(mark): Json<Mark>) -> Result<Json<Marked>, FileHostError> {
	let (kind, stands) = match mark {
		Mark::Read(stands) => (Kind::Read, stands),
		Mark::Saved(stands) => (Kind::Saved, stands),
	};
	let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let change = reading_mark_repo::mark(&mut tx, subject.as_str(), &name, kind, stands, &now).await.map_err(refusal)?;
	tx.commit().await?;
	Ok(Json(Marked { change: change.as_str(), mark }))
}

#[cfg(test)]
pub(crate) mod tests {
	//! Through the real router, with a browser's session, a phone's and a
	//! paired desk's.

	use crate::auth::{
		cookie::{Carrier, SessionToken},
		now, AuthContext,
	};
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
	pub(crate) const A: &str = "subject-a";
	pub(crate) const B: &str = "subject-b";
	const ONE: &str = "/readings/quickfire";
	pub(crate) type Auth = (HeaderName, String);

	#[derive(Clone)]
	pub(crate) struct TestState {
		pub(crate) pool: SqlitePool,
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

	pub(crate) async fn state() -> (TestState, Router) {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		let state = TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			pool,
		};
		let app = crate::routes::auth::auth::<TestState>()
			.into_table_router()
			.merge(crate::routes::readings::readings().into_table_router())
			.with_state(state.clone());
		(state, app)
	}

	pub(crate) async fn session(state: &TestState, subject: &str, carrier: Carrier) -> Auth {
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

	pub(crate) async fn call(app: &Router, method: Method, path: &str, headers: &[(HeaderName, String)], body: &str) -> (StatusCode, Value) {
		let mut request = Request::builder().method(method).uri(path).header(CONTENT_TYPE, "application/json");
		for (name, value) in headers {
			request = request.header(name, value);
		}
		let response = app.clone().oneshot(request.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
		let status = response.status();
		// axum's own refusal of a body is plain text.
		let is_json = response.headers().get(CONTENT_TYPE).is_some_and(|kind| kind == "application/json");
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, if is_json { serde_json::from_slice(&bytes).unwrap() } else { Value::Null })
	}

	async fn names(app: &Router, who: &Auth) -> Vec<String> {
		let (status, answer) = call(app, Method::GET, "/readings", std::slice::from_ref(who), "").await;
		assert_eq!(status, StatusCode::OK, "{answer}");
		answer["read"].as_array().unwrap().iter().map(|mark| mark["name"].as_str().unwrap().to_owned()).collect()
	}

	/// A reading marked read is read on the owner's other devices, and unread
	/// again once they undo it.
	#[tokio::test]
	async fn a_reading_is_marked_read_and_unread_again() {
		let (state, app) = state().await;
		let browser = [session(&state, A, Carrier::Cookie).await];
		let phone = session(&state, A, Carrier::Bearer).await;
		let theirs = session(&state, B, Carrier::Cookie).await;
		assert_eq!(names(&app, &phone).await, [""; 0]);
		for (body, change, read) in [
			(r#"{"read":true}"#, "added", true),
			(r#"{"read":true}"#, "unchanged", true),
			(r#"{"read":false}"#, "added", false),
			(r#"{"read":false}"#, "unchanged", false),
		] {
			assert_eq!(
				call(&app, Method::PUT, ONE, &browser, body).await,
				(StatusCode::OK, json!({ "change": change, "read": read }))
			);
			assert_eq!(names(&app, &phone).await, if read { vec!["quickfire"] } else { vec![] });
			assert_eq!(names(&app, &theirs).await, [""; 0], "B's marks are B's");
		}
	}

	/// A page saved on the owner's computer is told of on its own, and says
	/// nothing of whether it was read.
	#[tokio::test]
	async fn a_page_is_said_to_be_saved_apart_from_read() {
		let (state, app) = state().await;
		let browser = [session(&state, A, Carrier::Cookie).await];
		for (saved, change) in [(true, "added"), (true, "unchanged"), (false, "added")] {
			let body = json!({ "saved": saved });
			let answer = call(&app, Method::PUT, ONE, &browser, &body.to_string()).await;
			assert_eq!(answer, (StatusCode::OK, json!({ "change": change, "saved": saved })));
			let (_, held) = call(&app, Method::GET, "/readings", &browser, "").await;
			assert_eq!(held["read"], json!([]));
			assert_eq!(held["saved"].as_array().unwrap().len(), usize::from(saved), "{held}");
		}
	}

	#[tokio::test]
	async fn only_a_session_of_their_own_reads_or_marks() {
		const READ: &str = r#"{"read":true}"#;
		let (state, app) = state().await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let shown = call(&app, Method::POST, "/auth/desk/start", std::slice::from_ref(&browser), "").await.1;
		let (status, paired) = call(&app, Method::POST, "/auth/desk/finish", &[], &json!({ "code": shown["code"] }).to_string()).await;
		assert_eq!(status, StatusCode::OK, "{paired}");
		let desk = (AUTHORIZATION, String::from("Desk ") + paired["token"].as_str().unwrap());
		for who in [vec![], vec![desk]] {
			assert_eq!(call(&app, Method::GET, "/readings", &who, "").await.0, StatusCode::UNAUTHORIZED);
			assert_eq!(call(&app, Method::PUT, ONE, &who, READ).await.0, StatusCode::UNAUTHORIZED);
		}
		let elsewhere = [
			browser,
			(HeaderName::from_static("origin"), "https://evil.app.test".to_owned()),
			(HeaderName::from_static("sec-fetch-site"), "cross-site".to_owned()),
		];
		assert_eq!(call(&app, Method::PUT, ONE, &elsewhere, READ).await.0, StatusCode::FORBIDDEN);
		let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reading_mark").fetch_one(&state.pool).await.unwrap();
		assert_eq!(held, 0, "nothing refused was written");
	}

	#[tokio::test]
	async fn a_name_that_is_none_and_a_body_of_another_shape_are_refused() {
		let (state, app) = state().await;
		let browser = [session(&state, A, Carrier::Cookie).await];
		let (status, answer) = call(&app, Method::PUT, "/readings/What%20I%20thought", &browser, r#"{"read":true}"#).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
		assert!(answer["error"]["details"]["name"].is_array(), "{answer}");
		assert!(!answer.to_string().contains("thought"), "a refusal never quotes the name");
		for body in [
			r#"{"read":true,"note":"x"}"#,
			r#"{"read":true,"saved":true}"#,
			"{}",
			r#"{"opened":true}"#,
			r#"{"read":"yes"}"#,
		] {
			let (status, _) = call(&app, Method::PUT, ONE, &browser, body).await;
			assert!([StatusCode::BAD_REQUEST, StatusCode::UNPROCESSABLE_ENTITY].contains(&status), "{body}: {status}");
		}
		let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reading_mark").fetch_one(&state.pool).await.unwrap();
		assert_eq!(held, 0, "nothing refused was written");
	}
}
