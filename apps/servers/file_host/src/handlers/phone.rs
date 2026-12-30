//! Handler for `routes::phone`: what a paired phone says of how it is
//! running (paulgsc/some-ui#4345), kept by `auth_repo` beside its pairing.
//!
//! **What it holds of the person:** nothing they said or did. The app's
//! build, and counts by names from the code: how many records of each kind
//! wait or were refused, the day the oldest of each that waits began to, what the phone couldn't keep, which permissions are
//! off, how many failures the app has counted. [`parse`] refuses any other
//! field, so a word, an id or a title has nowhere to go (docs/identity.md
//! invariant 44).
//!
//! **A name home doesn't list is left out, not refused:** a phone newer than
//! home is when its report matters most. `leftOut` counts them, so the report
//! never reads as whole when it isn't. So that a phone's new name is listed
//! before a phone sends it, paulgsc/some-ui tests what it can send against a copy
//! of [`names`].

use crate::{
	auth::{cookie::SessionToken, now, AuthContext},
	handlers::auth::utc_day,
	subject::Paired,
	FileHostError,
};
use axum::{
	body::Bytes,
	extract::State,
	http::{HeaderMap, StatusCode},
};
use chrono::{NaiveDate, NaiveDateTime};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use tracing::instrument;

const SCHEMA: &str = "some-ui.phone-running/1";

/// The most bytes a report may be: every list full is well under it.
const BODY_CEILING: usize = 32 * 1024;
/// The most names one map or list may hold.
const MAX_NAMES: usize = 64;
const MAX_NAME_CHARS: usize = 40;
const MAX_COUNT: u32 = 1_000_000;
const MAX_USED_PERCENT: u32 = 1_000;

/// What a phone may count as waiting or refused. That is `HOME_KINDS`' keys
/// (paulgsc/some-ui `apps/www/src/lib/home-link/kinds.ts`) but `voiceNotes`,
/// which is counted by what each was said for ([`is_kind`]), plus one that
/// table lacks: `hunches`, the shop's that wait for `POST /phrases/lookup`. No phone
/// reports `conversations`, `feedVideos` or `ideaLists`, of which it keeps
/// none of its own, or `routineOpened`, which it can't tell home took.
const KINDS: [&str; 29] = [
	"aph",
	"appEvents",
	"clock",
	"conversations",
	"episodeNotes",
	"feedVideos",
	"hunches",
	"ideaLists",
	"ideas",
	"interviewWeekSends",
	"jobs",
	"korean",
	"leetype",
	"practiceSessions",
	"prompts",
	"quickfirePicks",
	"reflections",
	"roundLog",
	"routineOpened",
	"rustPastes",
	"rustRounds",
	"rustWeekSends",
	"sessionNotes",
	"shelf",
	"studioFriction",
	"studioSittings",
	"studioVideos",
	"studyNotes",
	"workSpans",
];

/// What a phone can say it didn't keep (paulgsc/some-ui
/// `packages/intent-kit/src/not-kept.ts`). A take is `take` whichever screen
/// it was said on: the phone names no screen here, and most screens' names
/// hold a dot, for which home would refuse the report ([`is_name`]).
const NOT_KEPT: [&str; 16] = [
	"choice",
	"drama",
	"dramaReview",
	"gameBite",
	"homeAddress",
	"opened",
	"readAloud",
	"shared",
	"stopEnd",
	"stopLapsed",
	"stopLeft",
	"stopReason",
	"take",
	"typingSpeed",
	"usage",
	"welcome",
];

/// The permissions the owner can turn off; the rest come with the install.
const PERMISSIONS: [&str; 4] = ["microphone", "nearby", "notifications", "usage"];

/// The kinds of failure the app counts (`IntentErrorKind`), never a failure's
/// words: every one it reports, a plugin's or a store's as much as a
/// request's, as a running total since it began counting.
const FAILURES: [&str; 4] = ["rejected", "unavailable", "unknown", "unreachable"];

/// Whether `name` is a kind of record a phone sends home: one of [`KINDS`],
/// or `voiceNotes:<of>` for each thing a voice note is said for.
fn is_kind(name: &str) -> bool {
	KINDS.contains(&name) || name.strip_prefix("voiceNotes:").is_some_and(|of| voice_repo::Of::named(of).is_some())
}

/// Every name home lists, by the part of a report it is for.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Names {
	/// What `waiting`, `refused` and `uncounted` may name ([`is_kind`]).
	kinds: Vec<String>,
	not_kept: [&'static str; NOT_KEPT.len()],
	off: [&'static str; PERMISSIONS.len()],
	failures: [&'static str; FAILURES.len()],
}

/// What `dump-phone-names` writes, for paulgsc/some-ui's test that home lists
/// every name a phone can send (paulgsc/server#1777).
#[must_use]
pub fn names() -> Names {
	let said_for = voice_repo::Of::ALL.into_iter().map(|of| String::from("voiceNotes:") + of.as_str());
	Names {
		kinds: KINDS.into_iter().map(String::from).chain(said_for).collect(),
		not_kept: NOT_KEPT,
		off: PERMISSIONS,
		failures: FAILURES,
	}
}

/// A field that may be `null` (the phone could not tell) but never missing.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(field: D) -> Result<Option<T>, D::Error> {
	Option::deserialize(field)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Told {
	schema: String,
	#[serde(deserialize_with = "present")]
	build: Option<String>,
	#[serde(deserialize_with = "present")]
	built_at: Option<String>,
	waiting: BTreeMap<String, u32>,
	/// Of each kind, the day the oldest that waits began to, where the phone
	/// knows it: said only once it has tried to send, so of what was left, and
	/// empty where nothing was. Missing, it hasn't tried since it last said, or
	/// is from before home kept it, and what it last said stands
	/// (paulgsc/some-ui#4582).
	#[serde(default)]
	oldest: Option<Oldest>,
	refused: BTreeMap<String, u32>,
	uncounted: BTreeSet<String>,
	room: Room,
	#[serde(deserialize_with = "present")]
	off: Option<BTreeSet<String>>,
	failures: BTreeMap<String, u32>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Room {
	/// How much of the app's own store is used; past its budget, over 100.
	#[serde(deserialize_with = "present")]
	used_percent: Option<u32>,
	/// What the phone couldn't keep since the app opened.
	not_kept: BTreeSet<String>,
}

/// A report as home keeps it and as `GET /auth/phones` answers it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
	build: Option<String>,
	built_at: Option<String>,
	waiting: BTreeMap<String, u32>,
	refused: BTreeMap<String, u32>,
	uncounted: BTreeSet<String>,
	room: Room,
	off: Option<BTreeSet<String>>,
	failures: BTreeMap<String, u32>,
	/// How many names home doesn't list were left out of the rest.
	#[serde(skip_serializing_if = "Option::is_none")]
	left_out: Option<usize>,
}

/// The day the oldest of each kind that waits began to, as `phone_running`
/// keeps it.
type Oldest = BTreeMap<String, String>;

type Problem = (&'static str, &'static str);

fn is_build(build: &str) -> bool {
	build.len() == 40 && build.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// A commit's time, UTC to the second, as `toISOString` without its milliseconds.
fn is_commit_time(at: &str) -> bool {
	const FORM: &str = "%Y-%m-%dT%H:%M:%SZ";
	// The length too: chrono reads a year of any width, signed.
	at.len() == 20 && NaiveDateTime::parse_from_str(at, FORM).is_ok_and(|read| read.format(FORM).to_string() == at)
}

/// A day, `YYYY-MM-DD`: never a time.
fn is_day(day: &str) -> bool {
	const FORM: &str = "%Y-%m-%d";
	day.len() == 10 && NaiveDate::parse_from_str(day, FORM).is_ok_and(|read| read.format(FORM).to_string() == day)
}

/// A name from the app's code: no space or digit, so none for a sentence.
fn is_name(name: &str) -> bool {
	!name.is_empty() && name.len() <= MAX_NAME_CHARS && name.bytes().all(|byte| byte.is_ascii_alphabetic() || matches!(byte, b':' | b'-'))
}

fn names_problem<'a>(names: impl ExactSizeIterator<Item = &'a String>) -> bool {
	names.len() > MAX_NAMES || names.into_iter().any(|name| !is_name(name))
}

/// The report `body` holds, as home keeps it, and what was left once the phone
/// had tried to send, if it says; or what is wrong with it.
fn parse(body: &[u8]) -> Result<(Kept, Option<Oldest>), Vec<Problem>> {
	const NAMES: &str = "at most 64 names from the app's code, each 1 to 40 letters, `:` or `-`";
	if body.len() > BODY_CEILING {
		return Err(vec![("body", "at most 32 KiB")]);
	}
	// serde's own words can quote the body, so they are not passed on.
	let mut told: Told = match serde_json::from_slice(body) {
		Ok(told) => told,
		Err(err) if err.is_data() => return Err(vec![("body", "must hold every field of a phone's report, each of its type, and no other")]),
		Err(_unreadable) => return Err(vec![("body", "must be JSON")]),
	};
	let mut problems = Vec::new();
	if told.schema != SCHEMA {
		problems.push(("schema", "must be `some-ui.phone-running/1`"));
	}
	if told.build.as_deref().is_some_and(|build| !is_build(build)) {
		problems.push(("build", "must be the build's commit, its 40 lowercase hex digits, or null"));
	}
	if told.built_at.as_deref().is_some_and(|at| !is_commit_time(at)) {
		problems.push(("builtAt", "must be the commit's time, `YYYY-MM-DDTHH:MM:SSZ`, or null"));
	}
	if told.room.used_percent.is_some_and(|used| used > MAX_USED_PERCENT) {
		problems.push(("room", "usedPercent must be at most 1000"));
	}
	for (field, counts) in [("waiting", &told.waiting), ("refused", &told.refused), ("failures", &told.failures)] {
		if names_problem(counts.keys()) {
			problems.push((field, NAMES));
		}
		if counts.values().any(|&count| count > MAX_COUNT) {
			problems.push((field, "each count at most 1000000"));
		}
	}
	if told.oldest.as_ref().is_some_and(|oldest| names_problem(oldest.keys())) {
		problems.push(("oldest", NAMES));
	}
	if told.oldest.iter().flat_map(BTreeMap::values).any(|day| !is_day(day)) {
		problems.push(("oldest", "each a day, `YYYY-MM-DD`"));
	}
	for (field, names) in [("uncounted", Some(&told.uncounted)), ("room", Some(&told.room.not_kept)), ("off", told.off.as_ref())] {
		if names.is_some_and(|names| names_problem(names.iter())) {
			problems.push((field, NAMES));
		}
	}
	if !problems.is_empty() {
		return Err(problems);
	}

	let mut left_out = 0;
	let mut known = |listed: bool| {
		left_out += usize::from(!listed);
		listed
	};
	told.waiting.retain(|name, count| *count > 0 && known(is_kind(name)));
	told.refused.retain(|name, count| *count > 0 && known(is_kind(name)));
	told.failures.retain(|name, count| *count > 0 && known(FAILURES.contains(&name.as_str())));
	told.uncounted.retain(|name| known(is_kind(name)));
	// One of nothing that waits says nothing; one the phone can't count now may
	// still wait. A name home doesn't list is already counted there, so a report
	// that says what was left differs in nothing else from one that doesn't.
	if let Some(oldest) = &mut told.oldest {
		oldest.retain(|name, _| told.waiting.contains_key(name) || told.uncounted.contains(name));
	}
	told.room.not_kept.retain(|name| known(NOT_KEPT.contains(&name.as_str())));
	if let Some(off) = &mut told.off {
		off.retain(|name| known(PERMISSIONS.contains(&name.as_str())));
	}
	let kept = Kept {
		build: told.build,
		built_at: told.built_at,
		waiting: told.waiting,
		refused: told.refused,
		uncounted: told.uncounted,
		room: told.room,
		off: told.off,
		failures: told.failures,
		left_out: (left_out > 0).then_some(left_out),
	};
	Ok((kept, told.oldest))
}

/// `PUT /phone/running`: how this phone is running, written over what it said
/// before. The day it changed moves only when what it says does. What was left
/// after a try to send moves the day the app was last opened there to today, by
/// home's clock, since a phone tells only with the app in front.
///
/// # Errors
/// 401 without a session, or when the phone was signed out meanwhile; 403
/// for a browser's session; 422 naming what is wrong; 500 for a storage
/// failure.
#[instrument(name = "phone_running_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_running(_paired: Paired, State(auth): State<AuthContext>, headers: HeaderMap, body: Bytes) -> Result<StatusCode, FileHostError> {
	let (kept, oldest) = parse(&body).map_err(FileHostError::unprocessable_entity)?;
	let (token, carrier) = SessionToken::from_headers(&headers).ok_or(FileHostError::Unauthorized)?;
	let kept = serde_json::to_value(&kept)?.to_string();
	let oldest = oldest.map(serde_json::to_value).transpose()?.map(|days| days.to_string());
	if auth.repository().tell_running(&token.hash(carrier), &kept, oldest.as_deref(), &utc_day(now())).await? {
		Ok(StatusCode::NO_CONTENT)
	} else {
		Err(FileHostError::Unauthorized)
	}
}

#[cfg(test)]
mod tests {
	use super::{names, parse, BODY_CEILING, KINDS};
	use crate::auth::{
		cookie::{Carrier, SessionToken},
		now, AuthContext,
	};
	use auth_repo::NewPhone;
	use axum::{
		body::Body,
		http::{header::AUTHORIZATION, header::COOKIE, Method, Request, StatusCode},
		Router,
	};
	use serde_json::{json, Value};
	use sqlx::sqlite::SqlitePoolOptions;
	use tower::ServiceExt;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const B: &str = "subject-b";

	async fn auth() -> AuthContext {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		for subject in [A, B] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
				.bind(subject)
				.bind(subject.as_bytes())
				.execute(&pool)
				.await
				.unwrap();
		}
		AuthContext::for_tests(pool, 100)
	}

	/// A phone of `subject`'s, paired as `id`, and its bearer header.
	async fn phone(auth: &AuthContext, subject: &str, id: u8) -> String {
		let (token, now) = (SessionToken::mint(), now());
		let phone = NewPhone {
			token_hash: &token.hash(Carrier::Bearer),
			pairing_id: &[id; 16],
			paired_on: "2026-12-24",
			label: None,
			scope: &[9; 16],
		};
		auth.repository().pair_phone(subject, &phone, now + 3_600, now).await.unwrap();
		String::from("Bearer ") + &token.encoded()
	}

	/// A browser of `subject`'s: its cookie header.
	async fn browser(auth: &AuthContext, subject: &str) -> String {
		let (token, now) = (SessionToken::mint(), now());
		assert!(auth.repository().create_session(&token.hash(Carrier::Cookie), subject, now + 3_600, now).await.unwrap());
		String::from("__Host-session=") + &token.encoded()
	}

	async fn send(auth: &AuthContext, request: Request<Body>) -> (StatusCode, Value) {
		let app: Router = crate::routes::phone::phone()
			.into_table_router()
			.merge(crate::routes::auth::auth().into_table_router())
			.with_state(auth.clone());
		let response = app.oneshot(request).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() })
	}

	async fn tell(auth: &AuthContext, phone: &str, body: &Value) -> (StatusCode, Value) {
		let request = Request::builder().method(Method::PUT).uri("/phone/running").header(AUTHORIZATION, phone);
		send(auth, request.body(Body::from(body.to_string())).unwrap()).await
	}

	/// What `cookie`'s owner reads of each of their phones' `running`.
	async fn listed(auth: &AuthContext, cookie: &str) -> Vec<Value> {
		let request = Request::builder().uri("/auth/phones").header(COOKIE, cookie).body(Body::empty()).unwrap();
		let (status, body) = send(auth, request).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		body["phones"].as_array().unwrap().iter().map(|phone| phone["running"].clone()).collect()
	}

	fn report() -> Value {
		json!({
			"schema": "some-ui.phone-running/1",
			"build": "7b1e9dfa".repeat(5),
			"builtAt": "2026-12-24T02:40:49Z",
			"waiting": { "voiceNotes:studio": 3, "clock": 1 },
			"oldest": { "clock": "2026-12-22" },
			"refused": { "appEvents": 2 },
			"uncounted": ["voiceNotes:soundbite"],
			"room": { "usedPercent": 110, "notKept": ["gameBite", "take", "usage"] },
			"off": ["microphone"],
			"failures": { "unreachable": 40 }
		})
	}

	/// What home keeps of `sent`, as one: the report and what was left.
	fn joined(sent: &Value) -> Value {
		let (kept, oldest) = parse(sent.to_string().as_bytes()).unwrap();
		let mut kept = serde_json::to_value(kept).unwrap();
		if let Some(oldest) = oldest {
			kept["oldest"] = json!(oldest);
		}
		kept
	}

	/// A phone's report is what the owner reads beside that phone, written over
	/// by its next one, and no other account's.
	#[tokio::test]
	async fn a_phones_report_is_kept_beside_its_pairing_and_written_over() {
		let auth = auth().await;
		let (first, second, other) = (phone(&auth, A, 1).await, phone(&auth, A, 2).await, phone(&auth, B, 1).await);
		let (owner, stranger) = (browser(&auth, A).await, browser(&auth, B).await);
		assert_eq!(listed(&auth, &owner).await, [Value::Null, Value::Null], "none until a phone tells");

		assert_eq!(tell(&auth, &first, &report()).await, (StatusCode::NO_CONTENT, Value::Null));
		let mut quiet = report();
		quiet["waiting"] = json!({});
		quiet.as_object_mut().unwrap().remove("oldest");
		quiet["build"] = Value::Null;
		quiet["builtAt"] = Value::Null;
		quiet["off"] = Value::Null;
		quiet["room"]["usedPercent"] = Value::Null;
		assert_eq!(tell(&auth, &second, &quiet).await.0, StatusCode::NO_CONTENT);

		let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
		let kept = |mut sent: Value| {
			sent.as_object_mut().unwrap().remove("schema");
			sent["changedOn"] = json!(today);
			if sent.get("oldest").is_some() {
				sent["openedOn"] = json!(today);
			}
			sent
		};
		let read = listed(&auth, &owner).await;
		assert_eq!(read.len(), 2);
		assert!(read.contains(&kept(report())) && read.contains(&kept(quiet.clone())), "{read:?}");
		assert_eq!(listed(&auth, &stranger).await, [Value::Null], "the same pairing id on another account is another phone");

		// Told before it tried to send: what was left after the last try stands.
		assert_eq!(tell(&auth, &first, &quiet).await.0, StatusCode::NO_CONTENT);
		let mut stands = quiet.clone();
		stands["oldest"] = report()["oldest"].clone();
		let read = listed(&auth, &owner).await;
		assert!(read.contains(&kept(stands)) && read.contains(&kept(quiet.clone())), "{read:?}");
		let mut empty = quiet.clone();
		empty["oldest"] = json!({});
		assert_eq!(tell(&auth, &first, &empty).await.0, StatusCode::NO_CONTENT);
		assert_eq!(listed(&auth, &owner).await, [kept(empty), kept(quiet)], "written over");
		assert_eq!(tell(&auth, &other, &report()).await.0, StatusCode::NO_CONTENT);
	}

	/// Only a paired phone tells, and only while it is paired.
	#[tokio::test]
	async fn only_a_paired_phone_tells() {
		let auth = auth().await;
		let phone = phone(&auth, A, 1).await;
		let ask = || Request::builder().method(Method::PUT).uri("/phone/running");
		let body = || Body::from(report().to_string());
		assert_eq!(send(&auth, ask().body(body()).unwrap()).await.0, StatusCode::UNAUTHORIZED);
		let cookie = browser(&auth, A).await;
		let browsers = ask().header(COOKIE, &cookie).header("sec-fetch-site", "same-origin").body(body()).unwrap();
		assert_eq!(send(&auth, browsers).await.0, StatusCode::FORBIDDEN);
		assert_eq!(tell(&auth, &phone, &report()).await.0, StatusCode::NO_CONTENT);
		assert!(auth.repository().end_phone(A, &[1; 16], now()).await.unwrap());
		assert_eq!(tell(&auth, &phone, &report()).await.0, StatusCode::UNAUTHORIZED);
	}

	/// Home keeps what it lists: a name it doesn't know is left out and
	/// counted, wherever it is, and a zero says nothing.
	#[test]
	fn a_name_home_does_not_list_is_left_out_and_counted() {
		let mut newer = report();
		newer["waiting"] = json!({ "clock": 1, "dreams": 4, "voiceNotes:dream": 1, "voiceNotes": 2, "jobs": 0, "later": 0 });
		newer["oldest"] = json!({ "clock": "2026-12-22", "dreams": "2026-12-22", "jobs": "2026-12-22", "shelf": "2026-12-21" });
		newer["refused"] = json!({ "dreams": 1 });
		newer["uncounted"] = json!(["dreams", "shelf", "shelf"]);
		newer["room"]["notKept"] = json!(["dreams", "usage"]);
		newer["off"] = json!(["camera"]);
		newer["failures"] = json!({ "melted": 1, "unknown": 1 });
		let kept = joined(&newer);
		assert_eq!(
			kept,
			json!({
				"build": report()["build"], "builtAt": "2026-12-24T02:40:49Z",
				"waiting": { "clock": 1 }, "oldest": { "clock": "2026-12-22", "shelf": "2026-12-21" }, "refused": {}, "uncounted": ["shelf"],
				"room": { "usedPercent": 110, "notKept": ["usage"] },
				"off": [], "failures": { "unknown": 1 }, "leftOut": 8
			})
		);
	}

	/// paulgsc/server#1777: every name the dump gives is one home keeps, in
	/// each part of a report it is for, so some-ui's copy never vouches for one
	/// home would leave out.
	#[test]
	fn every_name_the_dump_gives_is_kept() {
		let names = serde_json::to_value(names()).unwrap();
		let counted = |list: &str| -> Value {
			let names = names[list].as_array().unwrap().iter();
			names.map(|name| (name.as_str().unwrap().to_owned(), json!(1))).collect::<serde_json::Map<_, _>>().into()
		};
		let dated = |list: &str| -> Value {
			let names = names[list].as_array().unwrap().iter();
			names
				.map(|name| (name.as_str().unwrap().to_owned(), json!("2026-12-22")))
				.collect::<serde_json::Map<_, _>>()
				.into()
		};
		let sorted = |list: &str| -> Value {
			let mut names: Vec<&str> = names[list].as_array().unwrap().iter().map(|name| name.as_str().unwrap()).collect();
			names.sort_unstable();
			json!(names)
		};
		let kinds = names["kinds"].as_array().unwrap();
		assert_eq!(kinds.len(), KINDS.len() + voice_repo::Of::ALL.len(), "every kind, and every thing a voice note is said for");
		assert!(KINDS.iter().all(|kind| kinds.contains(&json!(kind))) && kinds.contains(&json!("voiceNotes:studio")));
		let mut every = report();
		for (field, value) in [
			("waiting", counted("kinds")),
			("oldest", dated("kinds")),
			("refused", counted("kinds")),
			("uncounted", sorted("kinds")),
			("off", sorted("off")),
			("failures", counted("failures")),
		] {
			every[field] = value;
		}
		every["room"]["notKept"] = sorted("notKept");
		let kept = joined(&every);
		every.as_object_mut().unwrap().remove("schema");
		assert_eq!(kept, every);
	}

	/// Nothing but the report's own fields is kept: a word, an id or a title
	/// is refused wherever it is put, and the refusal never says it back.
	#[test]
	fn a_report_that_holds_anything_else_is_refused() {
		let fields = |body: &Value| -> Vec<&str> { parse(body.to_string().as_bytes()).unwrap_err().into_iter().map(|(field, _)| field).collect() };
		for key in report().as_object().unwrap().keys() {
			let mut missing = report();
			missing.as_object_mut().unwrap().remove(key);
			if key == "oldest" {
				assert!(parse(missing.to_string().as_bytes()).is_ok(), "a phone from before home kept it");
				continue;
			}
			assert_eq!(fields(&missing), ["body"], "without {key}");
		}
		for key in ["usedPercent", "notKept"] {
			let mut missing = report();
			missing["room"].as_object_mut().unwrap().remove(key);
			assert_eq!(fields(&missing), ["body"], "without room's {key}");
		}
		for (path, value, field) in [
			("/title", json!("my secret"), "body"),
			("/room/model", json!("Pixel"), "body"),
			("/waiting", json!({ "clock": "three" }), "body"),
			("/waiting", json!({ "clock": -1 }), "body"),
			("/off", json!([{ "why": "tired" }]), "body"),
			("/schema", json!("some-ui.phone-running/2"), "schema"),
			("/build", json!(""), "build"),
			("/build", json!("7B1E9DFA".repeat(5)), "build"),
			("/builtAt", json!("2026-12-24"), "builtAt"),
			("/builtAt", json!("+12026-12-24T02:40:49Z"), "builtAt"),
			("/builtAt", json!("2026-12-24T02:40:49.000Z"), "builtAt"),
			("/builtAt", json!("2026-02-30T00:00:00Z"), "builtAt"),
			("/waiting", json!({ "clock": 1_000_001 }), "waiting"),
			("/refused", json!({ "a take of mine": 1 }), "refused"),
			("/oldest", json!({ "clock": "2026-12-22T01:00:00Z" }), "oldest"),
			("/oldest", json!({ "clock": "2026-02-30" }), "oldest"),
			("/oldest", json!({ "clock": "my secret" }), "oldest"),
			("/oldest", json!({ "a take of mine": "2026-12-22" }), "oldest"),
			("/oldest", json!({ "clock": 20_261_222 }), "body"),
			("/openedOn", json!("2026-12-22"), "body"),
			("/failures", json!({ "x".repeat(41): 1 }), "failures"),
			("/uncounted", json!(["note-7"]), "uncounted"),
			("/room/usedPercent", json!(1_001), "room"),
			("/room/notKept", json!([""]), "room"),
			(
				"/off",
				json!((0..65_u8).map(|n| "x".repeat(usize::from(n % 33) + 1) + if n > 32 { "y" } else { "" }).collect::<Vec<_>>()),
				"off",
			),
		] {
			let mut wrong = report();
			let (parent, key) = path.rsplit_once('/').unwrap();
			wrong.pointer_mut(parent).unwrap()[key] = value;
			assert_eq!(fields(&wrong), [field], "{path}: {wrong}");
		}
		assert_eq!(parse(b"{").unwrap_err(), [("body", "must be JSON")]);
		assert_eq!(parse(&vec![b' '; BODY_CEILING + 1]).unwrap_err()[0].0, "body");
	}
}
