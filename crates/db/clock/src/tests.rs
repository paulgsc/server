use super::{parse, put_record, range, records, Change, ClockError, BODY_CEILING, MAX_RANGE_DAYS};
use serde_json::{json, Value};
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
const PREVIOUS_MIGRATION: i64 = 20_261_207_000_100;
/// The migration before `20261207000800_add_tune_to_clock_record`.
const BEFORE_TUNE: i64 = 20_261_207_000_700;
/// The migration before `20261211000100_add_mode_to_clock_record`.
const BEFORE_MODE: i64 = 20_261_209_000_300;
/// The migration before `20261212000100_hold_clock_record_kinds_in_the_type`.
const BEFORE_HOLD: i64 = 20_261_211_000_100;
/// The kinds the tune rebuild's CHECK named.
const TUNED: &str = "'check-in', 'skip', 'shift', 'event', 'dropped', 'plan', 'tune'";
/// The kinds the mode rebuild's CHECK named, the last a CHECK named.
const MODED: &str = "'check-in', 'skip', 'shift', 'event', 'dropped', 'plan', 'tune', 'mode'";
const NOW: &str = "2026-12-07T09:00:01.000Z";
const AT: &str = "2026-12-07T09:00:00.000Z";
const A: &str = "subject-a";
const B: &str = "subject-b";

async fn pool() -> SqlitePool {
	let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
	MIGRATOR.run(&pool).await.unwrap();
	pool
}

/// Clock minute `hour:minute` of `day`.
const fn at(day: i64, hour: i64, minute: i64) -> i64 {
	day * 1440 + hour * 60 + minute
}

fn record(id: &str, kind: &str, day: i64, body: Value) -> Value {
	let mut record = json!({ "id": id, "kind": kind, "day": day, "recordedAt": AT });
	record["body"] = body;
	record
}

/// A plan of one day: sleep to six, a TOPIK hour at seven, then nothing.
fn plan_body() -> Value {
	let sleep = json!({ "k": "guess", "kind": "sleep", "label": "Sleep", "predictor": "sleep" });
	let shift = json!({ "k": "fact", "kind": "work", "label": "Work", "source": "corrected" });
	json!({ "v": 1, "madeAt": at(0, 6, 0), "policy": 3, "cells": [[72, sleep], [12, null], [12, { "k": "planned", "practice": "topik" }], [96, shift], [96, null]] })
}

/// One record of each kind, as paulgsc/some-ui's `one-of-each.ts` has them.
fn one_of_each() -> Vec<Value> {
	vec![
		record(
			"c1",
			"check-in",
			0,
			json!({ "from": at(0, 19, 0), "kind": "practice", "practice": "topik", "via": "tap", "recordedAt": at(0, 19, 0), "seq": 0 }),
		),
		record("s1", "skip", 0, json!({ "hour": at(0, 19, 0), "practice": "topik", "why": "Too tired" })),
		record("w1", "shift", 0, json!({ "from": at(0, 9, 0), "until": at(0, 15, 0), "source": "corrected" })),
		record("w2", "shift", 1, json!({ "off": true })),
		record(
			"e1",
			"event",
			0,
			json!({ "id": "e1", "from": at(0, 14, 0), "until": at(0, 15, 0), "kind": "appointment", "note": "Dentist" }),
		),
		record("d1", "dropped", 0, json!({ "from": at(0, 7, 0), "until": at(0, 7, 30), "predictor": "sleep" })),
		record("p1", "plan", 0, plan_body()),
	]
}

async fn put(pool: &SqlitePool, subject: &str, value: &Value) -> Result<Change, ClockError> {
	let id = value["id"].as_str().unwrap();
	let record = parse(id, value.to_string().as_bytes()).map_err(ClockError::Invalid)?;
	put_record(&mut pool.acquire().await.unwrap(), subject, record, NOW).await.map(|(change, _)| change)
}

fn fields(value: &Value) -> Vec<&'static str> {
	let id = value["id"].as_str().unwrap_or("x");
	let mut fields: Vec<&'static str> = parse(id, value.to_string().as_bytes()).unwrap_err().iter().map(|(field, _)| *field).collect();
	fields.sort_unstable();
	fields
}

#[test]
fn every_kind_the_phone_keeps_is_taken_and_kept_as_sent() {
	for value in one_of_each() {
		let parsed = parse(value["id"].as_str().unwrap(), value.to_string().as_bytes()).unwrap();
		assert_eq!(parsed.canonical(), value.to_string(), "kept as sent: {value}");
		assert_eq!(parsed.kind().as_str(), value["kind"].as_str().unwrap());
	}
}

#[test]
fn the_record_is_kept_as_canonical_json_whatever_order_it_came_in() {
	let sent = br#"{ "recordedAt": "2026-12-07T09:00:00.000Z", "body": { "why": "Too tired", "practice": "topik", "hour": 1140 }, "day": 0, "kind": "skip", "id": "s1" }"#;
	let parsed = parse("s1", sent).unwrap();
	assert_eq!(
		parsed.canonical(),
		r#"{"body":{"hour":1140,"practice":"topik","why":"Too tired"},"day":0,"id":"s1","kind":"skip","recordedAt":"2026-12-07T09:00:00.000Z"}"#
	);
	// A field the phone's rule does not check is kept, as the phone keeps it.
	let extra = record("s2", "skip", 0, json!({ "hour": 1140, "practice": "topik", "why": "w", "tag": [1] }));
	assert_eq!(parse("s2", extra.to_string().as_bytes()).unwrap().canonical(), extra.to_string());
}

#[test]
fn a_record_the_phone_would_refuse_to_read_back_is_refused_by_field() {
	let skip = |body: Value| record("s1", "skip", 0, body);
	let fine = json!({ "hour": 1140, "practice": "topik", "why": "w" });
	assert_eq!(fields(&record("s1", "nap", 0, fine.clone())), ["record"], "an unknown kind of record");
	let mut tagged = skip(fine.clone());
	tagged["kind"] = json!({ "skip": null });
	assert_eq!(fields(&tagged), ["record"], "a kind is a string, never serde's tagged form");
	let mut extra = skip(fine.clone());
	extra["note"] = json!("x");
	assert_eq!(fields(&extra), ["record"], "a field the record does not have");
	assert_eq!(fields(&record("", "skip", 0, fine.clone())), ["id"]);
	assert_eq!(fields(&record(&"x".repeat(65), "skip", 0, fine.clone())), ["id"]);
	assert!(
		parse(&"é".repeat(64), record(&"é".repeat(64), "skip", 0, fine.clone()).to_string().as_bytes()).is_ok(),
		"64 characters, not bytes"
	);
	assert_eq!(
		parse("other", skip(fine.clone()).to_string().as_bytes()).unwrap_err(),
		[("id", "must be the id the path names")]
	);
	let mut far = skip(fine.clone());
	far["day"] = json!(9_007_199_254_740_992_i64);
	assert_eq!(fields(&far), ["day"]);
	for when in ["2026-12-07T09:00:00+01:00", "2026-12-07T09:00:00Z", "2026-12-07T09:00:00.0000Z", "2026-12-07 09:00:00.000Z"] {
		let mut at = skip(fine.clone());
		at["recordedAt"] = json!(when);
		assert_eq!(fields(&at), ["recordedAt"], "only toISOString()'s form: {when}");
	}
	assert_eq!(fields(&skip(json!({ "hour": 1.5, "practice": "topik", "why": "w" }))), ["body"], "a minute is whole");
	assert_eq!(fields(&skip(json!({ "hour": 1140, "practice": 7, "why": "w" }))), ["body"], "a word is a string");
	assert_eq!(
		fields(&skip(json!({ "hour": 1140, "practice": "p".repeat(65), "why": "w" }))),
		["body"],
		"a word is at most 64"
	);
}

#[test]
fn a_body_the_phone_would_refuse_to_read_back_is_refused() {
	let skip = |body: Value| record("s1", "skip", 0, body);
	let fine = json!({ "hour": 1140, "practice": "topik", "why": "w" });
	let check_in = |body: Value| record("c1", "check-in", 0, body);
	let said = json!({ "from": 10, "kind": "rest", "via": "tap", "recordedAt": 10, "seq": 0 });
	assert!(parse("c1", check_in(said.clone()).to_string().as_bytes()).is_ok());
	for (key, value) in [
		("until", json!(null)),
		("note", json!(null)),
		("until", json!(10)),
		("kind", json!(3)),
		("via", json!(null)),
		("practice", json!("topik")),
	] {
		let mut body = said.clone();
		body[key] = value;
		assert_eq!(fields(&check_in(body)), ["body"], "{key}");
	}
	let practised = json!({ "from": 10, "kind": "practice", "practice": "chess", "via": "voice", "recordedAt": 10, "seq": 1 });
	assert!(
		parse("c1", check_in(practised.clone()).to_string().as_bytes()).is_ok(),
		"a practice the phone adds is home's too"
	);
	let mut unnamed = practised;
	unnamed.as_object_mut().unwrap().remove("practice");
	assert_eq!(fields(&check_in(unnamed)), ["body"], "a practice check-in names its practice");

	assert_eq!(fields(&record("w1", "shift", 0, json!({ "off": false }))), ["body"], "off is only ever true");
	assert_eq!(
		fields(&record("w1", "shift", 0, json!({ "off": true, "note": "x" }))),
		["body"],
		"a day off is exactly {{ off: true }}"
	);
	assert_eq!(fields(&record("w1", "shift", 0, json!({ "from": 9, "until": 9, "source": "corrected" }))), ["body"]);
	assert!(parse("w1", record("w1", "shift", 0, json!({ "from": 9, "until": 10, "source": "photo" })).to_string().as_bytes()).is_ok());
	assert!(parse(
		"d1",
		record("d1", "dropped", 0, json!({ "from": 1, "until": 2, "predictor": "hunch" })).to_string().as_bytes()
	)
	.is_ok());
	assert_eq!(
		fields(&record("e1", "event", 0, json!({ "from": 1, "until": 2, "kind": "appointment", "note": "n" }))),
		["body"],
		"an event has its id"
	);
	let mut short = plan_body();
	short["cells"][4][0] = json!(95);
	assert_eq!(
		parse("p1", record("p1", "plan", 0, short).to_string().as_bytes()).unwrap_err(),
		[("body.cells", "must make one day: 288 cells in all")]
	);
	let mut empty_run = plan_body();
	empty_run["cells"][1][0] = json!(0);
	assert_eq!(fields(&record("p1", "plan", 0, empty_run)), ["body.cells"]);
	let mut cell = plan_body();
	cell["cells"][0][1] = json!({ "k": "hunch", "kind": "sleep", "label": "S" });
	assert_eq!(fields(&record("p1", "plan", 0, cell)), ["body"], "a cell's k selects its shape: a closed set");
	let mut run = plan_body();
	run["cells"][0] = json!([72]);
	assert_eq!(fields(&record("p1", "plan", 0, run)), ["body"], "a run is [count, cell]");
	let big = record(
		"e1",
		"event",
		0,
		json!({ "id": "e1", "from": 1, "until": 2, "kind": "errand", "note": "n".repeat(BODY_CEILING) }),
	);
	assert_eq!(fields(&big), ["body"]);
	assert_eq!(
		parse("s1", b"{\"id\":\"s1\",\"id\":\"s1\"}").unwrap_err(),
		[("record", "is not { id, kind, day, recordedAt, body }")],
		"a key twice"
	);
	assert_eq!(parse("s1", b"<html>").unwrap_err(), [("record", "is not JSON")]);
	// Arrays in place of objects, which serde alone would read.
	let array = json!(["s1", "skip", 0, AT, { "hour": 1140, "practice": "topik", "why": "w" }]);
	assert_eq!(fields(&array), ["record"], "a record is an object");
	for cell in [json!(["planned", "topik"]), json!(["fact", "work", "x", "shift"])] {
		let mut plan = plan_body();
		plan["cells"][2][1] = cell;
		assert_eq!(fields(&record("p1", "plan", 0, plan)), ["body"], "a cell is null or an object");
	}
	let mut leap = skip(fine);
	leap["recordedAt"] = json!("2026-12-31T23:59:60.000Z");
	assert_eq!(fields(&leap), ["recordedAt"], "Date.parse refuses a leap second");
}

#[tokio::test]
async fn a_record_is_stored_once_and_never_replaced() {
	let pool = pool().await;
	for value in one_of_each() {
		assert_eq!(put(&pool, A, &value).await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &value).await.unwrap(), Change::Unchanged, "a resend writes nothing");
	}
	let mut other = one_of_each()[1].clone();
	other["body"]["why"] = json!("Another reason");
	assert!(matches!(put(&pool, A, &other).await, Err(ClockError::Rewritten)));
	assert_eq!(put(&pool, B, &other).await.unwrap(), Change::Added, "the same id is another subject's own");
	let held: String = sqlx::query_scalar("SELECT body FROM clock_record WHERE subject_id = ?1 AND record_id = 's1'")
		.bind(A)
		.fetch_one(&pool)
		.await
		.unwrap();
	assert_eq!(held, one_of_each()[1].to_string());
	let err = sqlx::query("UPDATE clock_record SET body = '{}'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "{err}");
	let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM clock_record").fetch_one(&pool).await.unwrap();
	assert_eq!(rows, 8);
	assert!(matches!(put(&pool, A, &record("x", "nap", 0, json!({}))).await, Err(ClockError::Invalid(_))));
}

#[tokio::test]
async fn a_range_of_days_reads_in_day_time_and_id_order() {
	let pool = pool().await;
	let mut later = record("a0", "skip", 0, json!({ "hour": 1140, "practice": "topik", "why": "w" }));
	later["recordedAt"] = json!("2026-12-07T10:00:00.000Z");
	put(&pool, A, &later).await.unwrap();
	for value in one_of_each().into_iter().rev() {
		put(&pool, A, &value).await.unwrap();
	}
	put(&pool, B, &record("z9", "shift", 0, json!({ "off": true }))).await.unwrap();
	let mut conn = pool.acquire().await.unwrap();
	let day0 = records(&mut conn, A, 0, 1).await.unwrap();
	let ids: Vec<&str> = day0.iter().map(|record| record["id"].as_str().unwrap()).collect();
	assert_eq!(ids, ["c1", "d1", "e1", "p1", "s1", "w1", "a0"], "the same instant by id, a later one after");
	assert_eq!(day0[0], one_of_each()[0], "each as stored");
	let both = records(&mut conn, A, 0, 2).await.unwrap();
	assert_eq!(both.last().unwrap()["id"], json!("w2"));
	assert!(records(&mut conn, A, -5, 0).await.unwrap().is_empty(), "days before the epoch read too");
	assert!(matches!(records(&mut conn, A, 0, 0).await, Err(ClockError::Invalid(_))), "until is exclusive");
	assert_eq!(range(0, MAX_RANGE_DAYS), Ok((0, MAX_RANGE_DAYS)));
	assert_eq!(range(0, MAX_RANGE_DAYS + 1), Err(vec![("until", "at most 62 days a read")]));
	assert_eq!(range(3, 2), Err(vec![("until", "must be after from: it is exclusive")]));
}

/// Down refuses while the table holds a row, and drops it once empty.
#[tokio::test]
async fn the_migration_round_trips_and_refuses_to_drop_a_record() {
	let pool = pool().await;
	let tables = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'clock_record'");
	MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap();
	assert_eq!(tables().fetch_one(&pool).await.unwrap(), 0, "down drops an empty table");
	MIGRATOR.run(&pool).await.unwrap();
	assert_eq!(tables().fetch_one(&pool).await.unwrap(), 1, "up recreates it");
	// Undone while empty, the account trigger went with the table: an
	// account still deletes.
	MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap();
	sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, x'01')")
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
	MIGRATOR.run(&pool).await.unwrap();
	put(&pool, A, &one_of_each()[0]).await.unwrap();
	let refused = MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap_err();
	assert!(refused.to_string().contains("CHECK constraint failed: n = 0"), "the emptiness check refuses it: {refused}");
	assert_eq!(tables().fetch_one(&pool).await.unwrap(), 1);
}

#[tokio::test]
async fn the_record_leaves_with_the_account() {
	let pool = pool().await;
	for subject in [A, B] {
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(subject)
			.bind(subject.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		put(&pool, subject, &one_of_each()[0]).await.unwrap();
	}
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
	let left: Vec<String> = sqlx::query_scalar("SELECT subject_id FROM clock_record").fetch_all(&pool).await.unwrap();
	assert_eq!(left, [B], "A's records went with A's account, B's stayed");
}

/// A decision to move sleep's workday minutes from 450 to 465, as the phone
/// sends one.
fn tune(id: &str, decision: &str) -> Value {
	record(
		id,
		"tune",
		0,
		json!({ "predictor": "sleep", "param": "sleep.workdayMinutes", "from": 450, "to": 465, "policy": 3, "weeks": 3, "bias": 15, "decision": decision }),
	)
}

#[test]
fn a_tune_is_taken_and_kept_as_sent() {
	for decision in ["accepted", "declined"] {
		let value = tune("t1", decision);
		let parsed = parse("t1", value.to_string().as_bytes()).unwrap();
		assert_eq!(parsed.canonical(), value.to_string());
		assert_eq!(parsed.kind().as_str(), "tune");
	}
	let mut extra = tune("t1", "accepted");
	extra["body"]["seen"] = json!([1]);
	assert!(parse("t1", extra.to_string().as_bytes()).is_ok(), "a field the phone does not check is kept");
	for (key, value) in [("weeks", json!(520)), ("bias", json!(-15)), ("from", json!(-1)), ("policy", json!(1))] {
		let mut edge = tune("t1", "accepted");
		edge["body"][key] = value;
		assert!(parse("t1", edge.to_string().as_bytes()).is_ok(), "{key}");
	}
}

#[test]
fn a_tune_the_phone_would_refuse_is_refused() {
	let mut still = tune("t1", "accepted");
	still["body"]["to"] = json!(450);
	assert_eq!(
		parse("t1", still.to_string().as_bytes()).unwrap_err(),
		[("body.to", "must differ from from: a tune moves its parameter")],
		"a move that moves nothing names to"
	);
	for (key, value) in [
		("weeks", json!(2)),
		("weeks", json!(521)),
		("weeks", json!(3.5)),
		("policy", json!(0)),
		("from", json!(9_007_199_254_740_992_i64)),
		("bias", json!(1.5)),
		("decision", json!("maybe")),
		("decision", json!(null)),
		("decision", json!({ "accepted": null })),
		("decision", json!({ "declined": null })),
		("decision", json!(["accepted"])),
		("predictor", json!(7)),
		("param", json!("p".repeat(65))),
		("to", json!("465")),
	] {
		let mut body = tune("t1", "accepted");
		body["body"][key] = value;
		assert_eq!(fields(&body), ["body"], "{key}");
	}
	for key in ["predictor", "param", "from", "to", "policy", "weeks", "bias", "decision"] {
		let mut body = tune("t1", "accepted");
		body["body"].as_object_mut().unwrap().remove(key);
		assert_eq!(fields(&body), ["body"], "a tune has its {key}");
	}
}

#[tokio::test]
async fn a_tune_is_stored_once_and_never_replaced() {
	let pool = pool().await;
	assert_eq!(put(&pool, A, &tune("t1", "accepted")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &tune("t1", "accepted")).await.unwrap(), Change::Unchanged);
	assert!(
		matches!(put(&pool, A, &tune("t1", "declined")).await, Err(ClockError::Rewritten)),
		"a different decision under a held id"
	);
	let mut conn = pool.acquire().await.unwrap();
	assert_eq!(records(&mut conn, A, 0, 1).await.unwrap(), [tune("t1", "accepted")]);
}

/// The kinds are held by the type, not the table (S14, #512; #1451): a
/// record of a kind [`super::Kind`] does not name is refused when it is
/// read, before any SQL, and nothing is stored. The table itself would take
/// it, which is what makes the type the one guard.
#[tokio::test]
async fn an_unknown_kind_is_refused_by_the_type_before_any_sql() {
	let pool = pool().await;
	let nap = record("n1", "nap", 0, json!({ "hour": at(0, 13, 0) }));
	assert_eq!(fields(&nap), ["record"], "the type refuses the kind");
	assert!(
		matches!(put(&pool, A, &nap).await, Err(ClockError::Invalid(problems)) if problems.iter().any(|(field, _)| *field == "record")),
		"so a write never reaches the table"
	);
	assert!(rows(&pool).await.is_empty(), "and nothing is stored");
	sqlx::query("INSERT INTO clock_record (subject_id, record_id, kind, day, recorded_at, body, written_at) VALUES ('s', 'n', 'nap', 0, '', '{}', '')")
		.execute(&pool)
		.await
		.unwrap();
	assert_eq!(rows(&pool).await.len(), 1, "the table names no kinds: a new one needs no migration");
}

type Row = (String, String, String, i64, String, String, String);

async fn rows(pool: &SqlitePool) -> Vec<Row> {
	sqlx::query_as("SELECT subject_id, record_id, kind, day, recorded_at, body, written_at FROM clock_record ORDER BY subject_id, record_id")
		.fetch_all(pool)
		.await
		.unwrap()
}

/// The schema objects on `clock_record` and the account trigger, as written.
/// `ALTER TABLE ... RENAME TO` quotes the table's new name in its `CREATE
/// TABLE`, the one spelling a rebuild changes, so it is read unquoted.
async fn schema(pool: &SqlitePool) -> Vec<(String, String)> {
	let objects: Vec<(String, String)> =
		sqlx::query_as("SELECT name, sql FROM sqlite_master WHERE tbl_name = 'clock_record' OR name = 'clock_record_leaves_with_account' ORDER BY name")
			.fetch_all(pool)
			.await
			.unwrap();
	objects
		.into_iter()
		.map(|(name, sql)| (name, sql.replacen("CREATE TABLE \"clock_record\" (", "CREATE TABLE clock_record (", 1)))
		.collect()
}

/// The schema objects `20261207000200_create_clock_record.up.sql` itself
/// creates, read from a database that ran only it (on an `account` table for
/// its trigger to name).
async fn original() -> Vec<(String, String)> {
	let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
	sqlx::raw_sql("CREATE TABLE account (subject_id TEXT PRIMARY KEY, user_handle BLOB NOT NULL)")
		.execute(&pool)
		.await
		.unwrap();
	sqlx::raw_sql(include_str!("../../../../migrations/20261207000200_create_clock_record.up.sql"))
		.execute(&pool)
		.await
		.unwrap();
	schema(&pool).await
}

/// `objects` ([`original`]'s) with `kind`'s CHECK naming `kinds`, or with no
/// `kind` CHECK at all for `None`, as each rebuild since wrote it.
fn checked(objects: &[(String, String)], kinds: Option<&str>) -> Vec<(String, String)> {
	const CREATED: &str = " CHECK (kind IN ('check-in', 'skip', 'shift', 'event', 'dropped', 'plan'))";
	assert!(objects.iter().any(|(_, sql)| sql.contains(CREATED)), "the original names its kinds: {objects:#?}");
	let to = kinds.map_or_else(String::new, |kinds| String::from(" CHECK (kind IN (") + kinds + "))");
	objects.iter().map(|(name, sql)| (name.clone(), sql.replace(CREATED, &to))).collect()
}

/// The rebuild keeps every row as it was, the index and both triggers; down
/// refuses while a tune is held and otherwise rebuilds it back, rows kept.
#[tokio::test]
async fn the_rebuild_keeps_every_row_and_both_triggers() {
	let pool = pool().await;
	let widened = schema(&pool).await;
	MIGRATOR.undo(&pool, BEFORE_TUNE).await.unwrap();
	let before = schema(&pool).await;
	for subject in [A, B] {
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(subject)
			.bind(subject.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		for value in one_of_each() {
			put(&pool, subject, &value).await.unwrap();
		}
	}
	let kept = rows(&pool).await;
	assert_eq!(kept.len(), 14);
	MIGRATOR.run(&pool).await.unwrap();
	assert_eq!(rows(&pool).await, kept, "every row survives, as it was");
	assert_eq!(schema(&pool).await, widened, "the same objects as a fresh schema");
	let names: Vec<&str> = widened.iter().map(|(name, _)| name.as_str()).collect();
	assert_eq!(
		names,
		[
			"clock_record",
			"clock_record_by_day",
			"clock_record_is_append_only",
			"clock_record_leaves_with_account",
			"sqlite_autoindex_clock_record_1"
		]
	);
	let original = original().await;
	assert_eq!(before, original, "down restores what the original migration created");
	assert_eq!(
		widened,
		checked(&original, None),
		"up recreates the original's table, body-size CHECK, index and both triggers, with only the kind CHECK gone"
	);

	let err = sqlx::query("UPDATE clock_record SET body = '{}'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "the update trigger still fires: {err}");
	put(&pool, A, &tune("t1", "accepted")).await.unwrap();
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
	let left: Vec<String> = sqlx::query_scalar("SELECT DISTINCT subject_id FROM clock_record").fetch_all(&pool).await.unwrap();
	assert_eq!(left, [B], "the account trigger still fires, the tune with the rest");

	put(&pool, B, &tune("t1", "declined")).await.unwrap();
	let refused = MIGRATOR.undo(&pool, BEFORE_TUNE).await.unwrap_err();
	assert!(
		refused.to_string().contains("CHECK constraint failed: n = 0"),
		"down refuses while a tune is held: {refused}"
	);
	// Each down is its own transaction: the last rebuild's, with no unknown
	// kind held, and the mode rebuild's, with no mode held, went through; the
	// tune's refused and left the table as it was.
	assert_eq!(schema(&pool).await, checked(&original, Some(TUNED)), "and leaves the table as the tune rebuild made it");
}

/// Down, with no tune held, narrows the table again and keeps every row.
#[tokio::test]
async fn down_without_a_tune_keeps_every_row() {
	let pool = pool().await;
	for value in one_of_each() {
		put(&pool, A, &value).await.unwrap();
	}
	let kept = rows(&pool).await;
	let widened = schema(&pool).await;
	MIGRATOR.undo(&pool, BEFORE_TUNE).await.unwrap();
	assert_eq!(rows(&pool).await, kept);
	let refused = sqlx::query("INSERT INTO clock_record (subject_id, record_id, kind, day, recorded_at, body, written_at) VALUES ('s', 'n', 'tune', 0, '', '{}', '')")
		.execute(&pool)
		.await
		.unwrap_err();
	assert!(refused.to_string().contains("CHECK constraint failed: kind IN"), "a tune is refused once undone: {refused}");
	MIGRATOR.run(&pool).await.unwrap();
	assert_eq!(rows(&pool).await, kept);
	assert_eq!(schema(&pool).await, widened);
}

/// The dial set to TOPIK study at 19:00, as the phone sends a mode: open,
/// with no `until` yet.
fn mode(id: &str) -> Value {
	record(
		id,
		"mode",
		0,
		json!({ "path": "home/studying/topik", "from": at(0, 19, 0), "via": "dial", "recordedAt": at(0, 19, 0), "seq": 0 }),
	)
}

#[test]
fn a_mode_is_taken_and_kept_as_sent() {
	let open = mode("m1");
	let parsed = parse("m1", open.to_string().as_bytes()).unwrap();
	assert_eq!(parsed.canonical(), open.to_string());
	assert_eq!(parsed.kind().as_str(), "mode");
	let mut closed = mode("m1");
	closed["body"]["until"] = json!(at(0, 20, 0));
	assert_eq!(parse("m1", closed.to_string().as_bytes()).unwrap().canonical(), closed.to_string(), "a closed mode");
	let mut extra = mode("m1");
	extra["body"]["seen"] = json!([1]);
	assert!(parse("m1", extra.to_string().as_bytes()).is_ok(), "a field the phone does not check is kept");
	for path in ["x".to_owned(), "p".repeat(64), "é".repeat(64)] {
		let mut edge = mode("m1");
		edge["body"]["path"] = json!(path);
		assert!(parse("m1", edge.to_string().as_bytes()).is_ok(), "a path of 1 to 64 characters, not bytes");
	}
}

#[test]
fn a_mode_the_phone_would_refuse_is_refused() {
	for (key, value) in [
		("until", json!(at(0, 19, 0))),
		("until", json!(at(0, 18, 0))),
		("until", json!(null)),
		("until", json!(9_007_199_254_740_992_i64)),
		("path", json!("")),
		("path", json!("p".repeat(65))),
		("path", json!(7)),
		("path", json!(null)),
		("from", json!(9_007_199_254_740_992_i64)),
		("from", json!(1.5)),
		("via", json!("v".repeat(65))),
		("via", json!(null)),
		("recordedAt", json!(9_007_199_254_740_992_i64)),
		("seq", json!(-9_007_199_254_740_992_i64)),
		("seq", json!(0.5)),
	] {
		let mut body = mode("m1");
		body["body"][key] = value;
		assert_eq!(fields(&body), ["body"], "{key}: {}", body["body"][key]);
	}
	for key in ["path", "from", "via", "recordedAt", "seq"] {
		let mut body = mode("m1");
		body["body"].as_object_mut().unwrap().remove(key);
		assert_eq!(fields(&body), ["body"], "a mode has its {key}");
	}
}

#[tokio::test]
async fn a_mode_is_stored_once_and_read_back_by_day() {
	let pool = pool().await;
	let mut closed = mode("m2");
	closed["body"]["until"] = json!(at(0, 20, 0));
	assert_eq!(put(&pool, A, &mode("m1")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &closed).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &mode("m1")).await.unwrap(), Change::Unchanged);
	let mut moved = mode("m1");
	moved["body"]["path"] = json!("home/resting");
	assert!(matches!(put(&pool, A, &moved).await, Err(ClockError::Rewritten)), "a different mode under a held id");
	let mut other = mode("m3");
	other["body"]["path"] = json!("work");
	assert_eq!(put(&pool, B, &other).await.unwrap(), Change::Added);
	let mut conn = pool.acquire().await.unwrap();
	assert_eq!(records(&mut conn, A, 0, 1).await.unwrap(), [mode("m1"), closed], "only A's own");
	assert_eq!(records(&mut conn, B, 0, 1).await.unwrap(), [other], "only B's own");
}

/// Teeth brushed in the bedtime routine that started at 22:00, as the phone
/// sends a step done with no time of its own.
fn step(id: &str) -> Value {
	record(
		id,
		"step",
		0,
		json!({ "path": "home/sleep/prepare/teeth", "routine": at(0, 22, 0), "mark": "done", "recordedAt": at(0, 22, 40), "seq": 0 }),
	)
}

#[test]
fn a_step_is_taken_and_kept_as_sent() {
	let done = step("r1");
	let parsed = parse("r1", done.to_string().as_bytes()).unwrap();
	assert_eq!(parsed.canonical(), done.to_string());
	assert_eq!(parsed.kind().as_str(), "step");
	let mut skipped = step("r1");
	skipped["body"]["mark"] = json!("skipped");
	skipped["body"]["why"] = json!("tired");
	assert_eq!(
		parse("r1", skipped.to_string().as_bytes()).unwrap().canonical(),
		skipped.to_string(),
		"a skipped step, with why"
	);
	let mut extra = step("r1");
	extra["body"]["seen"] = json!([1]);
	assert_eq!(
		parse("r1", extra.to_string().as_bytes()).unwrap().canonical(),
		extra.to_string(),
		"a field the phone does not check is kept"
	);
	for path in ["x".to_owned(), "p".repeat(64), "é".repeat(64)] {
		let mut edge = step("r1");
		edge["body"]["path"] = json!(path);
		assert!(parse("r1", edge.to_string().as_bytes()).is_ok(), "a path of 1 to 64 UTF-16 units, not bytes");
	}
	for why in ["é".repeat(64), "😀".repeat(32)] {
		let mut edge = step("r1");
		edge["body"]["why"] = json!(why);
		assert!(parse("r1", edge.to_string().as_bytes()).is_ok(), "a why of 64 UTF-16 units, not bytes");
	}
}

#[test]
fn a_step_the_phone_would_refuse_is_refused() {
	for (key, value) in [
		("path", json!("")),
		("path", json!("p".repeat(65))),
		("path", json!("😀".repeat(33))),
		("path", json!(7)),
		("path", json!(null)),
		("routine", json!(9_007_199_254_740_992_i64)),
		("routine", json!(1.5)),
		("routine", json!("1320")),
		("routine", json!(null)),
		("mark", json!("Done")),
		("mark", json!("partly")),
		("mark", json!(true)),
		("mark", json!(null)),
		("why", json!(null)),
		("why", json!("w".repeat(65))),
		("why", json!("😀".repeat(33))),
		("why", json!(3)),
		("recordedAt", json!(9_007_199_254_740_992_i64)),
		("seq", json!(-9_007_199_254_740_992_i64)),
		("seq", json!(0.5)),
	] {
		let mut body = step("r1");
		body["body"][key] = value;
		assert_eq!(fields(&body), ["body"], "{key}: {}", body["body"][key]);
	}
	for key in ["path", "routine", "mark", "recordedAt", "seq"] {
		let mut body = step("r1");
		body["body"].as_object_mut().unwrap().remove(key);
		assert_eq!(fields(&body), ["body"], "a step has its {key}");
	}
}

#[tokio::test]
async fn a_step_is_stored_once_and_read_back_by_day() {
	let pool = pool().await;
	let mut skipped = step("r2");
	skipped["body"]["path"] = json!("home/sleep/prepare/bathe");
	skipped["body"]["mark"] = json!("skipped");
	assert_eq!(put(&pool, A, &step("r1")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &skipped).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &step("r1")).await.unwrap(), Change::Unchanged);
	let mut remarked = step("r1");
	remarked["body"]["mark"] = json!("skipped");
	assert!(matches!(put(&pool, A, &remarked).await, Err(ClockError::Rewritten)), "a different mark under a held id");
	let mut other = step("r3");
	other["body"]["path"] = json!("home/sleep/prepare/clothes");
	assert_eq!(put(&pool, B, &other).await.unwrap(), Change::Added);
	let mut conn = pool.acquire().await.unwrap();
	assert_eq!(records(&mut conn, A, 0, 1).await.unwrap(), [step("r1"), skipped], "only A's own");
	assert_eq!(records(&mut conn, B, 0, 1).await.unwrap(), [other], "only B's own");
	drop(conn);
	let err = sqlx::query("UPDATE clock_record SET body = '{}' WHERE record_id = 'r1'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "a step is never updated: {err}");
}

/// The mode rebuild keeps every row as it was, the index and both triggers;
/// down refuses while a mode is held and otherwise narrows the table back,
/// rows kept.
#[tokio::test]
async fn the_mode_rebuild_keeps_every_row_and_both_triggers() {
	let pool = pool().await;
	let original = original().await;
	let widened = schema(&pool).await;
	MIGRATOR.undo(&pool, BEFORE_MODE).await.unwrap();
	let before = schema(&pool).await;
	assert_eq!(before, checked(&original, Some(TUNED)), "down restores what the tune rebuild left");
	assert_ne!(before, widened, "and up widened it");
	for subject in [A, B] {
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(subject)
			.bind(subject.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		for value in one_of_each().into_iter().chain([tune("t1", "accepted")]) {
			put(&pool, subject, &value).await.unwrap();
		}
	}
	let kept = rows(&pool).await;
	assert_eq!(kept.len(), 16);
	MIGRATOR.run(&pool).await.unwrap();
	assert_eq!(rows(&pool).await, kept, "every row survives, as it was");
	assert_eq!(schema(&pool).await, widened, "the same objects as a fresh schema");

	let err = sqlx::query("UPDATE clock_record SET body = '{}'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "the update trigger still fires: {err}");
	put(&pool, A, &mode("m1")).await.unwrap();
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
	let left: Vec<String> = sqlx::query_scalar("SELECT DISTINCT subject_id FROM clock_record").fetch_all(&pool).await.unwrap();
	assert_eq!(left, [B], "the account trigger still fires, the mode with the rest");

	put(&pool, B, &mode("m1")).await.unwrap();
	let refused = MIGRATOR.undo(&pool, BEFORE_MODE).await.unwrap_err();
	assert!(
		refused.to_string().contains("CHECK constraint failed: n = 0"),
		"down refuses while a mode is held: {refused}"
	);
	// The last rebuild's down, with no unknown kind held, went through in
	// its own transaction; the mode's refused and left the table as it was.
	assert_eq!(schema(&pool).await, checked(&original, Some(MODED)), "and leaves the table as the mode rebuild made it");
}

/// Down, with no mode held, narrows the table again and keeps every row.
#[tokio::test]
async fn down_without_a_mode_keeps_every_row() {
	let pool = pool().await;
	for value in one_of_each().into_iter().chain([tune("t1", "declined")]) {
		put(&pool, A, &value).await.unwrap();
	}
	let kept = rows(&pool).await;
	let widened = schema(&pool).await;
	MIGRATOR.undo(&pool, BEFORE_MODE).await.unwrap();
	assert_eq!(rows(&pool).await, kept);
	let refused = sqlx::query("INSERT INTO clock_record (subject_id, record_id, kind, day, recorded_at, body, written_at) VALUES ('s', 'n', 'mode', 0, '', '{}', '')")
		.execute(&pool)
		.await
		.unwrap_err();
	assert!(refused.to_string().contains("CHECK constraint failed: kind IN"), "a mode is refused once undone: {refused}");
	MIGRATOR.run(&pool).await.unwrap();
	assert_eq!(rows(&pool).await, kept);
	assert_eq!(schema(&pool).await, widened);
}

/// The last kind rebuild (#1451, S14) keeps every row as it was, the index
/// and both triggers, and drops only the kind CHECK; down puts back the CHECK
/// the mode rebuild left.
#[tokio::test]
async fn the_last_rebuild_keeps_every_row_and_both_triggers() {
	let pool = pool().await;
	let original = original().await;
	let fresh = schema(&pool).await;
	assert_eq!(fresh, checked(&original, None), "a fresh schema names no kinds");
	MIGRATOR.undo(&pool, BEFORE_HOLD).await.unwrap();
	assert_eq!(schema(&pool).await, checked(&original, Some(MODED)), "down restores what the mode rebuild left");
	for subject in [A, B] {
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(subject)
			.bind(subject.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		for value in one_of_each().into_iter().chain([tune("t1", "accepted"), mode("m1")]) {
			put(&pool, subject, &value).await.unwrap();
		}
	}
	let kept = rows(&pool).await;
	assert_eq!(kept.len(), 18);
	MIGRATOR.run(&pool).await.unwrap();
	assert_eq!(rows(&pool).await, kept, "every row survives, as it was");
	assert_eq!(schema(&pool).await, fresh, "the same objects as a fresh schema");

	let err = sqlx::query("UPDATE clock_record SET body = '{}'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "the update trigger still fires: {err}");
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
	let left: Vec<String> = sqlx::query_scalar("SELECT DISTINCT subject_id FROM clock_record").fetch_all(&pool).await.unwrap();
	assert_eq!(left, [B], "the account trigger still fires");
}

/// Down refuses rather than discards a record of a kind the mode rebuild's
/// CHECK does not name (one a later `Kind` holds), and otherwise narrows the
/// table back, every row kept.
#[tokio::test]
async fn down_of_the_last_rebuild_refuses_a_kind_its_check_does_not_name() {
	let pool = pool().await;
	for value in one_of_each().into_iter().chain([tune("t1", "declined"), mode("m1")]) {
		put(&pool, A, &value).await.unwrap();
	}
	let kept = rows(&pool).await;
	let fresh = schema(&pool).await;
	MIGRATOR.undo(&pool, BEFORE_HOLD).await.unwrap();
	assert_eq!(rows(&pool).await, kept, "with no other kind held, every row is kept");
	MIGRATOR.run(&pool).await.unwrap();
	assert_eq!(rows(&pool).await, kept);
	assert_eq!(schema(&pool).await, fresh);

	sqlx::query("INSERT INTO clock_record (subject_id, record_id, kind, day, recorded_at, body, written_at) VALUES (?1, 'n', 'nap', 0, '', '{}', '')")
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
	let held = rows(&pool).await;
	let refused = MIGRATOR.undo(&pool, BEFORE_HOLD).await.unwrap_err();
	assert!(
		refused.to_string().contains("CHECK constraint failed: kind IN"),
		"down refuses while a kind it does not name is held: {refused}"
	);
	assert_eq!(rows(&pool).await, held, "and discards nothing");
	assert_eq!(schema(&pool).await, fresh, "and leaves the table as it was");
}

/// A step is the first kind no CHECK ever named (#1451): down of the last
/// rebuild refuses while one is held, and discards nothing.
#[tokio::test]
async fn down_of_the_last_rebuild_refuses_a_held_step() {
	let pool = pool().await;
	put(&pool, A, &mode("m1")).await.unwrap();
	put(&pool, A, &step("r1")).await.unwrap();
	let held = rows(&pool).await;
	let fresh = schema(&pool).await;
	let refused = MIGRATOR.undo(&pool, BEFORE_HOLD).await.unwrap_err();
	assert!(
		refused.to_string().contains("CHECK constraint failed: kind IN"),
		"down refuses while a step is held: {refused}"
	);
	assert_eq!(rows(&pool).await, held, "and discards nothing");
	assert_eq!(schema(&pool).await, fresh, "and leaves the table as it was");
}

/// The owner's answers to two changes the phone proposed: a split (work days
/// made their own case for the bedtime routine's target) and a reminder (a
/// standing nudge for a step missed on 4 of the last 6 runs).
fn split(id: &str) -> Value {
	record(
		id,
		"answer",
		0,
		json!({ "of": "split", "decision": "accepted", "policy": 3, "recordedAt": at(0, 21, 0), "seq": 0, "path": "home/sleep/prepare", "context": "workday", "as": "target", "minutes": 40, "usual": 30, "otherwise": 25, "seen": 9, "ofDays": 14 }),
	)
}

fn remind(id: &str) -> Value {
	record(
		id,
		"answer",
		0,
		json!({ "of": "remind", "decision": "declined", "policy": 3, "recordedAt": at(0, 21, 5), "seq": 1, "path": "home/sleep/prepare/teeth", "missed": 4, "ofRuns": 6 }),
	)
}

#[test]
fn an_answer_is_taken_and_kept_as_sent() {
	for value in [split("a1"), remind("a1")] {
		let parsed = parse("a1", value.to_string().as_bytes()).unwrap();
		assert_eq!(parsed.canonical(), value.to_string(), "kept as sent: {value}");
		assert_eq!(parsed.kind().as_str(), "answer");
	}
	let mut flipped = split("a1");
	flipped["body"]["decision"] = json!("declined");
	flipped["body"]["as"] = json!("expectation");
	assert!(parse("a1", flipped.to_string().as_bytes()).is_ok(), "a declined split, as an expectation");
	let mut extra = remind("a1");
	extra["body"]["shown"] = json!([1]);
	assert_eq!(
		parse("a1", extra.to_string().as_bytes()).unwrap().canonical(),
		extra.to_string(),
		"a field the phone does not check is kept"
	);
	let edges: [(&str, Value); 12] = [
		("minutes", json!(1)),
		("minutes", json!(1440)),
		("usual", json!(0)),
		("usual", json!(1440)),
		("otherwise", json!(0)),
		("otherwise", json!(1440)),
		("seen", json!(14)),
		("context", json!("x")),
		("context", json!("é".repeat(64))),
		("path", json!("😀".repeat(32))),
		("policy", json!(1)),
		("seq", json!(-9_007_199_254_740_991_i64)),
	];
	for (key, value) in edges {
		let mut edge = split("a1");
		edge["body"][key] = value;
		assert!(parse("a1", edge.to_string().as_bytes()).is_ok(), "{key}: {}", edge["body"][key]);
	}
	for (seen, of_days) in [(1, 1), (520, 520)] {
		let mut edge = split("a1");
		edge["body"]["seen"] = json!(seen);
		edge["body"]["ofDays"] = json!(of_days);
		assert!(parse("a1", edge.to_string().as_bytes()).is_ok(), "seen {seen} of {of_days} days");
	}
	for (missed, of_runs) in [(1, 1), (520, 520), (1, 520)] {
		let mut edge = remind("a1");
		edge["body"]["missed"] = json!(missed);
		edge["body"]["ofRuns"] = json!(of_runs);
		assert!(parse("a1", edge.to_string().as_bytes()).is_ok(), "missed {missed} of {of_runs} runs");
	}
}

/// An answer's common fields, wrong, on a split and on a reminder.
#[test]
fn an_answer_the_phone_would_refuse_is_refused() {
	let common = [
		("of", json!("anchor")),
		("of", json!("Split")),
		("of", json!(null)),
		("of", json!(1)),
		("decision", json!("maybe")),
		("decision", json!("Accepted")),
		("decision", json!(null)),
		("policy", json!(0)),
		("policy", json!(-1)),
		("policy", json!(9_007_199_254_740_992_i64)),
		("policy", json!(1.5)),
		("recordedAt", json!(9_007_199_254_740_992_i64)),
		("recordedAt", json!("1260")),
		("seq", json!(-9_007_199_254_740_992_i64)),
		("seq", json!(0.5)),
		("path", json!("")),
		("path", json!("p".repeat(65))),
		("path", json!("😀".repeat(33))),
		("path", json!(null)),
	];
	for (key, value) in common {
		for mut body in [split("a1"), remind("a1")] {
			body["body"][key] = value.clone();
			assert_eq!(fields(&body), ["body"], "{key}: {}", body["body"][key]);
		}
	}
}

/// A split's or a reminder's fields: wrong, out of their bounds, missing, or
/// crossed with the other's.
#[test]
fn a_split_or_reminder_the_phone_would_refuse_is_refused() {
	for (key, value) in [
		("context", json!("")),
		("context", json!("c".repeat(65))),
		("context", json!("😀".repeat(33))),
		("context", json!(null)),
		("as", json!("goal")),
		("as", json!("Target")),
		("as", json!(null)),
		("minutes", json!(0)),
		("minutes", json!(1441)),
		("minutes", json!(30.5)),
		("usual", json!(-1)),
		("usual", json!(1441)),
		("otherwise", json!(-1)),
		("otherwise", json!(1441)),
		("seen", json!(0)),
		("seen", json!(15)),
		("ofDays", json!(521)),
		("ofDays", json!(8)),
		("ofDays", json!("14")),
		("of_days", json!(14)),
	] {
		let mut body = split("a1");
		body["body"][key] = value;
		if key == "of_days" {
			body["body"].as_object_mut().unwrap().remove("ofDays");
		}
		assert_eq!(fields(&body), ["body"], "split {key}: {}", body["body"][key]);
	}
	for (key, value) in [
		("usual", json!(null)),
		("usual", json!(30.5)),
		("otherwise", json!(null)),
		("otherwise", json!(25.5)),
		("seen", json!(null)),
		("seen", json!(9.5)),
		("usual", json!("30")),
		("otherwise", json!("25")),
		("seen", json!("9")),
		("recordedAt", json!(1260.5)),
	] {
		let mut body = split("a1");
		body["body"][key] = value;
		assert_eq!(fields(&body), ["body"], "split {key}: {}", body["body"][key]);
	}
	for (key, value) in [
		("missed", json!(null)),
		("missed", json!(4.5)),
		("missed", json!("4")),
		("ofRuns", json!(null)),
		("ofRuns", json!(6.5)),
		("ofRuns", json!("6")),
	] {
		let mut body = remind("a1");
		body["body"][key] = value;
		assert_eq!(fields(&body), ["body"], "remind {key}: {}", body["body"][key]);
	}
	for (missed, of_runs) in [(0, 6), (7, 6), (1, 521), (521, 521), (-1, 6)] {
		let mut body = remind("a1");
		body["body"]["missed"] = json!(missed);
		body["body"]["ofRuns"] = json!(of_runs);
		assert_eq!(fields(&body), ["body"], "missed {missed} of {of_runs} runs");
	}
	for key in [
		"of",
		"decision",
		"policy",
		"recordedAt",
		"seq",
		"path",
		"context",
		"as",
		"minutes",
		"usual",
		"otherwise",
		"seen",
		"ofDays",
	] {
		let mut body = split("a1");
		body["body"].as_object_mut().unwrap().remove(key);
		assert_eq!(fields(&body), ["body"], "a split has its {key}");
	}
	for key in ["of", "decision", "policy", "recordedAt", "seq", "path", "missed", "ofRuns"] {
		let mut body = remind("a1");
		body["body"].as_object_mut().unwrap().remove(key);
		assert_eq!(fields(&body), ["body"], "a reminder has its {key}");
	}
	let mut crossed = remind("a1");
	crossed["body"]["of"] = json!("split");
	assert_eq!(fields(&crossed), ["body"], "a reminder's fields are not a split's");
}

#[tokio::test]
async fn an_answer_is_stored_once_and_read_back_by_day() {
	let pool = pool().await;
	assert_eq!(put(&pool, A, &split("a1")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &remind("a2")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &split("a1")).await.unwrap(), Change::Unchanged);
	let mut redecided = split("a1");
	redecided["body"]["decision"] = json!("declined");
	assert!(
		matches!(put(&pool, A, &redecided).await, Err(ClockError::Rewritten)),
		"a different decision under a held id"
	);
	let other = remind("a3");
	assert_eq!(put(&pool, B, &other).await.unwrap(), Change::Added);
	let mut conn = pool.acquire().await.unwrap();
	assert_eq!(records(&mut conn, A, 0, 1).await.unwrap(), [split("a1"), remind("a2")], "only A's own");
	assert_eq!(records(&mut conn, B, 0, 1).await.unwrap(), [other], "only B's own");
	drop(conn);
	let err = sqlx::query("UPDATE clock_record SET body = '{}' WHERE record_id = 'a1'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "an answer is never updated: {err}");
}

/// Down of the last rebuild refuses while an answer is held, as it does for
/// a step, and discards nothing.
#[tokio::test]
async fn down_of_the_last_rebuild_refuses_a_held_answer() {
	let pool = pool().await;
	put(&pool, A, &mode("m1")).await.unwrap();
	put(&pool, A, &remind("a1")).await.unwrap();
	let held = rows(&pool).await;
	let fresh = schema(&pool).await;
	let refused = MIGRATOR.undo(&pool, BEFORE_HOLD).await.unwrap_err();
	assert!(
		refused.to_string().contains("CHECK constraint failed: kind IN"),
		"down refuses while an answer is held: {refused}"
	);
	assert_eq!(rows(&pool).await, held, "and discards nothing");
	assert_eq!(schema(&pool).await, fresh, "and leaves the table as it was");
}

/// The phone's clock set to ring at 06:00 on Clock day 1078, read at 03:10
/// that day, as a phone sends an alarm: its day is the day it was read.
fn alarm(id: &str) -> Value {
	record(id, "alarm", 1078, json!({ "next": 1_552_680, "phone": "5f0c9a2e", "recordedAt": 1_552_510, "seq": 3 }))
}

/// No alarm set, read at 18:00 that day.
fn no_alarm(id: &str) -> Value {
	record(id, "alarm", 1078, json!({ "phone": "5f0c9a2e", "recordedAt": 1_553_400, "seq": 4 }))
}

/// The owner turned the reading off at 03:20 that day: no `next`.
fn alarm_off(id: &str) -> Value {
	record(id, "alarm", 1078, json!({ "off": true, "phone": "5f0c9a2e", "recordedAt": 1_552_520, "seq": 5 }))
}

#[test]
fn an_alarm_is_taken_and_kept_as_sent() {
	for value in [alarm("a1"), no_alarm("a2"), alarm_off("a3")] {
		let id = value["id"].as_str().unwrap();
		let parsed = parse(id, value.to_string().as_bytes()).unwrap();
		assert_eq!(parsed.canonical(), value.to_string(), "kept as sent: {value}");
		assert_eq!(parsed.kind().as_str(), "alarm");
	}
	let mut now = alarm("a1");
	now["body"]["next"] = json!(1_552_510);
	assert!(parse("a1", now.to_string().as_bytes()).is_ok(), "an alarm ringing the minute it was read");
	for wire in [
		&br#"{"body":{"next":1552680,"phone":"5f0c9a2e","recordedAt":1552510,"seq":3},"day":1078,"id":"k1","kind":"alarm","recordedAt":"2026-12-14T03:10:00.000Z"}"#[..],
		&br#"{"body":{"off":true,"phone":"5f0c9a2e","recordedAt":1552700,"seq":4},"day":1078,"id":"k2","kind":"alarm","recordedAt":"2026-12-14T06:20:00.000Z"}"#[..],
	] {
		let id = serde_json::from_slice::<Value>(wire).unwrap()["id"].as_str().unwrap().to_owned();
		assert_eq!(parse(&id, wire).unwrap().canonical().as_bytes(), wire, "the phone's own example");
	}
	for key in ["next", "recordedAt", "seq"] {
		let mut edge = alarm("a1");
		edge["body"][key] = json!(9_007_199_254_740_991_i64);
		if key == "recordedAt" {
			edge["body"]["next"] = json!(9_007_199_254_740_991_i64);
		}
		assert!(parse("a1", edge.to_string().as_bytes()).is_ok(), "{key} at the largest safe integer");
	}
	for phone in ["x".to_owned(), "é".repeat(64), "😀".repeat(32)] {
		let mut edge = alarm("a1");
		edge["body"]["phone"] = json!(phone);
		assert!(parse("a1", edge.to_string().as_bytes()).is_ok(), "a phone of 1 to 64 UTF-16 units, not bytes");
	}
}

#[test]
fn an_alarm_the_phone_would_refuse_is_refused() {
	for (key, value) in [
		("next", json!(null)),
		("next", json!(9_007_199_254_740_992_i64)),
		("next", json!(-9_007_199_254_740_992_i64)),
		("next", json!(18_446_744_073_709_551_615_u64)),
		("next", json!(1e20)),
		("next", json!(1.5)),
		("next", json!("360")),
		("next", json!(true)),
		("off", json!(null)),
		("off", json!("true")),
		("off", json!(1)),
		("phone", json!("")),
		("phone", json!("p".repeat(65))),
		("phone", json!("😀".repeat(33))),
		("phone", json!(7)),
		("phone", json!(null)),
		("recordedAt", json!(9_007_199_254_740_992_i64)),
		("recordedAt", json!(0.5)),
		("recordedAt", json!(null)),
		("seq", json!(-9_007_199_254_740_992_i64)),
		("seq", json!(0.5)),
		("seq", json!(null)),
	] {
		let mut body = alarm("a1");
		body["body"][key] = value;
		assert_eq!(fields(&body), ["body"], "{key}: {}", body["body"][key]);
	}
	for key in ["phone", "recordedAt", "seq"] {
		let mut body = alarm("a1");
		body["body"].as_object_mut().unwrap().remove(key);
		assert_eq!(fields(&body), ["body"], "an alarm has its {key}");
	}
	for extra in ["label", "device", "package"] {
		let mut body = alarm("a1");
		body["body"][extra] = json!("Pixel 9");
		assert_eq!(fields(&body), ["body"], "an alarm body holds only its own fields, not {extra}");
	}
	let mut not_off = no_alarm("a1");
	not_off["body"]["off"] = json!(false);
	assert_eq!(fields(&not_off), ["body.off"], "off is true or absent");
	let mut both = alarm("a1");
	both["body"]["off"] = json!(true);
	assert_eq!(fields(&both), ["body.off"], "a reading turned off reads no alarm");
	let mut past = alarm("a1");
	past["body"]["next"] = json!(1_552_509);
	assert_eq!(fields(&past), ["body.next"], "an alarm before its reading is no alarm still to ring");
}

#[tokio::test]
async fn an_alarm_is_stored_once_and_read_back_by_day() {
	let pool = pool().await;
	assert_eq!(put(&pool, A, &alarm("a1")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &alarm_off("a2")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &no_alarm("a3")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &alarm("a1")).await.unwrap(), Change::Unchanged);
	let mut moved = alarm("a1");
	moved["body"]["next"] = json!(1_552_710);
	assert!(matches!(put(&pool, A, &moved).await, Err(ClockError::Rewritten)), "a different reading under a held id");
	let mut other = alarm("a4");
	other["body"]["phone"] = json!("b71d");
	assert_eq!(put(&pool, B, &other).await.unwrap(), Change::Added);
	let mut conn = pool.acquire().await.unwrap();
	assert_eq!(
		records(&mut conn, A, 1078, 1079).await.unwrap(),
		[alarm("a1"), alarm_off("a2"), no_alarm("a3")],
		"each reading on the day it was read, only A's own"
	);
	assert_eq!(records(&mut conn, B, 1078, 1079).await.unwrap(), [other], "only B's own");
	drop(conn);
	let err = sqlx::query("UPDATE clock_record SET body = '{}' WHERE record_id = 'a1'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "an alarm is never updated: {err}");
}

/// An alarm is a kind no CHECK ever named: down of the last rebuild refuses
/// while one is held, and discards nothing.
#[tokio::test]
async fn down_of_the_last_rebuild_refuses_a_held_alarm() {
	let pool = pool().await;
	put(&pool, A, &alarm("a1")).await.unwrap();
	let held = rows(&pool).await;
	let fresh = schema(&pool).await;
	let refused = MIGRATOR.undo(&pool, BEFORE_HOLD).await.unwrap_err();
	assert!(
		refused.to_string().contains("CHECK constraint failed: kind IN"),
		"down refuses while an alarm is held: {refused}"
	);
	assert_eq!(rows(&pool).await, held, "and discards nothing");
	assert_eq!(schema(&pool).await, fresh, "and leaves the table as it was");
}

/// 45 minutes of use from 05:00 on Clock day 1078, read at 06:20, as the
/// phone sends it:
/// `YouTube` in front for 32 of them, `X` for 8.
fn usage(id: &str) -> Value {
	record(
		id,
		"usage",
		1078,
		json!({ "from": 1_552_620, "until": 1_552_665, "apps": [["YouTube", 32], ["X", 8]], "phone": "5f0c9a2e", "recordedAt": 1_552_700, "seq": 7 }),
	)
}

#[test]
fn a_usage_stretch_is_taken_and_kept_as_sent() {
	let stretch = usage("u1");
	let parsed = parse("u1", stretch.to_string().as_bytes()).unwrap();
	assert_eq!(parsed.canonical(), stretch.to_string());
	assert_eq!(parsed.kind().as_str(), "usage");
	let wire = br#"{"body":{"apps":[["YouTube",32],["X",8]],"from":1552620,"phone":"5f0c9a2e","recordedAt":1552700,"seq":7,"until":1552665},"day":1078,"id":"u9","kind":"usage","recordedAt":"2026-12-14T06:20:00.000Z"}"#;
	assert_eq!(parse("u9", wire).unwrap().canonical().as_bytes(), wire, "the phone's own example");
	let mut day = usage("u1");
	day["body"]["until"] = json!(1_552_620 + 1440);
	day["body"]["apps"] = json!([["YouTube", 1440]]);
	assert!(parse("u1", day.to_string().as_bytes()).is_ok(), "a whole day, one app in front throughout");
	let mut many = usage("u1");
	many["body"]["apps"] = json!((0..24).map(|n| json!([String::from("app") + &n.to_string(), 1])).collect::<Vec<_>>());
	assert!(parse("u1", many.to_string().as_bytes()).is_ok(), "24 apps");
	for name in ["é".repeat(64), "😀".repeat(32)] {
		let mut edge = usage("u1");
		edge["body"]["apps"][0][0] = json!(name);
		assert!(parse("u1", edge.to_string().as_bytes()).is_ok(), "a name of 64 UTF-16 units, not bytes");
	}
}

#[test]
fn a_usage_stretch_the_phone_would_refuse_is_refused() {
	let twenty_five: Vec<Value> = (0..25).map(|n| json!([String::from("app") + &n.to_string(), 1])).collect();
	for (apps, why) in [
		(json!([]), "no app"),
		(json!(twenty_five), "25 apps"),
		(json!([["YouTube", 10], ["YouTube", 5]]), "a name twice"),
		(json!([["YouTube", 0]]), "no minutes"),
		(json!([["YouTube", -1]]), "negative minutes"),
		(json!([["YouTube", 46]]), "more minutes than the stretch"),
		(json!([["YouTube", 40], ["X", 6]]), "together more than the stretch"),
		(json!([["", 5]]), "an empty name"),
		(json!([["a".repeat(65), 5]]), "a name of 65 units"),
		(json!([["😀".repeat(33), 5]]), "a name of 66 UTF-16 units"),
	] {
		let mut body = usage("u1");
		body["body"]["apps"] = apps;
		assert_eq!(fields(&body), ["body.apps"], "{why}");
	}
	for (key, value) in [
		("until", json!(1_552_620)),
		("until", json!(1_552_619)),
		("until", json!(1_552_620 + 1441)),
		("until", json!(null)),
		("from", json!(1.5)),
		("apps", json!(null)),
		("apps", json!({ "YouTube": 32 })),
		("apps", json!([["YouTube", 32, "extra"]])),
		("apps", json!([["YouTube"]])),
		("apps", json!([[7, 32]])),
		("apps", json!([["YouTube", 1.5]])),
		("apps", json!([["YouTube", "32"]])),
		("phone", json!("")),
		("phone", json!("p".repeat(65))),
		("phone", json!("😀".repeat(33))),
		("phone", json!(7)),
		("phone", json!(null)),
		("recordedAt", json!(9_007_199_254_740_992_i64)),
		("recordedAt", json!(0.5)),
		("seq", json!(-9_007_199_254_740_992_i64)),
		("seq", json!(null)),
	] {
		let mut body = usage("u1");
		body["body"][key] = value;
		assert_eq!(fields(&body), ["body"], "{key}: {}", body["body"][key]);
	}
	for (from, why) in [(-9_007_199_254_740_992_i64, "from below the safe range"), (9_007_199_254_740_991 - 44, "until above it")] {
		let mut body = usage("u1");
		body["body"]["from"] = json!(from);
		body["body"]["until"] = json!(from + 45);
		assert_eq!(fields(&body), ["body"], "{why}, the span otherwise fine");
	}
	for key in ["from", "until", "apps", "phone", "recordedAt", "seq"] {
		let mut body = usage("u1");
		body["body"].as_object_mut().unwrap().remove(key);
		assert_eq!(fields(&body), ["body"], "a usage stretch has its {key}");
	}
	for extra in ["package", "note", "title"] {
		let mut body = usage("u1");
		body["body"][extra] = json!("com.google.android.youtube");
		assert_eq!(fields(&body), ["body"], "a usage body holds only its own fields, not {extra}");
	}
}

#[tokio::test]
async fn a_usage_stretch_is_stored_once_and_read_back_by_day() {
	let pool = pool().await;
	let mut later = usage("u2");
	later["body"]["from"] = json!(1_552_700);
	later["body"]["until"] = json!(1_552_760);
	assert_eq!(put(&pool, A, &usage("u1")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &later).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &usage("u1")).await.unwrap(), Change::Unchanged);
	let mut recounted = usage("u1");
	recounted["body"]["apps"] = json!([["YouTube", 33], ["X", 8]]);
	assert!(matches!(put(&pool, A, &recounted).await, Err(ClockError::Rewritten)), "a different count under a held id");
	assert_eq!(put(&pool, B, &usage("u3")).await.unwrap(), Change::Added);
	let mut conn = pool.acquire().await.unwrap();
	assert_eq!(records(&mut conn, A, 1078, 1079).await.unwrap(), [usage("u1"), later], "only A's own");
	assert_eq!(records(&mut conn, B, 1078, 1079).await.unwrap(), [usage("u3")], "only B's own");
	drop(conn);
	let err = sqlx::query("UPDATE clock_record SET body = '{}' WHERE record_id = 'u1'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "a usage stretch is never updated: {err}");
}

/// A usage stretch is a kind no CHECK ever named: down of the last rebuild
/// refuses while one is held, and discards nothing.
#[tokio::test]
async fn down_of_the_last_rebuild_refuses_a_held_usage_stretch() {
	let pool = pool().await;
	put(&pool, A, &usage("u1")).await.unwrap();
	let held = rows(&pool).await;
	let fresh = schema(&pool).await;
	let refused = MIGRATOR.undo(&pool, BEFORE_HOLD).await.unwrap_err();
	assert!(
		refused.to_string().contains("CHECK constraint failed: kind IN"),
		"down refuses while a usage stretch is held: {refused}"
	);
	assert_eq!(rows(&pool).await, held, "and discards nothing");
	assert_eq!(schema(&pool).await, fresh, "and leaves the table as it was");
}

/// TOPIK offered for the planned hour from 19:00 to 20:00 UTC on Clock day
/// 1078, as Clock makes it (paulgsc/some-ui#3950).
fn offer(id: &str) -> Value {
	record(
		id,
		"offer",
		1078,
		json!({ "practice": "topik", "from": "2026-12-14T19:00:00.000Z", "until": "2026-12-14T20:00:00.000Z", "because": "planned-hour" }),
	)
}

#[test]
fn an_offer_is_taken_and_kept_as_sent() {
	for because in ["planned-hour", "reported-stop"] {
		let mut made = offer("f1");
		made["body"]["because"] = json!(because);
		let parsed = parse("f1", made.to_string().as_bytes()).unwrap();
		assert_eq!(parsed.canonical(), made.to_string(), "{because}");
		assert_eq!(parsed.kind().as_str(), "offer");
	}
	let wire = br#"{"body":{"because":"reported-stop","from":"2026-12-14T12:10:00.000Z","practice":"rust-rounds","until":"2026-12-14T12:25:00.000Z"},"day":1078,"id":"0f8e2c1a-5b7d-4e3f-9a60-2d1c4b8e7f90","kind":"offer","recordedAt":"2026-12-14T12:10:00.000Z"}"#;
	assert_eq!(
		parse("0f8e2c1a-5b7d-4e3f-9a60-2d1c4b8e7f90", wire).unwrap().canonical().as_bytes(),
		wire,
		"an offer made at a reported stop, under its own UUID"
	);
	let mut brief = offer("f1");
	brief["body"]["until"] = json!("2026-12-14T19:00:00.001Z");
	assert!(parse("f1", brief.to_string().as_bytes()).is_ok(), "a window a millisecond long");
}

#[test]
fn an_offer_the_phone_would_refuse_is_refused() {
	for (until, why) in [("2026-12-14T19:00:00.000Z", "as long as nothing"), ("2026-12-14T18:59:59.999Z", "ending before it starts")] {
		let mut body = offer("f1");
		body["body"]["until"] = json!(until);
		assert_eq!(fields(&body), ["body.until"], "{why}");
	}
	for (key, value) in [
		("from", json!("2026-12-14T19:00:00Z")),
		("from", json!("2026-12-14T19:00:00.000+00:00")),
		("from", json!("2026-12-14")),
		("from", json!(1_552_620)),
		("until", json!(null)),
		("until", json!("2026-12-14T21:00:00.000+01:00")),
		("practice", json!("p".repeat(65))),
		("practice", json!(null)),
		("practice", json!(7)),
		("because", json!("free-hour")),
		("because", json!("Planned-Hour")),
		("because", json!(null)),
	] {
		let mut body = offer("f1");
		body["body"][key] = value;
		assert_eq!(fields(&body), ["body"], "{key}: {}", body["body"][key]);
	}
	for id in ["of.1", "of:1", "offer 1", "é1"] {
		assert_eq!(fields(&offer(id)), ["id"], "an entered could not name offer {id}");
	}
	assert_eq!(fields(&offer(&"o".repeat(65))), ["id"], "named once, not twice");
	for key in ["practice", "from", "until", "because"] {
		let mut body = offer("f1");
		body["body"].as_object_mut().unwrap().remove(key);
		assert_eq!(fields(&body), ["body"], "an offer has its {key}");
	}
	for extra in ["note", "words", "entry"] {
		let mut body = offer("f1");
		body["body"][extra] = json!("a free hour before dinner");
		assert_eq!(fields(&body), ["body"], "an offer's body holds only its own fields, not {extra}");
	}
}

#[tokio::test]
async fn an_offer_is_stored_once_and_read_back_by_day() {
	let pool = pool().await;
	let mut later = offer("f2");
	later["body"]["from"] = json!("2026-12-14T21:00:00.000Z");
	later["body"]["until"] = json!("2026-12-14T21:30:00.000Z");
	assert_eq!(put(&pool, A, &offer("f1")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &later).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &offer("f1")).await.unwrap(), Change::Unchanged);
	let mut moved = offer("f1");
	moved["body"]["until"] = json!("2026-12-14T20:30:00.000Z");
	assert!(matches!(put(&pool, A, &moved).await, Err(ClockError::Rewritten)), "a different window under a held id");
	assert_eq!(put(&pool, B, &offer("f3")).await.unwrap(), Change::Added);
	let mut conn = pool.acquire().await.unwrap();
	assert_eq!(records(&mut conn, A, 1078, 1079).await.unwrap(), [offer("f1"), later], "only A's own");
	assert_eq!(records(&mut conn, B, 1078, 1079).await.unwrap(), [offer("f3")], "only B's own");
	drop(conn);
	let err = sqlx::query("UPDATE clock_record SET body = '{}' WHERE record_id = 'f1'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "an offer is never updated: {err}");
}

/// An offer is a kind no CHECK ever named: down of the last rebuild refuses
/// while one is held, and discards nothing.
#[tokio::test]
async fn down_of_the_last_rebuild_refuses_a_held_offer() {
	let pool = pool().await;
	put(&pool, A, &offer("f1")).await.unwrap();
	let held = rows(&pool).await;
	let fresh = schema(&pool).await;
	let refused = MIGRATOR.undo(&pool, BEFORE_HOLD).await.unwrap_err();
	assert!(
		refused.to_string().contains("CHECK constraint failed: kind IN"),
		"down refuses while an offer is held: {refused}"
	);
	assert_eq!(rows(&pool).await, held, "and discards nothing");
	assert_eq!(schema(&pool).await, fresh, "and leaves the table as it was");
}

/// One node of a tree of modes: a leaf with `kind`, else a ring of `cycle`.
fn node(id: &str, name: &str, glyph: &str, hue: &str, kind: Option<&str>, cycle: Option<Vec<Value>>) -> Value {
	let mut it = json!({ "id": id, "name": name, "glyph": glyph, "hue": hue });
	if let Some(kind) = kind {
		it["kind"] = json!(kind);
	}
	if let Some(cycle) = cycle {
		it["cycle"] = Value::Array(cycle);
	}
	it
}

fn leaf(id: &str, name: &str, glyph: &str, hue: &str, kind: &str) -> Value {
	node(id, name, glyph, hue, Some(kind), None)
}

fn ring(id: &str, name: &str, glyph: &str, hue: &str, cycle: Vec<Value>) -> Value {
	node(id, name, glyph, hue, None, Some(cycle))
}

fn routine(id: &str, name: &str, glyph: &str, hue: &str, cycle: Vec<Value>) -> Value {
	let mut it = ring(id, name, glyph, hue, cycle);
	it["routine"] = json!(true);
	it
}

/// The tree the phone seeds, as paulgsc/some-ui's `modes.ts` and its names
/// hold it with My projects (paulgsc/some-ui#3963): four places, both
/// routines, a path four deep (`home/sleep/prepare/teeth`), one id under two
/// parents (`home/leisure`, `out/leisure`), and both old paths in `was`.
fn seed_places() -> Value {
	let mut topik = leaf("topik", "TOPIK", "hangul", "red", "practice");
	topik["practice"] = json!("topik");
	let mut rust = leaf("rust-rounds", "Rust Rounds", "code", "orange", "practice");
	rust["practice"] = json!("rust-rounds");
	let mut interview = leaf("interview", "Interview prep", "talk", "teal", "practice");
	interview["practice"] = json!("interview");
	json!([
		ring(
			"home",
			"Home",
			"house",
			"orange",
			vec![
				routine(
					"wake",
					"Getting up",
					"sunrise",
					"yellow",
					vec![
						leaf("in-bed", "Awake in bed", "alarm", "violet", "other"),
						leaf("wash", "Washing up", "drops", "teal", "other"),
						leaf("dress", "Getting dressed", "shirt", "orange", "other"),
					]
				),
				leaf("eat", "Eating", "meal", "orange", "other"),
				ring("study", "Studying", "book", "blue", vec![topik, rust, interview]),
				leaf("projects", "My projects", "repo", "yellow", "work"),
				leaf("leisure", "Leisure", "screen", "violet", "leisure"),
				leaf("clean", "Cleaning", "broom", "teal", "other"),
				leaf("wind-down", "Winding down", "sunset", "green", "leisure"),
				ring(
					"sleep",
					"Sleep",
					"bed",
					"red",
					vec![
						routine(
							"prepare",
							"Getting ready for bed",
							"moon",
							"blue",
							vec![
								leaf("teeth", "Brushing teeth", "smile", "teal", "other"),
								leaf("bathe", "Bathing", "bath", "blue", "other"),
								leaf("clothes", "Setting out clothes", "shirt", "orange", "other"),
								leaf("bed", "Making the bed", "bed-made", "violet", "other"),
							]
						),
						leaf("asleep", "Asleep", "bed", "red", "sleep"),
					]
				),
			]
		),
		leaf("car", "Driving", "car", "red", "drive"),
		ring(
			"work",
			"Work",
			"briefcase",
			"blue",
			vec![leaf("working", "Working", "tools", "blue", "work"), leaf("break", "A break", "cup", "yellow", "rest"),]
		),
		ring(
			"out",
			"Out",
			"pin",
			"green",
			vec![
				leaf("appointment", "An appointment", "calendar", "teal", "appointment"),
				leaf("errand", "An errand", "bag", "green", "other"),
				leaf("leisure", "Out for fun", "ticket", "violet", "leisure"),
			]
		),
	])
}

/// A version of the tree as the phone saves it (paulgsc/some-ui#3965): the
/// seed, with `was` reading the two paths the tree has since turned into
/// parents.
fn modes(id: &str) -> Value {
	record(
		id,
		"modes",
		1079,
		json!({ "v": 1, "places": seed_places(), "was": { "home/wake": "home/wake/in-bed", "home/sleep": "home/sleep/asleep" } }),
	)
}

/// `levels` nodes, each the one child of the one before, every id `a`: a
/// path of `levels` letters and `levels - 1` slashes.
fn chain(levels: usize) -> Value {
	let mut it = leaf("a", "A", "pin", "red", "other");
	for _ in 1..levels {
		it = ring("a", "A", "pin", "red", vec![it]);
	}
	it
}

#[test]
fn a_tree_of_modes_is_taken_and_kept_as_sent() {
	let saved = modes("t1");
	let parsed = parse("t1", saved.to_string().as_bytes()).unwrap();
	assert_eq!(parsed.canonical(), saved.to_string());
	assert_eq!(parsed.kind().as_str(), "modes");
	let mut none_was = modes("t1");
	none_was["body"]["was"] = json!({});
	assert!(parse("t1", none_was.to_string().as_bytes()).is_ok(), "no old paths yet");
	let mut hidden = modes("t1");
	hidden["body"]["places"][0]["cycle"][5]["hidden"] = json!(true);
	assert!(parse("t1", hidden.to_string().as_bytes()).is_ok(), "a hidden task");
	let mut named = modes("t1");
	named["body"]["places"][1]["name"] = json!("é".repeat(64));
	assert!(parse("t1", named.to_string().as_bytes()).is_ok(), "a name of 64 units");
	let mut long_id = modes("t1");
	long_id["body"]["places"][1]["id"] = json!("c".repeat(64));
	assert!(parse("t1", long_id.to_string().as_bytes()).is_ok(), "a place's id, and so its path, of 64 units");
	let mut deepest = modes("t1");
	deepest["body"]["places"] = json!([chain(32)]);
	assert!(parse("t1", deepest.to_string().as_bytes()).is_ok(), "32 levels: a path of 63 units");
}

#[test]
fn a_tree_of_modes_the_phone_would_refuse_is_refused() {
	let places = |edit: &dyn Fn(&mut Value)| {
		let mut tree = modes("t1");
		edit(&mut tree["body"]["places"]);
		fields(&tree)
	};
	for (why, edit) in [
		("no places", &(|p: &mut Value| *p = json!([])) as &dyn Fn(&mut Value)),
		("two places of one id", &|p| p[1]["id"] = json!("home")),
		("two tasks of one id", &|p| p[0]["cycle"][0]["cycle"][1]["id"] = json!("in-bed")),
		("an id with a slash", &|p| p[1]["id"] = json!("car/park")),
		("an empty id", &|p| p[1]["id"] = json!("")),
		("an id of a number", &|p| p[1]["id"] = json!(7)),
		("a path past 64", &|p| p[0]["cycle"][2]["id"] = json!("c".repeat(60))),
		("33 levels", &|p| *p = json!([chain(33)])),
		("no name", &|p| drop(p[1].as_object_mut().unwrap().remove("name"))),
		("an empty name", &|p| p[1]["name"] = json!("")),
		("a name past 64", &|p| p[1]["name"] = json!("n".repeat(65))),
		("no glyph", &|p| drop(p[1].as_object_mut().unwrap().remove("glyph"))),
		("a hue of null", &|p| p[1]["hue"] = json!(null)),
		("a leaf with no kind", &|p| drop(p[1].as_object_mut().unwrap().remove("kind"))),
		("a kind and a ring", &|p| p[0]["kind"] = json!("other")),
		("a practice on a ring", &|p| p[0]["cycle"][2]["practice"] = json!("topik")),
		("a routine leaf", &|p| p[1]["routine"] = json!(true)),
		("an empty ring", &|p| p[0]["cycle"][2]["cycle"] = json!([])),
		("a ring of an object", &|p| p[0]["cycle"] = json!({})),
		("hidden false", &|p| p[1]["hidden"] = json!(false)),
		("routine null", &|p| p[0]["cycle"][0]["routine"] = json!(null)),
		("a node of a word", &|p| p[1] = json!("car")),
		("a field the phone does not send", &|p| p[1]["note"] = json!("my car")),
	] {
		assert_eq!(places(edit), ["body.places"], "{why}");
	}
	for (key, value) in [("v", json!(2)), ("v", json!(null)), ("places", json!({})), ("was", json!([])), ("note", json!("x"))] {
		let mut tree = modes("t1");
		tree["body"][key] = value;
		assert_eq!(fields(&tree), ["body"], "{key}: {}", tree["body"][key]);
	}
	for key in ["v", "places", "was"] {
		let mut tree = modes("t1");
		tree["body"].as_object_mut().unwrap().remove(key);
		assert_eq!(fields(&tree), ["body"], "a tree has its {key}");
	}
	for was in [
		json!({ "home/wake": 7 }),
		json!({ "": "car" }),
		json!({ "home/wake": "" }),
		json!({ "a": "p".repeat(65) }),
		json!({ "p".repeat(65): "car" }),
	] {
		let mut tree = modes("t1");
		tree["body"]["was"] = was.clone();
		assert_eq!(fields(&tree), ["body.was"], "{was}");
	}
}

#[tokio::test]
async fn a_tree_of_modes_is_stored_once_and_read_back_by_day() {
	let pool = pool().await;
	let mut later = modes("t2");
	later["body"]["places"][1]["name"] = json!("In the car");
	assert_eq!(put(&pool, A, &modes("t1")).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &later).await.unwrap(), Change::Added);
	assert_eq!(put(&pool, A, &modes("t1")).await.unwrap(), Change::Unchanged);
	let mut renamed = modes("t1");
	renamed["body"]["places"][0]["name"] = json!("House");
	assert!(matches!(put(&pool, A, &renamed).await, Err(ClockError::Rewritten)), "a version is never rewritten");
	assert_eq!(put(&pool, B, &modes("t3")).await.unwrap(), Change::Added);
	let mut conn = pool.acquire().await.unwrap();
	assert_eq!(records(&mut conn, A, 1079, 1080).await.unwrap(), [modes("t1"), later], "only A's own");
	assert_eq!(records(&mut conn, B, 1079, 1080).await.unwrap(), [modes("t3")], "only B's own");
	drop(conn);
	let err = sqlx::query("UPDATE clock_record SET body = '{}' WHERE record_id = 't1'").execute(&pool).await.unwrap_err();
	assert!(err.to_string().contains("append-only"), "a tree of modes is never updated: {err}");
}

/// A tree of modes is a kind no CHECK ever named: down of the last rebuild
/// refuses while one is held, and discards nothing.
#[tokio::test]
async fn down_of_the_last_rebuild_refuses_a_held_tree_of_modes() {
	let pool = pool().await;
	put(&pool, A, &modes("t1")).await.unwrap();
	let held = rows(&pool).await;
	let fresh = schema(&pool).await;
	let refused = MIGRATOR.undo(&pool, BEFORE_HOLD).await.unwrap_err();
	assert!(
		refused.to_string().contains("CHECK constraint failed: kind IN"),
		"down refuses while a tree of modes is held: {refused}"
	);
	assert_eq!(rows(&pool).await, held, "and discards nothing");
	assert_eq!(schema(&pool).await, fresh, "and leaves the table as it was");
}
