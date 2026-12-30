//! What the owner's desk reads and adds (paulgsc/some-ui#4659, #4660): each
//! week as the desk may see it, and each stretch of work it measured.
//!
//! Every handler takes a [`Desk`], so nothing else's session opens these and
//! the desk's opens nothing else (docs/identity.md, "Pairing the desk"). What
//! may leave home of a week is `rust_round_repo::desk::view`'s list.

use crate::handlers::rust_rounds::{current_week, current_weeks, mailbox_failure, now, tagged, unreadable};
use crate::subject::Desk;
use crate::FileHostError;
use axum::{
	body::Bytes,
	extract::{Path, State},
	http::{HeaderMap, StatusCode},
	response::{IntoResponse, Response},
	Json,
};
use rust_round_repo::desk::{self, DeskWeek, Stretch, StretchError, STRETCH_FULL, STRETCH_REWRITTEN};
use rust_round_repo::Change;
use serde::Serialize;
use sqlx::SqlitePool;
use tracing::instrument;

/// `GET /rust-desk/weeks`.
#[derive(Debug, Serialize)]
pub(crate) struct DeskWeeks {
	/// The weeks home holds, newest first, by id.
	pub weeks: Vec<String>,
}

/// `POST /rust-desk/stretches`.
#[derive(Debug, Serialize)]
pub(crate) struct StretchWritten {
	/// `added` or `unchanged`.
	pub change: &'static str,
	pub stretch: Stretch,
}

/// `held` as the desk may read it, one that doesn't read logged by its id
/// alone: what is wrong with it could quote what the routine wrote.
fn desk_view(held: &mailbox_repo::HeldWeek) -> Result<Option<DeskWeek>, FileHostError> {
	let Ok(week) = desk::view(&held.body) else {
		tracing::error!(week = %held.id, "a held week does not read as the desk's");
		return Err(unreadable());
	};
	Ok(week)
}

/// `GET /rust-desk/weeks`: which weeks the desk can read.
///
/// # Errors
/// 401 without the desk's session, 403 from a browser page, 500 for a
/// storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_desk_weeks", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn list_weeks(desk: Desk, State(db): State<SqlitePool>) -> Result<Json<DeskWeeks>, FileHostError> {
	let mut conn = db.acquire().await?;
	let held = mailbox_repo::rust_weeks(&mut conn, desk.subject()).await.map_err(mailbox_failure)?;
	let weeks = current_weeks(held)
		.into_iter()
		.filter(|(held, _)| matches!(desk_view(held), Ok(Some(_))))
		.map(|(held, _)| held.id)
		.collect();
	Ok(Json(DeskWeeks { weeks }))
}

/// `GET /rust-desk/weeks/:id`: the week as the desk may read it, with an
/// `ETag`; `If-None-Match` answers `304`.
///
/// # Errors
/// 401 without the desk's session, 403 from a browser page, 404 for a week
/// the subject does not hold or one with no exercises, 500 for a storage
/// failure or a held week that does not read.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_desk_week", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_week(desk: Desk, State(db): State<SqlitePool>, headers: HeaderMap, Path(id): Path<String>) -> Result<Response, FileHostError> {
	let mut conn = db.acquire().await?;
	let (held, _) = current_week(&mut conn, desk.subject(), &id)
		.await
		.map_err(mailbox_failure)?
		.ok_or(FileHostError::NotFound)?;
	let week = desk_view(&held)?.ok_or(FileHostError::NotFound)?;
	// Disallowed for tracing; this is the response body itself, hashed for
	// its tag.
	#[allow(clippy::disallowed_methods)]
	let body = serde_json::to_vec(&week)?;
	tagged(&headers, body)
}

/// `POST /rust-desk/stretches`, the body being one stretch of work:
/// `{ id, week, ticket, exercise, at, seconds, runs, done }`.
///
/// # Errors
/// 401 without the desk's session, 403 from a browser page, 404 for a week
/// the subject does not hold, 422 naming each
/// refused field, 409 for another stretch under its id or a full week, 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_desk_stretch", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn post_stretch(desk: Desk, State(db): State<SqlitePool>, body: Bytes) -> Result<Response, FileHostError> {
	let now = now();
	let new = desk::read(&body, &now).map_err(FileHostError::unprocessable_entity)?;
	let mut conn = db.acquire().await?;
	if current_week(&mut conn, desk.subject(), &new.week).await.map_err(mailbox_failure)?.is_none() {
		return Err(FileHostError::NotFound);
	}
	drop(conn);
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let (change, stretch) = match desk::keep(&mut tx, desk.subject(), &new, &now).await {
		Ok(kept) => kept,
		Err(StretchError::Rewritten) => return Err(FileHostError::Conflict(STRETCH_REWRITTEN)),
		Err(StretchError::Full) => return Err(FileHostError::Conflict(STRETCH_FULL)),
		Err(StretchError::Storage(err)) => return Err(FileHostError::Sqlite(err)),
	};
	tx.commit().await?;
	let (status, change) = match change {
		Change::Added => (StatusCode::CREATED, "added"),
		Change::Unchanged => (StatusCode::OK, "unchanged"),
	};
	Ok((status, Json(StretchWritten { change, stretch })).into_response())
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
		http::{
			header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, ORIGIN},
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
	const WEEK: &str = "/rust-desk/weeks/2026-w47";
	type Auth = (HeaderName, String);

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

	impl FromRef<TestState> for crate::mailbox::Outbox {
		fn from_ref(_: &TestState) -> Self {
			Self::default()
		}
	}

	async fn state() -> (TestState, Router) {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		let state = TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			pool,
		};
		let app = crate::routes::auth::auth::<TestState>()
			.into_table_router()
			.merge(crate::routes::rust_rounds::rust_rounds().into_table_router())
			.merge(crate::routes::rust_desk::rust_desk().into_table_router())
			.with_state(state.clone());
		(state, app)
	}

	async fn session(state: &TestState, subject: &str, carrier: Carrier) -> Auth {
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

	async fn call(app: &Router, method: Method, path: &str, headers: &[&Auth], body: &Value) -> (StatusCode, Value) {
		let mut request = Request::builder().method(method).uri(path).header(CONTENT_TYPE, "application/json");
		for (name, value) in headers {
			request = request.header(name, value);
		}
		let body = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
		let response = app.clone().oneshot(request.body(Body::from(body)).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		let body = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };
		(status, body)
	}

	/// Pairs a desk as the owner does: a browser's code, typed at the desk. It
	/// is worth no phone.
	async fn paired(app: &Router, browser: &Auth) -> Auth {
		let (_, shown) = call(app, Method::POST, "/auth/desk/start", &[browser], &Value::Null).await;
		let code = json!({ "code": shown["code"] });
		assert_eq!(call(app, Method::POST, "/auth/pairing/finish", &[], &code).await.0, StatusCode::UNPROCESSABLE_ENTITY);
		let (status, desk) = call(app, Method::POST, "/auth/desk/finish", &[], &code).await;
		assert_eq!(status, StatusCode::OK, "{desk}");
		assert_eq!(
			call(app, Method::POST, "/auth/desk/finish", &[], &code).await.0,
			StatusCode::UNPROCESSABLE_ENTITY,
			"a code pairs once"
		);
		(AUTHORIZATION, String::from("Desk ") + desk["token"].as_str().unwrap())
	}

	async fn hold_week(state: &TestState, subject: &str) {
		let body = include_bytes!("../../../../../crates/db/rust_round/testdata/rust-week-2026-w47.json");
		let item = mailbox_repo::ItemIn {
			folder: "brief",
			name: &rust_round_repo::week::mailbox_name("2026-w47"),
			seq: 1,
			sha256: &rust_round_repo::content_hash(body),
			body,
		};
		mailbox_repo::keep_item(&mut state.pool.acquire().await.unwrap(), subject, item, "2026-11-16T08:00:00.000Z")
			.await
			.unwrap();
	}

	fn stretch() -> Value {
		json!({
			"id": "11111111-1111-4111-8111-111111111111", "week": "2026-w47", "ticket": "TB-101", "exercise": 1,
			"at": "2026-11-17T10:00:00Z", "seconds": 900, "runs": 4, "done": true,
		})
	}

	/// The whole of what the desk may do: list its owner's weeks, read one
	/// with no ticket's answer in it, and add a stretch the phone then reads.
	#[tokio::test]
	async fn a_paired_desk_reads_the_week_and_adds_its_work() {
		let (state, app) = state().await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let theirs = session(&state, B, Carrier::Cookie).await;
		hold_week(&state, A).await;
		let desk = paired(&app, &browser).await;
		let their_desk = paired(&app, &theirs).await;

		assert_eq!(
			call(&app, Method::GET, "/rust-desk/weeks", &[&desk], &Value::Null).await,
			(StatusCode::OK, json!({ "weeks": ["2026-w47"] }))
		);
		let (status, week) = call(&app, Method::GET, WEEK, &[&desk], &Value::Null).await;
		assert_eq!((status, &week["schema"]), (StatusCode::OK, &json!("some-ui.rust-desk-week/1")));
		assert_eq!(
			call(&app, Method::GET, WEEK, &[&their_desk], &Value::Null).await.0,
			StatusCode::NOT_FOUND,
			"another subject's week"
		);

		let (status, kept) = call(&app, Method::POST, "/rust-desk/stretches", &[&desk], &stretch()).await;
		assert_eq!((status, &kept["change"]), (StatusCode::CREATED, &json!("added")));
		assert_eq!(call(&app, Method::POST, "/rust-desk/stretches", &[&desk], &stretch()).await.0, StatusCode::OK);
		let mut other = stretch();
		other["runs"] = json!(5);
		assert_eq!(call(&app, Method::POST, "/rust-desk/stretches", &[&desk], &other).await.0, StatusCode::CONFLICT);
		other["week"] = json!("2026-w46");
		assert_eq!(
			call(&app, Method::POST, "/rust-desk/stretches", &[&desk], &other).await.0,
			StatusCode::NOT_FOUND,
			"a week home doesn't hold"
		);
		let (_, spans) = call(&app, Method::GET, "/rust-work-spans?week=2026-w47", &[&phone], &Value::Null).await;
		assert_eq!((&spans["spans"], &spans["desk"]), (&json!([]), &json!([kept["stretch"]])));
	}

	/// The desk's token opens nothing else, however it is sent; no other
	/// session opens the desk's routes; and a page is refused both.
	#[tokio::test]
	async fn the_desks_session_and_every_other_are_apart() {
		let (state, app) = state().await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let phone = session(&state, A, Carrier::Bearer).await;
		hold_week(&state, A).await;
		let desk = paired(&app, &browser).await;
		let token = desk.1.strip_prefix("Desk ").unwrap();
		let as_phone = (AUTHORIZATION, String::from("Bearer ") + token);
		let as_browser = (COOKIE, String::from("__Host-session=") + token);

		for (method, path) in [
			(Method::GET, "/rust-weeks"),
			(Method::GET, "/rust-weeks/2026-w47"),
			(Method::GET, "/rust-work-spans?week=2026-w47"),
			(Method::GET, "/auth/session"),
			(Method::GET, "/auth/phones"),
			(Method::GET, "/auth/desk"),
			(Method::DELETE, "/auth/desk"),
			(Method::POST, "/auth/pairing/start"),
			(Method::POST, "/auth/desk/start"),
			(Method::POST, "/auth/sign-out-everywhere"),
			(Method::DELETE, "/auth/account"),
		] {
			for carried in [&desk, &as_phone, &as_browser] {
				let (status, body) = call(&app, method.clone(), path, &[carried], &Value::Null).await;
				assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}: {body}");
			}
		}
		for other in [&browser, &phone, &as_phone, &as_browser] {
			assert_eq!(call(&app, Method::GET, WEEK, &[other], &Value::Null).await.0, StatusCode::UNAUTHORIZED);
		}
		let page = (ORIGIN, String::from("https://app.test"));
		assert_eq!(call(&app, Method::GET, WEEK, &[&desk, &page], &Value::Null).await.0, StatusCode::FORBIDDEN);
		let (_, shown) = call(&app, Method::POST, "/auth/desk/start", &[&browser], &Value::Null).await;
		let code = json!({ "code": shown["code"] });
		assert_eq!(call(&app, Method::POST, "/auth/desk/finish", &[&page], &code).await.0, StatusCode::FORBIDDEN);
	}

	/// One desk an account, ended by its owner, by a sign-out everywhere, by
	/// pairing another, by its expiry and with the account.
	#[tokio::test]
	async fn every_way_a_desks_session_ends() {
		let (state, app) = state().await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let weeks = "/rust-desk/weeks";
		let reads = |desk: Auth| {
			let app = app.clone();
			async move { call(&app, Method::GET, weeks, &[&desk], &Value::Null).await.0 }
		};
		assert_eq!(call(&app, Method::GET, "/auth/desk", &[&browser], &Value::Null).await.1, json!({ "expiresAt": null }));

		let first = paired(&app, &browser).await;
		let second = paired(&app, &browser).await;
		assert_eq!((reads(first).await, reads(second.clone()).await), (StatusCode::UNAUTHORIZED, StatusCode::OK));

		assert!(call(&app, Method::GET, "/auth/desk", &[&browser], &Value::Null).await.1["expiresAt"].is_i64());
		assert_eq!(call(&app, Method::DELETE, "/auth/desk", &[&phone], &Value::Null).await.0, StatusCode::FORBIDDEN);
		assert_eq!(call(&app, Method::DELETE, "/auth/desk", &[&browser], &Value::Null).await.0, StatusCode::OK);
		assert_eq!(call(&app, Method::DELETE, "/auth/desk", &[&browser], &Value::Null).await.0, StatusCode::NOT_FOUND);
		assert_eq!(reads(second).await, StatusCode::UNAUTHORIZED);

		let third = paired(&app, &browser).await;
		let expires = |at: i64| sqlx::query("UPDATE desk_session SET expires_at = ?1").bind(at).execute(&state.pool);
		expires(now() + 60).await.unwrap();
		assert_eq!(reads(third.clone()).await, StatusCode::OK);
		let slid: i64 = sqlx::query_scalar("SELECT expires_at FROM desk_session").fetch_one(&state.pool).await.unwrap();
		assert!(slid > now() + 86_400, "slid on use");
		expires(now()).await.unwrap();
		assert_eq!(reads(third).await, StatusCode::UNAUTHORIZED, "expired");

		let fourth = paired(&app, &browser).await;
		assert_eq!(call(&app, Method::POST, "/auth/sign-out-everywhere", &[&browser], &Value::Null).await.0, StatusCode::OK);
		assert_eq!(reads(fourth).await, StatusCode::UNAUTHORIZED);

		let browser = session(&state, A, Carrier::Cookie).await;
		let fifth = paired(&app, &browser).await;
		assert_eq!(call(&app, Method::DELETE, "/auth/account", &[&browser], &Value::Null).await.0, StatusCode::OK);
		assert_eq!(reads(fifth).await, StatusCode::UNAUTHORIZED);
	}
}
