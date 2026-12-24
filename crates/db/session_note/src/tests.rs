use super::{after, put, read, Change, Kind, SessionNoteError, BODY_CEILING, MAX_REVISIONS, PAGE};
use serde_json::{json, Value};
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
/// A migration before `20261223000200_create_session_note`.
const PREVIOUS_MIGRATION: i64 = 20_261_220_000_300;
const T0: &str = "2026-12-23T07:00:00.000Z";
const T1: &str = "2026-12-23T12:00:00.000Z";
const A: &str = "subject-a";
const B: &str = "subject-b";
const SESSION: &str = "0b5e8a52-5c1c-4d3e-9d37-6f2f3a1f7a10";

async fn pool() -> SqlitePool {
	let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
	MIGRATOR.run(&pool).await.unwrap();
	pool
}

async fn write(pool: &SqlitePool, subject: &str, kind: &str, key: &str, body: &Value, now: &str) -> Result<(Change, i64), SessionNoteError> {
	put(&mut pool.acquire().await.unwrap(), subject, kind, key, body.to_string().as_bytes(), now)
		.await
		.map(|(change, entry)| (change, entry.revision))
}

/// The keys and revisions a read after `cursor` lists, its `next` and `more`.
async fn listed(pool: &SqlitePool, subject: &str, kind: Kind, cursor: i64) -> (Vec<(String, i64)>, i64, bool) {
	let page = after(&mut pool.acquire().await.unwrap(), subject, kind, cursor).await.unwrap();
	(page.entries.into_iter().map(|entry| (entry.key, entry.revision)).collect(), page.next, page.more)
}

async fn rows(pool: &SqlitePool) -> i64 {
	sqlx::query_scalar("SELECT COUNT(*) FROM session_note").fetch_one(pool).await.unwrap()
}

fn paths(session: &str, opens: i64) -> Value {
	json!({ "sessionId": session, "opens": opens, "glances": 1, "takenBack": 0, "pickUps": 1 })
}

#[tokio::test]
async fn the_migration_round_trips_and_refuses_to_drop_a_record() {
	let pool = pool().await;
	let tables = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'session_note'");
	assert_eq!(tables().fetch_one(&pool).await.unwrap(), 1);
	MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap();
	assert_eq!(tables().fetch_one(&pool).await.unwrap(), 0, "down drops an empty table");
	MIGRATOR.run(&pool).await.unwrap();
	assert_eq!(tables().fetch_one(&pool).await.unwrap(), 1, "up recreates it");

	write(&pool, A, "paths", SESSION, &paths(SESSION, 1), T0).await.unwrap();
	assert!(MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.is_err(), "down refuses once the record holds a row");
	assert_eq!(rows(&pool).await, 1, "and leaves it as it was");
}

/// The columns the migration describes and no others: a new one is a decision
/// about what the server learns from a note.
#[tokio::test]
async fn the_table_holds_exactly_its_described_columns() {
	let pool = pool().await;
	let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('session_note') ORDER BY cid")
		.fetch_all(&pool)
		.await
		.unwrap();
	assert_eq!(columns, ["seq", "subject_id", "kind", "note_key", "revision", "body", "sha256", "written_at"]);
}

#[tokio::test]
async fn every_change_is_a_new_revision_and_every_old_one_stays() {
	let pool = pool().await;
	assert_eq!(write(&pool, A, "paths", SESSION, &paths(SESSION, 1), T0).await.unwrap(), (Change::Added, 1));
	assert_eq!(
		write(&pool, A, "paths", SESSION, &paths(SESSION, 1), T1).await.unwrap(),
		(Change::Unchanged, 1),
		"the same bytes write nothing"
	);
	assert_eq!(write(&pool, A, "paths", SESSION, &paths(SESSION, 2), T1).await.unwrap(), (Change::Replaced, 2));
	assert_eq!(
		write(&pool, A, "paths", SESSION, &paths(SESSION, 1), T1).await.unwrap(),
		(Change::Replaced, 3),
		"an earlier body again is a change"
	);
	let kept: Vec<String> = sqlx::query_scalar("SELECT body FROM session_note ORDER BY revision").fetch_all(&pool).await.unwrap();
	assert_eq!(kept, [1, 2, 1].map(|opens| paths(SESSION, opens).to_string()));
	let update = sqlx::query("UPDATE session_note SET body = '{}'").execute(&pool).await;
	assert!(update.unwrap_err().to_string().contains("append-only"), "no row is ever updated");
}

#[tokio::test]
async fn a_note_is_kept_as_sent_and_a_refused_one_names_its_fields() {
	let pool = pool().await;
	let stop = String::from(SESSION) + ".1798052651201";
	let sent = String::from("{ \"sessionId\" : \"") + SESSION + "\",\"sessionCreatedAt\":\"2026-12-23T18:40:00.000Z\",\"reason\":null }";
	let padded = String::from("\n ") + &sent + "\r\n";
	let (change, entry) = put(&mut pool.acquire().await.unwrap(), A, "stop", &stop, padded.as_bytes(), T0).await.unwrap();
	assert_eq!(
		(change, entry.body.get()),
		(Change::Added, sent.as_str()),
		"byte for byte, but for the whitespace around it"
	);
	let page = after(&mut pool.acquire().await.unwrap(), A, Kind::Stop, 0).await.unwrap();
	assert_eq!(page.entries[0].body.get(), sent);

	let fields = |kind: &str, key: &str, body: &[u8]| -> Vec<&'static str> {
		read(kind, key, body).map_or_else(|problems| problems.into_iter().map(|(field, _)| field).collect(), |_| Vec::new())
	};
	let good = paths(SESSION, 1).to_string();
	let good = good.as_bytes();
	assert_eq!(fields("paths", SESSION, good), Vec::<&str>::new());
	assert_eq!(fields("stop", &stop, good), Vec::<&str>::new());
	assert_eq!(fields("path", SESSION, good), ["kind"]);
	assert_eq!(fields("path", SESSION, b"[]"), ["kind", "body"], "every problem is named");
	for key in [
		SESSION,
		".1798052651201",
		&(stop.clone() + "x"),
		&(String::from(SESSION) + "."),
		&(stop.clone() + "00000000"),
	] {
		assert_eq!(fields("stop", key, good), ["key"], "{key}");
	}
	assert_eq!(fields("answers", "a b", good), ["key"]);
	assert_eq!(fields("answers", "another", good), ["body"], "a note of another session");
	assert_eq!(fields("paths", &stop, good), ["body"], "a stop's key names no session here");
	let created = |at: Value| json!({ "sessionId": SESSION, "sessionCreatedAt": at }).to_string();
	assert_eq!(
		fields("paths", SESSION, created(Value::Null).as_bytes()),
		Vec::<&str>::new(),
		"the phone may no longer know it"
	);
	assert_eq!(fields("paths", SESSION, created(json!("yesterday")).as_bytes()), ["body"]);
	assert_eq!(fields("paths", SESSION, created(json!(5)).as_bytes()), ["body"]);
	let array = json!([SESSION, null]).to_string();
	assert_eq!(fields("paths", SESSION, array.as_bytes()), ["body"], "an array is no note");
	for body in [&b"{ not json"[..], b"{}", b"\xff", b""] {
		assert_eq!(fields("paths", SESSION, body), ["body"]);
	}
	let big = |more: usize| {
		let mut body = json!({ "sessionId": SESSION, "x": "" }).to_string();
		let room = BODY_CEILING - body.len() + more;
		body.insert_str(body.len() - 2, &"x".repeat(room));
		body
	};
	assert_eq!(big(0).len(), BODY_CEILING);
	assert_eq!(fields("paths", SESSION, big(0).as_bytes()), Vec::<&str>::new());
	assert_eq!(fields("paths", SESSION, big(1).as_bytes()), ["body"]);

	assert!(matches!(write(&pool, A, "stop", SESSION, &paths(SESSION, 1), T0).await, Err(SessionNoteError::Invalid(_))));
	assert_eq!(rows(&pool).await, 1, "a refused note writes nothing");
}

#[tokio::test]
async fn a_full_note_refuses_a_change_and_keeps_what_stands() {
	let pool = pool().await;
	for opens in 1..=MAX_REVISIONS {
		write(&pool, A, "paths", SESSION, &paths(SESSION, opens), T0).await.unwrap();
	}
	assert!(matches!(write(&pool, A, "paths", SESSION, &paths(SESSION, 0), T1).await, Err(SessionNoteError::Full)));
	assert_eq!(rows(&pool).await, MAX_REVISIONS);
	assert_eq!(
		write(&pool, A, "paths", SESSION, &paths(SESSION, MAX_REVISIONS), T1).await.unwrap(),
		(Change::Unchanged, MAX_REVISIONS),
		"what stands is still held"
	);
	assert_eq!(
		write(&pool, A, "paths", "another", &paths("another", 0), T1).await.unwrap(),
		(Change::Added, 1),
		"no other note is full"
	);
}

#[tokio::test]
async fn a_read_goes_on_from_its_cursor_and_lists_only_the_latest() {
	let pool = pool().await;
	assert_eq!(listed(&pool, A, Kind::Paths, 0).await, (Vec::new(), 0, false));
	for (subject, kind, key) in [(A, "paths", "one"), (A, "paths", "two"), (A, "answers", "one"), (B, "paths", "three")] {
		write(&pool, subject, kind, key, &paths(key, 1), T0).await.unwrap();
	}
	let (keys, cursor, more) = listed(&pool, A, Kind::Paths, 0).await;
	assert_eq!((keys, more), (vec![("one".to_owned(), 1), ("two".to_owned(), 1)], false), "its own kind and subject only");
	assert_eq!(listed(&pool, A, Kind::Paths, cursor).await, (Vec::new(), cursor, false), "nothing new keeps the cursor");

	write(&pool, A, "paths", "one", &paths("one", 2), T1).await.unwrap();
	assert_eq!(listed(&pool, A, Kind::Paths, cursor).await.0, [("one".to_owned(), 2)], "a replaced note comes again");
	assert_eq!(
		listed(&pool, A, Kind::Paths, 0).await.0,
		[("two".to_owned(), 1), ("one".to_owned(), 2)],
		"and only at its latest revision"
	);

	for n in 0..PAGE {
		let key = String::from("more-") + &n.to_string();
		write(&pool, A, "paths", &key, &paths(&key, 1), T1).await.unwrap();
	}
	let (first, next, more) = listed(&pool, A, Kind::Paths, 0).await;
	assert_eq!((first.len(), more), (PAGE, true));
	let (rest, _, more) = listed(&pool, A, Kind::Paths, next).await;
	assert_eq!((rest.len(), more), (2, false), "every note once across the pages");
	assert!(rest.iter().all(|note| !first.contains(note)));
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
		write(&pool, subject, "paths", SESSION, &paths(SESSION, 1), T0).await.unwrap();
	}
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
	let left: Vec<String> = sqlx::query_scalar("SELECT subject_id FROM session_note").fetch_all(&pool).await.unwrap();
	assert_eq!(left, [B], "A's notes went with A's account, B's stayed");
}
