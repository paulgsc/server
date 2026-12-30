//! Rust Rounds on home (paulgsc/some-ui#2234, RR3): each round as the phone
//! pasted it, its programs, and how the rust-runner's recording of each
//! ended. `migrations/20261031000100_create_rust_round.up.sql` records the
//! design; in short:
//!
//! - **A round is its putter's** (docs/identity.md invariant 28).
//!   `rust_round` names the subject that put each round, and every read and
//!   write of it takes that subject and filters on it: another subject's
//!   round is not there. Ids are unique per subject.
//! - **Append-only, and kept until the account goes.** [`put_round`] stores
//!   a round under its subject and id, or nothing when that id already holds
//!   the same bytes; another body under a held id is refused
//!   ([`RoundError::Rewritten`]), never stored as a revision and never
//!   written over, since a round's id is never reused. No row of any table
//!   here is updated (the migration's triggers abort it). A round is deleted
//!   only with its account (a delete while the account stands is aborted);
//!   nothing else here is ever deleted.
//! - **Checked for what home needs, not more** ([`round::read`]): its size,
//!   its tag, its id, and every program to run.
//! - **One row per distinct program** (`rust_round_source`), stored with the
//!   round or the week ([`queue_week`], RR12) that first holds it, in the
//!   same transaction. A `/2` week's academy starters (RR25) are programs
//!   too, queued after its tickets'. A week's program in another language
//!   than Rust ([`week::Language`]) has no row: it stays in the week alone.
//!   It is the recording pass's queue, in the order programs arrived.
//! - **Runs are keyed to the bytes and the toolchain** (EX2, RX4):
//!   `rust_round_run` holds one row per program and toolchain, written only
//!   by [`keep_run`].
//! - **Recorded in arrival order, so what waits is one range read.** For a
//!   toolchain, the recorded programs are always the first ones to arrive:
//!   [`keep_run`] and [`keep_drop`] write only for the next program
//!   [`waiting`] would give, and refuse ([`Kept::OutOfOrder`]) anything else.
//!   So what still waits is every program after the toolchain's last run,
//!   which [`waiting`] reads with two indexed reads, however many programs
//!   are already recorded (RP2 in
//!   `apps/servers/file_host/docs/leetype-execution.md`).
//! - **The code is nobody's.** `rust_round_source`, `rust_round_run` and
//!   `rust_round_drop` hold a program's bytes and what rustc did with it, no
//!   subject (`privacy.rs`'s `NOT_SUBJECT_SCOPED`), and are shared by every
//!   round that holds the same program, whoever put it.
//! - **What the owner did with a week, and the card-era log** (RR14,
//!   paulgsc/some-ui#2689): [`sent`] keeps each week's draft until its
//!   deadline and its final at it (RR22), and the errors pasted in it,
//!   [`log`] each card-era session, all but the draft append-only, and all
//!   the subject's (`migrations/20261109000100_create_rust_week_record.up.sql`,
//!   `migrations/20261110000100_create_rust_week_draft_final.up.sql`).
//! - **The owner's work on a week, as spans of time** (RR26,
//!   paulgsc/some-ui#3250): [`work_span`] keeps each span's start and close,
//!   one span open at a time, append-only and the subject's
//!   (`migrations/20261119000200_create_rust_work_span_event.up.sql`).
//! - **The owner's desk** (paulgsc/some-ui#4659, #4660): [`desk`] reads a week
//!   as the desk may see it and keeps each stretch of work it measured,
//!   append-only and the subject's
//!   (`migrations/20261230000200_create_rust_desk.up.sql`).
//! - **What the owner picked in Quickfire** (paulgsc/some-ui#4472):
//!   [`quickfire`] reads a topic's weekly set and keeps each pick on it,
//!   append-only and the subject's
//!   (`migrations/20261229000100_create_quickfire_pick.up.sql`).

pub mod desk;
pub mod draft;
pub mod essay;
pub mod essay_video;
pub mod interview;
pub mod log;
pub mod quickfire;
pub mod revision;
pub mod round;
pub mod sent;
pub mod week;
pub mod work_span;

use crate::round::Round;
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use sqlx::SqliteConnection;

/// The most rounds [`rounds`] lists: the newest.
pub const LIST_LIMIT: i64 = 500;

/// How two RFC 3339 instants are ordered in time, whatever their offsets;
/// `None` when either is not one.
#[must_use]
pub fn instant_order(a: &str, b: &str) -> Option<std::cmp::Ordering> {
	let a = chrono::DateTime::parse_from_rfc3339(a).ok()?;
	let b = chrono::DateTime::parse_from_rfc3339(b).ok()?;
	Some(a.cmp(&b))
}

/// A key that sorts RFC 3339 instants in time, whatever their offsets.
///
/// Anything that is not an instant sorts after them. Strings alone misorder
/// `2026-11-10T10:00:00+02:00` (08:00 UTC) after `2026-11-10T09:00:00Z`.
#[must_use]
pub fn time_order_key(at: &str) -> (bool, Option<chrono::DateTime<chrono::FixedOffset>>) {
	let at = chrono::DateTime::parse_from_rfc3339(at).ok();
	(at.is_none(), at)
}

/// The hex SHA-256 of `bytes`.
#[must_use]
pub fn content_hash(bytes: &[u8]) -> String {
	hex::encode(Sha256::digest(bytes))
}

/// Why a round was not stored.
#[derive(Debug)]
pub enum RoundError {
	/// Another body under an id home holds. Nothing was written.
	Rewritten,
	Storage(sqlx::Error),
}

impl From<sqlx::Error> for RoundError {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err)
	}
}

impl std::fmt::Display for RoundError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Rewritten => f.write_str(REWRITTEN),
			Self::Storage(err) => write!(f, "storage: {err}"),
		}
	}
}

impl std::error::Error for RoundError {}

/// [`RoundError::Rewritten`]'s words, for the `409`.
pub const REWRITTEN: &str = "home holds another round under this id; a round's id is never reused, so send it under a new one";

/// What a put did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
	/// The round, and each of its programs home did not hold, are stored.
	Added,
	/// Home held these bytes under this id already; nothing was written.
	Unchanged,
}

/// One round, as [`rounds`] lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundEntry {
	pub id: String,
	pub content_hash: String,
	pub received_at: String,
}

/// One round as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRound {
	pub id: String,
	/// The round's JSON, byte for byte as stored.
	pub text: String,
	pub content_hash: String,
	pub received_at: String,
}

/// How one program's recording under one toolchain ended. Not when: a run
/// is shared by every round holding its program, so when it was kept would
/// date another subject's round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRun {
	pub toolchain: String,
	/// `recorded`, `refused` or `runner-lost`.
	pub ended: String,
	/// For `refused`: the runner's reason.
	pub refusal: Option<String>,
	/// What the phone reads (`RustcRun`), as JSON.
	pub rustc: String,
}

/// A program the pass has not recorded under its toolchain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
	/// Its place in arrival order (`rust_round_source.seq`).
	pub seq: i64,
	pub source: String,
}

/// How a recording ended, to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
	/// The runner answered: its whole recording, and the `RustcRun` derived
	/// from it, each as JSON.
	Recorded { recording: String, rustc: String },
	/// The runner refused the program's request, for `reason` (`malformed`,
	/// `too-large`): a `stopped` `RustcRun`, as JSON.
	Refused { reason: String, rustc: String },
	/// The runner was lost while holding the program (it went away, or did
	/// not answer in time), as many times as the pass allows: a `stopped`
	/// `RustcRun`, as JSON.
	RunnerLost { rustc: String },
}

impl Ended {
	const fn kind(&self) -> &'static str {
		match self {
			Self::Recorded { .. } => "recorded",
			Self::Refused { .. } => "refused",
			Self::RunnerLost { .. } => "runner-lost",
		}
	}
}

/// How the runner was lost while it held a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
	/// The connection ended after the whole request was sent.
	Dropped,
	/// No answer came within the client's wait, which outlasts the runner's
	/// watchdog.
	TimedOut,
}

impl Lost {
	const fn kind(self) -> &'static str {
		match self {
			Self::Dropped => "dropped",
			Self::TimedOut => "timed-out",
		}
	}
}

/// What a write for a waiting program did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
	/// Written; for [`keep_drop`], the drop's number (1 for the first).
	Added(i64),
	/// The program is not the next one waiting under this toolchain (it is
	/// recorded, or an earlier one is not): nothing was written.
	OutOfOrder,
}

/// Store `round` for `subject`, received `now`, and each of its programs
/// home does not hold yet. Run it in a `BEGIN IMMEDIATE` transaction, so the read that
/// decides and the writes see one snapshot.
///
/// # Errors
/// [`RoundError::Rewritten`] for another body under an id `subject` holds,
/// with nothing
/// written; [`RoundError::Storage`] for any `sqlx` failure.
pub async fn put_round(conn: &mut SqliteConnection, subject: &str, round: &Round, now: &str) -> Result<Change, RoundError> {
	let hash = content_hash(round.text.as_bytes());
	let held = sqlx::query_scalar!("SELECT content_hash FROM rust_round WHERE subject_id = ?1 AND id = ?2", subject, round.id)
		.fetch_optional(&mut *conn)
		.await?;
	match held {
		Some(held) if held == hash => return Ok(Change::Unchanged),
		Some(_) => return Err(RoundError::Rewritten),
		None => {}
	}
	sqlx::query!(
		"INSERT INTO rust_round (subject_id, id, body, content_hash, received_at) VALUES (?1, ?2, ?3, ?4, ?5)",
		subject,
		round.id,
		round.text,
		hash,
		now
	)
	.execute(&mut *conn)
	.await?;
	for program in &round.programs {
		queue(conn, &program.source, now).await?;
	}
	Ok(Change::Added)
}

/// Queue `source` for the recording pass, unless home holds those bytes
/// already: one row per distinct program, whatever brought it. The rows it
/// wrote: 1 for a program new to home, 0 for one home holds.
async fn queue(conn: &mut SqliteConnection, source: &str, now: &str) -> Result<u64, sqlx::Error> {
	let source_hash = content_hash(source.as_bytes());
	let written = sqlx::query!(
		"INSERT INTO rust_round_source (source_hash, source, queued_at) VALUES (?1, ?2, ?3) ON CONFLICT (source_hash) DO NOTHING",
		source_hash,
		source,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(written.rows_affected())
}

/// Queue each of `week`'s Rust programs home does not hold yet, received `now`.
///
/// Every ticket's program, in ticket order, then (for a `/2` week) every
/// academy's starter, ticket by ticket in exercise order (RR25,
/// paulgsc/some-ui#3249), so a week's tickets are recorded before its
/// exercises.
///
/// RR12, paulgsc/some-ui#2687. The week itself is kept by the mailbox pass,
/// as the routine's files are (`mailbox_repo`'s `rust-week` folder); call
/// this in the transaction that keeps it, so a week home reads is never held
/// with a Rust program unqueued. A starter is a program like any other: one row per
/// distinct source, recorded and read by its bytes, so a starter that is
/// also a ticket's program (or another week's) is one program, recorded
/// once. Its key (`week::academy_key`) is what the week's read names it by,
/// never stored.
///
/// Only Rust is queued ([`week::Language::is_recorded`],
/// paulgsc/some-ui#4475): a program or starter in another language is kept in
/// the week and never reaches the runner.
///
/// Idempotent: queueing a week again writes nothing for a program home
/// holds, so the mailbox pass queues every held week again once per process
/// (`file_host`'s `mailbox::pass::queue_held_weeks`), and a week kept while
/// home could not read it (by a build older than its schema) has its programs
/// queued by the first pass after the upgrade. Returns the rows written, 0
/// for a week whose every Rust program home holds.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn queue_week(conn: &mut SqliteConnection, week: &week::Week, now: &str) -> Result<u64, sqlx::Error> {
	let starters = week.academy.iter().map(|starter| (starter.language, &starter.source));
	let mut written = 0;
	for (language, source) in week.programs.iter().map(|program| (program.language, &program.source)).chain(starters) {
		if language.is_recorded() {
			written += queue(conn, source, now).await?;
		}
	}
	Ok(written)
}

/// `subject`'s newest `limit` rounds, newest first.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn rounds(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<RoundEntry>, sqlx::Error> {
	sqlx::query_as!(
		RoundEntry,
		"SELECT id, content_hash, received_at FROM rust_round WHERE subject_id = ?1 ORDER BY seq DESC LIMIT ?2",
		subject,
		limit
	)
	.fetch_all(&mut *conn)
	.await
}

/// The round `subject` stored under `id`, if any. Another subject's round
/// under the same id is not there.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn round(conn: &mut SqliteConnection, subject: &str, id: &str) -> Result<Option<StoredRound>, sqlx::Error> {
	sqlx::query_as!(
		StoredRound,
		r#"SELECT id, body AS "text", content_hash, received_at FROM rust_round WHERE subject_id = ?1 AND id = ?2"#,
		subject,
		id
	)
	.fetch_optional(&mut *conn)
	.await
}

/// Every run kept for the program whose bytes hash to `source_hash`, under
/// any toolchain, in the order kept: one indexed read of the program and
/// one of its runs (`rust_round_run_by_source`).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn runs(conn: &mut SqliteConnection, source_hash: &str) -> Result<Vec<StoredRun>, sqlx::Error> {
	sqlx::query_as!(
		StoredRun,
		"SELECT run.toolchain, run.ended, run.refusal, run.rustc
		 FROM rust_round_source AS source
		 JOIN rust_round_run AS run ON run.source_seq = source.seq
		 WHERE source.source_hash = ?1
		 ORDER BY run.rowid",
		source_hash
	)
	.fetch_all(&mut *conn)
	.await
}

/// Up to `limit` programs not yet recorded under `toolchain`, in arrival
/// order.
///
/// Every program after the toolchain's last run. Two indexed reads,
/// the toolchain's last run (`rust_round_run`'s primary key) and the range
/// after it (`rust_round_source`'s), so a pass with nothing to do reads
/// nothing.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn waiting(conn: &mut SqliteConnection, toolchain: &str, limit: i64) -> Result<Vec<Waiting>, sqlx::Error> {
	sqlx::query_as!(
		Waiting,
		r#"SELECT seq AS "seq!: i64", source FROM rust_round_source
		 WHERE seq > COALESCE((SELECT source_seq FROM rust_round_run WHERE toolchain = ?1 ORDER BY source_seq DESC LIMIT 1), 0)
		 ORDER BY seq LIMIT ?2"#,
		toolchain,
		limit
	)
	.fetch_all(&mut *conn)
	.await
}

/// Whether a program waits that no runner has recorded under any toolchain.
///
/// One after the last program with a run: what [`waiting`] cannot say while
/// no runner is there to name its toolchain. Two indexed reads
/// (`rust_round_run_by_source`'s last entry, and the range after it).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn any_waits(conn: &mut SqliteConnection) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (
		       SELECT 1 FROM rust_round_source
		       WHERE seq > COALESCE((SELECT source_seq FROM rust_round_run ORDER BY source_seq DESC LIMIT 1), 0)
		   ) AS "waits!: bool""#
	)
	.fetch_one(&mut *conn)
	.await
}

/// Whether `seq` is the next program waiting under `toolchain`.
async fn is_next(conn: &mut SqliteConnection, toolchain: &str, seq: i64) -> Result<bool, sqlx::Error> {
	Ok(waiting(conn, toolchain, 1).await?.first().is_some_and(|next| next.seq == seq))
}

/// Keep how the recording of program `seq` under `toolchain` ended.
///
/// It is kept under `key` (`rust_rounds_wire::recording::key` of the
/// toolchain and the source the pass sent). Run it in a `BEGIN IMMEDIATE`
/// transaction.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn keep_run(conn: &mut SqliteConnection, toolchain: &str, seq: i64, key: &str, ended: &Ended, now: &str) -> Result<Kept, sqlx::Error> {
	if !is_next(conn, toolchain, seq).await? {
		return Ok(Kept::OutOfOrder);
	}
	let kind = ended.kind();
	let (refusal, recording, rustc) = match ended {
		Ended::Recorded { recording, rustc } => (None, Some(recording.as_str()), rustc.as_str()),
		Ended::Refused { reason, rustc } => (Some(reason.as_str()), None, rustc.as_str()),
		Ended::RunnerLost { rustc } => (None, None, rustc.as_str()),
	};
	sqlx::query!(
		"INSERT INTO rust_round_run (toolchain, source_seq, key, ended, refusal, recording, rustc, recorded_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
		toolchain,
		seq,
		key,
		kind,
		refusal,
		recording,
		rustc,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(Kept::Added(1))
}

/// Keep that the runner was lost (`how`) while it held program `seq` under
/// `toolchain`.
///
/// Says which this is (1 for the first). Run it in a
/// `BEGIN IMMEDIATE` transaction, with the [`keep_run`] that the last
/// allowed drop calls for.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn keep_drop(conn: &mut SqliteConnection, toolchain: &str, seq: i64, how: Lost, now: &str) -> Result<Kept, sqlx::Error> {
	if !is_next(conn, toolchain, seq).await? {
		return Ok(Kept::OutOfOrder);
	}
	let attempt = sqlx::query_scalar!(
		r#"SELECT COUNT(*) + 1 AS "attempt!: i64" FROM rust_round_drop WHERE toolchain = ?1 AND source_seq = ?2"#,
		toolchain,
		seq
	)
	.fetch_one(&mut *conn)
	.await?;
	let kind = how.kind();
	sqlx::query!(
		"INSERT INTO rust_round_drop (toolchain, source_seq, attempt, kind, dropped_at) VALUES (?1, ?2, ?3, ?4, ?5)",
		toolchain,
		seq,
		attempt,
		kind,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(Kept::Added(attempt))
}

#[cfg(test)]
mod tests {
	use super::round::read;
	use super::{content_hash, keep_drop, keep_run, put_round, queue_week, round, rounds, runs, waiting, week, Change, Ended, Kept, Lost, RoundError};
	use serde_json::json;
	use sqlx::sqlite::SqlitePoolOptions;
	use sqlx::SqlitePool;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const T: &str = "rustc 1.97.0 (2d8144b78 2026-07-07); --edition 2024 -C opt-level=0";
	const A: &str = "subject-a";
	const B: &str = "subject-b";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	fn body(id: &str, programs: &[&str]) -> Vec<u8> {
		let cards: Vec<_> = programs
			.iter()
			.enumerate()
			.map(|(n, program)| json!({ "kind": "read", "id": String::from("c") + &n.to_string(), "program": program }))
			.collect();
		json!({ "schema": "some-ui.rust-round/1", "id": id, "cards": cards }).to_string().into_bytes()
	}

	/// Put `body` for `subject`, whose account stands.
	async fn put(pool: &SqlitePool, subject: &str, body: &[u8]) -> Result<Change, RoundError> {
		let mut tx = pool.begin().await.unwrap();
		sqlx::query("INSERT OR IGNORE INTO account (subject_id, user_handle) VALUES (?1, ?1)")
			.bind(subject)
			.execute(&mut *tx)
			.await
			.unwrap();
		let change = put_round(&mut tx, subject, &read(body).unwrap(), "2026-10-31T00:00:00.000Z").await;
		tx.commit().await.unwrap();
		change
	}

	fn recorded(n: u8) -> Ended {
		Ended::Recorded {
			recording: String::from("{}"),
			rustc: String::from("{\"outcome\":\"prints\",\"n\":") + &n.to_string() + "}",
		}
	}

	/// A round is stored once: the same bytes again change nothing, other
	/// bytes under its id are refused, and the first stays as it was.
	#[tokio::test]
	async fn a_round_is_stored_once_and_never_replaced() {
		let pool = pool().await;
		let first = body("r-01", &["fn main() {}\n"]);
		assert_eq!(put(&pool, A, &first).await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &first).await.unwrap(), Change::Unchanged);
		assert!(matches!(put(&pool, A, &body("r-01", &["fn main() { }\n"])).await, Err(RoundError::Rewritten)));
		let mut conn = pool.acquire().await.unwrap();
		let stored = round(&mut conn, A, "r-01").await.unwrap().unwrap();
		assert_eq!(stored.text.as_bytes(), first.as_slice());
		assert_eq!(stored.content_hash, content_hash(&first));
		assert_eq!(rounds(&mut conn, A, 10).await.unwrap().len(), 1);
		let sources: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rust_round_source").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(sources, 1, "the refused round's program was not queued");
	}

	/// No row of any table is ever updated, and none deleted while its
	/// account stands (a program, a run and a drop never are).
	#[tokio::test]
	async fn every_table_refuses_an_update_and_a_delete() {
		let pool = pool().await;
		put(&pool, A, &body("r-01", &["fn main() {}\n"])).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		keep_drop(&mut conn, T, 1, Lost::Dropped, "now").await.unwrap();
		keep_run(&mut conn, T, 1, "k", &recorded(1), "now").await.unwrap();
		for statement in [
			"UPDATE rust_round SET body = '{}'",
			"DELETE FROM rust_round",
			"DELETE FROM rust_round WHERE subject_id = 'subject-a'",
			"UPDATE rust_round_source SET source = 'x'",
			"DELETE FROM rust_round_source",
			"UPDATE rust_round_run SET rustc = 'x'",
			"DELETE FROM rust_round_run",
			"UPDATE rust_round_drop SET attempt = 9",
			"DELETE FROM rust_round_drop",
		] {
			assert!(sqlx::query(statement).execute(&mut *conn).await.is_err(), "{statement}");
		}
	}

	/// Programs wait in arrival order, each distinct program once; a run
	/// takes the next off the front, a write out of that order is refused,
	/// and another toolchain finds every program waiting again.
	#[tokio::test]
	async fn programs_wait_in_arrival_order_until_recorded_under_the_toolchain() {
		let pool = pool().await;
		put(&pool, A, &body("r-01", &["one", "two"])).await.unwrap();
		put(&pool, A, &body("r-02", &["two", "three"])).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		let sources = |waiting: Vec<super::Waiting>| waiting.into_iter().map(|each| each.source).collect::<Vec<_>>();
		assert_eq!(sources(waiting(&mut conn, T, 10).await.unwrap()), ["one", "two", "three"]);
		assert_eq!(sources(waiting(&mut conn, T, 2).await.unwrap()), ["one", "two"], "a batch at most");

		assert_eq!(keep_run(&mut conn, T, 2, "k2", &recorded(2), "now").await.unwrap(), Kept::OutOfOrder);
		assert_eq!(keep_drop(&mut conn, T, 2, Lost::Dropped, "now").await.unwrap(), Kept::OutOfOrder);
		assert_eq!(keep_run(&mut conn, T, 1, "k1", &recorded(1), "now").await.unwrap(), Kept::Added(1));
		assert_eq!(keep_run(&mut conn, T, 1, "k1", &recorded(1), "now").await.unwrap(), Kept::OutOfOrder, "once");
		assert_eq!(sources(waiting(&mut conn, T, 10).await.unwrap()), ["two", "three"]);
		assert_eq!(sources(waiting(&mut conn, "rustc 1.98.0", 10).await.unwrap()), ["one", "two", "three"]);

		assert_eq!(keep_drop(&mut conn, T, 2, Lost::Dropped, "now").await.unwrap(), Kept::Added(1));
		assert_eq!(keep_drop(&mut conn, T, 2, Lost::TimedOut, "now").await.unwrap(), Kept::Added(2));
		let lost = Ended::RunnerLost {
			rustc: String::from("{\"outcome\":\"stopped\"}"),
		};
		assert_eq!(keep_run(&mut conn, T, 2, "k2", &lost, "now").await.unwrap(), Kept::Added(1));
		assert_eq!(sources(waiting(&mut conn, T, 10).await.unwrap()), ["three"]);

		let two = runs(&mut conn, &content_hash(b"two")).await.unwrap();
		assert_eq!(two.len(), 1);
		assert_eq!((two[0].ended.as_str(), two[0].rustc.as_str()), ("runner-lost", "{\"outcome\":\"stopped\"}"));
		assert_eq!(runs(&mut conn, &content_hash(b"one")).await.unwrap()[0].ended, "recorded");
		assert!(runs(&mut conn, &content_hash(b"three")).await.unwrap().is_empty());

		let refused = Ended::Refused {
			reason: String::from("too-large"),
			rustc: String::from("{\"outcome\":\"stopped\"}"),
		};
		// Its place in arrival order, which may skip numbers: a program another
		// round already held takes none, but can use one up.
		let seq = waiting(&mut conn, T, 1).await.unwrap()[0].seq;
		assert_eq!(keep_run(&mut conn, T, seq, "k3", &refused, "now").await.unwrap(), Kept::Added(1));
		let three = runs(&mut conn, &content_hash(b"three")).await.unwrap();
		assert_eq!((three[0].ended.as_str(), three[0].refusal.as_deref()), ("refused", Some("too-large")));
		assert!(waiting(&mut conn, T, 10).await.unwrap().is_empty(), "a refused program waits no more");
	}

	/// What waits is read by index, not by a scan of what is recorded.
	#[tokio::test]
	async fn what_waits_is_an_indexed_range_read() {
		let pool = pool().await;
		let rows: Vec<(i64, i64, i64, String)> = sqlx::query_as(
			"EXPLAIN QUERY PLAN SELECT seq, source FROM rust_round_source
			 WHERE seq > COALESCE((SELECT source_seq FROM rust_round_run WHERE toolchain = ?1 ORDER BY source_seq DESC LIMIT 1), 0)
			 ORDER BY seq LIMIT ?2",
		)
		.bind(T)
		.bind(20)
		.fetch_all(&pool)
		.await
		.unwrap();
		let plan = rows.into_iter().map(|row| row.3).collect::<Vec<_>>().join("\n");
		assert!(!plan.contains("SCAN"), "{plan}");
		assert!(plan.contains("SEARCH rust_round_source USING INTEGER PRIMARY KEY"), "{plan}");
		assert!(plan.contains("SEARCH rust_round_run USING"), "{plan}");

		// Whether any waits at all: one entry of the runs' index, its last.
		let rows: Vec<(i64, i64, i64, String)> = sqlx::query_as(
			"EXPLAIN QUERY PLAN SELECT EXISTS (SELECT 1 FROM rust_round_source
			 WHERE seq > COALESCE((SELECT source_seq FROM rust_round_run ORDER BY source_seq DESC LIMIT 1), 0))",
		)
		.fetch_all(&pool)
		.await
		.unwrap();
		let plan = rows.into_iter().map(|row| row.3).collect::<Vec<_>>().join("\n");
		assert!(plan.contains("SEARCH rust_round_source USING INTEGER PRIMARY KEY"), "{plan}");
		assert!(plan.contains("rust_round_run USING COVERING INDEX rust_round_run_by_source"), "{plan}");

		// A round's runs, per program, on every GET.
		let rows: Vec<(i64, i64, i64, String)> = sqlx::query_as(
			"EXPLAIN QUERY PLAN SELECT run.toolchain, run.ended, run.refusal, run.rustc
			 FROM rust_round_source AS source
			 JOIN rust_round_run AS run ON run.source_seq = source.seq
			 WHERE source.source_hash = ?1
			 ORDER BY run.rowid",
		)
		.bind("h")
		.fetch_all(&pool)
		.await
		.unwrap();
		let plan = rows.into_iter().map(|row| row.3).collect::<Vec<_>>().join("\n");
		assert!(!plan.contains("SCAN"), "{plan}");
		assert!(plan.contains("SEARCH run USING INDEX rust_round_run_by_source"), "{plan}");
	}

	/// A round is its putter's: the same id under another subject is that
	/// subject's own round, each reads only its own, and a program both hold
	/// is one program, recorded once.
	#[tokio::test]
	async fn each_subject_reads_only_its_own_rounds() {
		let pool = pool().await;
		let mine = body("r-01", &["shared", "mine"]);
		let theirs = body("r-01", &["shared", "theirs"]);
		assert_eq!(put(&pool, A, &mine).await.unwrap(), Change::Added);
		assert_eq!(put(&pool, B, &theirs).await.unwrap(), Change::Added, "ids are unique per subject");
		assert_eq!(put(&pool, B, &theirs).await.unwrap(), Change::Unchanged);
		assert!(matches!(put(&pool, B, &mine).await, Err(RoundError::Rewritten)));

		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(round(&mut conn, A, "r-01").await.unwrap().unwrap().text.as_bytes(), mine.as_slice());
		assert_eq!(round(&mut conn, B, "r-01").await.unwrap().unwrap().text.as_bytes(), theirs.as_slice());
		assert!(round(&mut conn, "subject-c", "r-01").await.unwrap().is_none());
		assert_eq!(rounds(&mut conn, A, 10).await.unwrap()[0].content_hash, content_hash(&mine));
		assert_eq!(rounds(&mut conn, B, 10).await.unwrap()[0].content_hash, content_hash(&theirs));
		assert!(rounds(&mut conn, "subject-c", 10).await.unwrap().is_empty());
		let sources: Vec<String> = sqlx::query_scalar("SELECT source FROM rust_round_source ORDER BY seq").fetch_all(&mut *conn).await.unwrap();
		assert_eq!(sources, ["shared", "mine", "theirs"]);
	}

	/// Deleting an account takes its rounds, and nothing of anyone else's;
	/// the programs and their runs, which are nobody's, stay.
	#[tokio::test]
	async fn an_account_takes_its_rounds_and_leaves_the_runs() {
		let pool = pool().await;
		put(&pool, A, &body("r-01", &["shared"])).await.unwrap();
		put(&pool, B, &body("r-01", &["shared"])).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		keep_run(&mut conn, T, 1, "k", &recorded(1), "now").await.unwrap();

		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&mut *conn).await.unwrap();
		assert!(round(&mut conn, A, "r-01").await.unwrap().is_none());
		assert!(round(&mut conn, B, "r-01").await.unwrap().is_some());
		assert_eq!(runs(&mut conn, &content_hash(b"shared")).await.unwrap().len(), 1, "the run stays");

		// The sweep of the subject-scoped tables, after the account is gone,
		// finds nothing left and is not refused.
		sqlx::query("DELETE FROM rust_round WHERE subject_id = ?1").bind(A).execute(&mut *conn).await.unwrap();
		let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rust_round").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(left, 1);
	}

	/// Queueing a week writes one row per program home does not hold and
	/// says how many; queueing it again writes and counts none.
	#[tokio::test]
	async fn a_week_queued_again_writes_nothing() {
		let pool = pool().await;
		let exercise = |starter: &str| json!({ "title": "t", "starter": starter });
		let held = json!({ "schema": "some-ui.rust-week/2", "id": "2026-w47", "tickets": [
			{ "id": "TB-101", "program": "fn main() {}\n", "academy": [exercise("fn main() { 11; }\n"), exercise("fn main() {}\n")] },
		] });
		let held = week::read(held.to_string().as_bytes()).unwrap();
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(
			queue_week(&mut conn, &held, "2026-11-16T08:00:00.000Z").await.unwrap(),
			2,
			"a starter that is the ticket's program is one row"
		);
		assert_eq!(queue_week(&mut conn, &held, "2026-11-17T08:00:00.000Z").await.unwrap(), 0);
		let queued: Vec<String> = sqlx::query_scalar("SELECT queued_at FROM rust_round_source ORDER BY seq")
			.fetch_all(&mut *conn)
			.await
			.unwrap();
		assert_eq!(queued, ["2026-11-16T08:00:00.000Z"; 2], "the first queueing stands");
	}

	/// paulgsc/some-ui#4475: a week's TypeScript ticket and a TypeScript
	/// starter between two Rust ones are not queued; the Rust ones are, in
	/// order. The same week with no `language` queues every program.
	#[tokio::test]
	async fn a_week_queues_only_its_rust_programs() {
		let mut held = json!({ "schema": "some-ui.rust-week/2", "id": "2026-w47", "tickets": [
			{ "id": "TB-101", "program": "fn main() {}\n", "academy": [
				{ "starter": "fn main() { 11; }\n" },
				{ "starter": "let a = 12;\n", "language": "typescript" },
				{ "starter": "fn main() { 13; }\n", "language": "rust" },
			] },
			{ "id": "TB-102", "program": "let b = 2;\n", "language": "typescript", "academy": [{ "starter": "fn main() { 21; }\n" }] },
		] });
		let queued = |held: String| async move {
			let pool = pool().await;
			let read = week::read(held.as_bytes()).unwrap();
			let mut conn = pool.acquire().await.unwrap();
			let written = queue_week(&mut conn, &read, "2026-11-16T08:00:00.000Z").await.unwrap();
			let sources: Vec<String> = sqlx::query_scalar("SELECT source FROM rust_round_source ORDER BY seq").fetch_all(&mut *conn).await.unwrap();
			assert_eq!(written, u64::try_from(sources.len()).unwrap());
			sources
		};
		assert_eq!(
			queued(held.to_string()).await,
			["fn main() {}\n", "fn main() { 11; }\n", "fn main() { 13; }\n", "fn main() { 21; }\n"]
		);

		held["tickets"][1].as_object_mut().unwrap().remove("language");
		held["tickets"][0]["academy"][1].as_object_mut().unwrap().remove("language");
		assert_eq!(
			queued(held.to_string()).await,
			[
				"fn main() {}\n",
				"let b = 2;\n",
				"fn main() { 11; }\n",
				"let a = 12;\n",
				"fn main() { 13; }\n",
				"fn main() { 21; }\n"
			]
		);
	}
}
