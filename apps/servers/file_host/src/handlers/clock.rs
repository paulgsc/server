//! Handlers for `routes::clock`: Clock's records (paulgsc/some-ui#3705,
//! CLK2), kept by `clock_repo`.
//!
//! **What it holds of the person:** what the owner told Clock and the plans
//! it made, the notes in the owner's own words, when the owner plans to
//! wake, and which apps the owner had open, and for how long. None of it
//! reaches a log line: each handler records only `otel.kind`
//! (docs/identity.md invariant 42).

use crate::subject::Paired;
use crate::FileHostError;
use axum::{
	body::Bytes,
	extract::{Path, Query, State},
	Json,
};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqlitePool;
use tracing::instrument;

/// `PUT /clock/records/:id`
#[derive(Debug, Serialize)]
pub(crate) struct Written {
	/// The record as home holds it, the one the phone sent: the phone counts it as
	/// home's once this is what it sent.
	pub record: Value,
	/// `added` or `unchanged` (`clock_repo::Change`).
	pub change: &'static str,
}

/// `GET /clock/records`
#[derive(Debug, Serialize)]
pub(crate) struct Read {
	/// In day, `recordedAt` and id order, each as stored.
	pub records: Vec<Value>,
}

/// `?from=&until=`, each a Clock day; read here so a missing or unreadable
/// one is a `422` naming it, as every other refusal of the range is.
#[derive(Debug, Deserialize)]
pub(crate) struct Range {
	from: Option<String>,
	until: Option<String>,
}

fn refusal(err: clock_repo::ClockError) -> FileHostError {
	match err {
		clock_repo::ClockError::Invalid(problems) => FileHostError::unprocessable_entity(problems),
		clock_repo::ClockError::Rewritten => FileHostError::Conflict(clock_repo::REWRITTEN),
		clock_repo::ClockError::Stored(err) => FileHostError::OperationError(err.to_string()),
		clock_repo::ClockError::Storage(err) => FileHostError::Sqlite(err),
	}
}

/// `PUT /clock/records/:id`, the request body being the record itself:
/// `{ id, kind, day, recordedAt, body }`.
///
/// Kept in `clock_record` once; the same record again changes nothing.
///
/// # Errors
/// 401 without a session, 403 for a browser's (a paired phone's only) or
/// from an untrusted origin, 422 naming each refused field, 409 for a different record under a held id, and 500 for a
/// storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "clock_record_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_record(paired: Paired, State(db): State<SqlitePool>, Path(id): Path<String>, body: Bytes) -> Result<Json<Written>, FileHostError> {
	// Checked before the write lock is taken, which then covers only the
	// read that decides and the write.
	let record = clock_repo::parse(&id, &body).map_err(|problems| refusal(clock_repo::ClockError::Invalid(problems)))?;
	let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let (change, record) = clock_repo::put_record(&mut tx, paired.subject.as_str(), record, &now).await.map_err(refusal)?;
	tx.commit().await?;
	let record = serde_json::from_str(record.canonical())?;
	Ok(Json(Written { record, change: change.as_str() }))
}

/// A day of the range, or why not.
fn day(text: Option<&str>, field: &'static str) -> Result<i64, (&'static str, &'static str)> {
	match text.map(str::parse::<i64>) {
		Some(Ok(day)) => Ok(day),
		Some(Err(_)) | None => Err((field, "must be a Clock day: a whole number")),
	}
}

/// `GET /clock/records?from=&until=`: the subject's records about the days
/// `from` to `until` (exclusive), at most `clock_repo::MAX_RANGE_DAYS`.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 422 naming a refused bound, and 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "clock_records_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_records(paired: Paired, State(db): State<SqlitePool>, Query(range): Query<Range>) -> Result<Json<Read>, FileHostError> {
	let bounds = (day(range.from.as_deref(), "from"), day(range.until.as_deref(), "until"));
	let (from, until) = match bounds {
		(Ok(from), Ok(until)) => (from, until),
		(from, until) => return Err(FileHostError::unprocessable_entity([from.err(), until.err()].into_iter().flatten())),
	};
	let mut conn = db.acquire().await?;
	let records = clock_repo::records(&mut conn, paired.subject.as_str(), from, until).await.map_err(refusal)?;
	Ok(Json(Read { records }))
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
		http::{header::AUTHORIZATION, header::CONTENT_TYPE, header::COOKIE, Method, Request, StatusCode},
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

	async fn call(state: &TestState, method: Method, path: &str, auth: Option<&str>, body: Option<String>) -> (StatusCode, Value) {
		let app: Router = crate::routes::clock::clock().into_table_router().with_state(state.clone());
		let mut request = Request::builder().method(method).uri(path).header(CONTENT_TYPE, "application/json");
		if let Some(auth) = auth {
			request = request.header(AUTHORIZATION, auth);
		}
		let request = request.body(body.map_or_else(Body::empty, Body::from)).unwrap();
		let response = app.oneshot(request).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		let value = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };
		(status, value)
	}

	/// The phone's canonical JSON: keys sorted, no space.
	fn skip(id: &str, day: i64, why: &str) -> Value {
		json!({ "id": id, "kind": "skip", "day": day, "recordedAt": "2026-12-07T09:00:00.000Z", "body": { "hour": 1140, "practice": "topik", "why": why } })
	}

	fn put_path(id: &str) -> String {
		String::from("/clock/records/") + id
	}

	/// A record PUT once is `added`, again `unchanged`, each answer the record
	/// canonically as sent; a different one under the id is `409`, one the phone
	/// would refuse `422`; a range reads them back as stored.
	#[tokio::test]
	async fn a_record_is_kept_once_echoed_as_sent_and_read_back_by_day() {
		let state = state().await;
		let phone = session(&state, A).await;
		let sent = skip("s1", 3, "Too tired");
		let text = sent.to_string();
		for change in ["added", "unchanged"] {
			let (status, answer) = call(&state, Method::PUT, &put_path("s1"), Some(&phone), Some(text.clone())).await;
			assert_eq!(status, StatusCode::OK, "{answer}");
			assert_eq!(answer, json!({ "record": sent, "change": change }));
			assert_eq!(answer["record"].to_string(), text, "canonically the same text");
		}
		let (status, _) = call(&state, Method::PUT, &put_path("s1"), Some(&phone), Some(skip("s1", 3, "Another").to_string())).await;
		assert_eq!(status, StatusCode::CONFLICT);
		let (status, answer) = call(&state, Method::PUT, &put_path("s2"), Some(&phone), Some(skip("s1", 3, "w").to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "the id is the path's: {answer}");
		let mut nap = skip("s3", 3, "w");
		nap["kind"] = json!("nap");
		assert_eq!(
			call(&state, Method::PUT, &put_path("s3"), Some(&phone), Some(nap.to_string())).await.0,
			StatusCode::UNPROCESSABLE_ENTITY
		);
		let mut big = skip("s4", 3, "w");
		big["body"]["why"] = json!("w".repeat(clock_repo::BODY_CEILING));
		assert_eq!(
			call(&state, Method::PUT, &put_path("s4"), Some(&phone), Some(big.to_string())).await.0,
			StatusCode::UNPROCESSABLE_ENTITY,
			"over the ceiling"
		);
		// The phone sends `JSON.stringify` order; home keeps one spelling, and
		// the same record in another order is the same record.
		let reordered = r#"{"recordedAt":"2026-12-07T09:00:00.000Z","day":3,"body":{"why":"Too tired","hour":1140,"practice":"topik"},"kind":"skip","id":"s1"}"#;
		let (status, answer) = call(&state, Method::PUT, &put_path("s1"), Some(&phone), Some(reordered.to_owned())).await;
		assert_eq!((status, &answer["change"]), (StatusCode::OK, &json!("unchanged")));
		// An id the path carries encoded is the record's own.
		let spaced = skip("a b", 4, "w");
		assert_eq!(
			call(&state, Method::PUT, "/clock/records/a%20b", Some(&phone), Some(spaced.to_string())).await.0,
			StatusCode::OK
		);

		// A tune (CLK11): kept like any record; one that moves nothing is a
		// `422` naming `to`.
		let tune = json!({ "id": "t1", "kind": "tune", "day": 9, "recordedAt": "2026-12-07T09:00:00.000Z", "body": { "bias": 15, "decision": "accepted", "from": 450, "param": "sleep.workdayMinutes", "policy": 3, "predictor": "sleep", "to": 465, "weeks": 3 } });
		let (status, answer) = call(&state, Method::PUT, &put_path("t1"), Some(&phone), Some(tune.to_string())).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "record": tune, "change": "added" })));
		let mut still = tune.clone();
		still["id"] = json!("t2");
		still["body"]["to"] = json!(450);
		let (status, answer) = call(&state, Method::PUT, &put_path("t2"), Some(&phone), Some(still.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(answer.to_string().contains("\"body.to\""), "the refusal names to: {answer}");

		// A mode (paulgsc/some-ui#3845): kept like any record; one that
		// ends before it starts is a `422`.
		let mode = json!({ "id": "m1", "kind": "mode", "day": 9, "recordedAt": "2026-12-07T09:00:00.000Z", "body": { "from": 13_020, "path": "home/studying/topik", "recordedAt": 13_020, "seq": 0, "via": "dial" } });
		let (status, answer) = call(&state, Method::PUT, &put_path("m1"), Some(&phone), Some(mode.to_string())).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "record": mode, "change": "added" })));
		let mut backwards = mode.clone();
		backwards["id"] = json!("m2");
		backwards["body"]["until"] = json!(13_000);
		let (status, _) = call(&state, Method::PUT, &put_path("m2"), Some(&phone), Some(backwards.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

		// A step of a routine run (paulgsc/some-ui#3845): kept like any
		// record; a mark other than done or skipped is a `422`.
		let step = json!({ "id": "r1", "kind": "step", "day": 9, "recordedAt": "2026-12-07T09:00:00.000Z", "body": { "mark": "skipped", "path": "home/sleep/prepare/bathe", "recordedAt": 14_280, "routine": 14_280, "seq": 1, "why": "tired" } });
		let (status, answer) = call(&state, Method::PUT, &put_path("r1"), Some(&phone), Some(step.to_string())).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "record": step, "change": "added" })));
		let mut unmarked = step.clone();
		unmarked["id"] = json!("r2");
		unmarked["body"]["mark"] = json!("half");
		let (status, _) = call(&state, Method::PUT, &put_path("r2"), Some(&phone), Some(unmarked.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

		// The owner's answer to a change Clock proposed (paulgsc/some-ui#3845):
		// kept like any record; an `of` home does not know is a `422`.
		let decided = json!({ "id": "a1", "kind": "answer", "day": 9, "recordedAt": "2026-12-07T09:00:00.000Z", "body": { "decision": "declined", "missed": 4, "of": "remind", "ofRuns": 6, "path": "home/sleep/prepare/teeth", "policy": 3, "recordedAt": 14_280, "seq": 2 } });
		let (status, answer) = call(&state, Method::PUT, &put_path("a1"), Some(&phone), Some(decided.to_string())).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "record": decided, "change": "added" })));
		let mut unknown = decided.clone();
		unknown["id"] = json!("a2");
		unknown["body"]["of"] = json!("anchor");
		let (status, _) = call(&state, Method::PUT, &put_path("a2"), Some(&phone), Some(unknown.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

		let (status, answer) = call(&state, Method::GET, "/clock/records?from=3&until=5", Some(&phone), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(answer, json!({ "records": [sent, spaced] }));
		let (status, answer) = call(&state, Method::GET, "/clock/records?from=4&until=4", Some(&phone), None).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
		let (status, answer) = call(&state, Method::GET, "/clock/records?from=x", Some(&phone), None).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		let named = answer.to_string();
		assert!(named.contains("from") && named.contains("until"), "both bounds are named: {answer}");
		assert_eq!(
			call(&state, Method::GET, "/clock/records?from=0&until=63", Some(&phone), None).await.0,
			StatusCode::UNPROCESSABLE_ENTITY
		);
	}

	/// The next alarm a phone's clock will ring (paulgsc/some-ui#3703): kept
	/// like any record, again `unchanged`, read back on the day it was read;
	/// with no `next`, or turned `off`, it is kept; `next: null`, `off: false`
	/// and one before the reading are a `422`, the last two naming their
	/// field.
	#[tokio::test]
	async fn an_alarm_is_kept_with_or_without_next_and_read_back_by_day() {
		let state = state().await;
		let phone = session(&state, A).await;
		let alarm = json!({ "id": "k1", "kind": "alarm", "day": 1078, "recordedAt": "2026-12-14T03:10:00.000Z", "body": { "next": 1_552_680, "phone": "5f0c9a2e", "recordedAt": 1_552_510, "seq": 3 } });
		for change in ["added", "unchanged"] {
			let (status, answer) = call(&state, Method::PUT, &put_path("k1"), Some(&phone), Some(alarm.to_string())).await;
			assert_eq!((status, answer), (StatusCode::OK, json!({ "record": alarm, "change": change })));
		}
		let off = json!({ "id": "k2", "kind": "alarm", "day": 1078, "recordedAt": "2026-12-14T06:20:00.000Z", "body": { "off": true, "phone": "5f0c9a2e", "recordedAt": 1_552_700, "seq": 4 } });
		let (status, answer) = call(&state, Method::PUT, &put_path("k2"), Some(&phone), Some(off.to_string())).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "record": off, "change": "added" })));
		let unset =
			json!({ "id": "k6", "kind": "alarm", "day": 1078, "recordedAt": "2026-12-14T06:30:00.000Z", "body": { "phone": "5f0c9a2e", "recordedAt": 1_552_710, "seq": 5 } });
		let (status, answer) = call(&state, Method::PUT, &put_path("k6"), Some(&phone), Some(unset.to_string())).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "record": unset, "change": "added" })));
		let mut null = off.clone();
		null["id"] = json!("k3");
		null["body"].as_object_mut().unwrap().remove("off");
		null["body"]["next"] = Value::Null;
		let (status, answer) = call(&state, Method::PUT, &put_path("k3"), Some(&phone), Some(null.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "no alarm is no next, never null");
		assert!(!answer.to_string().contains("body.next"), "a null next is a body the phone would refuse: {answer}");
		let mut not_off = off.clone();
		not_off["id"] = json!("k4");
		not_off["body"]["off"] = json!(false);
		let (status, answer) = call(&state, Method::PUT, &put_path("k4"), Some(&phone), Some(not_off.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(answer.to_string().contains("\"body.off\""), "the refusal names off: {answer}");
		let mut past = alarm.clone();
		past["id"] = json!("k5");
		past["body"]["next"] = json!(1_552_509);
		let (status, answer) = call(&state, Method::PUT, &put_path("k5"), Some(&phone), Some(past.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(answer.to_string().contains("\"body.next\""), "the refusal names next: {answer}");
		let (status, answer) = call(&state, Method::GET, "/clock/records?from=1078&until=1079", Some(&phone), None).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "records": [alarm, off, unset] })));
	}

	/// A stretch of phone use by app (paulgsc/some-ui#3703): kept like any
	/// record, again `unchanged`, read back by its day; apps that do not fit
	/// the stretch are a `422` naming `apps`, and a field the phone does not
	/// send is a `422`.
	#[tokio::test]
	async fn a_usage_stretch_is_kept_once_and_read_back_by_day() {
		let state = state().await;
		let phone = session(&state, A).await;
		let used = json!({ "id": "u1", "kind": "usage", "day": 1078, "recordedAt": "2026-12-14T06:20:00.000Z", "body": { "apps": [["YouTube", 32], ["X", 8]], "from": 1_552_620, "phone": "5f0c9a2e", "recordedAt": 1_552_700, "seq": 7, "until": 1_552_665 } });
		for change in ["added", "unchanged"] {
			let (status, answer) = call(&state, Method::PUT, &put_path("u1"), Some(&phone), Some(used.to_string())).await;
			assert_eq!((status, answer), (StatusCode::OK, json!({ "record": used, "change": change })));
		}
		let mut over = used.clone();
		over["id"] = json!("u2");
		over["body"]["apps"] = json!([["YouTube", 40], ["X", 6]]);
		let (status, answer) = call(&state, Method::PUT, &put_path("u2"), Some(&phone), Some(over.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(answer.to_string().contains("\"body.apps\""), "the refusal names apps: {answer}");
		let mut packaged = used.clone();
		packaged["id"] = json!("u3");
		packaged["body"]["package"] = json!("com.google.android.youtube");
		let (status, _) = call(&state, Method::PUT, &put_path("u3"), Some(&phone), Some(packaged.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "a usage body holds only its own fields");
		let (status, answer) = call(&state, Method::GET, "/clock/records?from=1078&until=1079", Some(&phone), None).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "records": [used] })));
	}

	/// An offer Clock made (paulgsc/some-ui#3950): kept like any record,
	/// again `unchanged`, read back by its day; a window that ends before it
	/// starts is a `422` naming `until`, and a field the phone does not send
	/// is a `422`.
	#[tokio::test]
	async fn an_offer_is_kept_once_and_read_back_by_day() {
		let state = state().await;
		let phone = session(&state, A).await;
		let offer = json!({ "id": "0f8e2c1a-5b7d-4e3f-9a60-2d1c4b8e7f90", "kind": "offer", "day": 1078, "recordedAt": "2026-12-14T19:02:00.000Z", "body": { "because": "planned-hour", "from": "2026-12-14T19:00:00.000Z", "practice": "topik", "until": "2026-12-14T20:00:00.000Z" } });
		let path = put_path("0f8e2c1a-5b7d-4e3f-9a60-2d1c4b8e7f90");
		for change in ["added", "unchanged"] {
			let (status, answer) = call(&state, Method::PUT, &path, Some(&phone), Some(offer.to_string())).await;
			assert_eq!((status, answer), (StatusCode::OK, json!({ "record": offer, "change": change })));
		}
		let mut backwards = offer.clone();
		backwards["id"] = json!("o2");
		backwards["body"]["until"] = json!("2026-12-14T18:00:00.000Z");
		let (status, answer) = call(&state, Method::PUT, &put_path("o2"), Some(&phone), Some(backwards.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(answer.to_string().contains("\"body.until\""), "the refusal names until: {answer}");
		let mut worded = offer.clone();
		worded["id"] = json!("o3");
		worded["body"]["note"] = json!("you have a free hour");
		let (status, _) = call(&state, Method::PUT, &put_path("o3"), Some(&phone), Some(worded.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "an offer's body holds only its own fields");
		let (status, answer) = call(&state, Method::GET, "/clock/records?from=1078&until=1079", Some(&phone), None).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "records": [offer] })));
	}

	/// A version of the owner's tree of modes (paulgsc/some-ui#3965): kept
	/// like any record, again `unchanged`, read back by its day; two places of
	/// one id are a `422` naming `places`.
	#[tokio::test]
	async fn a_tree_of_modes_is_kept_once_and_read_back_by_day() {
		let state = state().await;
		let phone = session(&state, A).await;
		let tree = json!({ "id": "t1", "kind": "modes", "day": 1078, "recordedAt": "2026-12-14T19:02:00.000Z", "body": { "v": 1, "places": [{ "id": "car", "name": "Car", "glyph": "car", "hue": "red", "kind": "drive" }], "was": {} } });
		for change in ["added", "unchanged"] {
			let (status, answer) = call(&state, Method::PUT, &put_path("t1"), Some(&phone), Some(tree.to_string())).await;
			assert_eq!((status, answer), (StatusCode::OK, json!({ "record": tree, "change": change })));
		}
		let mut twice = tree.clone();
		twice["id"] = json!("t2");
		twice["body"]["places"] = json!([tree["body"]["places"][0], tree["body"]["places"][0]]);
		let (status, answer) = call(&state, Method::PUT, &put_path("t2"), Some(&phone), Some(twice.to_string())).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(answer.to_string().contains("\"body.places\""), "the refusal names places: {answer}");
		let (status, answer) = call(&state, Method::GET, "/clock/records?from=1078&until=1079", Some(&phone), None).await;
		assert_eq!((status, answer), (StatusCode::OK, json!({ "records": [tree] })));
	}

	/// No session is `401`, a browser's `403` (Clock is the APK's); each
	/// subject writes and reads only its own, the same id included.
	#[tokio::test]
	async fn each_subject_reads_and_writes_only_its_own() {
		let state = state().await;
		let (a, b) = (session(&state, A).await, session(&state, B).await);
		let cookie = SessionToken::mint();
		let now = now();
		assert!(state.auth.repository().create_session(&cookie.hash(Carrier::Cookie), A, now + 3_600, now).await.unwrap());
		let browser = cookie.set_cookie(3_600).to_str().unwrap().split(';').next().unwrap().to_owned();
		let app: Router = crate::routes::clock::clock().into_table_router().with_state(state.clone());
		let request = Request::builder()
			.uri("/clock/records?from=0&until=1")
			.header(COOKIE, browser.clone())
			.body(Body::empty())
			.unwrap();
		assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN, "a paired phone's only");
		let request = Request::builder()
			.method(Method::PUT)
			.uri(put_path("s1"))
			.header(COOKIE, browser)
			.header(CONTENT_TYPE, "application/json")
			.body(Body::from(skip("s1", 0, "w").to_string()))
			.unwrap();
		assert_eq!(app.oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN, "nor writes from a browser");
		assert_eq!(
			call(&state, Method::PUT, &put_path("s1"), None, Some(skip("s1", 0, "w").to_string())).await.0,
			StatusCode::UNAUTHORIZED
		);
		assert_eq!(call(&state, Method::GET, "/clock/records?from=0&until=1", None, None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(
			call(&state, Method::PUT, &put_path("s1"), Some(&a), Some(skip("s1", 0, "A's").to_string())).await.0,
			StatusCode::OK
		);
		assert_eq!(
			call(&state, Method::PUT, &put_path("s1"), Some(&b), Some(skip("s1", 0, "B's").to_string())).await.0,
			StatusCode::OK
		);
		let (_, answer) = call(&state, Method::GET, "/clock/records?from=0&until=1", Some(&b), None).await;
		assert_eq!(answer, json!({ "records": [skip("s1", 0, "B's")] }));
	}
}
