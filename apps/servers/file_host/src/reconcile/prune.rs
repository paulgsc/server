//! What a prune of the saved ESPN answers would let go, and a check that every
//! bite that reads does so the same without it (paulgsc/server#1668).
//! **It deletes nothing.**
//!
//! The owner, 2026-12-23: "everything is thrown away other than the things I
//! generated". A live game's summary is a new body at nearly every play, and
//! after the game only a few are ever read again. [`plan`] works out which:
//!
//! - **Only summaries kept with a 200 may go.** Every scoreboard stays, for
//!   now: they are a fortieth of the bytes, and place a bite said with no game
//!   named ([`super::place`]) however late it comes. A season is about one a
//!   day and a refusal is small: all stay.
//! - **A summary that did not read stays,** and one that holds, in the parts
//!   home reads, anything the reading did not take (`nfl_feed::unread`): that is
//!   kept nowhere else, and a later reading may take it. The run says what it
//!   was, how often, and one answer that has it.
//! - **Each game's newest summary stays:** a bite is matched only once it is
//!   a whole final, and again after an engine bump.
//! - **Around each bite of a game,** on home's clock, every summary of it
//!   fetched within [`AROUND`] of it stays, and the newest before that:
//!   matching reads the game as it was when the bite was said, which ESPN no
//!   longer serves.
//! - **A game whose bites are not settled keeps every summary:** one with a
//!   bite and no whole final, or a bite whose row does not read.
//! - **Everything within `POST_GRACE` of a bite no game holds stays,** in
//!   every game: a bite said with no
//!   game named, settled or not, since an engine bump decides it again under
//!   the teams chosen then; a game recording with no bite row; a bite row with
//!   no recording. By the phone's clock and, where measured, by home's.
//! - **Each game's newest summary when it last gained a play stays:** its
//!   moment log falls back to it (`handlers::games::moment_log`).
//! - **The last [`RECENT`] stay,** since a phone may send a bite days late; and
//!   every answer stamped over an hour before one that came earlier, since
//!   home's clock was wrong as one of the two came.
//!
//! **The proof** is over every summary, before any list is made
//! ([`game_feed_repo::prove`]): what each said is kept by this version of the
//! reading, and is what the answer in hand says; and the play log told each of
//! its plays as it does, by the time it was fetched. So a bite home does not
//! have yet will be matched as fully once they are gone. One answer with nothing
//! kept, or told otherwise, fails the run.
//!
//! **The check** is the reading of the bites home has, made twice: over
//! everything kept, then with `game_feed_body` shadowed by a temporary view of
//! only what
//! would stay. The production reads name the table unqualified and `SQLite`
//! looks a name up in `temp` first, so the second is the same code reading what
//! the prune would leave. What each summary said (`game_feed_state`) is hidden
//! with its body, though a prune would leave it: so what stays is shown to be
//! enough alone, and is a second protection. For every game, whether its whole
//! final is held; for every bite a
//! game holds, its match; for every bite said with no game named, all that
//! placing it reads ([`super::place::Placer`]) and its match in each game it
//! could be placed in, whatever became of it. Any difference is counted
//! ([`Plan::differ`]) and fails the run. A match that reads no body (no
//! scenario yet, or one about no play) is compared and proves nothing of the
//! bodies near it ([`Plan::unread`]).
//!
//! **The code** names the exact list: a hash of every body that would go, the
//! versions of the reading and of the engine, and the time the list is as of
//! ([`Plan::code`]). A run that does not hold, or that finds no bite at all, has
//! none. Whatever deletes takes
//! that time and that code, makes this whole run again as of then, and refuses
//! unless it holds ([`Plan::holds`]) and gives the same code: a bite, an answer
//! or a version since may have made it another list, and a row gone since does
//! not show in the code.
//!
//! The list and the check read one snapshot, so a game the feed is following cannot change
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
use game_feed_repo::Proof;
use scenario_engine::ENGINE_VERSION;
use sha2::{Digest, Sha256};
use sqlx::{sqlite::SqliteConnectOptions, ConnectOptions, Connection, Row, SqliteConnection};
use std::{fmt, str::FromStr, time::Duration};
use voice_repo::bite_match::{self, GameBite, Match, Method};

/// How far either side of a bite its game's summaries stay. Policy: past the
/// matching's own `WINDOW` (90 s) and a phone clock's likely error.
const AROUND: TimeDelta = TimeDelta::minutes(5);

/// How long every answer stays, whatever it is. Policy.
const RECENT: TimeDelta = TimeDelta::days(7);

/// How many of the things not read a dry run says, the commonest first.
const UNREAD_SAID: usize = 60;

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
	/// What every summary said, against what is kept of it.
	pub proof: Proof,
	/// The time the list is as of, and its name: `<time> <hash>`. `None` when
	/// the run did not hold ([`Plan::holds`]): then there is no list to act on.
	pub code: Option<String>,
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
	/// Bites and recordings whose time does not read: one keeps every summary
	/// of its game, and for one no game holds, of every game.
	pub timeless: usize,
	/// Answers stamped over an hour before one that came earlier, which stay.
	/// Many are one stamped far ahead: every answer after it stays.
	pub stamped_back: i64,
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
			"summaries: {} kept, {} still held and checked; {} with nothing kept of what they said, {} kept otherwise, {} plays told otherwise in the log; {} did not read and {} read only in part, and stay",
			self.proof.summaries, self.proof.checked, self.proof.missing, self.proof.differ, self.proof.plays_differ, self.proof.unreadable, self.proof.in_part.len()
		)?;
		let mut unread: Vec<_> = self.proof.unread.iter().collect();
		unread.sort_by_key(|(_, (answers, _))| std::cmp::Reverse(*answers));
		for (what, (answers, first)) in unread.into_iter().take(UNREAD_SAID) {
			writeln!(f, "  not read in {answers} of them, answer {first} the first: {what}")?;
		}
		if let Some(more) = self.proof.unread.len().checked_sub(UNREAD_SAID).filter(|more| *more > 0) {
			writeln!(f, "  and {more} more things not read")?;
		}
		writeln!(f, "stamped over an hour before one that came earlier, so by a wrong clock, and stay: {}", self.stamped_back)?;
		writeln!(f, "every scoreboard stays, for now")?;
		writeln!(f, "bites the answers around are kept for: {}", self.records.bites)?;
		if self.records.bites == 0 {
			writeln!(f, "refused: home holds no bite, so they may not have reached it yet")?;
		}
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
		match &self.code {
			Some(code) => writeln!(f, "this list's code: {code}"),
			None => writeln!(f, "no code: nothing may be deleted by this list"),
		}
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
	// Both tables only grow, so this holds for the snapshot after it, and
	// reading every answer does not hold one.
	let mut plan = Plan {
		proof: game_feed_repo::prove(conn).await?,
		..Plan::default()
	};
	let mut tx = conn.begin().await?;
	let games = keep(&mut tx, now, &mut plan).await?;
	let before = read(&mut tx, &games, now).await?;
	plan.records = records(&mut tx).await?;
	weigh(&mut tx, &before, &mut plan).await?;
	let goes = goes(&mut tx).await?;
	shadow(&mut tx, Shadow::WithWhatTheySaid).await?;
	let after = read(&mut tx, &games, now).await?;
	plan.compare(&before, &after);
	plan.code = plan.holds().then(|| code(now, game_feed_repo::READING, ENGINE_VERSION, &goes));
	tx.rollback().await?;
	Ok(plan)
}

/// Fill `temp.prune_keep` with every body that stays, by the module's rule,
/// and return every game with a summary or a bite.
pub(super) async fn keep(conn: &mut SqliteConnection, now: DateTime<Utc>, plan: &mut Plan) -> Result<Vec<String>, VoiceError> {
	let engine_version = i64::from(ENGINE_VERSION);
	sqlx::raw_sql("CREATE TEMP TABLE prune_keep (sha256 TEXT NOT NULL PRIMARY KEY)").execute(&mut *conn).await?;
	// What a prune never touches, what is recent, what did not read, and each
	// game's newest summary (by id, as `newest_summary` reads).
	sqlx::query(
		"INSERT OR IGNORE INTO temp.prune_keep (sha256)
		 SELECT sha256 FROM game_feed_response WHERE kind <> 'summary' OR status <> 200 OR fetched_at >= ?1
		 UNION
		 SELECT r.sha256 FROM game_feed_response r JOIN game_feed_state s ON s.response_id = r.response_id WHERE s.readable = 0
		 UNION
		 SELECT sha256 FROM game_feed_response WHERE response_id IN
		   (SELECT MAX(response_id) FROM game_feed_response WHERE kind = 'summary' AND status = 200 GROUP BY game_id)",
	)
	.bind(stamp(now - RECENT))
	.execute(&mut *conn)
	.await?;

	sqlx::raw_sql(
		"CREATE TEMP TABLE prune_stamped_back AS
		 SELECT sha256 FROM (SELECT sha256, fetched_at, MAX(fetched_at) OVER (ORDER BY response_id) AS latest FROM game_feed_response)
		 WHERE julianday(fetched_at) < julianday(latest) - 1.0 / 24;
		 INSERT OR IGNORE INTO temp.prune_keep (sha256) SELECT sha256 FROM temp.prune_stamped_back;",
	)
	.execute(&mut *conn)
	.await?;
	plan.stamped_back = sqlx::query_scalar("SELECT COUNT(*) FROM temp.prune_stamped_back").fetch_one(&mut *conn).await?;
	for body in &plan.proof.in_part {
		sqlx::query("INSERT OR IGNORE INTO temp.prune_keep (sha256) VALUES (?1)")
			.bind(body)
			.execute(&mut *conn)
			.await?;
	}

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
			keep_game(conn, game).await?;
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

/// Keep every summary of `game`, or of every game, fetched in the span.
async fn keep_between(conn: &mut SqliteConnection, game: Option<&str>, from: DateTime<Utc>, upto: DateTime<Utc>) -> Result<(), VoiceError> {
	sqlx::query(
		"INSERT OR IGNORE INTO temp.prune_keep (sha256)
		 SELECT sha256 FROM game_feed_response WHERE kind = 'summary' AND fetched_at BETWEEN ?1 AND ?2 AND (?3 IS NULL OR game_id = ?3)",
	)
	.bind(stamp(from))
	.bind(stamp(upto))
	.bind(game)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

/// Keep the newest summary of `game` fetched by `at`: what a read just after
/// it finds when the feed had a gap.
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
	Ok(())
}

/// Every body that would go, in order.
async fn goes(conn: &mut SqliteConnection) -> Result<Vec<String>, VoiceError> {
	Ok(
		sqlx::query_scalar("SELECT sha256 FROM game_feed_body WHERE sha256 NOT IN (SELECT sha256 FROM temp.prune_keep) ORDER BY sha256")
			.fetch_all(&mut *conn)
			.await?,
	)
}

/// The name of the list `goes` as of `now`, under the versions of the reading
/// and of the engine that decided it.
fn code(now: DateTime<Utc>, reading: i64, engine: u32, goes: &[String]) -> String {
	let now = stamp(now);
	let mut hash = Sha256::new();
	hash.update(&now);
	hash.update(reading.to_be_bytes());
	hash.update(engine.to_be_bytes());
	for body in goes {
		hash.update(body);
	}
	[now.as_str(), " ", hex::encode(hash.finalize()).as_str()].concat()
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

/// The bodies held and their bytes either way, in all and by game. A body two games name
/// (none is known to) counts once in the total and in each game.
async fn weigh(conn: &mut SqliteConnection, reading: &Reading, plan: &mut Plan) -> Result<(), VoiceError> {
	let row = sqlx::query(
		"SELECT COUNT(*) AS bodies, COALESCE(SUM(size), 0) AS bytes,
		        COALESCE(SUM(k.sha256 IS NOT NULL), 0) AS stay_bodies, COALESCE(SUM(CASE WHEN k.sha256 IS NOT NULL THEN size END), 0) AS stay_bytes
		 FROM (SELECT sha256, MAX(size) AS size FROM game_feed_response WHERE sha256 IN (SELECT sha256 FROM game_feed_body) GROUP BY sha256) r LEFT JOIN temp.prune_keep k ON k.sha256 = r.sha256",
	)
	.fetch_one(&mut *conn)
	.await?;
	plan.stays = weight(&row, "stay_bodies", "stay_bytes")?;
	let all = weight(&row, "bodies", "bytes")?;
	plan.goes = all.less(plan.stays);

	let rows = sqlx::query(
		"SELECT r.kind, COUNT(*) AS bodies, SUM(r.size) AS bytes,
		        SUM(k.sha256 IS NOT NULL) AS stay_bodies, COALESCE(SUM(CASE WHEN k.sha256 IS NOT NULL THEN r.size END), 0) AS stay_bytes
		 FROM (SELECT kind, sha256, MAX(size) AS size FROM game_feed_response WHERE sha256 IN (SELECT sha256 FROM game_feed_body) GROUP BY kind, sha256) r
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
		 FROM (SELECT game_id, sha256, MAX(size) AS size, MIN(fetched_at) AS first FROM game_feed_response
		       WHERE kind = 'summary' AND sha256 IN (SELECT sha256 FROM game_feed_body) GROUP BY game_id, sha256) r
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

/// Which of what a prune would let go [`shadow`] hides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shadow {
	/// The bodies alone, as a prune would.
	#[cfg(test)]
	Bodies,
	/// And what each said: what stays must be enough alone.
	WithWhatTheySaid,
}

/// From here `conn` reads only the bodies in `temp.prune_keep`, and, with
/// [`Shadow::WithWhatTheySaid`], only their own rows of what each said.
pub(super) async fn shadow(conn: &mut SqliteConnection, hides: Shadow) -> Result<(), VoiceError> {
	sqlx::raw_sql(
		"CREATE TEMP VIEW game_feed_body AS
		 SELECT b.sha256, b.body FROM main.game_feed_body b WHERE b.sha256 IN (SELECT sha256 FROM temp.prune_keep)",
	)
	.execute(&mut *conn)
	.await?;
	if hides == Shadow::WithWhatTheySaid {
		sqlx::raw_sql(
			"CREATE TEMP VIEW game_feed_state AS
			 SELECT s.* FROM main.game_feed_state s JOIN main.game_feed_response r ON r.response_id = s.response_id
			 WHERE r.sha256 IN (SELECT sha256 FROM temp.prune_keep)",
		)
		.execute(&mut *conn)
		.await?;
	}
	Ok(())
}

impl Plan {
	/// Whether every reading holds without what would go, and there is a bite
	/// to have kept answers for: anything else means nothing may be deleted. A
	/// home with none has not been sent them yet, as on 2026-12-23, when it had
	/// refused 78.
	#[must_use]
	pub const fn holds(&self) -> bool {
		self.records.bites > 0 && self.differ == 0 && self.proof.holds()
	}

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

#[cfg(test)]
mod tests {
	use super::code;
	use chrono::DateTime;

	#[test]
	fn a_code_is_of_its_time_its_versions_and_its_list() {
		let at = |second| DateTime::from_timestamp(second, 0).unwrap();
		let [a, b] = ["a", "b"].map(String::from);
		let first = code(at(1), 1, 1, &[a.clone(), b.clone()]);
		assert_eq!(code(at(1), 1, 1, &[a.clone(), b.clone()]), first);
		for other in [
			code(at(2), 1, 1, &[a.clone(), b.clone()]),
			code(at(1), 2, 1, &[a.clone(), b.clone()]),
			code(at(1), 1, 2, &[a.clone(), b]),
			code(at(1), 1, 1, &[a]),
		] {
			assert_ne!(other.split_once(' ').unwrap().1, first.split_once(' ').unwrap().1);
		}
	}
}
