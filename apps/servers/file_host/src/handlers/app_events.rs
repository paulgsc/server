//! Handlers for `routes::app_events`: the validate-and-answer half. What an
//! event holds, and that the record is append-only, are `app_event_repo`'s.
//!
//! **Refusals.** A write that breaks one of those rules is a `422` naming
//! each field and why, and a different body under a held id is a `409`.
//! Both write nothing, so the phone keeps the event and can say home
//! refused it.
//!
//! **The deletion hold.** Each handler takes a [`SubjectId`] first and keeps
//! it until it returns, so a write holds off `DELETE /auth/account` as every
//! other subject-scoped write does (docs/identity.md, invariant 9).
//!
//! **Nothing an event says reaches a log.** Every handler here is
//! `#[instrument(skip_all)]` and records only `otel.kind` (invariant 6),
//! which `nothing_an_event_says_reaches_a_log_line` checks.
//!
//! **No other writer.** [`put_event`] is the only caller of
//! `app_event_repo::put_event`; nothing writes the record in the background.

use crate::subject::SubjectId;
use crate::FileHostError;
use app_event_repo::{Event, EventError, IsoWeek, Summary, Weekly, REWRITTEN, UNREADABLE};
use axum::{
	body::Bytes,
	extract::{Path, Query, State},
	Json,
};
use chrono::{Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tracing::instrument;

/// The window a summary reads when none is asked for, in days.
pub(crate) const SUMMARY_DAYS: i64 = 7;

/// The longest window a summary reads, in days.
pub(crate) const SUMMARY_DAYS_MAX: i64 = 90;

/// `PUT /app-events/:id`
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct EventWritten {
	/// `added` or `unchanged` — `app_event_repo::Change`.
	pub change: &'static str,
	/// The event as the record holds it, which the phone compares with what
	/// it sent before it lets its own copy go.
	pub event: Event,
}

/// `GET /app-events/summary`'s query: how many days back, 1 to
/// [`SUMMARY_DAYS_MAX`].
#[derive(Debug, Deserialize)]
pub(crate) struct SummaryQuery {
	days: Option<String>,
}

fn now() -> String {
	// Fixed width, as `handlers::jobs`'s.
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn refusal(err: EventError) -> FileHostError {
	match err {
		EventError::Invalid(problems) => FileHostError::unprocessable_entity(problems),
		EventError::Rewritten => FileHostError::Conflict(REWRITTEN),
		EventError::Unreadable => FileHostError::OperationError(UNREADABLE.to_owned()),
		EventError::Storage(err) => FileHostError::Sqlite(err),
	}
}

/// `PUT /app-events/:id`, the request body being the event itself. `BEGIN
/// IMMEDIATE`, so the read that decides and the write see one snapshot.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 naming each
/// refused field, 409 for a different event under a held id, and 500 for a
/// storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "app_event_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_event(subject: SubjectId, State(db): State<SqlitePool>, Path(id): Path<String>, body: Bytes) -> Result<Json<EventWritten>, FileHostError> {
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let (change, event) = app_event_repo::put_event(&mut tx, subject.as_str(), &id, &body, &now()).await.map_err(refusal)?;
	tx.commit().await?;
	Ok(Json(EventWritten { change: change.as_str(), event }))
}

/// `GET /app-events/summary?days=N`: a summary of the caller's last `N` days.
///
/// Its events per family (`N` is [`SUMMARY_DAYS`] when unsaid), their
/// outcomes per process family and screen, and each process family's last
/// outcome that worked and that failed (paulgsc/some-ui CK8, #2388, reads
/// it); and its engagement events per pipeline, affordance and surface, with
/// when each was last taken (paulgsc/some-ui ENG11, #2544).
///
/// # Errors
/// 401 without a session, 422 for `days` outside 1 to [`SUMMARY_DAYS_MAX`],
/// and 500 for a storage failure or a held event that does not read back.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "app_event_summary", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_summary(subject: SubjectId, State(db): State<SqlitePool>, Query(query): Query<SummaryQuery>) -> Result<Json<Summary>, FileHostError> {
	let days = match query.days.as_deref() {
		None => SUMMARY_DAYS,
		Some(text) => match text.parse::<i64>() {
			Ok(days) if (1..=SUMMARY_DAYS_MAX).contains(&days) => days,
			Ok(_) | Err(_) => return Err(FileHostError::unprocessable_entity([("days", "a whole number of days from 1 to 90")])),
		},
	};
	let since = (Utc::now() - Duration::days(days)).to_rfc3339_opts(SecondsFormat::Millis, true);
	let mut conn = db.acquire().await?;
	app_event_repo::summary(&mut conn, subject.as_str(), &since).await.map(Json).map_err(refusal)
}

/// The longest window `GET /app-events/lefts` reads, in days.
pub(crate) const LEFTS_DAYS_MAX: i64 = 35;

/// The most affordances one `GET /app-events/lefts` asks for.
pub(crate) const LEFTS_ASKED_MAX: usize = 16;

/// `affordance`, as `<pipeline>.<affordance>.<surface>`: the pipeline up to
/// the first `.`, the surface after the last (`apk` or `web`), and the
/// affordance between, which may hold a `.` as a registry id may. A pipeline
/// id with a `.` can't be asked for this way; the registry has none.
fn asked(text: &str) -> Option<app_event_repo::Asked> {
	let (pipeline, rest) = text.split_once('.')?;
	let (affordance, surface) = rest.rsplit_once('.')?;
	(app_event_repo::is_name(pipeline) && app_event_repo::is_name(affordance) && matches!(surface, "apk" | "web")).then(|| app_event_repo::Asked {
		pipeline: pipeline.to_owned(),
		affordance: affordance.to_owned(),
		surface: Some(surface.to_owned()),
	})
}

/// The one value of `key` in `query`, as a stored instant, or `None` when
/// it is missing, repeated or not an RFC 3339 instant in UTC.
fn bound(query: &[(String, String)], key: &str) -> Option<String> {
	let mut found = query.iter().filter(|(name, _)| name == key);
	let (Some((_, value)), None) = (found.next(), found.next()) else {
		return None;
	};
	app_event_repo::instant(value)
}

/// What a refused `from` or `to` says.
const BOUND: &str = "once, an RFC 3339 instant in UTC";

/// The window and affordances a `GET /app-events/lefts` asks for, checked:
/// `from` and `to` once each, RFC 3339 instants in UTC, `to` not before
/// `from` and at most [`LEFTS_DAYS_MAX`] days after it; 1 to
/// [`LEFTS_ASKED_MAX`] `affordance` parameters, each
/// `<pipeline>.<affordance>.<surface>`, a repeat read once.
fn lefts_query(query: &[(String, String)]) -> Result<(String, String, Vec<app_event_repo::Asked>), FileHostError> {
	let mut problems: Vec<(&'static str, &'static str)> = Vec::new();
	let (from, to) = (bound(query, "from"), bound(query, "to"));
	if from.is_none() {
		problems.push(("from", BOUND));
	}
	if to.is_none() {
		problems.push(("to", BOUND));
	}
	let given: Vec<&String> = query.iter().filter(|(name, _)| name == "affordance").map(|(_, value)| value).collect();
	let mut affordances = Vec::new();
	if given.is_empty() || given.len() > LEFTS_ASKED_MAX {
		problems.push(("affordance", "1 to 16 of them"));
	} else if let Some(read) = given.iter().map(|value| asked(value)).collect::<Option<Vec<_>>>() {
		for one in read {
			if !affordances.contains(&one) {
				affordances.push(one);
			}
		}
	} else {
		problems.push(("affordance", "each <pipeline>.<affordance>.<surface>, the surface apk or web"));
	}
	if let (Some(from), Some(to)) = (&from, &to) {
		match (chrono::DateTime::parse_from_rfc3339(from), chrono::DateTime::parse_from_rfc3339(to)) {
			(Ok(start), Ok(end)) if end < start => problems.push(("to", "not before from")),
			(Ok(start), Ok(end)) if end - start > Duration::days(LEFTS_DAYS_MAX) => problems.push(("to", "at most 35 days after from")),
			(Ok(_), Ok(_)) => {}
			// Each is `instant`'s own output, which reads: this is home's
			// fault, said as one.
			(Err(err), _) | (_, Err(err)) => return Err(FileHostError::OperationError(err.to_string())),
		}
	}
	match (from, to) {
		(Some(from), Some(to)) if problems.is_empty() => Ok((from, to, affordances)),
		_ => Err(FileHostError::unprocessable_entity(problems)),
	}
}

const _: () = assert!(LEFTS_ASKED_MAX == 16 && LEFTS_DAYS_MAX == 35, "the refusals say 16 and 35");

/// `GET /app-events/lefts?from=&to=&affordance=…`: the caller's own `left`
/// engagement events of the affordances asked, with `at` in `[from, to]`
/// (paulgsc/some-ui#3761, CLK15). Each is only its pipeline, affordance,
/// surface, `at`, `startedAt`, place and, when the phone knew it, `next`:
/// ids and instants, nothing of what was done (invariant 34). Oldest first,
/// then by id, at most `app_event_repo::WINDOW_READ`, `partial` past it.
/// Clock reads its sittings from them: which lefts make a sitting is the
/// phone's, whose registry home doesn't keep.
///
/// # Errors
/// 401 without a session, 422 naming each refused bound or affordance, and
/// 500 for a storage failure or a held `left` that does not read back.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "app_event_lefts", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_lefts(
	subject: SubjectId,
	State(db): State<SqlitePool>,
	Query(query): Query<Vec<(String, String)>>,
) -> Result<Json<app_event_repo::Lefts>, FileHostError> {
	let (from, to, asked) = lefts_query(&query)?;
	let mut conn = db.acquire().await?;
	app_event_repo::lefts(&mut conn, subject.as_str(), &asked, &from, &to).await.map(Json).map_err(refusal)
}

/// `GET /app-events/weeks/:week`: the period read behind the weekly
/// engagement report (paulgsc/some-ui ENG12, #2700).
///
/// The caller's engagement over ISO week `:week` (`2026-W46`, Monday midnight
/// to the next on the owner's clock, `app_event_repo::ZONE`), the week
/// before, the same week a quarter ago and a year ago, with each
/// affordance's first day, last day taken and last day opened, and the
/// walkthrough's friction measures over the 28 days ending with the week
/// (`app_event_repo::friction`, the owner's C861). Raw counts, days and
/// medians (a median of fewer than 5 is unsaid) only: the report's
/// public-safety rule (#2701) is its writer's, applied after this.
///
/// No window cap: each week is one range read of the index, whatever its
/// age; the friction's places read at most `WINDOW_READ` `left`s. A week
/// that has not started yet is refused, since it holds nothing.
///
/// # Errors
/// 401 without a session, 422 for a `:week` that is not an ISO week from
/// 2000 on that has started, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "app_event_weekly", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_weekly(subject: SubjectId, State(db): State<SqlitePool>, Path(week): Path<String>) -> Result<Json<Weekly>, FileHostError> {
	let now = now();
	let week = IsoWeek::parse(&week)
		.filter(|week| week.from() <= now)
		.ok_or_else(|| FileHostError::unprocessable_entity([("week", "an ISO week that has started, as 2026-W46")]))?;
	let mut conn = db.acquire().await?;
	app_event_repo::weekly(&mut conn, subject.as_str(), week, &now).await.map(Json).map_err(refusal)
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
			header::{AUTHORIZATION, COOKIE},
			Method, Request, StatusCode,
		},
		Router,
	};
	use chrono::{Duration, SecondsFormat, Utc};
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
		crate::routes::app_events::app_events()
	}

	async fn state() -> TestState {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			pool,
		}
	}

	async fn session(state: &TestState, subject: &str, carrier: Carrier) -> (axum::http::HeaderName, String) {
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

	/// A `left` of `pipeline`'s `affordance` on `surface`, at `at`, taken a
	/// minute before, at `place`.
	fn left(id: &str, at: &str, pipeline: &str, affordance: &str, surface: &str, place: &str) -> Value {
		let started = (chrono::DateTime::parse_from_rfc3339(at).unwrap() - Duration::minutes(1))
			.with_timezone(&Utc)
			.to_rfc3339_opts(SecondsFormat::Millis, true);
		json!({
			"family": "engagement", "id": id, "at": at, "build": null, "kind": "left",
			"pipeline": pipeline, "affordance": affordance, "surface": surface,
			"startedAt": started, "place": place
		})
	}

	/// The caller's own `left`s of the affordances asked, by `at` then id,
	/// each only its seven fields; another subject's, another affordance's,
	/// another surface's and one outside the window are not among them.
	#[tokio::test]
	async fn lefts_are_the_callers_own_of_the_affordances_asked() {
		let state = state().await;
		let (phone, other) = (session(&state, A, Carrier::Bearer).await, session(&state, B, Carrier::Bearer).await);
		let app = app(state);
		let mut onward = left("l3", "2026-12-02T10:00:00.000Z", "topik", "routine-lens", "apk", "quiz");
		onward["next"] = json!("routine-lens.read");
		onward["entry"] = json!("n1");
		for event in [
			left("l2", "2026-12-01T10:00:00.000Z", "topik", "routine-lens", "apk", "read"),
			left("l1", "2026-12-01T10:00:00.000Z", "rust-rounds", "week-ticket", "apk", "ticket-1"),
			onward,
			left("l4", "2026-12-01T11:00:00.000Z", "topik", "routine-lens", "web", "read"),
			left("l5", "2026-12-01T12:00:00.000Z", "topik", "routine-drama", "apk", "scene"),
			left("l6", "2026-11-01T10:00:00.000Z", "topik", "routine-lens", "apk", "read"),
		] {
			let path = String::from("/app-events/") + event["id"].as_str().unwrap();
			assert_eq!(call(&app, Method::PUT, &path, Some(&phone), &event).await.0, StatusCode::OK);
		}
		// Seconds without milliseconds: kept as the phone sent it, read back in
		// the stored form, as `at` is.
		let mut terse = left("l7", "2026-12-03T00:00:00.000Z", "topik", "routine-lens", "apk", "read");
		terse["startedAt"] = json!("2026-12-02T23:59:00Z");
		assert_eq!(call(&app, Method::PUT, "/app-events/l7", Some(&phone), &terse).await.0, StatusCode::OK);
		let theirs = left("l9", "2026-12-01T10:00:00.000Z", "topik", "routine-lens", "apk", "read");
		assert_eq!(call(&app, Method::PUT, "/app-events/l9", Some(&other), &theirs).await.0, StatusCode::OK);

		let path = "/app-events/lefts?from=2026-12-01T10:00:00.000Z&to=2026-12-03T00%3A00%3A00.000Z&affordance=topik.routine-lens.apk&affordance=rust-rounds.week-ticket.apk";
		let (status, answer) = call(&app, Method::GET, path, Some(&phone), &Value::Null).await;
		assert_eq!(status, StatusCode::OK, "{answer}");
		assert_eq!(
			answer,
			json!({ "partial": false, "lefts": [
				{ "pipeline": "rust-rounds", "affordance": "week-ticket", "surface": "apk", "at": "2026-12-01T10:00:00.000Z",
					"startedAt": "2026-12-01T09:59:00.000Z", "place": "ticket-1" },
				{ "pipeline": "topik", "affordance": "routine-lens", "surface": "apk", "at": "2026-12-01T10:00:00.000Z",
					"startedAt": "2026-12-01T09:59:00.000Z", "place": "read" },
				{ "pipeline": "topik", "affordance": "routine-lens", "surface": "apk", "at": "2026-12-02T10:00:00.000Z",
					"startedAt": "2026-12-02T09:59:00.000Z", "place": "quiz", "next": "routine-lens.read", "entry": "n1" },
				{ "pipeline": "topik", "affordance": "routine-lens", "surface": "apk", "at": "2026-12-03T00:00:00.000Z",
					"startedAt": "2026-12-02T23:59:00.000Z", "place": "read" },
			]}),
			"`from` and `to` are in the window, their own instants included"
		);
		assert_eq!(call(&app, Method::GET, path, None, &Value::Null).await.0, StatusCode::UNAUTHORIZED);
	}

	/// Each refused bound or affordance is a `422` naming it, once.
	#[tokio::test]
	async fn a_window_or_affordance_out_of_shape_is_refused_by_name() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let one = "&affordance=topik.routine-lens.apk";
		let many: String = (0..17).map(|n| String::from("&affordance=topik.a") + &n.to_string() + ".apk").collect();
		let sixteen: String = (0..16).map(|n| String::from("&affordance=topik.a") + &n.to_string() + ".apk").collect();
		let window = |from: &str, to: &str| String::from("/app-events/lefts?from=") + from + "&to=" + to;
		let ok = window("2026-11-01T00:00:00.000Z", "2026-12-06T00:00:00.000Z");
		for (path, field) in [
			(String::from("/app-events/lefts?to=2026-12-01T00:00:00.000Z") + one, "from"),
			(window("2026-12-01", "2026-12-02T00:00:00.000Z") + one, "from"),
			(window("2026-12-01T00:00:00%2B01:00", "2026-12-02T00:00:00.000Z") + one, "from"),
			(ok.clone() + "&to=2026-11-02T00:00:00.000Z" + one, "to"),
			(window("2026-12-02T00:00:00.000Z", "2026-12-01T00:00:00.000Z") + one, "to"),
			(window("2026-11-01T00:00:00.000Z", "2026-12-06T00:00:00.001Z") + one, "to"),
			(ok.clone() + "&from=2026-11-02T00:00:00.000Z" + one, "from"),
			(ok.clone(), "affordance"),
			(ok.clone() + &many, "affordance"),
			(ok.clone() + "&affordance=topik.routine-lens", "affordance"),
			(ok.clone() + "&affordance=topik.routine-lens.ios", "affordance"),
			(ok.clone() + "&affordance=Topik.routine-lens.apk", "affordance"),
		] {
			let (status, answer) = call(&app, Method::GET, &path, Some(&phone), &Value::Null).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {answer}");
			let details = answer["error"]["details"].as_object().unwrap();
			let named: Vec<&String> = details.keys().collect();
			assert_eq!(named, [field], "{path}: {answer}");
			assert_eq!(details[field].as_array().unwrap().len(), 1, "one reason: {answer}");
		}
		assert_eq!(
			call(&app, Method::GET, &(ok.clone() + &one.repeat(17)), Some(&phone), &Value::Null).await.0,
			StatusCode::UNPROCESSABLE_ENTITY,
			"17 parameters, the same one each time"
		);
		assert_eq!(
			call(
				&app,
				Method::GET,
				&(window("2026-12-01T00:00:00.000Z", "2026-12-01T00:00:00.000Z") + one),
				Some(&phone),
				&Value::Null
			)
			.await
			.0,
			StatusCode::OK,
			"an instant's window"
		);
		assert_eq!(
			call(&app, Method::GET, &(ok.clone() + one), Some(&phone), &Value::Null).await.0,
			StatusCode::OK,
			"35 days exactly"
		);
		assert_eq!(
			call(&app, Method::GET, &(ok.clone() + &sixteen), Some(&phone), &Value::Null).await.0,
			StatusCode::OK,
			"16 affordances"
		);
		assert_eq!(
			call(&app, Method::GET, &(ok + "&affordance=rust-rounds.week.ticket.web"), Some(&phone), &Value::Null)
				.await
				.0,
			StatusCode::OK,
			"an affordance id may hold a dot"
		);
	}

	async fn call(app: &Router, method: Method, path: &str, auth: Option<&(axum::http::HeaderName, String)>, body: &Value) -> (StatusCode, Value) {
		let mut request = Request::builder().method(method).uri(path);
		if let Some((name, value)) = auth {
			request = request.header(name, value);
		}
		let text = if body.is_null() { String::new() } else { body.to_string() };
		let response = app.clone().oneshot(request.body(Body::from(text)).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	fn path(id: &str) -> String {
		String::from("/app-events/") + id
	}

	/// An hour ago, so it sits inside every window.
	fn recent() -> String {
		(Utc::now() - Duration::hours(1)).to_rfc3339_opts(SecondsFormat::Millis, true)
	}

	fn outcome(id: &str, at: &str, ending: &str, went: &str) -> Value {
		json!({
			"family": "outcome", "id": id, "at": at, "build": "42a72b958",
			"process": "phone-recording", "screen": "jobs.pass", "ending": ending, "went": went,
			"readyMs": 250, "durationMs": 4_000, "peak": 0.4
		})
	}

	#[tokio::test]
	async fn every_route_needs_a_session_and_writes_need_a_trusted_origin() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let routes: Vec<(Method, String)> = module()
			.descriptors()
			.map(|route| {
				let path = route.path.replace(":id", "e1").replace(":week", "2026-W46");
				(Method::from_bytes(route.method.as_bytes()).unwrap(), path)
			})
			.collect();
		assert_eq!(routes.len(), 4, "{routes:?}");
		for (method, path) in routes {
			assert_eq!(call(&app, method.clone(), &path, None, &json!({})).await.0, StatusCode::UNAUTHORIZED, "{method} {path}");
		}
		let request = Request::builder()
			.method(Method::PUT)
			.uri(path("e1"))
			.header(&phone.0, &phone.1)
			.header("origin", "https://evil.app.test")
			.header("sec-fetch-site", "cross-site")
			.body(Body::from(outcome("e1", &recent(), "kept", "worked").to_string()))
			.unwrap();
		assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
	}

	/// The phone's round: an event sent, sent again unchanged, a different
	/// body under its id refused, and the summary read from a browser on the
	/// same account; nothing of A's reaches B.
	#[tokio::test]
	async fn a_paired_phone_sends_its_outcomes_and_the_summary_counts_them() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		let at = recent();
		// Timed by the phone's `performance.now()`, to a fraction: answered as sent.
		let mut kept = outcome("e1", &at, "kept", "worked");
		kept["durationMs"] = json!(5_231.399_999_999_907);
		assert_eq!(
			call(&app, Method::PUT, &path("e1"), Some(&phone), &kept).await,
			(StatusCode::OK, json!({ "change": "added", "event": kept }))
		);
		assert_eq!(call(&app, Method::PUT, &path("e1"), Some(&phone), &kept).await.1["change"], "unchanged");
		let refused = outcome("e2", &at, "blocked-denied", "failed");
		assert_eq!(call(&app, Method::PUT, &path("e2"), Some(&phone), &refused).await.0, StatusCode::OK);

		let rewritten = outcome("e1", &at, "kept", "failed");
		let (status, answer) = call(&app, Method::PUT, &path("e1"), Some(&phone), &rewritten).await;
		assert_eq!(status, StatusCode::CONFLICT, "{answer}");

		let (status, summary) = call(&app, Method::GET, "/app-events/summary", Some(&browser), &Value::Null).await;
		assert_eq!(status, StatusCode::OK, "{summary}");
		assert_eq!(summary["families"], json!([{ "family": "outcome", "events": 2 }]));
		assert_eq!(
			summary["outcomes"],
			json!([{ "process": "phone-recording", "screen": "jobs.pass", "worked": 1, "failed": 1, "stopped": 0, "readyMs": { "median": 250, "max": 250, "of": 2 } }])
		);
		assert_eq!(summary["last"][0]["worked"], json!({ "at": at, "screen": "jobs.pass", "ending": "kept" }));
		assert_eq!(summary["last"][0]["failed"]["ending"], "blocked-denied");
		assert_eq!(summary["partial"], false);
		assert_eq!(summary["engagement"], json!([]));

		let taken = json!({
			"family": "engagement", "id": "g1", "at": at, "build": "42a72b958",
			"kind": "taken", "pipeline": "topik", "affordance": "routine-lens", "surface": "apk"
		});
		assert_eq!(
			call(&app, Method::PUT, &path("g1"), Some(&phone), &taken).await,
			(StatusCode::OK, json!({ "change": "added", "event": taken })),
			"an engagement event is held as sent"
		);

		let (_, theirs) = call(&app, Method::GET, "/app-events/summary?days=90", Some(&other), &Value::Null).await;
		assert_eq!((theirs["families"].clone(), theirs["outcomes"].clone()), (json!([]), json!([])), "B reads none of A's");
	}

	#[tokio::test]
	async fn refusals_name_their_fields() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let named = |answer: (StatusCode, Value)| {
			assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.1);
			let mut fields: Vec<String> = answer.1["error"]["details"].as_object().unwrap().keys().cloned().collect();
			fields.sort();
			fields
		};
		let mut wrong = outcome("e1", "yesterday", "kept", "worked");
		wrong["screen"] = json!("The pass screen");
		assert_eq!(named(call(&app, Method::PUT, &path("e1"), Some(&phone), &wrong).await), ["at", "screen"]);
		assert_eq!(
			named(call(&app, Method::PUT, &path("e9"), Some(&phone), &outcome("e1", &recent(), "kept", "worked")).await),
			["id"]
		);
		assert_eq!(named(call(&app, Method::PUT, &path("e1"), Some(&phone), &json!("event")).await), ["body"]);
		for days in ["0", "91", "week"] {
			let answer = call(&app, Method::GET, &(String::from("/app-events/summary?days=") + days), Some(&phone), &Value::Null).await;
			assert_eq!(named(answer), ["days"], "{days}");
		}
		let (_, summary) = call(&app, Method::GET, "/app-events/summary", Some(&phone), &Value::Null).await;
		assert_eq!(summary["families"], json!([]), "nothing refused was written");
	}

	/// The weekly read: this week and the three it is compared with, raw,
	/// the caller's own; a week not yet started, or not a week, is refused.
	#[tokio::test]
	async fn the_weekly_read_answers_four_weeks_of_the_callers_own() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		let taken = json!({
			"family": "engagement", "id": "g1", "at": "2026-11-10T09:00:00.000Z", "build": null,
			"kind": "taken", "pipeline": "topik", "affordance": "routine-lens", "surface": "apk"
		});
		assert_eq!(call(&app, Method::PUT, &path("g1"), Some(&phone), &taken).await.0, StatusCode::OK);

		let (status, weekly) = call(&app, Method::GET, "/app-events/weeks/2026-W46", Some(&phone), &Value::Null).await;
		assert_eq!(status, StatusCode::OK, "{weekly}");
		let roles: Vec<&str> = weekly["weeks"].as_array().unwrap().iter().map(|week| week["role"].as_str().unwrap()).collect();
		assert_eq!(roles, ["this", "last", "quarterAgo", "yearAgo"]);
		assert_eq!(
			weekly["weeks"][0]["affordances"],
			json!([{ "pipeline": "topik", "affordance": "routine-lens", "surface": "apk", "offered": 0, "taken": 1, "passedOver": 0, "left": 0 }])
		);
		assert_eq!(weekly["weeks"][1]["measured"], false, "nothing was held before W46");
		assert_eq!(weekly["seen"][0]["lastTakenDay"], "2026-11-10", "a day, never a time of day");

		let (_, theirs) = call(&app, Method::GET, "/app-events/weeks/2026-W46", Some(&other), &Value::Null).await;
		assert_eq!(
			(theirs["weeks"][0]["affordances"].clone(), theirs["seen"].clone()),
			(json!([]), json!([])),
			"B reads none of A's"
		);

		let next = app_event_repo::IsoWeek::containing(Utc::now().date_naive()).back(-1).label();
		for week in [next.as_str(), "2026-W54", "2026-46", "1999-W01"] {
			let (status, answer) = call(&app, Method::GET, &(String::from("/app-events/weeks/") + week), Some(&phone), &Value::Null).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{week}: {answer}");
			assert!(answer["error"]["details"]["week"].is_array(), "{answer}");
		}
	}

	/// docs/identity.md invariant 6: nothing a write carries reaches a log
	/// line or span field, kept or refused.
	#[tokio::test]
	async fn nothing_an_event_says_reaches_a_log_line() {
		const SAID: &str = "kept-losing-my-place-zq7";
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let (captured, _guard) = crate::privacy::capture_where(crate::auth::loggable);
		let said = outcome("e1", &recent(), SAID, "worked");
		assert_eq!(call(&app, Method::PUT, &path("e1"), Some(&phone), &said).await.0, StatusCode::OK);
		let mut refused = said.clone();
		refused["screen"] = json!(SAID.to_owned() + " with a space");
		assert_eq!(call(&app, Method::PUT, &path("e2"), Some(&phone), &refused).await.0, StatusCode::UNPROCESSABLE_ENTITY);
		assert_eq!(call(&app, Method::GET, "/app-events/summary", Some(&phone), &Value::Null).await.0, StatusCode::OK);

		let lines = captured.lines();
		assert!(lines.iter().any(|line| line.contains("otel.kind")), "no handler span was captured: {lines:#?}");
		for line in &lines {
			assert!(!line.contains(SAID), "what an event says reached a log line: {line}");
		}
	}
}
