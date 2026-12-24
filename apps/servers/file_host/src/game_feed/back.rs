//! Reading back the answers kept before `game_feed_state` (call C2910).
//!
//! What a summary said of its game is a row since paulgsc/server#1668
//! (`game_feed_repo::Standing`). The feed writes one with each answer it keeps;
//! those kept before, and every one again once `game_feed_repo::READING`
//! moves, are read here, [`BATCH`] at each wake of the feed's worker
//! (`super::TICK`): about 4 MB read each 5 s, so some 9 hours for the 56,000
//! home held on 2026-12-23, and nothing once all are read.
//!
//! It gives way to everything: no batch while a chosen game is near or in
//! play, in a wake that fetched, while the feed is paused, or while the
//! WAL's log is past what ordinary writes leave. It is not a batch job for the
//! lane (docs/home-compute.md, invariant 1): it is the feed's own upkeep, a few
//! answers a wake as a live game's fetches are, in `file_host` because it
//! writes the database.

use super::pass::{Pass, Schedule};
use crate::settings::Teams;
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::SqlitePool;
use tracing::{error, info, warn};

/// How many answers a wake reads. Policy.
pub(super) const BATCH: usize = 10;

/// How long a failed batch waits: a failing store is not asked every wake.
const AGAIN: TimeDelta = TimeDelta::minutes(10);

/// How far the reading back got, in this run of the server.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Back {
	/// The last answer looked at.
	after: i64,
	/// Every answer was looked at, and those since are the feed's to write.
	done: bool,
	/// Rows it kept.
	kept: usize,
	/// Held since the last batch for the WAL, said once.
	held: bool,
	/// Not before this, after a failure.
	not_before: Option<DateTime<Utc>>,
}

impl Back {
	/// Read one batch, unless it gives way at `now` to what `pass` did or
	/// `schedule` follows.
	pub(super) async fn step(&mut self, db: &SqlitePool, schedule: &Schedule, teams: &Teams, pass: &Pass, now: DateTime<Utc>) {
		let waits = self.not_before.is_some_and(|at| now < at);
		if self.done || waits || !pass.fetched.is_empty() || !schedule.quiet(now, teams, super::CADENCE.margin) {
			return;
		}
		self.not_before = None;
		if let Err(err) = self.batch(db).await {
			self.not_before = Some(now + AGAIN);
			crate::metrics::instruments::record_error("game_feed", "state");
			error!(error = %err, "game feed: the answers kept before could not be read back; tried again in 10 minutes");
		}
	}

	async fn batch(&mut self, db: &SqlitePool) -> Result<(), sqlx::Error> {
		let over = crate::storage::wal_log_past(db, crate::db::WAL_SIZE_LIMIT_BYTES.unsigned_abs()).await?;
		if over && !self.held {
			warn!("game feed: reading back waits until the WAL's log starts over");
		}
		self.held = over;
		if over {
			return Ok(());
		}
		let read = game_feed_repo::read_states(&mut *db.acquire().await?, self.after, BATCH).await?;
		self.kept += read.kept;
		if let Some(after) = read.after {
			self.after = after;
			return Ok(());
		}
		self.done = true;
		if self.kept > 0 {
			info!(kept = self.kept, reading = game_feed_repo::READING, "game feed: every answer kept before is read back");
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::game_feed::pass::Schedule;
	use game_feed_repo::{Fetched, Response};
	use nfl_feed::scoreboard;
	use sqlx::{sqlite::SqlitePoolOptions, ConnectOptions as _};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const BOARD: &[u8] = include_bytes!("../../../../../crates/nfl_feed/testdata/scoreboard-2026-week8.json");
	const PRE: &[u8] = include_bytes!("../../../../../crates/nfl_feed/testdata/summary-401873023-pre.json");
	/// The week-8 game's kickoff.
	const KICKOFF: &str = "2026-10-30T00:15:00Z";

	fn at(time: &str) -> DateTime<Utc> {
		DateTime::parse_from_rfc3339(time).unwrap().to_utc()
	}

	/// Home as it was before the table: `answers` kept and none read back.
	async fn before(url: &str, answers: usize) -> SqlitePool {
		let options = crate::db::connect_options(url).unwrap().create_if_missing(true);
		let db = SqlitePoolOptions::new().max_connections(1).connect_with(options).await.unwrap();
		MIGRATOR.run(&db).await.unwrap();
		for _ in 0..answers {
			let mut tx = db.begin().await.unwrap();
			let response = Response {
				fetched: Fetched::Summary("401873023"),
				url: "u",
				fetched_at: "2026-10-29T00:00:00.000Z",
				status: 200,
				body: PRE,
			};
			game_feed_repo::keep(&mut tx, &response).await.unwrap();
			tx.commit().await.unwrap();
		}
		sqlx::raw_sql("DROP TRIGGER game_feed_state_no_delete; DELETE FROM game_feed_state")
			.execute(&db)
			.await
			.unwrap();
		db
	}

	async fn rows(db: &SqlitePool) -> i64 {
		sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_state").fetch_one(db).await.unwrap()
	}

	/// The week as its scoreboard gave it.
	fn week(now: DateTime<Utc>) -> Schedule {
		let mut schedule = Schedule::new(now);
		schedule.learned(&scoreboard::parse(BOARD).unwrap(), now);
		schedule
	}

	#[tokio::test]
	async fn it_reads_a_batch_a_wake_and_gives_way_to_a_game() {
		let db = before("sqlite::memory:", BATCH + 1).await;
		let teams = Teams::default();
		let (quiet, near) = (at(KICKOFF) - TimeDelta::hours(20), at(KICKOFF) - TimeDelta::minutes(30));
		let schedule = week(quiet);
		let idle = Pass::default();
		let mut back = Back::default();

		back.step(&db, &Schedule::new(quiet), &teams, &idle, quiet).await;
		assert_eq!(rows(&db).await, 0, "no week read yet, so a game may be on");
		back.step(&db, &schedule, &teams, &idle, near).await;
		assert_eq!(rows(&db).await, 0, "a chosen game is near");
		// In play a day after its kickoff, by the board: still in play.
		let mut board = scoreboard::parse(BOARD).unwrap();
		for game in &mut board.games {
			game.status.state = Some(nfl_feed::GameState::In);
			game.kickoff = Some(quiet - TimeDelta::days(1));
		}
		let mut late = Schedule::new(quiet);
		late.learned(&board, quiet);
		back.step(&db, &late, &teams, &idle, quiet).await;
		assert_eq!(rows(&db).await, 0, "a chosen game is in play");
		let fetched = Pass {
			fetched: vec!["scoreboard"],
			added: 0,
		};
		back.step(&db, &schedule, &teams, &fetched, quiet).await;
		assert_eq!(rows(&db).await, 0, "a wake that fetched");

		back.step(&db, &schedule, &teams, &idle, quiet).await;
		assert_eq!(rows(&db).await, i64::try_from(BATCH).unwrap());
		assert!(!back.done);
		back.step(&db, &schedule, &teams, &idle, quiet).await;
		assert_eq!((rows(&db).await, back.done, back.kept), (i64::try_from(BATCH).unwrap() + 1, true, BATCH + 1));
	}

	#[tokio::test]
	async fn it_waits_for_the_wal_and_after_a_failure() {
		let dir = tempfile::tempdir().unwrap();
		let file = dir.path().join("home.db");
		let db = before(&["sqlite://", file.to_str().unwrap()].concat(), 1).await;
		let teams = Teams::default();
		let now = at(KICKOFF) - TimeDelta::hours(20);
		let (schedule, idle) = (week(now), Pass::default());
		let mut back = Back::default();

		// One write larger than ordinary traffic leaves, which a reader from
		// before it keeps from being copied into the database.
		let mut reader = crate::db::connect_options(&["sqlite://", file.to_str().unwrap()].concat())
			.unwrap()
			.connect()
			.await
			.unwrap();
		sqlx::raw_sql("BEGIN; SELECT COUNT(*) FROM game_feed_state").execute(&mut reader).await.unwrap();
		sqlx::raw_sql("CREATE TABLE big (b BLOB); INSERT INTO big VALUES (zeroblob(70000000))")
			.execute(&db)
			.await
			.unwrap();
		back.step(&db, &schedule, &teams, &idle, now).await;
		assert_eq!((rows(&db).await, back.held), (0, true));

		// Copied once the reader is done, and the next write starts the log
		// over, but in a file that keeps its length, as Litestream leaves it on
		// home: that is nothing to wait for.
		sqlx::raw_sql("ROLLBACK").execute(&mut reader).await.unwrap();
		sqlx::raw_sql("PRAGMA journal_size_limit = -1; PRAGMA wal_checkpoint(PASSIVE); ALTER TABLE game_feed_state RENAME TO aside")
			.execute(&db)
			.await
			.unwrap();

		back.step(&db, &schedule, &teams, &idle, now).await;
		let wal = std::fs::metadata(dir.path().join("home.db-wal")).unwrap().len();
		assert!(wal > u64::try_from(crate::db::WAL_SIZE_LIMIT_BYTES).unwrap(), "the file is still long: {wal}");
		assert_eq!((back.held, back.not_before), (false, Some(now + AGAIN)), "it goes on, and a failed batch waits");
		sqlx::raw_sql("ALTER TABLE aside RENAME TO game_feed_state").execute(&db).await.unwrap();
		back.step(&db, &schedule, &teams, &idle, now + TimeDelta::minutes(9)).await;
		assert_eq!(rows(&db).await, 0);
		back.step(&db, &schedule, &teams, &idle, now + AGAIN).await;
		assert_eq!((rows(&db).await, back.done), (1, true));
	}
}
