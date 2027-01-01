//! `docs/identity.md`'s privacy invariants, as tests.
//!
//! Two of them cannot be enforced statically, so they are enforced here
//! against the real thing. Each proves less than a short name might suggest,
//! so each says what it does not cover:
//!
//! - **No column is built to hold who a person is, and every table has an
//!   owner** (invariant 1). Checked against the schema the migrations
//!   actually produce, not a list someone remembered to update: no column
//!   named for an address, a contact detail or a fingerprint, and every table
//!   classified, in writing, as subject-scoped or not. A new table fails here
//!   until someone decides which it is. *This proves column names and
//!   ownership, nothing about values.* It accepts a `body` that holds an email
//!   address and a `tab_title` that holds a name; what a column's contents can
//!   say is `docs/identity.md`, "What is still exposed".
//! - **No address reaches a log line `file_host` writes** (invariant 2). A
//!   capturing `tracing` layer records every field of every event and span on
//!   the paths that used to log one — the rate limiter's rejection, a
//!   WebSocket connection's admission (#372) and `ConnectionGuard`'s permit
//!   accounting — and the test fails if an address appears in any of them,
//!   however it got there (a field, a formatted message, a `Debug` of a
//!   struct). *Those three paths only*, under this test's own subscriber;
//!   nothing outside this process (the reverse proxy, Docker's log driver, a
//!   collector).
//!
//! The static half of the same boundary lives in clippy.toml
//! (`disallowed-types`: `ConnectInfo`) and `scripts/check_privacy.py`
//! (fingerprinting headers).

use crate::{net::peer_key, rate_limiter::rate_limit_middleware, schema::MIGRATOR, subject::SUBJECT_SCOPED_TABLES, WebSocketFsm};
use axum::{
	body::Body,
	extract::connect_info::MockConnectInfo,
	http::{HeaderMap, Request, StatusCode},
	middleware::from_fn_with_state,
	routing::get,
	Router,
};
use some_services::rate_limiter::{KeyedLimiter, MonotonicClock, Quota};
use sqlx::{sqlite::SqlitePoolOptions, Row};
use std::{
	collections::BTreeSet,
	fmt::{self, Write},
	net::SocketAddr,
	sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use tracing::{
	field::{Field, Visit},
	span, Event, Subscriber,
};
use tracing_subscriber::{
	filter::filter_fn,
	layer::{Context, SubscriberExt},
	registry::LookupSpan,
	Layer, Registry,
};

/// Tables with no subject at all, and why.
const NOT_SUBJECT_SCOPED: &[(&str, &str)] = &[
	("_sqlx_migrations", "sqlx's own migration ledger"),
	("activities", "the activity catalogue — corpus-wide"),
	(
		"admin_setting",
		"the operator's levers, every revision: the deployment's policy, with who set each as a role (owner or operator), never a subject (invariant 37)",
	),
	(
		"call_week",
		"each week of the weekly call, as paulgsc/testing served it — what merged in two public repositories, nobody's record",
	),
	(
		"call_week_revision",
		"each later revision of a week of the weekly call, as paulgsc/testing served it — what merged in two public repositories, nobody's record",
	),
	(
		"cards_essay",
		"each cards essay home keeps, as paulgsc/testing served it — a cut list a session wrote about public repositories at stamped commits, nobody's record",
	),
	(
		"cards_essay_link",
		"each cards essay's public YouTube video id, as the owner recorded it; nobody's record",
	),
	(
		"clip_frame",
		"each clip frame home keeps: a screenshot of an app on sample data, by clip, side and file, with its SHA-256 — nobody's record",
	),
	(
		"call_part_deletion",
		"a receipt for each step of a part of a week of the call the owner let go from My data: the week, the part and how many, the step, its public YouTube video's id, the bytes and when; nobody's record",
	),
	(
		"call_part_link",
		"each part of a week of the call's public YouTube video id, as the owner recorded it; nobody's record",
	),
	(
		"call_video_deletion",
		"a receipt for each step of a week of the call the owner let go from My data before parts: the week, the step, its public YouTube video's id, the bytes and when; frozen, the copy call_part_deletion was made from; nobody's record",
	),
	(
		"call_video_link",
		"each week of the call's public YouTube video id, as the owner recorded it before parts; frozen, the copy call_part_link was made from; nobody's record",
	),
	(
		"pd_video_deletion",
		"a receipt for each step of an episode of Playoff Delta the owner let go from My data: the episode, the step, its public YouTube video's id, the bytes and when; nobody's record",
	),
	(
		"pd_video_link",
		"each Playoff Delta episode's public YouTube video id, as the owner recorded it; nobody's record",
	),
	(
		"pd_fill",
		"each fill of Playoff Delta and its season, as paulgsc/testing served them — what was said about public NFL games, nobody's record",
	),
	("curriculum", "lesson content — corpus-wide"),
	("curriculum_publication", "curriculum release ledger"),
	(
		"game_feed_body",
		"each distinct body ESPN's public NFL feed answered, once, by its SHA-256 — public game data, nobody's record",
	),
	("game_feed_play", "the NFL play log read from ESPN's public feed — public game data, nobody's record"),
	(
		"game_feed_response",
		"every response home fetched from ESPN's public NFL feed, its bytes kept by hash in game_feed_body — public game data, nobody's record",
	),
	(
		"game_feed_state",
		"what each summary home fetched from ESPN's public NFL feed said of its game then — public game data, nobody's record",
	),
	("leetype_round", "LeetType round content — corpus-wide"),
	("leetype_round_run", "recorded runs of each round's programs, per round version — corpus-wide, recorded offline, never about who asked"),
	("leetype_round_witness", "each round's μ into the canon register, derived from its body — corpus-wide"),
	("mood_events", "editorial content, not per-person"),
	(
		"rust_round_drop",
		"each time the rust-runner went away while it held a Rust Rounds program — code and the runner only, nobody's record; see docs/identity.md invariant 28",
	),
	(
		"rust_round_run",
		"what rustc did with each Rust Rounds program, per toolchain, keyed to the source's bytes — code and rustc's output only, shared by every round holding the program, nobody's record; see docs/identity.md invariant 28",
	),
	(
		"rust_round_source",
		"each distinct program a Rust Rounds round holds, once, by its SHA-256 — a tutor's code only, shared by every round holding it, nobody's record; see docs/identity.md invariant 28",
	),
	("spoken_sent_from", "when home began to send notes said with Speak to the routines: one moment, set by its migration (some-ui#4724)"),
	(
		"storage_sample",
		"bytes per table, index and file, sampled daily (docs/storage.md) — the database's own size, nobody's record",
	),
	(
		"tabs",
		"browser-extension page captures (URL, title, content), keyed by URL hash — no subject column, but the content itself can identify whoever captured it; see docs/identity.md",
	),
];

/// Column-name tokens (split on `_`) that name something identifying.
const FORBIDDEN_TOKENS: &[&str] = &["ip", "ips", "addr", "address", "email", "phone", "fingerprint", "useragent", "forwarded"];

fn forbidden(column: &str) -> bool {
	let lower = column.to_ascii_lowercase();
	lower.contains("user_agent") || lower.split('_').any(|token| FORBIDDEN_TOKENS.contains(&token))
}

#[test]
fn the_column_rule_catches_what_it_is_for_and_nothing_it_is_not() {
	for column in ["ip", "client_ip", "ip_address", "remote_addr", "email", "user_agent", "phone_number", "device_fingerprint"] {
		assert!(forbidden(column), "{column} should be forbidden");
	}
	for column in ["subject_id", "endpoint", "description", "tab_title", "shipped_at", "zip_code", "skip"] {
		assert!(!forbidden(column), "{column} should be allowed");
	}
}

#[tokio::test]
async fn the_migrated_schema_has_no_identifying_column_names_and_every_table_is_classified() {
	let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
	MIGRATOR.run(&pool).await.unwrap();

	let tables: Vec<String> = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
		.fetch_all(&pool)
		.await
		.unwrap()
		.iter()
		.map(|row| row.get("name"))
		.collect();

	let scoped: BTreeSet<&str> = SUBJECT_SCOPED_TABLES.iter().map(|(table, _)| *table).collect();
	let unscoped: BTreeSet<&str> = NOT_SUBJECT_SCOPED.iter().map(|(table, _)| *table).collect();
	let mut problems: Vec<String> = Vec::new();

	for table in &tables {
		let columns: Vec<String> = sqlx::query("SELECT name FROM pragma_table_info(?)")
			.bind(table)
			.fetch_all(&pool)
			.await
			.unwrap()
			.iter()
			.map(|row| row.get("name"))
			.collect();

		for column in columns.iter().filter(|column| forbidden(column)) {
			problems.push(String::new() + table + "." + column + " is named for something identifying");
		}
		let has_subject = columns.iter().any(|column| column == "subject_id");
		match (scoped.contains(table.as_str()), unscoped.contains(table.as_str())) {
			(false, false) => {
				problems.push(String::new() + table + " is not classified: add it to subject::SUBJECT_SCOPED_TABLES or NOT_SUBJECT_SCOPED, with why");
			}
			(false, true) if has_subject => {
				problems.push(String::new() + table + " has a subject_id but is classified NOT_SUBJECT_SCOPED");
			}
			(true, _) if !has_subject => {
				problems.push(String::new() + table + " is in subject::SUBJECT_SCOPED_TABLES but has no subject_id");
			}
			_ => {}
		}
	}
	for table in scoped.union(&unscoped) {
		if !tables.iter().any(|existing| existing == table) {
			problems.push(String::from(*table) + " is classified but no migration creates it");
		}
	}

	assert!(problems.is_empty(), "{problems:#?}");
}

/// `SUBJECT_SCOPED_TABLES` as it stood when account deletion first shipped
/// (#395): what the oldest binary that serves `DELETE /auth/account` sweeps.
/// Never add to this: a table created since needs the trigger below instead.
const SWEPT_SINCE_ACCOUNT_DELETION: &[&str] = &[
	"account",
	"activity_outcome",
	"auth_session",
	"engagement_charge",
	"engagement_gate",
	"intervention_log",
	"passkey",
	"presence_leases",
	"push_subscriptions",
	"sessions",
];

/// docs/identity.md invariant 12: account deletion removes every
/// subject-scoped row on any binary that can run against this schema,
/// including one rolled back past the migration that made the table, which
/// `schema::drift` accepts as healthy. Such a binary still deletes the
/// `account` row, so a table newer than account deletion must leave with it
/// by a trigger `AFTER DELETE ON account` (Codex, #398).
#[tokio::test]
async fn every_table_newer_than_account_deletion_leaves_with_the_account() {
	let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
	MIGRATOR.run(&pool).await.unwrap();

	let triggers: Vec<String> = sqlx::query("SELECT sql FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'account'")
		.fetch_all(&pool)
		.await
		.unwrap()
		.iter()
		.map(|row| row.get::<String, _>("sql").split_whitespace().collect::<Vec<_>>().join(" "))
		.collect();
	let mut problems: Vec<String> = Vec::new();
	for (table, _) in SUBJECT_SCOPED_TABLES.iter().filter(|(table, _)| !SWEPT_SINCE_ACCOUNT_DELETION.contains(table)) {
		let statement = String::from("DELETE FROM ") + table + " WHERE subject_id = OLD.subject_id;";
		if !triggers.iter().any(|sql| sql.contains("AFTER DELETE ON account") && sql.contains(&statement)) {
			problems.push(String::from(*table) + " is newer than account deletion but no trigger AFTER DELETE ON account deletes its rows");
		}
	}
	assert!(problems.is_empty(), "{problems:#?}");

	// What the trigger text claims, done: an older binary's sweep, which
	// names `account` but not `learner_shelf`, still empties the shelf.
	for subject in ["gone", "stays"] {
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
			.bind(subject)
			.execute(&pool)
			.await
			.unwrap();
		sqlx::query("INSERT INTO learner_shelf (subject_id, activity_id, key, content_hash, saved_at, body) VALUES (?1, 'topik', 'k', 'h', 'now', '{}')")
			.bind(subject)
			.execute(&pool)
			.await
			.unwrap();
	}
	let mut tx = pool.begin().await.unwrap();
	for table in SWEPT_SINCE_ACCOUNT_DELETION {
		// Safe: `table` is from a constant list.
		sqlx::query(sqlx::AssertSqlSafe(String::from("DELETE FROM ") + table + " WHERE subject_id = ?1"))
			.bind("gone")
			.execute(&mut *tx)
			.await
			.unwrap();
	}
	tx.commit().await.unwrap();
	let kept = |subject: &'static str| {
		sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM learner_shelf WHERE subject_id = ?1")
			.bind(subject)
			.fetch_one(&pool)
	};
	assert_eq!(kept("gone").await.unwrap(), 0, "an older binary's account deletion left the shelf behind");
	assert_eq!(kept("stays").await.unwrap(), 1, "the trigger reached another subject's shelf");
}

/// docs/identity.md invariant 10: the auth tables hold what a sign-in needs
/// and nothing that would make a timeline of someone's use. A new column here
/// is a decision about what the server learns, so it fails until made. So is
/// one in `phone_running`, kept beside a pairing (invariant 44).
#[tokio::test]
async fn the_auth_tables_hold_exactly_their_listed_columns() {
	let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
	MIGRATOR.run(&pool).await.unwrap();

	for (table, expected) in [
		("account", &["subject_id", "user_handle", "pairing_scope"][..]),
		("passkey", &["credential_id", "subject_id", "passkey"][..]),
		// `kind`, `pairing_id`, `paired_on` (a UTC day, phones only) and
		// `label` (the name the owner typed for a phone): some-ui#3092, the
		// owner's call invariant 10 left open.
		("auth_session", &["token_hash", "subject_id", "expires_at", "kind", "pairing_id", "paired_on", "label"][..]),
		// The paired desk: no day it paired, no last-used time, no name.
		("desk_session", &["subject_id", "token_hash", "expires_at"][..]),
		// How each paired phone last said it is running (invariant 44): the
		// UTC day that last changed, the one it last said what was left on, and
		// a day for each kind that was; never a time.
		("phone_running", &["subject_id", "pairing_id", "body", "changed_on", "oldest", "opened_on"][..]),
	] {
		let columns: Vec<String> = sqlx::query("SELECT name FROM pragma_table_info(?) ORDER BY cid")
			.bind(table)
			.fetch_all(&pool)
			.await
			.unwrap()
			.iter()
			.map(|row| row.get("name"))
			.collect();
		assert_eq!(columns, expected, "{table}'s columns changed: say in docs/identity.md what the new one tells the server");
	}
}

/// The tables docs/identity.md's "What deleting an account erases" lists:
/// each backticked name in the second cell of a row of its table, and the
/// names listed more than once. The section ends at the next heading.
fn listed_as_erased(doc: &str) -> (BTreeSet<String>, Vec<String>) {
	let mut listed = BTreeSet::new();
	let mut twice = Vec::new();
	let section = doc.lines().skip_while(|line| *line != "### What deleting an account erases").skip(1);
	for line in section.take_while(|line| !line.starts_with('#')) {
		// `| Kind | Tables |` splits into " Kind ", " Tables " and "".
		let Some(tables) = line.strip_prefix('|').and_then(|row| row.split('|').nth(1)) else {
			continue;
		};
		// The text between each pair of backticks.
		for table in tables.split('`').skip(1).step_by(2) {
			if !listed.insert(table.to_owned()) {
				twice.push(table.to_owned());
			}
		}
	}
	(listed, twice)
}

/// Why `doc`'s list of what deleting an account erases does not match
/// `scoped`, or nothing when it does.
fn erasure_list_problems(doc: &str, scoped: &BTreeSet<&str>) -> Vec<String> {
	let (listed, twice) = listed_as_erased(doc);
	let mut problems: Vec<String> = Vec::new();
	if listed.is_empty() {
		problems.push(String::from("docs/identity.md lists no table under \"What deleting an account erases\""));
	}
	for table in scoped.iter().filter(|table| !listed.contains(**table)) {
		problems.push(String::from(*table) + " is subject-scoped but \"What deleting an account erases\" does not name it: say which kind the person is told it is");
	}
	for table in listed.iter().filter(|table| !scoped.contains(table.as_str())) {
		problems.push(table.clone() + " is listed under \"What deleting an account erases\" but is not in subject::SUBJECT_SCOPED_TABLES");
	}
	for table in &twice {
		problems.push(table.clone() + " is listed more than once under \"What deleting an account erases\"");
	}
	problems
}

/// docs/identity.md invariant 22: every subject-scoped table is named, once,
/// in the list of what deleting an account erases, the list the Account
/// screen's words follow (#452). A table added to `SUBJECT_SCOPED_TABLES`
/// fails here until the list says which kind it belongs to.
#[test]
fn every_subject_scoped_table_is_named_in_what_deleting_erases() {
	let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/identity.md")).unwrap();
	let scoped: BTreeSet<&str> = SUBJECT_SCOPED_TABLES.iter().map(|(table, _)| *table).collect();
	let problems = erasure_list_problems(&doc, &scoped);
	assert!(problems.is_empty(), "{problems:#?}");
}

/// The check above is only worth having if it can fail: a table the list
/// omits, one it invents and one it lists twice each do, and nothing else.
#[test]
fn the_erasure_list_check_fails_on_an_omission_an_invention_and_a_repeat() {
	let doc = "\
### What deleting an account erases

| Kind | Tables |
|---|---|
| Sessions | `sessions` |
| Sign-in | `account`, `passkey` |
| Sign-in again | `passkey`, `made_up` |

### The session

| Not | `in_the_section` |
";
	let scoped: BTreeSet<&str> = ["sessions", "account", "passkey", "left_off"].into_iter().collect();
	let problems = erasure_list_problems(doc, &scoped);
	assert_eq!(problems.len(), 3, "{problems:#?}");
	assert!(problems.iter().any(|problem| problem.starts_with("left_off is subject-scoped")));
	assert!(problems.iter().any(|problem| problem.starts_with("made_up is listed under")));
	assert!(problems.iter().any(|problem| problem.starts_with("passkey is listed more than once")));

	let scoped: BTreeSet<&str> = ["sessions", "account", "passkey", "made_up"].into_iter().collect();
	let fixed = doc.replace("`passkey`, `made_up`", "`made_up`");
	assert!(erasure_list_problems(&fixed, &scoped).is_empty());
	assert_eq!(
		erasure_list_problems("no section here", &scoped).len(),
		5,
		"no section lists nothing, so every table is unnamed"
	);
}

/// Every field of every event and span, rendered.
#[derive(Clone, Default)]
pub(crate) struct Captured(Arc<Mutex<Vec<String>>>);

impl Captured {
	pub(crate) fn lines(&self) -> Vec<String> {
		self.0.lock().unwrap().clone()
	}

	fn assert_no_address(&self, addresses: &[&str]) {
		let lines = self.lines();
		assert!(!lines.is_empty(), "nothing was captured, so nothing was checked");
		for line in &lines {
			for address in addresses {
				assert!(!line.contains(address), "{address} reached a log line: {line}");
			}
		}
	}
}

struct Render<'a>(&'a mut Vec<String>);

impl Visit for Render<'_> {
	fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
		let mut line = String::new();
		let _ = write!(line, "{}={value:?}", field.name());
		self.0.push(line);
	}

	fn record_str(&mut self, field: &Field, value: &str) {
		self.0.push(String::from(field.name()) + "=" + value);
	}
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Captured {
	fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
		let mut lines = Vec::new();
		event.record(&mut Render(&mut lines));
		self.0.lock().unwrap().extend(lines);
	}

	fn on_new_span(&self, attrs: &span::Attributes<'_>, _id: &span::Id, _ctx: Context<'_, S>) {
		let mut lines = Vec::new();
		attrs.record(&mut Render(&mut lines));
		self.0.lock().unwrap().extend(lines);
	}

	fn on_record(&self, _span: &span::Id, values: &span::Record<'_>, _ctx: Context<'_, S>) {
		let mut lines = Vec::new();
		values.record(&mut Render(&mut lines));
		self.0.lock().unwrap().extend(lines);
	}
}

/// Holds a capture open. Two dispatchers, not one: while exactly one is
/// registered, tracing-core decides a newly registered callsite's interest from
/// the *registering thread's* default dispatcher (`Rebuilder::JustOne`). A
/// parallel test on another thread, with no subscriber, would then cache that
/// callsite as never-enabled for every thread, and this capture would silently
/// see nothing. A second live dispatcher makes tracing-core ask all of them.
pub(crate) struct CaptureGuard {
	_default: tracing::subscriber::DefaultGuard,
	_second: tracing::Dispatch,
}

pub(crate) fn capture() -> (Captured, CaptureGuard) {
	capture_where(|_| true)
}

/// A capture of only what `keep` passes: the production subscriber's own
/// filters (`auth::loggable`), and not a test client's logging (a software
/// authenticator tracing the credential it made is not this server logging
/// it).
pub(crate) fn capture_where(keep: fn(&tracing::Metadata<'_>) -> bool) -> (Captured, CaptureGuard) {
	let captured = Captured::default();
	let layer = || captured.clone().with_filter(filter_fn(keep));
	let second = tracing::Dispatch::new(Registry::default().with(layer()));
	let guard = CaptureGuard {
		_default: tracing::subscriber::set_default(Registry::default().with(layer())),
		_second: second,
	};
	(captured, guard)
}

/// #372: this middleware logged `client_id = <ip>` on every rejection.
#[tokio::test]
#[allow(clippy::disallowed_methods)] // a throwaway test router, not a served route
async fn a_rate_limited_request_logs_no_address() {
	let (captured, _guard) = capture();
	let limiter = Arc::new(KeyedLimiter::new(
		Quota::per_period(std::num::NonZeroU32::MIN, std::time::Duration::from_secs(60)),
		MonotonicClock::new(),
	));
	let app = Router::new()
		.route("/", get(|| async { "ok" }))
		.layer(from_fn_with_state(limiter, rate_limit_middleware))
		.layer(MockConnectInfo(SocketAddr::from(([10, 1, 2, 3], 5555))));

	let first = app.clone().oneshot(Request::get("/").body(Body::empty()).unwrap()).await.unwrap();
	let second = app.oneshot(Request::get("/").body(Body::empty()).unwrap()).await.unwrap();

	assert_eq!(first.status(), StatusCode::OK);
	assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS, "sanity check: the rejection path ran");
	let lines = captured.lines();
	assert!(lines.iter().any(|line| line.contains("rate limit exceeded")), "{lines:#?}");
	// Without this the test passes vacuously: a harness whose connection
	// info never reaches the extractor logs `unknown-peer`, which contains no
	// address because it was never given one.
	assert!(
		lines.iter().any(|line| line.starts_with("peer=") && !line.contains(crate::net::UNKNOWN_PEER)),
		"the peer was not keyed from the connection info: {lines:#?}"
	);
	captured.assert_no_address(&["10.1.2.3"]);
}

/// #372: admission logged `addr = <ip:port>` and a `client_id` built from the
/// forwarded address.
#[tokio::test]
async fn admitting_a_websocket_connection_logs_no_address() {
	let (captured, _guard) = capture();
	let fsm = WebSocketFsm::new();
	let mut headers = HeaderMap::new();
	headers.insert("x-forwarded-for", "10.9.8.7".parse().unwrap());

	fsm
		.add_connection(&headers, &peer_key(SocketAddr::from(([10, 1, 2, 3], 5555))), &CancellationToken::new())
		.await
		.unwrap();

	assert!(
		captured.lines().iter().any(|line| line.contains("Connection added successfully")),
		"{:#?}",
		captured.lines()
	);
	captured.assert_no_address(&["10.1.2.3", "10.9.8.7"]);
}

/// Codex P2 on #374: admission is counted under the process-stable
/// `AdmissionKey` so a connection held across midnight still counts, which
/// makes that key linkable across days — so `ConnectionGuard` must never log
/// it. Acquire and release both log; neither may name the key or the address.
#[tokio::test]
async fn connection_admission_logs_neither_the_admission_key_nor_the_address() {
	let (captured, _guard) = capture();
	let guard = ws_conn_manager::ConnectionGuard::new();
	let addr = SocketAddr::from(([10, 1, 2, 3], 5555));
	let key = crate::net::admission_key(addr).into_string();

	let permits = [
		guard.acquire(key.clone()).await.unwrap(),
		guard.acquire(crate::net::admission_key(addr).into_string()).await.unwrap(),
	];
	assert_eq!(guard.active_per_client(&key), 2, "sanity check: both counted against one client");
	permits.into_iter().for_each(ws_conn_manager::ConnectionPermit::release);

	let lines = captured.lines();
	assert!(lines.iter().any(|line| line.contains("acquired active slot")), "{lines:#?}");
	for line in &lines {
		assert!(!line.contains(&key), "the admission key reached a log line: {line}");
	}
	captured.assert_no_address(&["10.1.2.3"]);
}
