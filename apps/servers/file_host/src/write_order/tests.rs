//! Through the real routers, with paired phones' bearer tokens, on a database
//! in a file so that writers wait for each other as they do on home.

use super::{Highest, Numbered, WriteOrder, HEADER, MOST_HELD};
use crate::{
	auth::{
		cookie::{Carrier, SessionToken},
		now, AuthContext,
	},
	routes::{
		inventory,
		table::{Module, RouteTable},
	},
	subject::SubjectId,
	AppState, Config, FileHostError,
};
use axum::{
	body::Body,
	extract::{FromRef, FromRequestParts, State},
	http::{
		header::{ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD, AUTHORIZATION, CONTENT_TYPE, COOKIE, ORIGIN},
		HeaderName, Method, Request, StatusCode,
	},
	Router,
};
use clap::Parser;
use serde_json::{json, Value};
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
use std::{
	fmt::Write as _,
	sync::{Arc, Mutex},
	time::Duration,
};
use tokio::{sync::Semaphore, task::JoinHandle};
use tower::ServiceExt;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
const A: &str = "subject-a";
const SESSION: &str = "0b5e8a52-5c1c-4d3e-9d37-6f2f3a1f7a10";

/// Holds each request in the probe's handler until the test lets one go.
#[derive(Clone)]
struct Gate {
	inside: Arc<Semaphore>,
	go: Arc<Semaphore>,
	/// The bodies whose handler ran to its end, in that order.
	done: Arc<Mutex<Vec<String>>>,
}

#[derive(Clone)]
struct TestState {
	pool: SqlitePool,
	auth: AuthContext,
	gate: Gate,
	_folder: Arc<tempfile::TempDir>,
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

impl FromRef<TestState> for Gate {
	fn from_ref(state: &TestState) -> Self {
		state.gate.clone()
	}
}

async fn state() -> TestState {
	let folder = tempfile::tempdir().unwrap();
	let options = crate::db::connect_options(&(String::from("sqlite://") + folder.path().join("home.db").to_str().unwrap()))
		.unwrap()
		.create_if_missing(true);
	let pool = SqlitePoolOptions::new().max_connections(5).connect_with(options).await.unwrap();
	MIGRATOR.run(&pool).await.unwrap();
	TestState {
		auth: AuthContext::for_tests(pool.clone(), 100),
		pool,
		gate: Gate {
			inside: Arc::new(Semaphore::new(0)),
			go: Arc::new(Semaphore::new(0)),
			done: Arc::default(),
		},
		_folder: Arc::new(folder),
	}
}

type Auth = (HeaderName, String);

async fn session(state: &TestState, carrier: Carrier) -> Auth {
	sqlx::query("INSERT OR IGNORE INTO account (subject_id, user_handle) VALUES (?1, ?2)")
		.bind(A)
		.bind(A.as_bytes())
		.execute(&state.pool)
		.await
		.unwrap();
	let (token, now) = (SessionToken::mint(), now());
	assert!(state.auth.repository().create_session(&token.hash(carrier), A, now + 3_600, now).await.unwrap());
	match carrier {
		Carrier::Bearer => (AUTHORIZATION, String::from("Bearer ") + &token.encoded()),
		Carrier::Cookie => (COOKIE, token.set_cookie(3_600).to_str().unwrap().split(';').next().unwrap().to_owned()),
	}
}

/// What a write answered: its status, its error's code and `highest`.
type Answer = (StatusCode, Value, Value);

fn taken() -> Answer {
	(StatusCode::OK, Value::Null, Value::Null)
}

fn late(highest: u64) -> Answer {
	(StatusCode::PRECONDITION_FAILED, json!("late_write"), json!(highest))
}

async fn send(app: &Router, method: Method, path: &str, auth: &Auth, number: Option<&str>, body: &str) -> (StatusCode, Value) {
	let mut request = Request::builder()
		.method(method)
		.uri(path)
		.header(CONTENT_TYPE, "application/json")
		.header(&auth.0, &auth.1);
	if auth.0 == COOKIE {
		request = request.header("sec-fetch-site", "same-origin");
	}
	if let Some(number) = number {
		request = request.header(HEADER, number);
	}
	let response = app.clone().oneshot(request.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
	let status = response.status();
	let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
	let answer = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };
	(status, answer)
}

async fn write(app: &Router, (method, path, body): &Write, auth: &Auth, number: impl Into<Option<u64>>) -> Answer {
	let number = number.into().map(|number| number.to_string());
	let body = if body.is_null() { String::new() } else { body.to_string() };
	let (status, answer) = send(app, method.clone(), path, auth, number.as_deref(), &body).await;
	// A 204 is a write taken as much as a 200.
	let status = if status.is_success() { StatusCode::OK } else { status };
	(status, answer["error"]["code"].clone(), answer["highest"].clone())
}

type Write = (Method, &'static str, Value);

/// One numbered module: two writes of one record, and where a read says which
/// of them stands.
struct Case {
	module: fn() -> Module<TestState>,
	/// What the record needs first.
	before: Vec<Write>,
	first: Write,
	second: Write,
	read: &'static str,
	says: &'static str,
}

fn cases() -> Vec<Case> {
	let note = |difficulty: &str| {
		(
			Method::PUT,
			"/session-notes/answers/0b5e8a52-5c1c-4d3e-9d37-6f2f3a1f7a10",
			json!({ "sessionId": SESSION, "sessionCreatedAt": "2026-12-23T18:40:00.000Z", "createdAt": "t", "atMs": null, "answers": { "difficulty": difficulty } }),
		)
	};
	let set = |opened: &str| (Method::PUT, "/korean/set/cafe", json!({ "deck": { "id": "cafe" }, "addedAt": "t0", "openedAt": opened }));
	let entry = |value: i64| {
		(
			Method::PUT,
			"/aph/entries/e1",
			json!({
				"id": "e1", "day": "2026-10-17", "checkpoint": "7", "time": null,
				"mine": { "value": value, "approx": true }, "theirs": null, "goal": 4100,
				"labels": [], "note": null, "review": null
			}),
		)
	};
	let kept = |say: i64| (Method::PUT, "/shelf/topik/one", json!({ "say": say }));
	let case = |module, first, second, read, says| Case {
		module,
		before: Vec::new(),
		first,
		second,
		read,
		says,
	};
	vec![
		case(
			crate::routes::session_notes::session_notes,
			note("right"),
			note("hard"),
			"/session-notes/answers",
			"/entries/0/body",
		),
		case(crate::routes::korean::korean, set("t1"), set("t2"), "/korean/set", "/entries/0/body"),
		case(
			crate::routes::korean::korean,
			set("t1"),
			(Method::DELETE, "/korean/set/cafe", Value::Null),
			"/korean/set",
			"/entries/0/body",
		),
		case(crate::routes::shelf::shelf, kept(1), kept(2), "/shelf/topik/one", "/say"),
		case(
			crate::routes::shelf::shelf,
			(Method::DELETE, "/shelf/topik/one", Value::Null),
			kept(2),
			"/shelf/topik/one",
			"/say",
		),
		case(
			crate::routes::ideas::ideas,
			(Method::PUT, "/idea-lists/topics/Cooking", Value::Null),
			(Method::DELETE, "/idea-lists/topics/Cooking", Value::Null),
			"/idea-lists",
			"/topics",
		),
		Case {
			before: vec![(
				Method::PUT,
				"/aph/settings",
				json!({
					"checkpoints": [{ "id": "7", "label": "7:00", "minutes": 420, "goal": 4100 }],
					"labels": ["no-bs"], "step": 100, "usualLow": 3000, "usualHigh": 6500, "tolerance": 100, "since": "2026-09-14"
				}),
			)],
			..case(crate::routes::aph::aph, entry(4300), entry(4400), "/aph", "/entries/0/mine")
		},
	]
}

fn app(module: Module<TestState>, state: &TestState) -> Router {
	module.into_table_router().with_state(state.clone())
}

/// Every order one phone's two writes can reach home in, for each module.
#[tokio::test]
async fn an_older_write_never_stands_over_a_newer_one() {
	for case in cases() {
		let state = state().await;
		let (phone, other) = (session(&state, Carrier::Bearer).await, session(&state, Carrier::Bearer).await);
		let app = app((case.module)(), &state);
		let stands = || async { send(&app, Method::GET, case.read, &phone, None, "").await.1.pointer(case.says).cloned() };
		let of = [case.first.0.as_str(), case.second.0.as_str(), case.second.1].join(" ");
		for before in &case.before {
			assert_eq!(write(&app, before, &phone, None).await, taken(), "{of}");
		}
		// With no number each is taken as before, so this says how each reads.
		assert_eq!(write(&app, &case.first, &phone, None).await, taken(), "{of}");
		let first = stands().await;
		assert_eq!(write(&app, &case.second, &phone, None).await, taken(), "{of}");
		let second = stands().await;
		assert_ne!(first, second, "{of}");
		assert_eq!(write(&app, &case.first, &phone, None).await, taken(), "{of}");

		// The newer first, then the older, then the newer sent again.
		assert_eq!(write(&app, &case.second, &phone, 5).await, taken(), "{of}");
		assert_eq!(write(&app, &case.first, &phone, 4).await, late(5), "{of}");
		assert_eq!(write(&app, &case.second, &phone, 5).await, late(5), "a number is taken once: {of}");
		assert_eq!(stands().await, second, "{of}");

		// Changed, not heard, and changed back to what stands: the change
		// arrives last.
		assert_eq!(write(&app, &case.second, &phone, 7).await, taken(), "{of}");
		assert_eq!(write(&app, &case.first, &phone, 6).await, late(7), "{of}");
		assert_eq!(stands().await, second, "{of}");

		// Another phone's numbers are its own.
		assert_eq!(write(&app, &case.first, &other, 1).await, taken(), "{of}");
		assert_eq!(stands().await, first, "{of}");
		assert_eq!(write(&app, &case.second, &phone, 8).await, taken(), "{of}");
		assert_eq!(stands().await, second, "{of}");
	}
}

/// A numbered module whose handler says it is in, waits for the test, and
/// refuses the body `refused`.
fn probe() -> Module<TestState> {
	async fn put(_subject: SubjectId, State(gate): State<Gate>, body: String) -> Result<(), FileHostError> {
		gate.inside.add_permits(1);
		gate.go.acquire().await.unwrap().forget();
		if body == "\"refused\"" {
			return Err(FileHostError::Conflict("refused"));
		}
		gate.done.lock().unwrap().push(body);
		Ok(())
	}
	Module::versioned("probe", RouteTable::new().put("/probe", put)).numbered()
}

/// `body` sent as `number`, on a task of its own.
fn sent(app: &Router, phone: &Auth, number: u64, body: &str) -> JoinHandle<Answer> {
	let (app, phone, body) = (app.clone(), phone.clone(), json!(body));
	let answer = async move { write(&app, &(Method::PUT, "/probe", body), &phone, number).await };
	// So that a write let in where none should be fails the test, not hangs it.
	tokio::spawn(async move { tokio::time::timeout(Duration::from_secs(20), answer).await.unwrap() })
}

/// Long enough for a request that isn't held back to have got in.
async fn a_while() {
	tokio::time::sleep(Duration::from_millis(200)).await;
}

async fn enters(gate: &Gate) {
	tokio::time::timeout(Duration::from_secs(10), gate.inside.acquire()).await.unwrap().unwrap().forget();
}

/// The newer waits for an older one still in its handler, and lands after it.
#[tokio::test]
async fn a_phones_writes_run_one_at_a_time_and_another_phones_do_not_wait() {
	let state = state().await;
	let (phone, other) = (session(&state, Carrier::Bearer).await, session(&state, Carrier::Bearer).await);
	let (app, gate) = (app(probe(), &state), state.gate.clone());

	let older = sent(&app, &phone, 1, "older");
	enters(&gate).await;
	let newer = sent(&app, &phone, 2, "newer");
	a_while().await;
	assert_eq!(gate.inside.available_permits(), 0, "the newer waits outside");
	let others = sent(&app, &other, 1, "other");
	enters(&gate).await;
	gate.go.add_permits(3);
	assert_eq!((older.await.unwrap(), newer.await.unwrap(), others.await.unwrap()), (taken(), taken(), taken()));
	let done: Vec<String> = gate.done.lock().unwrap().iter().filter(|body| *body != "\"other\"").cloned().collect();
	assert_eq!(done, ["\"older\"", "\"newer\""]);
}

/// A write that failed, or was cut off, still outranks an older one, and lets
/// the next in.
#[tokio::test]
async fn a_failed_or_cut_off_write_still_outranks_an_older_one() {
	let state = state().await;
	let phone = session(&state, Carrier::Bearer).await;
	let (app, gate) = (app(probe(), &state), state.gate.clone());

	gate.go.add_permits(1);
	assert_eq!(sent(&app, &phone, 5, "refused").await.unwrap().0, StatusCode::CONFLICT);
	assert_eq!(sent(&app, &phone, 4, "older").await.unwrap(), late(5));
	enters(&gate).await;

	let cut = sent(&app, &phone, 7, "cut off");
	enters(&gate).await;
	cut.abort();
	assert!(cut.await.unwrap_err().is_cancelled());
	assert_eq!(sent(&app, &phone, 6, "older").await.unwrap(), late(7));
	gate.go.add_permits(1);
	assert_eq!(sent(&app, &phone, 8, "next").await.unwrap(), taken());
	assert_eq!(*gate.done.lock().unwrap(), ["\"next\""]);
}

/// A body still arriving keeps nobody waiting: its write takes its turn once
/// it is all here, and by then a newer one may have been.
#[tokio::test]
async fn a_body_still_arriving_holds_no_turn() {
	let state = state().await;
	let phone = session(&state, Carrier::Bearer).await;
	let app = app(probe(), &state);
	state.gate.go.add_permits(2);

	let (end, ended) = tokio::sync::oneshot::channel::<()>();
	let body = Body::from_stream(futures::stream::once(async move {
		ended.await.unwrap();
		Ok::<_, std::io::Error>("\"slow\"")
	}));
	let slow = Request::put("/probe").header(&phone.0, &phone.1).header(HEADER, "1").body(body).unwrap();
	let slow = tokio::spawn(app.clone().oneshot(slow));
	a_while().await;
	assert_eq!(
		tokio::time::timeout(Duration::from_secs(10), sent(&app, &phone, 2, "newer")).await.unwrap().unwrap(),
		taken()
	);
	end.send(()).unwrap();
	assert_eq!(slow.await.unwrap().unwrap().status(), StatusCode::PRECONDITION_FAILED);
	assert_eq!(*state.gate.done.lock().unwrap(), ["\"newer\""]);
}

/// The shelf's delete, cut off while it waits for the write lock, deletes
/// nothing once the lock is free.
#[tokio::test]
async fn a_delete_cut_off_while_it_waits_never_runs() {
	let state = state().await;
	let phone = session(&state, Carrier::Bearer).await;
	let app = app(crate::routes::shelf::shelf(), &state);
	let keep: Write = (Method::PUT, "/shelf/topik/one", json!({ "say": 1 }));
	assert_eq!(write(&app, &keep, &phone, 1).await, taken());

	let writer = state.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
	let (deleting, its) = (app.clone(), phone.clone());
	let delete = tokio::spawn(async move { write(&deleting, &(Method::DELETE, "/shelf/topik/one", Value::Null), &its, 2).await });
	// In its handler, however slow the machine, once its turn is taken.
	let turn_taken = || state.auth.write_order().phones.lock().unwrap().held.values().any(|held| held.highest.try_lock().is_err());
	tokio::time::timeout(Duration::from_secs(20), async {
		while !turn_taken() {
			tokio::time::sleep(Duration::from_millis(10)).await;
		}
	})
	.await
	.unwrap();
	a_while().await;
	delete.abort();
	assert!(delete.await.unwrap_err().is_cancelled(), "it was still waiting");
	writer.rollback().await.unwrap();
	// Past the longest `SQLite` sleeps between two tries at the lock.
	tokio::time::sleep(Duration::from_millis(500)).await;
	assert_eq!(send(&app, Method::GET, "/shelf/topik/one", &phone, None, "").await, (StatusCode::OK, json!({ "say": 1 })));
}

/// Only a live phone's write is numbered, and only by a number.
#[tokio::test]
async fn a_number_is_a_paired_phones_and_a_whole_number() {
	let state = state().await;
	let (phone, browser) = (session(&state, Carrier::Bearer).await, session(&state, Carrier::Cookie).await);
	let app = app(crate::routes::shelf::shelf(), &state);
	let (path, body) = ("/shelf/topik/one", "{}");
	for wrong in ["", "-1", "+1", "1.0", "one", " ", "9007199254740992", "99999999999999999999"] {
		let (status, answer) = send(&app, Method::PUT, path, &phone, Some(wrong), body).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{wrong:?}");
		assert!(answer["error"]["details"]["x-write-order"].is_array(), "{answer}");
	}
	let twice = Request::put(path)
		.header(&phone.0, &phone.1)
		.header(HEADER, "1")
		.header(HEADER, "2")
		.body(Body::from(body))
		.unwrap();
	assert_eq!(app.clone().oneshot(twice).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);

	for number in ["9", "3"] {
		assert_eq!(
			send(&app, Method::PUT, path, &browser, Some(number), body).await.0,
			StatusCode::OK,
			"a browser's is not read"
		);
		assert_eq!(send(&app, Method::GET, path, &phone, Some(number), "").await.0, StatusCode::OK, "nor a read's");
	}
	let nobody = (AUTHORIZATION, String::from("Bearer ") + &SessionToken::mint().encoded());
	for number in ["9", "3"] {
		assert_eq!(send(&app, Method::PUT, path, &nobody, Some(number), body).await.0, StatusCode::UNAUTHORIZED);
	}
	assert!(state.auth.write_order().phones.lock().unwrap().held.is_empty(), "nothing above was given a turn");
	assert_eq!(send(&app, Method::PUT, path, &phone, Some("9007199254740991"), body).await.0, StatusCode::OK);
}

/// Neither a refusal's log line nor a subject printed whole says the number.
#[tokio::test]
async fn the_number_is_in_no_debug() {
	let state = state().await;
	let phone = session(&state, Carrier::Bearer).await;
	let (mut parts, ()) = Request::put("/probe").header(&phone.0, &phone.1).header(HEADER, "4711").body(()).unwrap().into_parts();
	let (token, _) = SessionToken::from_headers(&parts.headers).unwrap();
	parts.extensions.insert(Numbered {
		module: "probe",
		phone: token.hash(Carrier::Bearer),
	});
	let mut lines = String::new();
	writeln!(lines, "{:?}", SubjectId::from_request_parts(&mut parts, &state).await.unwrap()).unwrap();
	writeln!(lines, "{:?}", FileHostError::LateWrite(Highest(4_711))).unwrap();
	assert_eq!(lines.matches("(..)").count(), 2, "{lines}");
	assert!(!lines.contains("4711"), "{lines}");
}

/// Full, it lets go of the one unused longest, and never one in use.
#[test]
fn it_holds_so_many_and_never_lets_one_in_use_go() {
	let order = WriteOrder::default();
	let who = |n: usize| {
		let mut phone = [0; 32];
		phone[..8].copy_from_slice(&n.to_be_bytes());
		(phone, "probe")
	};
	let in_use = order.of(who(0));
	for n in 1..MOST_HELD {
		*order.of(who(n)).try_lock().unwrap() = Some(1);
	}
	drop(order.of(who(1)));
	drop(order.of(who(MOST_HELD)));
	let held = |n| order.phones.lock().unwrap().held.contains_key(&who(n));
	assert_eq!(order.phones.lock().unwrap().held.len(), MOST_HELD);
	assert!(held(0), "in use");
	assert!(held(1), "asked for since");
	assert!(!held(2), "unused longest");
	drop(in_use);
}

/// A web view asks CORS before it sends either header, so each numbered module
/// allows the number, and the bearer token it counts for nothing without; and
/// these are the modules whose handlers were read for it.
///
/// The shelf's never allowed the token, and still doesn't: the app sends its
/// writes natively, which asks no CORS, and a browser signs in with its cookie.
#[tokio::test]
async fn every_numbered_module_lets_the_number_through() {
	let config = Config::try_parse_from([
		"file_host",
		"--database-url",
		"sqlite::memory:",
		"--auth-enabled",
		"false",
		"--allowed-origins",
		"https://app.example",
		"--app-base-url",
		"https://app.example/",
		"--nats-url",
		"nats://nats:4222",
		"--redis-url",
		"redis://redis:6379",
	])
	.unwrap();
	let mut numbered = Vec::new();
	for module in inventory::modules::<AppState>() {
		let Some(cors) = module.numbered_cors(&config) else { continue };
		numbered.push(module.name());
		let app: Router = Router::new().layer(cors);
		let asked = Request::options("/")
			.header(ORIGIN, "https://app.example")
			.header(ACCESS_CONTROL_REQUEST_METHOD, "PUT")
			.header(ACCESS_CONTROL_REQUEST_HEADERS, "authorization, x-write-order")
			.body(Body::empty())
			.unwrap();
		let answer = app.oneshot(asked).await.unwrap();
		let allowed = answer.headers()[ACCESS_CONTROL_ALLOW_HEADERS].to_str().unwrap().to_owned();
		let allows = |header: &HeaderName| allowed.split(',').any(|name| name.trim() == header.as_str());
		assert!(allows(&HEADER), "{}: {allowed}", module.name());
		assert_eq!(allows(&AUTHORIZATION), module.name() != "shelf", "{}: {allowed}", module.name());
	}
	assert_eq!(numbered, ["aph", "korean", "ideas", "session_notes", "shelf"]);
}
