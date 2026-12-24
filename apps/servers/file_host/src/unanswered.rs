//! Since when something the owner sent has waited for an answer
//! (paulgsc/server#1706, #1713; MI9 in paulgsc/some-ui's assurance ledger).
//!
//! `crate::routine_watch` sees a routine run that never started. A run can
//! also start, record itself and leave something where it was, which looks
//! the same as having nothing to do. Home knows what it was sent and what
//! came back, so it sets one gauge for each [`Kind`],
//! `unanswered_since_timestamp_seconds`: since when the oldest still waiting
//! has waited, or 0 when none is. `infra/prometheus/rules/home.yml`'s
//! `SentUnanswered` tells the owner after three days.
//!
//! What a wait counts from is when an answer could first come:
//!
//! - a **take**, from the move that made it ready (`voice_repo::conveyor::ready_since`),
//!   whether or not home has heard it or the mailbox has taken its pickup;
//! - a **reflection** or a **next-scene ask**, from when the mailbox took it,
//!   or from when home had heard its voice notes, or stopped waiting for them;
//!   a reflection only spoken (paulgsc/some-ui#4415), from when home took its
//!   newest note, or had heard them, and never before the mailbox took the first
//!   words home heard in one, since no run is told of it sooner.
//!   The reflections index works these out, and records them as it is
//!   computed (`crate::mailbox::index::reflections`);
//! - a **Rust Rounds ask**, from when it was due, or from when the mailbox took
//!   it and what was said in its take, if that is later
//!   (`drama_prompt_repo::unanswered_since`).
//!
//! The last three, but for a reflection only spoken, count only while the
//! mailbox holds them: no run can answer one it does not, and home archives none
//! before it has been there a month. One only spoken is listed from the notes home
//! keeps, so it counts until a scene home holds answers it, a run says Drive
//! answered it, or the owner sets its notes aside or deletes them.
//!
//! **Not here:** a note on an episode, since the routine files it as an issue
//! and home is never told; one of the last three the mailbox refused for good
//! (paulgsc/server#1712); an ask about a take the owner deleted, home has not
//! heard, or whose words the mailbox has not taken; and a file the index can't read (its `skipped`).
//!
//! Only an instant and a kind leave home: no id, name or word of anything.

use crate::mailbox::pass::{Outcome, PassError};
use crate::metrics::unanswered::record;
use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

/// What the owner sends that a routine answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
	Take,
	Reflection,
	SceneAsk,
	RustAsk,
}

impl Kind {
	/// The gauge's label, in the owner's words: `SentUnanswered` says it.
	pub(crate) const fn name(self) -> &'static str {
		match self {
			Self::Take => "take made ready for pickup",
			Self::Reflection => "reflection",
			Self::SceneAsk => "next-scene ask",
			Self::RustAsk => "Rust Rounds ask",
		}
	}
}

/// Nothing waits: there is no account, or none home can tell is the owner's.
/// Account deletion took what was sent with it. Should one owner be clear again
/// with nothing new sent, the reflections and scene asks are recorded again
/// when their index next moves.
pub(crate) fn nothing_waits() {
	for kind in [Kind::Take, Kind::Reflection, Kind::SceneAsk, Kind::RustAsk] {
		record(kind, None);
	}
}

/// [`stamp`], or [`nothing_waits`] when the pass found no account: a configured
/// subject may name one since deleted.
pub(crate) async fn after_pass(db: &SqlitePool, subject: &str, result: &Result<Outcome, PassError>) {
	if result.as_ref().map_or_else(|err| err.outcome.no_account, |outcome| outcome.no_account) {
		nothing_waits();
	} else {
		stamp(db, subject).await;
	}
}

/// Set the gauge of each kind home reads from its own tables. A read that
/// fails leaves its gauge as it was and says so in the log.
pub(crate) async fn stamp(db: &SqlitePool, subject: &str) {
	for (kind, since) in [(Kind::Take, take_since(db, subject).await), (Kind::RustAsk, rust_ask_since(db, subject).await)] {
		match since {
			Ok(since) => record(kind, since),
			Err(err) => tracing::error!(error = %err, kind = kind.name(), "could not read how long one has waited for an answer"),
		}
	}
}

async fn take_since(db: &SqlitePool, subject: &str) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
	let mut conn = db.acquire().await?;
	read(voice_repo::conveyor::ready_since(&mut conn, subject).await?)
}

async fn rust_ask_since(db: &SqlitePool, subject: &str) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
	let mut conn = db.acquire().await?;
	read(drama_prompt_repo::unanswered_since(&mut conn, subject).await?)
}

/// A stored instant, read; one that does not read is an error, never "none".
fn read(since: Option<String>) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
	since
		.map(|since| {
			DateTime::parse_from_rfc3339(&since)
				.map(|at| at.with_timezone(&Utc))
				.map_err(|err| sqlx::Error::Decode(Box::new(err)))
		})
		.transpose()
}

#[cfg(test)]
mod tests {
	use super::{read, rust_ask_since, take_since};
	use chrono::{DateTime, Utc};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		for subject in [A, "subject-b"] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
		}
		pool
	}

	async fn exec(pool: &SqlitePool, sql: &'static str, binds: &[&str]) {
		let mut query = sqlx::query(sql);
		for bind in binds {
			query = query.bind(*bind);
		}
		query.execute(pool).await.unwrap();
	}

	fn utc(at: &str) -> DateTime<Utc> {
		DateTime::parse_from_rfc3339(at).unwrap().with_timezone(&Utc)
	}

	async fn moved(pool: &SqlitePool, note: &str, seq: &str, (from, to): (&str, &str), stored: &str) {
		exec(
			pool,
			"INSERT INTO studio_take_move (subject_id, note_id, seq, from_station, to_station, moved_at, issue, stored_at)
			 VALUES (?1, ?2, CAST(?3 AS INTEGER), ?4, ?5, 'then', CASE ?5 WHEN 'picked-up' THEN 'o/r#1' END, ?6)",
			&[A, note, seq, from, to, stored],
		)
		.await;
	}

	/// A take waits from the move that made it ready, by home's clock, until it
	/// moves on or leaves the conveyor. Each case ends one wait, so the next
	/// oldest shows.
	#[tokio::test]
	async fn a_take_waits_until_it_is_picked_up_moved_on_or_off_the_conveyor() {
		const READY: (&str, &str) = ("in-the-oven", "ready-for-pickup");
		let pool = pool().await;
		assert_eq!(take_since(&pool, A).await.unwrap(), None);
		for (note, of_ref, stored) in [
			("idea", "idea:i1:1:q", "2026-11-01T00:00:00.000Z"),
			("picked", "ep05:s1:1", "2026-11-02T00:00:00.000Z"),
			("moved", "ep05:s1:2", "2026-11-03T00:00:00.000Z"),
			("aside", "ep05:s1:3", "2026-11-04T00:00:00.000Z"),
			("idea-later", "ep05:s1:4", "2026-11-05T00:00:00.000Z"),
			("waits", "ep05:s1:5", "2026-11-06T00:00:00.000Z"),
		] {
			exec(
				&pool,
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, 'studio', ?3, 'then', 'audio/webm', 1, 's', 'now')",
				&[A, note, of_ref],
			)
			.await;
			moved(&pool, note, "1", READY, stored).await;
		}
		assert_eq!(take_since(&pool, "subject-b").await.unwrap(), None, "another's");
		// Neither its transcript nor its pickup is asked about: none has either.
		assert_eq!(take_since(&pool, A).await.unwrap(), Some(utc("2026-11-02T00:00:00Z")));
		moved(&pool, "picked", "2", ("ready-for-pickup", "picked-up"), "later").await;
		assert_eq!(take_since(&pool, A).await.unwrap(), Some(utc("2026-11-03T00:00:00Z")));
		moved(&pool, "moved", "2", ("ready-for-pickup", "cooking"), "later").await;
		assert_eq!(take_since(&pool, A).await.unwrap(), Some(utc("2026-11-04T00:00:00Z")));
		exec(
			&pool,
			"INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, 'aside', 'then', 'now')",
			&[A],
		)
		.await;
		assert_eq!(take_since(&pool, A).await.unwrap(), Some(utc("2026-11-05T00:00:00Z")));
		exec(
			&pool,
			"INSERT INTO idea_answer (subject_id, idea_id, revision, question, note_id) VALUES (?1, 'i1', 1, 'q', 'idea-later')",
			&[A],
		)
		.await;
		assert_eq!(take_since(&pool, A).await.unwrap(), Some(utc("2026-11-06T00:00:00Z")));
		// Made ready again, it waits anew.
		moved(&pool, "waits", "2", ("ready-for-pickup", "cooking"), "later").await;
		moved(&pool, "waits", "3", ("cooking", "ready-for-pickup"), "2026-11-09T00:00:00.000Z").await;
		assert_eq!(take_since(&pool, A).await.unwrap(), Some(utc("2026-11-09T00:00:00Z")));
	}

	/// A Rust Rounds ask waits from when it was due, or from when the mailbox
	/// first took it if that is later, until it is answered or has left.
	#[tokio::test]
	async fn a_rust_ask_waits_from_when_a_run_could_answer_it_until_one_does_or_it_leaves() {
		let pool = pool().await;
		assert_eq!(rust_ask_since(&pool, A).await.unwrap(), None);
		// A drama prompt has no due time and is the reflections index's.
		for (stamp, ask, due) in [
			("drama-20261101T000000000Z", None, None),
			("rust-20261101T000000001Z", Some("focus"), Some("2026-11-02T00:00:00.000Z")),
			("rust-20261101T000000002Z", Some("focus"), Some("2026-11-03T00:00:00.000Z")),
			("rust-20261101T000000003Z", Some("focus"), Some("2026-11-04T00:00:00.000Z")),
		] {
			sqlx::query("INSERT INTO drama_prompt (subject_id, stamp, text, written_at, ask, due, ref) VALUES (?1, ?2, 't', '2026-11-01T00:00:00.000Z', ?3, ?4, CASE WHEN ?3 IS NULL THEN NULL ELSE ?2 END)")
				.bind(A)
				.bind(stamp)
				.bind(ask)
				.bind(due)
				.execute(&pool)
				.await
				.unwrap();
		}
		assert_eq!(rust_ask_since(&pool, "subject-b").await.unwrap(), None, "another's");
		let handed = "INSERT INTO mailbox_handed (subject_id, folder, name, answer, handed_at) VALUES (?1, 'prompt', ?2, ?3, ?4)";
		exec(&pool, handed, &[A, "rust-20261101T000000001Z.prompt.json", "refused", "2026-11-01T00:00:00.000Z"]).await;
		assert_eq!(rust_ask_since(&pool, A).await.unwrap(), None, "no run can see one the mailbox has not taken");
		for (name, at) in [
			("rust-20261101T000000001Z.prompt.json", "2026-11-05T00:00:00.000Z"),
			("rust-20261101T000000002Z.prompt.json", "2026-11-01T00:00:00.000Z"),
			("rust-20261101T000000003Z.prompt.json", "2026-11-01T00:00:00.000Z"),
		] {
			exec(&pool, handed, &[A, name, "added", at]).await;
		}
		assert_eq!(rust_ask_since(&pool, A).await.unwrap(), None, "home has heard none of their takes");
		for (note, stamp, taken) in [
			("n1", "rust-20261101T000000001Z", "2026-11-01T00:00:00.000Z"),
			("n2", "rust-20261101T000000002Z", "2026-11-03T06:00:00.000Z"),
			("n3", "rust-20261101T000000003Z", "2026-11-01T00:00:00.000Z"),
		] {
			// The ask's `ref` is its stamp here: only that the two agree matters.
			exec(
				&pool,
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, 'rust-round', ?3, 'then', 'audio/webm', 1, 's', 'now')",
				&[A, note, stamp],
			)
			.await;
			exec(
				&pool,
				"INSERT INTO mailbox_transcript (subject_id, note_id, model, n, filed_at) VALUES (?1, ?2, 'm', 1, 'then')",
				&[A, note],
			)
			.await;
			exec(
				&pool,
				"INSERT INTO mailbox_handed (subject_id, folder, name, answer, handed_at) VALUES (?1, 'transcript', 'transcript-' || ?2 || '-1.json', 'added', ?3)",
				&[A, note, taken],
			)
			.await;
		}
		assert_eq!(
			rust_ask_since(&pool, A).await.unwrap(),
			Some(utc("2026-11-03T06:00:00Z")),
			"the first was taken late, and the second's take heard after it was due"
		);
		exec(
			&pool,
			"INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at)
			 VALUES (?1, 'brief', 'rust-answer-20261101T000000002Z.json', 1, 's', 0, x'', 'now')",
			&[A],
		)
		.await;
		assert_eq!(rust_ask_since(&pool, A).await.unwrap(), Some(utc("2026-11-04T00:00:00Z")));
		exec(
			&pool,
			"INSERT INTO mailbox_archive (subject_id, folder, name, seq, sha256, size, put_at, body, kept_at)
			 VALUES (?1, 'prompt', 'rust-20261101T000000003Z.prompt.json', 1, 's', 0, 'then', x'', 'now')",
			&[A],
		)
		.await;
		assert_eq!(
			rust_ask_since(&pool, A).await.unwrap(),
			Some(utc("2026-11-05T00:00:00Z")),
			"no run can see the archived one"
		);
	}

	#[test]
	fn an_instant_that_does_not_read_is_an_error_and_never_none() {
		assert_eq!(read(None).unwrap(), None);
		assert!(read(Some(String::from("soon"))).is_err());
	}
}
