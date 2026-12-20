//! The ring marker (paulgsc/server#1584, RR36): the one file the ringer
//! reads of home's.
//!
//! The on-call routine is not scheduled: it starts when a Rust Rounds ask is
//! due. [`ring`] writes `${STORAGE}/routine/ring` ([`folder`], [`RING`])
//! with the unanswered asks, at most `drama_prompt_repo::RING_MAX`, the latest
//! due, soonest first, as
//! `{"schema":"server.routine-ring/1","at":…,"answers":true,"asks":[{"stamp","due"},…]}`:
//! stamps and instants only, never a subject, a ref or what an ask is
//! about. `answers` says whether `asks` leaves out the answered ones
//! ([`ANSWERS`], `true`: an ask is answered once its subject's `brief`
//! holds the routine's `rust-answer-<digits>.json`). An empty list is written too, so the ringer's path unit
//! fires. The ringer, a process of its own (`rust-asks-ringer` in the
//! ledger), reads that file and nothing else of home's, and fires the
//! routine; `file_host` never calls Anthropic and never holds its token.
//!
//! It is written after each `PUT` of an ask, a repeat included, so a phone's
//! retry mends a write the first request lost; after an account's deletion,
//! so the marker names none of its asks; once at start; and after each
//! mailbox pass that kept a file, which may be an answer. A write whose
//! `asks` are what the marker already holds is skipped, so the ringer's path
//! unit fires only on a change. Nothing polls.

use chrono::{DateTime, SecondsFormat, Utc};
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt as _;

/// `${STORAGE}/routine` on the host: the folder of the ring marker, beside
/// the database, as `deploy::FOLDER` is. The ringer's own state is in its
/// `ringer/`, which `file_host` never writes.
#[cfg(not(test))]
fn folder() -> PathBuf {
	PathBuf::from("/app/dbs/routine")
}

/// In tests, a folder of this test process's own under the system's
/// temporary folder, so no test writes under `/app` and no two runs share
/// one.
#[cfg(test)]
fn folder() -> PathBuf {
	std::env::temp_dir().join(String::from("file_host-test-routine-") + &std::process::id().to_string())
}

/// The ring marker's file name in [`folder`].
pub(crate) const RING: &str = "ring";
/// The file a marker is written to before it is renamed over [`RING`]
/// (agreed with the ringer). Only one `file_host` writes it, under
/// [`RING_LOCK`].
const RING_TEMP: &str = "ring.tmp";
/// What the ring marker is (agreed with the ringer, paulgsc/server#1584).
const RING_SCHEMA: &str = "server.routine-ring/1";

/// Whether `asks` leaves out the asks the routine answered: `true`, since
/// `drama_prompt_repo::ring` drops each ask whose `rust-answer-<digits>.json`
/// the subject's `brief` holds, so the ringer's refires apply (agreed with
/// the ringer, 2026-12-20; it was `false` before home read the answers).
const ANSWERS: bool = true;

/// One write of the marker at a time, each reading after the last: a write
/// that read before another ask's commit can never land after the write
/// that read it.
static RING_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Write the ring marker afresh, from the asks home holds as of now. A failure is counted (`failure::Step::RingMarker`) and goes no
/// further: the asks are held, and the next write, or the next start, makes
/// the marker good.
pub(crate) async fn ring(db: &SqlitePool) {
	if let Err(cause) = write_ring(db, &folder(), Utc::now).await {
		crate::failure::Failure::alone(crate::failure::Step::RingMarker, &cause);
	}
}

/// What [`ring`] does, with its failure as a value: the asks read, and the
/// marker written to a temporary file in `folder`, synced, and renamed over
/// [`RING`], so the ringer reads a whole marker or the one before.
async fn write_ring(db: &SqlitePool, folder: &Path, clock: impl FnOnce() -> DateTime<Utc>) -> Result<(), String> {
	let _one_at_a_time = RING_LOCK.lock().await;
	// Read under the lock, so a marker written later never says an earlier
	// `at`.
	let now = clock();
	let mut conn = db.acquire().await.map_err(|err| err.to_string())?;
	let due = drama_prompt_repo::ring(&mut conn).await.map_err(|err| err.to_string())?;
	drop(conn);
	if held_asks(folder).await.as_ref() == Some(&serde_json::json!(due)) {
		// What the marker holds already: no write, so the ringer's path
		// unit fires only when its asks change.
		return Ok(());
	}
	let mut body = serde_json::json!({
		"schema": RING_SCHEMA,
		"at": now.to_rfc3339_opts(SecondsFormat::Millis, true),
		"answers": ANSWERS,
		"asks": due,
	})
	.to_string();
	body.push('\n');
	put_atomically(folder, body.as_bytes()).await.map_err(|err| err.to_string())
}

/// The `asks` the marker in `folder` holds now, or `None` when there is
/// none that reads, or one of another schema or another `answers` (a marker
/// an older build wrote), which a write then makes.
async fn held_asks(folder: &Path) -> Option<serde_json::Value> {
	let Ok(bytes) = tokio::fs::read(folder.join(RING)).await else {
		return None;
	};
	let Ok(mut held) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
		return None;
	};
	(held["schema"] == RING_SCHEMA && held["answers"] == ANSWERS).then(|| held["asks"].take())
}

/// `body` as [`RING`] in `folder`: [`RING_TEMP`], synced, renamed over it, and the folder synced, so a crash leaves the
/// whole marker or the one before, never part of one.
async fn put_atomically(folder: &Path, body: &[u8]) -> std::io::Result<()> {
	tokio::fs::create_dir_all(folder).await?;
	let temp = folder.join(RING_TEMP);
	let mut file = tokio::fs::File::create(&temp).await?;
	file.write_all(body).await?;
	file.sync_all().await?;
	drop(file);
	tokio::fs::rename(&temp, folder.join(RING)).await?;
	tokio::fs::File::open(folder).await?.sync_all().await
}

#[cfg(test)]
mod tests {
	use super::{write_ring, RING};
	use chrono::{DateTime, Utc};
	use sqlx::sqlite::SqlitePoolOptions;
	use sqlx::SqlitePool;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	/// paulgsc/server#1584: the marker the ringer reads, as agreed: every
	/// subject's asks, soonest first, stamps and dues only,
	/// written whole over the last, with no temporary file left beside it.
	#[tokio::test]
	async fn the_ring_marker_holds_the_asks_and_nothing_else() {
		let pool = pool().await;
		let folder = tempfile::tempdir().unwrap();
		let marker = folder.path().join("routine");
		let now: DateTime<Utc> = "2026-12-20T20:00:00.000Z".parse().unwrap();
		write_ring(&pool, &marker, || now).await.unwrap();
		let read = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(marker.join(RING)).unwrap()).unwrap();
		assert_eq!(
			read(),
			serde_json::json!({ "schema": "server.routine-ring/1", "at": "2026-12-20T20:00:00.000Z", "answers": true, "asks": [] }),
			"no asks, and the folder made"
		);
		for (subject, stamp, due) in [
			(A, "rust-20261220T195900000Z", "2026-12-20T21:00:00.000Z"),
			("subject-b", "rust-20261220T195800000Z", "2026-12-20T20:30:00.000Z"),
			(A, "rust-20261101T000000000Z", "2026-11-01T00:00:00.000Z"),
		] {
			sqlx::query(
				"INSERT INTO drama_prompt (subject_id, stamp, text, ask, due, ref, written_at) VALUES (?1, ?2, '', 'try', ?3, '2026-w51:PASTE:2026-12-20T19:00:00.000Z', 'now')",
			)
			.bind(subject)
			.bind(stamp)
			.bind(due)
			.execute(&pool)
			.await
			.unwrap();
		}
		write_ring(&pool, &marker, || now).await.unwrap();
		assert_eq!(
			read(),
			serde_json::json!({
				"schema": "server.routine-ring/1",
				"at": "2026-12-20T20:00:00.000Z",
				"answers": true,
				"asks": [
					{ "stamp": "rust-20261101T000000000Z", "due": "2026-11-01T00:00:00.000Z" },
					{ "stamp": "rust-20261220T195800000Z", "due": "2026-12-20T20:30:00.000Z" },
					{ "stamp": "rust-20261220T195900000Z", "due": "2026-12-20T21:00:00.000Z" },
				],
			}),
			"soonest first, past due or not"
		);
		// A marker an older build wrote, the same asks but `answers: false`:
		// written over, so the ringer learns its refires now apply.
		let mut older = read();
		older["answers"] = serde_json::json!(false);
		std::fs::write(marker.join(RING), older.to_string()).unwrap();
		write_ring(&pool, &marker, || now).await.unwrap();
		assert_eq!(read()["answers"], true);
		let later: DateTime<Utc> = "2026-12-20T20:05:00.000Z".parse().unwrap();
		write_ring(&pool, &marker, || later).await.unwrap();
		assert_eq!(read()["at"], "2026-12-20T20:00:00.000Z", "the same asks: no write, so the ringer's path unit stays quiet");
		let names: Vec<String> = std::fs::read_dir(&marker).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
		assert_eq!(names, [RING]);
		assert!(!std::fs::read_to_string(marker.join(RING)).unwrap().contains("subject"), "no subject leaves home in it");
	}
}
