//! The owner's desk (paulgsc/some-ui#4659, RR42; #4660, RR43): a week as the
//! desk may read it, and the work it measured.
//!
//! **What may leave is listed, never what may not.** [`view`] reads a week
//! into the fields below and writes those, so a field a later format adds
//! stays home until someone adds it here. A ticket's `expect` and `ran`, which
//! say what its own program does, are not here: which option is best is
//! written only after the deadline (RR18). An exercise's are: they are the
//! page's answer key (paulgsc/some-ui C3133).
//!
//! **A stretch is a fact, written once** ([`keep`]): the same one again
//! changes nothing, another under its id is refused. It is never open, so it
//! may overlap a span the phone's tracker kept ([`crate::work_span`]); who
//! adds them up counts an overlap once.

use crate::round::Problem;
use crate::sent::{is_instant, json_object, SKEW_MINUTES};
use crate::week::{is_ticket_key, is_week_id, ACADEMY_MAX, WEEK_SCHEMA_V2};
use crate::work_span::is_span_id;
use crate::Change;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqliteConnection;

/// The desk view's own tag, which the page checks.
pub const DESK_WEEK_SCHEMA: &str = "some-ui.rust-desk-week/1";

/// The most bytes a stretch may hold.
pub const STRETCH_CEILING: usize = 1024;

/// The longest stretch, a day.
const MOST_SECONDS: i64 = 86_400;

/// The most runs a stretch may name, and the most characters its moment.
///
/// A stretch can't be corrected once kept, and the phone reads every one of
/// its week, so each fact is bounded. An instant to the nanosecond with its
/// offset is 35 characters; more would carry something else.
const MOST_RUNS: i64 = 10_000;
const AT_MOST_CHARS: usize = 35;

/// The most stretches a week may hold: more than a week of ten-minute gaps.
pub const WEEK_MOST: i64 = 1_000;

/// [`StretchError::Full`]'s words, for the `409`.
pub const STRETCH_FULL: &str = "this week holds the most stretches it may";

/// [`StretchError::Rewritten`]'s words, for the `409`.
pub const STRETCH_REWRITTEN: &str = "home holds another stretch under this id; a stretch is written once, so send it as it was";

/// A week as the desk may read it.
#[derive(Debug, Deserialize, Serialize)]
pub struct DeskWeek {
	schema: String,
	id: String,
	opens: String,
	due: String,
	role: String,
	audience: String,
	story: String,
	sla: Vec<Sla>,
	tickets: Vec<Ticket>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Sla {
	id: String,
	what: String,
	target: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Ticket {
	id: String,
	#[serde(default = "rust")]
	language: String,
	title: String,
	spec: String,
	figures: Vec<Figure>,
	forks: Vec<Fork>,
	program: String,
	#[serde(default)]
	code: Vec<Code>,
	#[serde(default)]
	readings: Vec<Reading>,
	academy: Vec<Item>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Figure {
	id: String,
	text: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Fork {
	question: String,
	options: Vec<ForkOption>,
}

#[derive(Debug, Deserialize, Serialize)]
struct ForkOption {
	id: String,
	recommended: bool,
	decision: String,
	why: String,
	model: Model,
	cites: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Model {
	name: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Code {
	repo: String,
	commit: String,
	path: String,
	lines: Vec<u32>,
	text: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Reading {
	what: String,
	part: String,
	why: String,
	minutes: u32,
	url: String,
}

/// What every exercise holds, and its kind's own part.
#[derive(Debug, Deserialize, Serialize)]
struct Item {
	title: String,
	why: String,
	forks: Vec<u32>,
	keywords: Vec<String>,
	clarity: Vec<String>,
	#[serde(flatten)]
	kind: Kind,
}

/// `kind` is left out of a starter written before RR38, so [`view`] puts it.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Kind {
	Starter {
		#[serde(default = "rust")]
		language: String,
		starter: String,
		tries: Vec<String>,
		expect: Expect,
	},
	Tour {
		decision: String,
		stops: Vec<Stop>,
	},
	WhatIf {
		repo: String,
		base: String,
		patch: String,
		question: String,
		run: String,
		ran: Ran,
	},
}

#[derive(Debug, Deserialize, Serialize)]
struct Stop {
	says: String,
	code: Code,
}

/// What an exercise's program does as given.
#[derive(Debug, Deserialize, Serialize)]
struct Expect {
	outcome: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	code: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	stdout: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Ran {
	status: i64,
	tail: String,
}

fn rust() -> String {
	String::from("rust")
}

/// `body`, a `/2` week as home keeps it, as the desk may read it.
///
/// `None` for a `/1` week, which has no exercises.
///
/// # Errors
/// A `/2` week that lacks one of the fields the desk reads.
pub fn view(body: &[u8]) -> Result<Option<DeskWeek>, serde_json::Error> {
	let mut week: Value = serde_json::from_slice(body)?;
	if week.get("schema").and_then(Value::as_str) != Some(WEEK_SCHEMA_V2) {
		return Ok(None);
	}
	for ticket in week.get_mut("tickets").and_then(Value::as_array_mut).into_iter().flatten() {
		for item in ticket.get_mut("academy").and_then(Value::as_array_mut).into_iter().flatten() {
			if let Some(item) = item.as_object_mut() {
				item.entry("kind").or_insert_with(|| Value::from("starter"));
			}
		}
	}
	let mut week: DeskWeek = serde_json::from_value(week)?;
	DESK_WEEK_SCHEMA.clone_into(&mut week.schema);
	Ok(Some(week))
}

/// A stretch of work, as the desk sends it. Any other field is refused, so
/// nothing typed at the desk can ride along.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewStretch {
	pub id: String,
	pub week: String,
	pub ticket: String,
	pub exercise: i64,
	/// When it began (RFC 3339).
	pub at: String,
	pub seconds: i64,
	pub runs: i64,
	pub done: bool,
}

/// A stretch as home keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Stretch {
	pub id: String,
	pub week: String,
	pub ticket: String,
	pub exercise: i64,
	pub at: String,
	pub seconds: i64,
	pub runs: i64,
	pub done: bool,
	pub kept_at: String,
}

/// Why a stretch was not stored. Nothing was written.
#[derive(Debug)]
pub enum StretchError {
	/// Another stretch under the same id.
	Rewritten,
	/// The week holds [`WEEK_MOST`].
	Full,
	Storage(sqlx::Error),
}

impl From<sqlx::Error> for StretchError {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err)
	}
}

/// Read `body` as a stretch, with home's clock at `now`, or say every problem
/// found.
///
/// # Errors
/// Each [`Problem`], by its field.
pub fn read(body: &[u8], now: &str) -> Result<NewStretch, Vec<Problem>> {
	let value = json_object(body, STRETCH_CEILING, "is larger than a stretch may be")?;
	let Ok(new) = serde_json::from_value::<NewStretch>(value) else {
		return Err(vec![(
			String::from("body"),
			"must be a stretch: id, week, ticket, exercise, at, seconds, runs and done, and nothing else",
		)]);
	};
	let mut problems: Vec<Problem> = Vec::new();
	let mut check = |ok: bool, field: &str, why| {
		if !ok {
			problems.push((field.to_owned(), why));
		}
	};
	check(is_span_id(&new.id), "id", "must be a UUID in lower case");
	check(is_week_id(&new.week), "week", "must be an ISO year and week, like 2026-w47");
	check(is_ticket_key(&new.ticket), "ticket", "must be a key like TB-101");
	check(
		usize::try_from(new.exercise).is_ok_and(|n| (1..=ACADEMY_MAX).contains(&n)),
		"exercise",
		"must be a number from 1 to 8",
	);
	check(new.at.len() <= AT_MOST_CHARS && is_instant(&new.at), "at", "must be an RFC 3339 instant");
	check(!ends_ahead(&new, now), "at", "ends ahead of home's clock");
	check((0..=MOST_SECONDS).contains(&new.seconds), "seconds", "must be 0 to a day");
	check((0..=MOST_RUNS).contains(&new.runs), "runs", "must be 0 to 10000");
	check(!new.done || new.runs > 0, "done", "needs a run");
	if problems.is_empty() {
		Ok(new)
	} else {
		Err(problems)
	}
}

/// Whether `new` ends more than a few minutes past `now`: one is sent only
/// once it has ended. By how long ago it began, since a sum of the two could
/// pass the last year an instant is written with.
fn ends_ahead(new: &NewStretch, now: &str) -> bool {
	let (Ok(at), Ok(now)) = (chrono::DateTime::parse_from_rfc3339(&new.at), chrono::DateTime::parse_from_rfc3339(now)) else {
		return false;
	};
	let seconds = chrono::Duration::seconds(new.seconds.clamp(0, MOST_SECONDS));
	now.signed_duration_since(at) + chrono::Duration::minutes(SKEW_MINUTES) < seconds
}

const COLUMNS: &str = "SELECT stretch_id AS id, week_id AS week, ticket, exercise, at, seconds, runs, done, kept_at FROM rust_desk_stretch WHERE subject_id = ?1";

/// Keep `new` for `subject`, or nothing when the same one is held.
///
/// # Errors
/// [`StretchError::Rewritten`] for another stretch under its id and
/// [`StretchError::Full`] past [`WEEK_MOST`], each writing nothing;
/// [`StretchError::Storage`] for any `sqlx` failure.
pub async fn keep(conn: &mut SqliteConnection, subject: &str, new: &NewStretch, now: &str) -> Result<(Change, Stretch), StretchError> {
	let added = sqlx::query(
		"INSERT INTO rust_desk_stretch (subject_id, stretch_id, week_id, ticket, exercise, at, seconds, runs, done, kept_at)
		 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10
		 WHERE (SELECT COUNT(*) FROM rust_desk_stretch WHERE subject_id = ?1 AND week_id = ?3) < ?11
		 ON CONFLICT (subject_id, stretch_id) DO NOTHING",
	)
	.bind(subject)
	.bind(&new.id)
	.bind(&new.week)
	.bind(&new.ticket)
	.bind(new.exercise)
	.bind(&new.at)
	.bind(new.seconds)
	.bind(new.runs)
	.bind(new.done)
	.bind(now)
	.bind(WEEK_MOST)
	.execute(&mut *conn)
	.await?
	.rows_affected();
	let one = String::from(COLUMNS) + " AND stretch_id = ?2";
	let held: Option<Stretch> = sqlx::query_as(sqlx::AssertSqlSafe(one)).bind(subject).bind(&new.id).fetch_optional(&mut *conn).await?;
	let Some(held) = held else {
		return Err(StretchError::Full);
	};
	if added == 1 {
		return Ok((Change::Added, held));
	}
	let same = (&held.week, &held.ticket, held.exercise, &held.at, held.seconds, held.runs, held.done)
		== (&new.week, &new.ticket, new.exercise, &new.at, new.seconds, new.runs, new.done);
	if same {
		Ok((Change::Unchanged, held))
	} else {
		Err(StretchError::Rewritten)
	}
}

/// `subject`'s stretches of `week`, in the order they began.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn week_stretches(conn: &mut SqliteConnection, subject: &str, week: &str) -> Result<Vec<Stretch>, sqlx::Error> {
	let all = String::from(COLUMNS) + " AND week_id = ?2";
	let mut held: Vec<Stretch> = sqlx::query_as(sqlx::AssertSqlSafe(all)).bind(subject).bind(week).fetch_all(&mut *conn).await?;
	held.sort_by(|a, b| (crate::time_order_key(&a.at), &a.id).cmp(&(crate::time_order_key(&b.at), &b.id)));
	Ok(held)
}

#[cfg(test)]
mod tests {
	use super::{keep, read, view, week_stretches, StretchError};
	use crate::Change;
	use serde_json::{json, Value};
	use sqlx::sqlite::SqlitePoolOptions;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const NOW: &str = "2027-01-12T12:00:00.000Z";
	const ONE: &str = "11111111-1111-4111-8111-111111111111";
	const TWO: &str = "22222222-2222-4222-8222-222222222222";

	fn stretch() -> Value {
		json!({ "id": ONE, "week": "2027-w02", "ticket": "TB-101", "exercise": 1, "at": "2027-01-12T10:00:00Z", "seconds": 900, "runs": 4, "done": true })
	}

	/// The week some-ui's parser takes, with something no list names put in
	/// every object of it: none of that leaves, nor a ticket's own answer.
	#[test]
	fn the_desk_reads_only_what_is_listed() {
		fn marked(value: &mut Value) {
			match value {
				Value::Object(map) => {
					map.values_mut().for_each(marked);
					map.insert(String::from("unlisted"), Value::from("STAYS HOME"));
				}
				Value::Array(items) => items.iter_mut().for_each(marked),
				_ => {}
			}
		}
		let mut week: Value = serde_json::from_str(include_str!("../testdata/rust-week-2026-w47.json")).unwrap();
		marked(&mut week);
		for ticket in week["tickets"].as_array_mut().unwrap() {
			ticket["expect"] = json!({ "outcome": "compile-error", "code": "THE ANSWER" });
			ticket["ran"] = json!("THE ANSWER");
			ticket["best"] = json!("THE ANSWER");
		}
		let seen = serde_json::to_value(view(week.to_string().as_bytes()).unwrap().unwrap()).unwrap();
		let text = seen.to_string();
		assert!(!text.contains("STAYS HOME") && !text.contains("THE ANSWER"), "{text}");
		assert_eq!(seen["schema"], "some-ui.rust-desk-week/1");
		assert_eq!(seen["tickets"][0]["language"], "rust");
		assert_eq!(seen["tickets"][0]["academy"][0]["kind"], "starter");
		assert_eq!(seen["tickets"][0]["program"], week["tickets"][0]["program"]);
		assert_eq!(seen["tickets"][0]["academy"][0]["starter"], week["tickets"][0]["academy"][0]["starter"]);
		assert_eq!(
			seen["tickets"][0]["academy"][0]["expect"]["outcome"], week["tickets"][0]["academy"][0]["expect"]["outcome"],
			"an exercise's is the page's answer key"
		);
	}

	/// Each kind of exercise keeps its own part, and a `/1` week has none.
	#[test]
	fn every_kind_of_exercise_is_read() {
		let mut week: Value = serde_json::from_str(include_str!("../testdata/rust-week-2026-w47.json")).unwrap();
		let common = json!({ "title": "t", "why": "w", "forks": [1], "tests": [], "keywords": ["k"], "clarity": ["c"] });
		let code = json!({ "repo": "server", "commit": "a", "path": "p", "lines": [1, 2], "text": "x" });
		let with = |part: Value| {
			let mut item = common.clone();
			item.as_object_mut().unwrap().extend(part.as_object().unwrap().clone());
			item
		};
		week["tickets"][0]["academy"] = json!([
			with(json!({ "kind": "tour", "decision": "C1", "stops": [{ "says": "s", "code": code }] })),
			with(json!({ "kind": "whatIf", "name": "n", "repo": "server", "base": "b", "patch": "p", "question": "q", "run": "r", "ran": { "status": 1, "tail": "t" } })),
			with(json!({ "language": "typescript", "starter": "s", "tries": ["t"], "expect": { "outcome": "throws" } })),
		]);
		let seen = serde_json::to_value(view(week.to_string().as_bytes()).unwrap().unwrap()).unwrap();
		let academy = &seen["tickets"][0]["academy"];
		assert_eq!(academy[0]["stops"][0]["code"]["text"], "x");
		assert_eq!((&academy[1]["kind"], &academy[1]["ran"]["status"]), (&json!("whatIf"), &json!(1)));
		assert_eq!((&academy[2]["language"], &academy[2]["expect"]), (&json!("typescript"), &json!({ "outcome": "throws" })));

		week["schema"] = json!("some-ui.rust-week/1");
		assert!(view(week.to_string().as_bytes()).unwrap().is_none());
	}

	#[test]
	fn a_stretch_holds_its_facts_and_nothing_else() {
		assert!(read(stretch().to_string().as_bytes(), NOW).is_ok());
		for (field, value) in [
			("id", json!("one")),
			("week", json!("w02")),
			("ticket", json!("../x")),
			("exercise", json!(0)),
			("at", json!("today")),
			("at", json!("2027-01-13T10:00:00Z")),
			("seconds", json!(86_401)),
			("seconds", json!(-1)),
			("runs", json!(-1)),
			("runs", json!(10_001)),
			("exercise", json!(9)),
			("at", json!("2027-01-12T10:00:00.0000000001234567890Z")),
			// Begun before home's clock, and not over by it.
			("at", json!("2027-01-12T11:59:00Z")),
			("at", json!("9999-12-31T23:59:59Z")),
		] {
			let mut wrong = stretch();
			wrong[field] = value;
			let problems = read(wrong.to_string().as_bytes(), NOW).unwrap_err();
			assert!(problems.iter().any(|(named, _)| named == field), "{wrong}: {problems:?}");
		}
		let mut unrun = stretch();
		unrun["runs"] = json!(0);
		assert_eq!(read(unrun.to_string().as_bytes(), NOW).unwrap_err()[0].0, "done");
		let mut typed = stretch();
		typed["code"] = json!("fn main() {}");
		assert_eq!(read(typed.to_string().as_bytes(), NOW).unwrap_err()[0].0, "body", "nothing else rides along");
	}

	/// Written once, whatever the phone's tracker holds then; read back in the
	/// order they began; never changed; and only so many a week.
	#[tokio::test]
	async fn a_stretch_is_kept_once_beside_an_open_span() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		let start = json!({ "id": TWO, "at": "2027-01-12T09:00:00Z", "week": "2027-w02", "ticket": "TB-101", "step": "academy", "exercise": 1, "points": [1], "device": "phone" });
		let start = crate::work_span::read_start(start.to_string().as_bytes(), NOW).unwrap();
		crate::work_span::start(&mut conn, A, &start, NOW).await.unwrap();

		let first = read(stretch().to_string().as_bytes(), NOW).unwrap();
		assert_eq!(keep(&mut conn, A, &first, NOW).await.unwrap().0, Change::Added, "while a span is open");
		assert_eq!(keep(&mut conn, A, &first, "2027-01-12T13:00:00Z").await.unwrap().0, Change::Unchanged);
		let mut other = first.clone();
		other.seconds = 901;
		assert!(matches!(keep(&mut conn, A, &other, NOW).await, Err(StretchError::Rewritten)));
		// 09:30 UTC, sent later and written with an offset that sorts after.
		let mut earlier = first.clone();
		TWO.clone_into(&mut earlier.id);
		"2027-01-12T11:30:00+02:00".clone_into(&mut earlier.at);
		keep(&mut conn, A, &earlier, NOW).await.unwrap();
		let held = week_stretches(&mut conn, A, "2027-w02").await.unwrap();
		assert_eq!(held.iter().map(|one| one.id.as_str()).collect::<Vec<_>>(), [TWO, ONE]);
		assert_eq!((held[1].seconds, held[1].kept_at.as_str()), (900, NOW));
		assert!(week_stretches(&mut conn, "subject-b", "2027-w02").await.unwrap().is_empty());

		for statement in ["UPDATE rust_desk_stretch SET seconds = 1", "DELETE FROM rust_desk_stretch"] {
			assert!(sqlx::query(statement).execute(&mut *conn).await.is_err(), "{statement}");
		}

		let mut more = first.clone();
		for n in 2..super::WEEK_MOST {
			more.id = String::from("00000000-0000-4000-8000-") + &(100_000_000_000 + n).to_string();
			keep(&mut conn, A, &more, NOW).await.unwrap();
		}
		"00000000-0000-4000-8000-999999999999".clone_into(&mut more.id);
		assert!(matches!(keep(&mut conn, A, &more, NOW).await, Err(StretchError::Full)));
		assert_eq!(keep(&mut conn, A, &first, NOW).await.unwrap().0, Change::Unchanged, "one held is still that one");
		"2027-w03".clone_into(&mut more.week);
		assert_eq!(keep(&mut conn, A, &more, NOW).await.unwrap().0, Change::Added);
	}
}
