//! What a prune of the saved ESPN answers would let go, and a check that every
//! bite that reads does so the same without it (paulgsc/server#1668).
//! **It deletes nothing.**
//!
//! The owner, 2026-12-23: "everything is thrown away other than the things I
//! generated". A live game's summary is a new body at nearly every play, and
//! after the game only a few are ever read again. [`plan`] works out which:
//!
//! - **Only summaries and scoreboards kept with a 200 may go.** A season is
//!   about one a day and a refusal is small: all stay.
//! - **Each UTC day's first and last scoreboard stay.** A bite said with no
//!   game named is placed by the boards of its week ([`super::place`]), late
//!   ones and those placed again after an engine bump included; the first of
//!   a day is the last week's, on the day ESPN moves to the next.
//! - **Each game's newest summary stays:** a bite is matched only once it is
//!   a whole final, and again after an engine bump.
//! - **Around each bite of a game,** on home's clock, every summary of it and
//!   every scoreboard fetched within [`AROUND`] of it stays, and the newest of
//!   each before that: matching
//!   reads the game as it was when the bite was said, which ESPN no longer
//!   serves.
//! - **A game whose bites are not settled keeps every summary:** one with a
//!   bite and no whole final, or a bite whose row does not read, which keeps
//!   every scoreboard too.
//! - **Everything within `POST_GRACE` of a bite no game holds stays,** in
//!   every game, and the newest scoreboard before that: a bite said with no
//!   game named, settled or not, since an engine bump decides it again under
//!   the teams chosen then; a game recording with no bite row; a bite row with
//!   no recording. By the phone's clock and, where measured, by home's.
//! - **Each game's newest summary when it last gained a play stays:** its
//!   moment log falls back to it (`handlers::games::moment_log`).
//! - **The last [`RECENT`] stay,** since a phone may send a bite days late.
//!
//! **The check** is the reading itself, made twice: over every body, then with
//! `game_feed_body` shadowed by a temporary view of only what would stay. The
//! production reads name the table unqualified and `SQLite` looks a name up in
//! `temp` first, so the second is the same code reading what the prune would
//! leave. What each summary said (`game_feed_state`) is hidden with its body,
//! though a prune would leave it: so what stays is shown to be enough alone,
//! and those rows are a second protection. For every game, whether its whole final is held; for every bite a
//! game holds, its match; for every bite said with no game named, all that
//! placing it reads ([`super::place::Placer`]) and its match in each game it
//! could be placed in, whatever became of it. Any difference is counted
//! ([`Plan::differ`]) and fails the run. A match that reads no body (no
//! scenario yet, or one about no play) is compared and proves nothing of the
//! bodies near it; those rest on the rule above ([`Plan::unread`]).
//!
//! All of it reads one snapshot, so a game the feed is following cannot change
//! between the two runs, nor an answer fetched meanwhile count as one to go.
//! Whatever deletes by this rule must build it in the transaction it deletes
//! in, for the same reason.
//!
//! The connection is opened read-only; its temporary tables are its own.
//! What it prints is counts, bytes and ESPN's game ids: nobody's words, and
//! no note's id.

use super::{
	match_one,
	place::{Placer, Placing},
	started_at_home, VoiceError,
};
use crate::game_feed::pass::POST_GRACE;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use scenario_engine::ENGINE_VERSION;
use sqlx::{sqlite::SqliteConnectOptions, ConnectOptions, Connection, Row, SqliteConnection};
use std::{fmt, str::FromStr, time::Duration};
use voice_repo::bite_match::{self, GameBite, Match, Method};

/// How far either side of a bite its game's summaries, and the scoreboards,
/// stay. Policy: past the
/// matching's own `WINDOW` (90 s) and a phone clock's likely error.
const AROUND: TimeDelta = TimeDelta::minutes(5);

/// How long every answer stays, whatever it is. Policy.
const RECENT: TimeDelta = TimeDelta::days(7);

/// One game's summaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameLine {
	/// ESPN's event id.
	pub game: String,
	/// The day its first summary was fetched (UTC).
	pub first_day: String,
	pub bites: usize,
	/// Its rows in the play log, which all stay.
	pub play_rows: i64,
	pub stays: Weight,
	pub goes: Weight,
}

/// Bodies, and their bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Weight {
	pub bodies: i64,
	pub bytes: i64,
}

/// What would go and what would stay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
	/// Every body that stays, scoreboards and seasons included.
	pub stays: Weight,
	pub goes: Weight,
	/// Every game with a summary, the most to go first.
	pub games: Vec<GameLine>,
	/// The matches read both ways: a bite's in the game that holds it, and one
	/// said with no game named in each game it could be placed in.
	pub matches: usize,
	/// Of those, the ones that read no body.
	pub unread: usize,
	/// The bites said with no game named whose placing was read both ways.
	pub placings: usize,
	/// The readings that differ with only what stays, of a game or a bite.
	/// Anything but 0 means nothing may be deleted.
	pub differ: usize,
	/// Bites naming a game home holds no whole final of.
	pub waiting: usize,
	/// Bites still to be placed in a game, and those whose row does not read.
	pub unplaced: usize,
	pub unreadable: usize,
	/// Bites and recordings whose time does not read. One is enough to keep
	/// every scoreboard, and for one no game holds, everything.
	pub timeless: usize,
	/// By kind of answer: what stays and what goes.
	pub kinds: Vec<(String, Weight, Weight)>,
	pub records: Records,
}

/// How many of the owner's own records there are, for the owner to check
/// against what they remember: none is read by a prune but to be kept near.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Records {
	pub game_recordings: i64,
	/// Of them, with no bite row: none should be, since one write keeps both.
	pub without_bite: i64,
	pub bites: i64,
	/// Of them, with no recording: deleted since.
	pub without_recording: i64,
	pub matches: i64,
	pub mappings: i64,
	pub deleted_game_recordings: i64,
	/// Every kind of recording home holds, and how many.
	pub by_kind: Vec<(String, i64)>,
}

impl fmt::Display for Plan {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(f, "This is a dry run: nothing was deleted.")?;
		writeln!(f, "would go:   {}", self.goes)?;
		writeln!(f, "would stay: {}", self.stays)?;
		writeln!(
			f,
			"read with and without what would go: {} matches ({} of them need no saved answer), {} placings; differing: {}",
			self.matches, self.unread, self.placings, self.differ
		)?;
		writeln!(
			f,
			"bites waiting on a final: {}, still to place: {}, unreadable: {}, with no time that reads: {}",
			self.waiting, self.unplaced, self.unreadable, self.timeless
		)?;
		for (kind, stays, goes) in &self.kinds {
			writeln!(f, "{kind}: stays {stays}, goes {goes}")?;
		}
		write!(f, "{}", self.records)?;
		writeln!(f, "game, first day, bites, play rows, stays, goes")?;
		for game in &self.games {
			writeln!(f, "{}, {}, {}, {}, {}, {}", game.game, game.first_day, game.bites, game.play_rows, game.stays, game.goes)?;
		}
		Ok(())
	}
}

impl fmt::Display for Records {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(
			f,
			"game recordings: {} ({} with no bite row), bites: {} ({} with no recording), matches: {}, mappings: {}, deleted game recordings: {}",
			self.game_recordings, self.without_bite, self.bites, self.without_recording, self.matches, self.mappings, self.deleted_game_recordings
		)?;
		write!(f, "recordings by kind:")?;
		for (kind, held) in &self.by_kind {
			write!(f, " {kind} {held}")?;
		}
		writeln!(f)
	}
}

impl fmt::Display for Weight {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{} bodies ({} MB)", self.bodies, self.bytes / 1_000_000)
	}
}

/// [`plan`] on the database at `database_url`, opened read-only.
///
/// # Errors
/// The database not opening, or any storage failure.
pub async fn plan_at(database_url: &str, now: DateTime<Utc>) -> Result<Plan, VoiceError> {
	let options = SqliteConnectOptions::from_str(database_url)?.read_only(true).busy_timeout(Duration::from_secs(5));
	let mut conn = options.connect().await?;
	let plan = plan(&mut conn, now).await?;
	conn.close().await?;
	Ok(plan)
}

/// What the bites and games read, over the bodies `conn` sees.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Reading {
	/// Whether each game's whole final is held.
	finals: Vec<bool>,
	/// Each bite a game holds, by game: its match.
	held: Vec<(String, Vec<Match>)>,
	/// Each bite said with no game named: what placing it reads, and its
	/// match in each game it could be placed in.
	days: Vec<(Placing, Vec<Match>)>,
}

impl Reading {
	/// Every match, of the bites games hold and then of the others.
	fn matches(&self) -> impl Iterator<Item = &Match> {
		let days = self.days.iter().flat_map(|(_, matched)| matched);
		self.held.iter().flat_map(|(_, matched)| matched).chain(days)
	}

	fn placings(&self) -> impl Iterator<Item = &Placing> {
		self.days.iter().map(|(placing, _)| placing)
	}
}

/// Work out what a prune would let go as of `now`, and read every bite both
/// ways, in one snapshot, leaving nothing behind.
///
/// # Errors
/// Any storage failure.
pub(crate) async fn plan(conn: &mut SqliteConnection, now: DateTime<Utc>) -> Result<Plan, VoiceError> {
	let mut tx = conn.begin().await?;
	let mut plan = Plan::default();
	let games = keep(&mut tx, now, &mut plan).await?;
	let before = read(&mut tx, &games, now).await?;
	plan.records = records(&mut tx).await?;
	weigh(&mut tx, &before, &mut plan).await?;
	shadow(&mut tx).await?;
	let after = read(&mut tx, &games, now).await?;
	plan.compare(&before, &after);
	tx.rollback().await?;
	Ok(plan)
}

/// Fill `temp.prune_keep` with every body that stays, by the module's rule,
/// and return every game with a summary or a bite.
pub(super) async fn keep(conn: &mut SqliteConnection, now: DateTime<Utc>, plan: &mut Plan) -> Result<Vec<String>, VoiceError> {
	let engine_version = i64::from(ENGINE_VERSION);
	sqlx::raw_sql("CREATE TEMP TABLE prune_keep (sha256 TEXT NOT NULL PRIMARY KEY)").execute(&mut *conn).await?;
	// What a prune never touches, what is recent, each game's newest summary
	// (by id, as `newest_summary` reads), and each day's first and last board
	// (by time, as `week` reads).
	sqlx::query(
		"INSERT OR IGNORE INTO temp.prune_keep (sha256)
		 SELECT sha256 FROM game_feed_response WHERE kind NOT IN ('summary', 'scoreboard') OR status <> 200 OR fetched_at >= ?1
		 UNION
		 SELECT sha256 FROM game_feed_response WHERE response_id IN
		   (SELECT MAX(response_id) FROM game_feed_response WHERE kind = 'summary' AND status = 200 GROUP BY game_id)
		 UNION
		 SELECT sha256 FROM
		   (SELECT sha256, ROW_NUMBER() OVER (PARTITION BY substr(fetched_at, 1, 10) ORDER BY fetched_at, response_id) AS from_first,
		           ROW_NUMBER() OVER (PARTITION BY substr(fetched_at, 1, 10) ORDER BY fetched_at DESC, response_id DESC) AS from_last
		    FROM game_feed_response WHERE kind = 'scoreboard' AND status = 200)
		 WHERE from_first = 1 OR from_last = 1",
	)
	.bind(stamp(now - RECENT))
	.execute(&mut *conn)
	.await?;

	let games: Vec<String> = sqlx::query_scalar(
		"SELECT game_id FROM game_feed_response WHERE kind = 'summary'
		 UNION
		 SELECT of_ref FROM voice_note WHERE of_kind = 'game' AND NOT (of_ref >= 'day:' AND of_ref < 'day;')
		 ORDER BY 1",
	)
	.fetch_all(&mut *conn)
	.await?;
	for game in &games {
		let grew: Option<String> = sqlx::query_scalar("SELECT MAX(seen_at) FROM game_feed_play WHERE game_id = ?1")
			.bind(game)
			.fetch_one(&mut *conn)
			.await?;
		if let Some(grew) = grew {
			keep_newest_by(conn, game, &grew).await?;
		}
		let bites = bite_match::bites_of_game(conn, game, engine_version).await?;
		plan.unreadable += bites.unreadable;
		if bites.read.is_empty() && bites.unreadable == 0 {
			continue;
		}
		if !game_feed_repo::holds_final(conn, game).await? {
			plan.waiting += bites.read.len();
			keep_game(conn, game).await?;
		}
		plan.timeless += bites.read.iter().filter(|bite| started_at_home(bite).is_none()).count();
		let starts: Option<Vec<DateTime<Utc>>> = bites.read.iter().map(started_at_home).collect();
		if let Some(starts) = starts.filter(|_| bites.unreadable == 0) {
			for at in starts {
				keep_between(conn, Some(game), at - AROUND, at + AROUND).await?;
				keep_newest_by(conn, game, &stamp(at - AROUND)).await?;
			}
		} else {
			// A row that does not read says nothing of when: any board.
			keep_game(conn, game).await?;
			keep_boards(conn).await?;
		}
	}

	let to_place = bite_match::day_bites_to_place(conn, engine_version).await?;
	plan.unplaced = to_place.read.len();
	plan.unreadable += to_place.unreadable;
	plan.timeless += keep_near_gameless(conn).await?;
	Ok(games)
}

/// Keep every summary of `game`.
async fn keep_game(conn: &mut SqliteConnection, game: &str) -> Result<(), VoiceError> {
	sqlx::query("INSERT OR IGNORE INTO temp.prune_keep (sha256) SELECT sha256 FROM game_feed_response WHERE game_id = ?1")
		.bind(game)
		.execute(&mut *conn)
		.await?;
	Ok(())
}

/// Keep every scoreboard.
async fn keep_boards(conn: &mut SqliteConnection) -> Result<(), VoiceError> {
	sqlx::query("INSERT OR IGNORE INTO temp.prune_keep (sha256) SELECT sha256 FROM game_feed_response WHERE kind = 'scoreboard'")
		.execute(&mut *conn)
		.await?;
	Ok(())
}

/// Keep what was fetched near a bite no game holds: one said with no game
/// named, whatever became of it, a game recording with no bite row, and a
/// bite row with no recording. Read by its time alone, so a row that does not
/// otherwise read is kept for too. One whose time does not read keeps
/// everything: returns how many do not.
async fn keep_near_gameless(conn: &mut SqliteConnection) -> Result<usize, VoiceError> {
	let said: Vec<(String, i64)> = sqlx::query_as(
		"SELECT COALESCE(b.started_at, n.recorded_at), COALESCE(b.clock_offset_ms, 0)
		 FROM voice_note n LEFT JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		 WHERE n.of_kind = 'game' AND (b.note_id IS NULL OR (n.of_ref >= 'day:' AND n.of_ref < 'day;'))
		 UNION ALL
		 SELECT b.started_at, COALESCE(b.clock_offset_ms, 0) FROM game_bite b
		 WHERE NOT EXISTS (SELECT 1 FROM voice_note n WHERE n.subject_id = b.subject_id AND n.note_id = b.note_id)",
	)
	.fetch_all(&mut *conn)
	.await?;
	let mut timeless = 0;
	for (phone, offset) in said {
		let Some(clocks) = both_clocks(&phone, offset) else {
			sqlx::query("INSERT OR IGNORE INTO temp.prune_keep (sha256) SELECT sha256 FROM game_feed_response")
				.execute(&mut *conn)
				.await?;
			timeless += 1;
			continue;
		};
		for at in clocks {
			keep_between(conn, None, at - POST_GRACE, at + POST_GRACE).await?;
			keep_newest_board_by(conn, &stamp(at - POST_GRACE)).await?;
		}
	}
	Ok(timeless)
}

/// When something was said by the phone's clock and by home's, `offset`
/// milliseconds ahead of it; `None` when the time does not read.
fn both_clocks(phone: &str, offset: i64) -> Option<[DateTime<Utc>; 2]> {
	let Ok(phone) = DateTime::parse_from_rfc3339(phone) else { return None };
	let phone = phone.to_utc();
	Some([phone, phone.checked_add_signed(TimeDelta::try_milliseconds(offset)?)?])
}

/// Count the owner's own records.
async fn records(conn: &mut SqliteConnection) -> Result<Records, VoiceError> {
	let row = sqlx::query(
		"SELECT (SELECT COUNT(*) FROM voice_note WHERE of_kind = 'game') AS game_recordings,
		        (SELECT COUNT(*) FROM voice_note n WHERE n.of_kind = 'game'
		          AND NOT EXISTS (SELECT 1 FROM game_bite b WHERE b.subject_id = n.subject_id AND b.note_id = n.note_id)) AS without_bite,
		        (SELECT COUNT(*) FROM game_bite) AS bites,
		        (SELECT COUNT(*) FROM game_bite b
		          WHERE NOT EXISTS (SELECT 1 FROM voice_note n WHERE n.subject_id = b.subject_id AND n.note_id = b.note_id)) AS without_recording,
		        (SELECT COUNT(*) FROM bite_match) AS matches,
		        (SELECT COUNT(*) FROM bite_mapping) AS mappings,
		        (SELECT COUNT(*) FROM voice_note_deletion WHERE of_kind = 'game') AS deleted_game_recordings",
	)
	.fetch_one(&mut *conn)
	.await?;
	let by_kind = sqlx::query_as("SELECT of_kind, COUNT(*) FROM voice_note GROUP BY of_kind ORDER BY of_kind")
		.fetch_all(&mut *conn)
		.await?;
	Ok(Records {
		game_recordings: row.try_get("game_recordings")?,
		without_bite: row.try_get("without_bite")?,
		bites: row.try_get("bites")?,
		without_recording: row.try_get("without_recording")?,
		matches: row.try_get("matches")?,
		mappings: row.try_get("mappings")?,
		deleted_game_recordings: row.try_get("deleted_game_recordings")?,
		by_kind,
	})
}

/// Keep every summary of `game`, or of every game, and every scoreboard,
/// fetched in the span.
async fn keep_between(conn: &mut SqliteConnection, game: Option<&str>, from: DateTime<Utc>, upto: DateTime<Utc>) -> Result<(), VoiceError> {
	let spans = [
		// The first by `game_feed_response_by_game`; each names ?3, so the
		// three bindings hold.
		game.map_or("kind = 'summary' AND ?3 IS NULL", |_| "game_id = ?3 AND kind = 'summary'"),
		"kind = 'scoreboard' AND status = 200 AND ?3 IS ?3",
	];
	for span in spans {
		let insert = [
			"INSERT OR IGNORE INTO temp.prune_keep (sha256) SELECT sha256 FROM game_feed_response WHERE fetched_at BETWEEN ?1 AND ?2 AND ",
			span,
		]
		.concat();
		sqlx::query(&insert).bind(stamp(from)).bind(stamp(upto)).bind(game).execute(&mut *conn).await?;
	}
	Ok(())
}

/// Keep the newest summary of `game` and the newest scoreboard fetched by
/// `at`: what a read just after it finds when the feed had a gap.
async fn keep_newest_by(conn: &mut SqliteConnection, game: &str, at: &str) -> Result<(), VoiceError> {
	sqlx::query(
		"INSERT OR IGNORE INTO temp.prune_keep (sha256)
		 SELECT sha256 FROM (SELECT sha256 FROM game_feed_response
		   WHERE game_id = ?1 AND kind = 'summary' AND status = 200 AND fetched_at <= ?2 ORDER BY response_id DESC LIMIT 1)",
	)
	.bind(game)
	.bind(at)
	.execute(&mut *conn)
	.await?;
	keep_newest_board_by(conn, at).await
}

/// Keep the newest scoreboard fetched by `at`, as `week` reads it.
async fn keep_newest_board_by(conn: &mut SqliteConnection, at: &str) -> Result<(), VoiceError> {
	sqlx::query(
		"INSERT OR IGNORE INTO temp.prune_keep (sha256)
		 SELECT sha256 FROM (SELECT sha256 FROM game_feed_response
		   WHERE kind = 'scoreboard' AND status = 200 AND fetched_at <= ?1 ORDER BY fetched_at DESC, response_id DESC LIMIT 1)",
	)
	.bind(at)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

/// Each bite's match in `game` as the reconciler makes it, recording nothing.
async fn matches(conn: &mut SqliteConnection, game: &str, bites: &[GameBite], now: DateTime<Utc>) -> Result<Vec<Match>, VoiceError> {
	let log_row = game_feed_repo::newest_play_row(conn, game).await?;
	let log = game_feed_repo::game_log(conn, game).await?;
	let mut matched = Vec::with_capacity(bites.len());
	for bite in bites {
		matched.push(match_one(conn, game, bite, &log, log_row, now).await?.0);
	}
	Ok(matched)
}

/// The bodies and bytes either way, in all and by game. A body two games name
/// (none is known to) counts once in the total and in each game.
async fn weigh(conn: &mut SqliteConnection, reading: &Reading, plan: &mut Plan) -> Result<(), VoiceError> {
	let row = sqlx::query(
		"SELECT COUNT(*) AS bodies, COALESCE(SUM(size), 0) AS bytes,
		        COALESCE(SUM(k.sha256 IS NOT NULL), 0) AS stay_bodies, COALESCE(SUM(CASE WHEN k.sha256 IS NOT NULL THEN size END), 0) AS stay_bytes
		 FROM (SELECT sha256, MAX(size) AS size FROM game_feed_response GROUP BY sha256) r LEFT JOIN temp.prune_keep k ON k.sha256 = r.sha256",
	)
	.fetch_one(&mut *conn)
	.await?;
	plan.stays = weight(&row, "stay_bodies", "stay_bytes")?;
	let all = weight(&row, "bodies", "bytes")?;
	plan.goes = all.less(plan.stays);

	let rows = sqlx::query(
		"SELECT r.kind, COUNT(*) AS bodies, SUM(r.size) AS bytes,
		        SUM(k.sha256 IS NOT NULL) AS stay_bodies, COALESCE(SUM(CASE WHEN k.sha256 IS NOT NULL THEN r.size END), 0) AS stay_bytes
		 FROM (SELECT kind, sha256, MAX(size) AS size FROM game_feed_response GROUP BY kind, sha256) r
		 LEFT JOIN temp.prune_keep k ON k.sha256 = r.sha256 GROUP BY r.kind ORDER BY r.kind",
	)
	.fetch_all(&mut *conn)
	.await?;
	for row in rows {
		let stays = weight(&row, "stay_bodies", "stay_bytes")?;
		plan.kinds.push((row.try_get("kind")?, stays, weight(&row, "bodies", "bytes")?.less(stays)));
	}

	let rows = sqlx::query(
		"SELECT r.game_id, substr(MIN(r.first), 1, 10) AS first_day, COUNT(*) AS bodies, SUM(r.size) AS bytes,
		        SUM(k.sha256 IS NOT NULL) AS stay_bodies, COALESCE(SUM(CASE WHEN k.sha256 IS NOT NULL THEN r.size END), 0) AS stay_bytes,
		        (SELECT COUNT(*) FROM game_feed_play p WHERE p.game_id = r.game_id) AS play_rows
		 FROM (SELECT game_id, sha256, MAX(size) AS size, MIN(fetched_at) AS first FROM game_feed_response WHERE kind = 'summary' GROUP BY game_id, sha256) r
		 LEFT JOIN temp.prune_keep k ON k.sha256 = r.sha256
		 GROUP BY r.game_id ORDER BY bytes - stay_bytes DESC, r.game_id",
	)
	.fetch_all(&mut *conn)
	.await?;
	for row in rows {
		let game: String = row.try_get("game_id")?;
		let stays = weight(&row, "stay_bodies", "stay_bytes")?;
		plan.games.push(GameLine {
			bites: reading.held.iter().find(|(held, _)| *held == game).map_or(0, |(_, bites)| bites.len()),
			first_day: row.try_get("first_day")?,
			play_rows: row.try_get("play_rows")?,
			stays,
			goes: weight(&row, "bodies", "bytes")?.less(stays),
			game,
		});
	}
	Ok(())
}

fn weight(row: &sqlx::sqlite::SqliteRow, bodies: &str, bytes: &str) -> Result<Weight, sqlx::Error> {
	Ok(Weight {
		bodies: row.try_get(bodies)?,
		bytes: row.try_get(bytes)?,
	})
}

impl Weight {
	const fn less(self, other: Self) -> Self {
		Self {
			bodies: self.bodies - other.bodies,
			bytes: self.bytes - other.bytes,
		}
	}
}

/// Read what every game and every bite does, over the bodies `conn` sees.
pub(super) async fn read(conn: &mut SqliteConnection, games: &[String], now: DateTime<Utc>) -> Result<Reading, VoiceError> {
	let mut reading = Reading {
		finals: Vec::with_capacity(games.len()),
		held: Vec::new(),
		days: Vec::new(),
	};
	for game in games {
		reading.finals.push(game_feed_repo::holds_final(conn, game).await?);
		let bites = bite_match::bites_of_game(conn, game, i64::from(ENGINE_VERSION)).await?.read;
		if !bites.is_empty() {
			reading.held.push((game.clone(), matches(conn, game, &bites, now).await?));
		}
	}
	// Every one there is: under a version none was matched by, each is due.
	let mut placer = Placer::default();
	for (bite, _) in bite_match::day_bites_to_place(conn, i64::MAX).await?.read {
		// One whose time does not read kept everything, and is in `Plan::timeless`.
		let Some(at) = started_at_home(&bite) else { continue };
		let placing = placer.placing(conn, at, now).await?;
		let mut matched = Vec::new();
		for game in placing.games() {
			matched.extend(matches(conn, game, std::slice::from_ref(&bite), now).await?);
		}
		reading.days.push((placing, matched));
	}
	Ok(reading)
}

/// From here `conn` reads only the bodies in `temp.prune_keep`, and only their
/// own rows of what each said.
pub(super) async fn shadow(conn: &mut SqliteConnection) -> Result<(), VoiceError> {
	sqlx::raw_sql(
		"CREATE TEMP VIEW game_feed_body AS
		 SELECT b.sha256, b.body FROM main.game_feed_body b WHERE b.sha256 IN (SELECT sha256 FROM temp.prune_keep);
		 CREATE TEMP VIEW game_feed_state AS
		 SELECT s.* FROM main.game_feed_state s JOIN main.game_feed_response r ON r.response_id = s.response_id
		 WHERE r.sha256 IN (SELECT sha256 FROM temp.prune_keep)",
	)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

impl Plan {
	/// Count what `after`, read with only what stays, reads otherwise than
	/// `before`.
	pub(super) fn compare(&mut self, before: &Reading, after: &Reading) {
		let matches: Vec<&Match> = before.matches().collect();
		self.matches = matches.len();
		self.unread = matches.iter().filter(|matched| matches!(matched.method, Method::NotAPlay | Method::NoScenario)).count();
		self.placings = before.days.len();
		self.differ = differing(&before.finals, &after.finals)
			+ differing(&matches, &after.matches().collect::<Vec<_>>())
			+ differing(&before.placings().collect::<Vec<_>>(), &after.placings().collect::<Vec<_>>());
	}
}

/// How many of `before` differ in `after`, one missing from either included.
fn differing<T: PartialEq>(before: &[T], after: &[T]) -> usize {
	before.iter().zip(after).filter(|(before, after)| before != after).count() + before.len().abs_diff(after.len())
}

fn stamp(at: DateTime<Utc>) -> String {
	at.to_rfc3339_opts(SecondsFormat::Millis, true)
}
