//! The reconciler's record (paulgsc/some-ui#2081, GWB7): each game bite
//! matched to the play it was about (`bite_match`), and the scenarios home
//! mapped to bites said first (`bite_mapping`).
//!
//! Both are append-only, as the bite is: a later pass adds a row, and a
//! reader takes a bite's newest. A pass whose match for a bite is the one
//! already newest adds nothing, so passes repeated over a finished game do not
//! grow the table. Both leave with the account (`bite_match_leaves_with_account`).

use crate::{Bite, How, Mode, VoiceError};
use sqlx::SqliteConnection;

/// A game bite, with the scenario home last mapped to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameBite {
	pub subject: String,
	pub note_id: String,
	pub bite: Bite,
	/// The scenario of the bite's newest `bite_mapping`, if any.
	pub mapped: Option<String>,
	/// For a bite said with no game known (GWB22), its `ref`,
	/// `day:YYYY-MM-DD`; `None` for a bite said with its game's id. Read
	/// among a game's bites ([`bites_of_game`]), it is one home placed in
	/// that game, and a match made there records the game as `placed_in`.
	pub day: Option<String>,
}

impl GameBite {
	/// The scenario the bite is matched under: its own, or else the one
	/// mapped to it.
	#[must_use]
	pub fn scenario(&self) -> Option<&str> {
		self.bite.scenario.as_deref().or(self.mapped.as_deref())
	}
}

/// A game's bites as [`bites_of_game`] read them.
#[derive(Debug, Clone, Default)]
pub struct Bites {
	/// Every bite that read, oldest note first.
	pub read: Vec<GameBite>,
	/// The bites whose row does not read back as this crate wrote it (a
	/// `how`, `mode` or `unit` no build of it names): left out, so they never
	/// hold up their game's other bites, and counted, so they are never left
	/// out unseen (paulgsc/server#1348).
	pub unreadable: usize,
}

/// The rows of a query naming `game_bite`'s columns and `mapped`, as
/// [`Bites`]: one place reads a bite's row, whichever listing found it.
macro_rules! read_bites {
	($rows:expr) => {{
		let mut bites = Bites::default();
		for row in $rows {
			let (Some(how), Some(mode)) = (How::named(&row.how), Mode::named(&row.mode)) else {
				bites.unreadable += 1;
				continue;
			};
			let unit = match row.unit.as_deref().map(game_scenarios::Unit::named) {
				None => None,
				Some(Some(unit)) => Some(unit),
				Some(None) => {
					bites.unreadable += 1;
					continue;
				}
			};
			bites.read.push(GameBite {
				subject: row.subject_id,
				note_id: row.note_id,
				bite: Bite {
					scenario: row.scenario_id,
					how,
					seq: row.offer_seq,
					strip: row.live_strip,
					context: row.context_line,
					watching: row.watching != 0,
					started: row.started_at,
					offset: row.clock_offset_ms,
					mode,
					catalog: row.catalog_version,
					unit,
					unit_side: row.unit_side,
					tz: row.tz_minutes,
				},
				mapped: row.mapped,
				day: crate::day_of(&row.of_ref).map(|_| row.of_ref),
			});
		}
		bites
	}};
}

/// Every bite of `game`, oldest note first, but the ones that do not read,
/// which are counted ([`Bites::unreadable`]).
///
/// Its bites are those said about it (ESPN's event id, the note's `ref`, by
/// `voice_note_by_ref`) and the bites said with no game known that home
/// placed in it (GWB22, C1846): those whose newest match, made under
/// `engine_version`, has `placed_in` the game (by
/// `bite_match_by_placed_game`). A day bite placed under an older engine is
/// placed again first, never matched here.
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure.
pub async fn bites_of_game(conn: &mut SqliteConnection, game: &str, engine_version: i64) -> Result<Bites, VoiceError> {
	let rows = sqlx::query!(
		r#"SELECT b.subject_id AS "subject_id!: String", b.note_id AS "note_id!: String", n.of_ref AS "of_ref!: String",
		          n.recorded_at AS "recorded_at!: String", b.scenario_id AS "scenario_id?: String", b.how AS "how!: String",
		          b.offer_seq AS "offer_seq?: i64", b.live_strip AS "live_strip!: String", b.context_line AS "context_line?: String",
		          b.watching AS "watching!: i64", b.started_at AS "started_at!: String", b.clock_offset_ms AS "clock_offset_ms?: i64",
		          b.mode AS "mode!: String", b.catalog_version AS "catalog_version!: i64", b.unit AS "unit?: String",
		          b.unit_side AS "unit_side?: String", b.tz_minutes AS "tz_minutes?: i64",
		          (SELECT m.scenario_id FROM bite_mapping m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id
		           ORDER BY m.mapping_id DESC LIMIT 1) AS "mapped?: String"
		   FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		   WHERE n.of_kind = 'game' AND n.of_ref = ?1
		   UNION ALL
		   SELECT b.subject_id, b.note_id, n.of_ref, n.recorded_at, b.scenario_id, b.how, b.offer_seq, b.live_strip, b.context_line,
		          b.watching, b.started_at, b.clock_offset_ms, b.mode, b.catalog_version, b.unit, b.unit_side, b.tz_minutes,
		          (SELECT m.scenario_id FROM bite_mapping m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id
		           ORDER BY m.mapping_id DESC LIMIT 1)
		   FROM bite_match pm
		   JOIN game_bite b ON b.subject_id = pm.subject_id AND b.note_id = pm.note_id
		   JOIN voice_note n ON n.subject_id = b.subject_id AND n.note_id = b.note_id
		   WHERE pm.placed_in = ?1 AND pm.engine_version = ?2
		     AND pm.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = pm.subject_id AND l.note_id = pm.note_id)
		   ORDER BY 4, 1, 2"#,
		game,
		engine_version
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(read_bites!(rows))
}

/// The bites said with no game known (a `day:YYYY-MM-DD` ref, GWB22) that
/// are due to be placed, oldest note first; the ones whose row does not read
/// are counted ([`Bites::unreadable`]).
///
/// Placing is final (call C1846): home places a bite only once its
/// scoreboard week is over and every game of it that could have been in
/// play when it was said holds its whole final (or is called off). So
/// one is due only when no match of it was made under `engine_version`
/// (none yet, or an older engine's: placing is part of the matching rule,
/// so a bump places every day bite again), or, unplaced, when the scenario
/// its newest mapping names is not the one its row names: the reconciler
/// then renames the row, its reason kept, and places nothing. Compared by
/// the scenario, not by when, so a mapping that lands during a pass lists it
/// once more at most, never every pass. Once placed it is a
/// bite of its game ([`bites_of_game`], [`games_with_bites_to_match`]), never
/// listed here again short of a bump. A bite waiting on a final has no row,
/// so it stays listed; the reconciler holds what it waited on and does no
/// more for it until that changes.
///
/// The day refs are read as one range of `voice_note_by_ref`. Like the
/// games' listing, it walks those bites once a pass (#1370).
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure.
pub async fn day_bites_to_place(conn: &mut SqliteConnection, engine_version: i64) -> Result<Bites, VoiceError> {
	let rows = sqlx::query!(
		r#"SELECT b.subject_id AS "subject_id!: String", b.note_id AS "note_id!: String", n.of_ref AS "of_ref!: String",
		          b.scenario_id AS "scenario_id?: String", b.how AS "how!: String",
		          b.offer_seq AS "offer_seq?: i64", b.live_strip AS "live_strip!: String", b.context_line AS "context_line?: String",
		          b.watching AS "watching!: i64", b.started_at AS "started_at!: String", b.clock_offset_ms AS "clock_offset_ms?: i64",
		          b.mode AS "mode!: String", b.catalog_version AS "catalog_version!: i64", b.unit AS "unit?: String",
		          b.unit_side AS "unit_side?: String", b.tz_minutes AS "tz_minutes?: i64",
		          (SELECT m.scenario_id FROM bite_mapping m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id
		           ORDER BY m.mapping_id DESC LIMIT 1) AS "mapped?: String"
		   FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		   WHERE n.of_kind = 'game' AND n.of_ref >= 'day:' AND n.of_ref < 'day;'
		     AND (NOT EXISTS (SELECT 1 FROM bite_match m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id)
		          OR EXISTS (SELECT 1 FROM bite_match m
		                     WHERE m.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = b.subject_id AND l.note_id = b.note_id)
		                       AND (m.engine_version < ?1
		                            OR (m.reason IS NOT NULL AND b.scenario_id IS NULL
		                                AND (SELECT p.scenario_id FROM bite_mapping p WHERE p.subject_id = b.subject_id AND p.note_id = b.note_id
		                                     ORDER BY p.mapping_id DESC LIMIT 1) IS NOT m.scenario_id))))
		   ORDER BY n.recorded_at, n.subject_id, n.note_id"#,
		engine_version
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(read_bites!(rows))
}

/// How many bites of `game` no pass has matched yet started before `before`.
///
/// `before` is ISO-8601 UTC to the millisecond, the spelling intake stores
/// `started_at` in (`instant`), so the two compare as text. The reconciler
/// counts the bites that have waited too long for their game's final
/// (paulgsc/server#1347). One row per bite, counted here, so the count is a
/// `usize` without a conversion that could fail; a game holds few bites.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn unmatched_before(conn: &mut SqliteConnection, game: &str, before: &str) -> Result<usize, sqlx::Error> {
	let rows = sqlx::query_scalar!(
		r#"SELECT 1 AS "one!: i64" FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		   WHERE n.of_kind = 'game' AND n.of_ref = ?1 AND b.started_at < ?2
		     AND NOT EXISTS (SELECT 1 FROM bite_match m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id)"#,
		game,
		before
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(rows.len())
}

/// What a finished game's reconcile depends on that can change, of its bites.
///
/// Its bites and their mappings, by how many and the newest of each, so one
/// bite deleted and another added between two passes still reads as a change
/// (a count alone did not, paulgsc/server#1351).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BiteState {
	/// How many bites the game holds.
	pub bites: i64,
	/// The newest bite's `game_bite` rowid: a new bite is always newer.
	pub newest_bite: Option<i64>,
	/// How many mappings its bites have, all of them.
	pub mappings: i64,
	/// The newest of those mappings' ids.
	pub newest_mapping: Option<i64>,
}

/// [`BiteState`] of `game`'s bites now: those [`bites_of_game`] reads,
/// the day bites placed in it under `engine_version` included.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn bite_state(conn: &mut SqliteConnection, game: &str, engine_version: i64) -> Result<BiteState, sqlx::Error> {
	let row = sqlx::query!(
		r#"WITH its AS (
		     SELECT b.rowid AS bite_row, b.subject_id AS subject_id, b.note_id AS note_id
		     FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		     WHERE n.of_kind = 'game' AND n.of_ref = ?1
		     UNION ALL
		     SELECT b.rowid, b.subject_id, b.note_id
		     FROM bite_match pm JOIN game_bite b ON b.subject_id = pm.subject_id AND b.note_id = pm.note_id
		     WHERE pm.placed_in = ?1 AND pm.engine_version = ?2
		       AND pm.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = pm.subject_id AND l.note_id = pm.note_id)
		   )
		   SELECT COUNT(*) AS "bites!: i64", MAX(its.bite_row) AS "newest_bite?: i64",
		          COALESCE(SUM((SELECT COUNT(*) FROM bite_mapping m WHERE m.subject_id = its.subject_id AND m.note_id = its.note_id)), 0)
		            AS "mappings!: i64",
		          MAX((SELECT MAX(m.mapping_id) FROM bite_mapping m WHERE m.subject_id = its.subject_id AND m.note_id = its.note_id))
		            AS "newest_mapping?: i64"
		   FROM its"#,
		game,
		engine_version
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(BiteState {
		bites: row.bites,
		newest_bite: row.newest_bite,
		mappings: row.mappings,
		newest_mapping: row.newest_mapping,
	})
}

/// The games with a bite no pass has matched since it was said or last mapped.
///
/// Whichever week they were in: a bite that reached home late, a game that
/// left the newest scoreboard before it was reconciled, a mapping added
/// after, a bite whose newest match was made under an engine older than
/// `engine_version` (so a rule change re-matches every bite once, #3040), or
/// a bite whose newest match is `unmatched` and whose game's play log grew
/// past the row that match was made against (paulgsc/server#1351, #1353):
/// plays that came later may hold its play. The match made then records the
/// new row, so a bite still unmatched is not listed again until the log
/// grows again.
///
/// A bite said with no game known (a `day:` ref, GWB22) is never listed by
/// its `ref`, which names no game: until placed it is
/// [`day_bites_to_place`]'s. Once placed under `engine_version` it is a bite
/// of its game, listed under that game by the same rules (a newer mapping,
/// or `unmatched` and its game's log past its row), read by
/// `bite_match_by_placed_game`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn games_with_bites_to_match(conn: &mut SqliteConnection, engine_version: i64) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT DISTINCT n.of_ref AS "game!" FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		   WHERE n.of_kind = 'game' AND NOT (n.of_ref >= 'day:' AND n.of_ref < 'day;')
		     AND (NOT EXISTS (SELECT 1 FROM bite_match m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id)
		          OR (SELECT MAX(p.mapped_at) FROM bite_mapping p WHERE p.subject_id = b.subject_id AND p.note_id = b.note_id)
		             >= (SELECT MAX(m.matched_at) FROM bite_match m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id)
		          OR (SELECT m.engine_version FROM bite_match m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id
		              ORDER BY m.match_id DESC LIMIT 1) < ?1
		          OR EXISTS (SELECT 1 FROM bite_match m
		                     WHERE m.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = b.subject_id AND l.note_id = b.note_id)
		                       AND m.method = 'unmatched'
		                       AND (SELECT MAX(p.row_id) FROM game_feed_play p WHERE p.game_id = n.of_ref) > COALESCE(m.log_row, -1)))
		   UNION
		   SELECT pm.placed_in FROM bite_match pm
		   WHERE pm.placed_in IS NOT NULL AND pm.engine_version = ?1
		     AND pm.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = pm.subject_id AND l.note_id = pm.note_id)
		     AND ((SELECT MAX(p.mapped_at) FROM bite_mapping p WHERE p.subject_id = pm.subject_id AND p.note_id = pm.note_id) >= pm.matched_at
		          OR (pm.method = 'unmatched'
		              AND (SELECT MAX(p.row_id) FROM game_feed_play p WHERE p.game_id = pm.placed_in) > COALESCE(pm.log_row, -1)))
		   ORDER BY 1"#,
		engine_version
	)
	.fetch_all(&mut *conn)
	.await
}

/// How a bite was matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Method {
	/// The nearest play the scenario's rule accepts, at or before the bite,
	/// within the window: a bite said after its play.
	Nearest,
	/// A play after the bite: the snap to come (or the drive it opens, or the
	/// opening kickoff) for a bite on its offer, or the nearer play for one
	/// tied to no offer (#3040, BM5).
	Next,
	/// No such play: kept, and marked (GW15).
	Unmatched,
	/// The scenario is about a stretch of the game, not one play.
	NotAPlay,
	/// Said first, and nothing mapped to it yet.
	NoScenario,
}

impl Method {
	const ALL: [Self; 5] = [Self::Nearest, Self::Next, Self::Unmatched, Self::NotAPlay, Self::NoScenario];

	/// The stored name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Nearest => "nearest",
			Self::Next => "next",
			Self::Unmatched => "unmatched",
			Self::NotAPlay => "not-a-play",
			Self::NoScenario => "no-scenario",
		}
	}

	/// The method stored as `name`.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|method| method.as_str() == name)
	}
}

/// What one pass matched a bite to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
	/// The scenario matched under; `None` exactly for [`Method::NoScenario`].
	pub scenario: Option<String>,
	/// ESPN's play id; `Some` exactly for [`Method::Nearest`] and
	/// [`Method::Next`].
	pub play: Option<String>,
	pub method: Method,
	/// The bite's start on home's clock minus the play's time; `Some`
	/// exactly with a play. At or above zero for [`Method::Nearest`]; for
	/// [`Method::Next`], negative when the play came after the bite (zero or
	/// positive when it came less than a second after, or before it on a
	/// delayed broadcast).
	pub gap_seconds: Option<i64>,
	/// The scenario engine's rules it was made under.
	pub engine_version: i64,
	/// For an [`Method::Unmatched`] match, the newest row of its game's play
	/// log it was made against; `None` otherwise (paulgsc/server#1353). Part
	/// of the match, so a log that grew past it makes the next match a new
	/// row, and a game is listed again only once its log passes it. For a
	/// day bite placed in a game (GWB22), its game's, as for any of that
	/// game's bites; `None` for one home could not place, whose decision is
	/// final (C1846).
	pub log_row: Option<i64>,
	/// For a bite said with no game known (a `day:` ref, GWB22) that home
	/// placed, the game it placed it in, which the match is in; `None` for
	/// every other match.
	pub placed_in: Option<String>,
	/// For such a bite home could not place, why; `None` otherwise. Only
	/// with [`Method::Unmatched`], or [`Method::NoScenario`] for a bite
	/// said first that nothing mapped, and never with `placed_in`.
	pub reason: Option<Reason>,
}

/// Why a bite said with no game known was not placed in one (GWB22).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
	/// No game was in play when it was said.
	NoGameInPlay,
	/// More than one was, and not exactly one of them has a followed team.
	SeveralInPlay,
}

impl Reason {
	const ALL: [Self; 2] = [Self::NoGameInPlay, Self::SeveralInPlay];

	/// The stored and wire name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::NoGameInPlay => "no_game_in_play",
			Self::SeveralInPlay => "several_in_play",
		}
	}

	/// The reason stored as `name`.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|reason| reason.as_str() == name)
	}
}

/// The bite's newest match, if any pass has made one.
///
/// # Errors
/// [`VoiceError::Unreadable`] for a row this crate did not write,
/// [`VoiceError::Storage`] for any `sqlx` failure.
pub async fn newest_match(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Option<Match>, VoiceError> {
	let row = sqlx::query!(
		"SELECT scenario_id, play_id, method, gap_seconds, engine_version, log_row, placed_in, reason FROM bite_match
		 WHERE subject_id = ?1 AND note_id = ?2 ORDER BY match_id DESC LIMIT 1",
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?;
	row
		.map(|row| {
			Ok(Match {
				scenario: row.scenario_id,
				play: row.play_id,
				method: Method::named(&row.method).ok_or(VoiceError::Unreadable)?,
				gap_seconds: row.gap_seconds,
				engine_version: row.engine_version,
				log_row: row.log_row,
				placed_in: row.placed_in,
				reason: row.reason.map(|reason| Reason::named(&reason).ok_or(VoiceError::Unreadable)).transpose()?,
			})
		})
		.transpose()
}

/// Add `matched` as the bite's newest match, unless it already is. Returns
/// whether a row was added.
///
/// # Errors
/// [`VoiceError::Unreadable`] for a stored match that does not read back,
/// [`VoiceError::Storage`] for any `sqlx` failure, a `CHECK` refusing an
/// inconsistent match included.
pub async fn add_match(conn: &mut SqliteConnection, subject: &str, note_id: &str, matched: &Match, now: &str) -> Result<bool, VoiceError> {
	if newest_match(conn, subject, note_id).await?.as_ref() == Some(matched) {
		return Ok(false);
	}
	let method = matched.method.as_str();
	let reason = matched.reason.map(Reason::as_str);
	sqlx::query!(
		"INSERT INTO bite_match (subject_id, note_id, scenario_id, play_id, method, gap_seconds, engine_version, matched_at, log_row,
		                         placed_in, reason)
		 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
		subject,
		note_id,
		matched.scenario,
		matched.play,
		method,
		matched.gap_seconds,
		matched.engine_version,
		now,
		matched.log_row,
		matched.placed_in,
		reason
	)
	.execute(&mut *conn)
	.await?;
	Ok(true)
}

/// A scenario home accepted for a bite said first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
	pub scenario: String,
	/// What proposed it: `shot-writer` (GWB9), the only proposer.
	pub proposed_by: &'static str,
	/// The scenario set it was checked against.
	pub catalog_version: i64,
	/// The engine's rules the replay ran under.
	pub engine_version: i64,
}

/// Add `mapping` as the bite's newest mapping. Only an accepted proposal is
/// ever added; the caller has checked it.
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure, a `CHECK` refusing an
/// unknown proposer included.
pub async fn add_mapping(conn: &mut SqliteConnection, subject: &str, note_id: &str, mapping: &Mapping, now: &str) -> Result<(), VoiceError> {
	sqlx::query!(
		"INSERT INTO bite_mapping (subject_id, note_id, scenario_id, proposed_by, catalog_version, engine_version, mapped_at)
		 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
		subject,
		note_id,
		mapping.scenario,
		mapping.proposed_by,
		mapping.catalog_version,
		mapping.engine_version,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::{add_mapping, add_match, bite_state, bites_of_game, day_bites_to_place, games_with_bites_to_match, newest_match, Mapping, Match, Method, Reason};
	use crate::{How, Mode};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const NOW: &str = "2026-11-16T00:00:00.000Z";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		for subject in ["a", "b"] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, randomblob(16))")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
		}
		pool
	}

	async fn bite(pool: &SqlitePool, subject: &str, note: &str, game: &str, scenario: Option<&str>, how: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'game', ?3, ?2, 'audio/webm', 1, 's', 'now')",
		)
		.bind(subject)
		.bind(note)
		.bind(game)
		.execute(pool)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO game_bite (subject_id, note_id, scenario_id, how, live_strip, watching, started_at, clock_offset_ms, mode, catalog_version)
			 VALUES (?1, ?2, ?3, ?4, '', 1, '2026-11-16T00:00:00.000Z', 250, 'standard', 1)",
		)
		.bind(subject)
		.bind(note)
		.bind(scenario)
		.bind(how)
		.execute(pool)
		.await
		.unwrap();
	}

	fn nearest(play: &str, gap: i64) -> Match {
		Match {
			scenario: Some("in.third-long".to_owned()),
			play: Some(play.to_owned()),
			method: Method::Nearest,
			gap_seconds: Some(gap),
			engine_version: 2,
			log_row: None,
			placed_in: None,
			reason: None,
		}
	}

	fn mapping(scenario: &str) -> Mapping {
		Mapping {
			scenario: scenario.to_owned(),
			proposed_by: "shot-writer",
			catalog_version: 1,
			engine_version: 2,
		}
	}

	async fn rows(pool: &SqlitePool, table: &str) -> i64 {
		sqlx::query_scalar(&["SELECT COUNT(*) FROM ", table].concat()).fetch_one(pool).await.unwrap()
	}

	#[tokio::test]
	async fn a_games_bites_are_its_own_with_their_newest_mapping() {
		let pool = pool().await;
		bite(&pool, "a", "n1", "401", Some("in.third-long"), "offered").await;
		bite(&pool, "a", "n2", "401", None, "said-first").await;
		bite(&pool, "b", "n3", "402", Some("in.sack"), "just-happened").await;
		let mut conn = pool.acquire().await.unwrap();
		add_mapping(&mut conn, "a", "n2", &mapping("in.sack"), NOW).await.unwrap();
		add_mapping(&mut conn, "a", "n2", &mapping("in.turnover"), NOW).await.unwrap();
		let bites = bites_of_game(&mut conn, "401", 2).await.unwrap().read;
		assert_eq!(bites.iter().map(|b| b.note_id.as_str()).collect::<Vec<_>>(), ["n1", "n2"]);
		assert_eq!(bites[0].scenario(), Some("in.third-long"));
		assert_eq!(bites[1].bite.scenario, None, "the bite is never rewritten");
		assert_eq!(bites[1].scenario(), Some("in.turnover"), "the newest mapping");
		assert_eq!(bites[0].bite.offset, Some(250));
	}

	/// #1348: a bite whose row does not read is left out and counted, and
	/// the game's other bites still read.
	#[tokio::test]
	async fn a_bite_that_does_not_read_is_counted_and_holds_up_no_other() {
		let pool = pool().await;
		bite(&pool, "a", "n1", "401", Some("in.third-long"), "offered").await;
		bite(&pool, "a", "n2", "401", Some("in.sack"), "just-happened").await;
		bite(&pool, "a", "n3", "401", Some("in.sack"), "just-happened").await;
		// The table's CHECKs refuse a name no build reads; a build whose names
		// drifted from them is the one way such a row could be, so it is
		// planted past them.
		let mut conn = pool.acquire().await.unwrap();
		sqlx::query("PRAGMA ignore_check_constraints = ON").execute(&mut *conn).await.unwrap();
		sqlx::query("DROP TRIGGER game_bite_is_append_only").execute(&mut *conn).await.unwrap();
		sqlx::query("UPDATE game_bite SET how = 'shouted' WHERE note_id = 'n2'").execute(&mut *conn).await.unwrap();
		sqlx::query("UPDATE game_bite SET unit = 'cheerleaders' WHERE note_id = 'n3'")
			.execute(&mut *conn)
			.await
			.unwrap();
		let bites = bites_of_game(&mut conn, "401", 2).await.unwrap();
		assert_eq!(bites.read.iter().map(|b| b.note_id.as_str()).collect::<Vec<_>>(), ["n1"]);
		assert_eq!(bites.unreadable, 2);
	}

	/// The names `column`'s CHECK allows, read from the table as the
	/// migrations left it: `CHECK (<column> IN ('a', 'b', ...))`.
	fn allowed(table_sql: &str, column: &str) -> Vec<String> {
		let start = ["CHECK (", column, " IN ("].concat();
		let from = table_sql.find(&start).unwrap() + start.len();
		let to = from + table_sql[from..].find(')').unwrap();
		table_sql[from..to].split(',').map(|name| name.trim().trim_matches('\'').to_owned()).collect()
	}

	/// #1348: the names the table's CHECKs allow are exactly the names this
	/// build reads, so a bite home takes cannot become unreadable by a
	/// migration and the code drifting apart. Read from the live schema, so a
	/// migration that widens a CHECK fails here until the build reads it.
	#[tokio::test]
	async fn the_table_allows_exactly_the_names_the_build_reads() {
		let pool = pool().await;
		let sql: String = sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'game_bite'")
			.fetch_one(&pool)
			.await
			.unwrap();
		let names = |all: &[&str]| all.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
		assert_eq!(allowed(&sql, "how"), names(&How::ALL.map(How::as_str)));
		assert_eq!(allowed(&sql, "mode"), names(&Mode::ALL.map(Mode::as_str)));
		assert_eq!(allowed(&sql, "unit"), names(&game_scenarios::Unit::ALL.map(game_scenarios::Unit::as_str)));
	}

	#[tokio::test]
	async fn a_match_is_added_once_and_a_later_one_is_a_new_row() {
		let pool = pool().await;
		bite(&pool, "a", "n1", "401", Some("in.third-long"), "offered").await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(newest_match(&mut conn, "a", "n1").await.unwrap(), None);
		assert!(add_match(&mut conn, "a", "n1", &nearest("p1", 12), NOW).await.unwrap());
		assert!(
			!add_match(&mut conn, "a", "n1", &nearest("p1", 12), NOW).await.unwrap(),
			"the same match again adds nothing"
		);
		assert!(add_match(&mut conn, "a", "n1", &nearest("p2", 40), NOW).await.unwrap());
		assert_eq!(newest_match(&mut conn, "a", "n1").await.unwrap(), Some(nearest("p2", 40)));
		// A bite on the snap to come: its play came 25 s after it started.
		let next = Match {
			method: Method::Next,
			..nearest("p3", -25)
		};
		assert!(add_match(&mut conn, "a", "n1", &next, NOW).await.unwrap());
		assert_eq!(newest_match(&mut conn, "a", "n1").await.unwrap(), Some(next));
		drop(conn);
		assert_eq!(rows(&pool, "bite_match").await, 3);
		let refused = sqlx::query("UPDATE bite_match SET play_id = 'p3'").execute(&pool).await;
		assert!(refused.is_err(), "append-only");
	}

	#[tokio::test]
	async fn an_inconsistent_match_is_refused() {
		let pool = pool().await;
		bite(&pool, "a", "n1", "401", Some("in.third-long"), "offered").await;
		let mut conn = pool.acquire().await.unwrap();
		let mut no_play = nearest("p1", 1);
		no_play.play = None;
		no_play.gap_seconds = None;
		assert!(add_match(&mut conn, "a", "n1", &no_play, NOW).await.is_err(), "nearest names a play");
		let unmatched_with_play = Match {
			method: Method::Unmatched,
			..nearest("p1", 1)
		};
		assert!(add_match(&mut conn, "a", "n1", &unmatched_with_play, NOW).await.is_err());
		assert!(add_match(&mut conn, "a", "n1", &nearest("p1", -5), NOW).await.is_err(), "nearest is at or before the bite");
		let next_no_play = Match {
			method: Method::Next,
			..no_play.clone()
		};
		assert!(add_match(&mut conn, "a", "n1", &next_no_play, NOW).await.is_err(), "next names a play");
		let no_scenario = Match {
			scenario: Some("in.sack".to_owned()),
			play: None,
			method: Method::NoScenario,
			gap_seconds: None,
			engine_version: 2,
			log_row: None,
			placed_in: None,
			reason: None,
		};
		assert!(add_match(&mut conn, "a", "n1", &no_scenario, NOW).await.is_err());
		let unplaced_but_matched = Match {
			reason: Some(Reason::NoGameInPlay),
			..nearest("p1", 1)
		};
		assert!(add_match(&mut conn, "a", "n1", &unplaced_but_matched, NOW).await.is_err(), "a reason only on a miss");
		let placed_and_unplaced = Match {
			placed_in: Some("401".to_owned()),
			reason: Some(Reason::SeveralInPlay),
			..unmatched_with_play.clone()
		};
		let placed_and_unplaced = Match {
			play: None,
			gap_seconds: None,
			..placed_and_unplaced
		};
		assert!(add_match(&mut conn, "a", "n1", &placed_and_unplaced, NOW).await.is_err(), "placed or not, never both");
		let unknown = Mapping {
			proposed_by: "someone",
			..mapping("in.sack")
		};
		assert!(add_mapping(&mut conn, "a", "n1", &unknown, NOW).await.is_err());
		drop(conn);
		assert_eq!(rows(&pool, "bite_match").await + rows(&pool, "bite_mapping").await, 0);
	}

	/// A play of `game` in the feed's log, the newest row.
	async fn play(pool: &SqlitePool, game: &str) {
		sqlx::query("INSERT OR IGNORE INTO game_feed_body (sha256, body) VALUES ('0000000000000000000000000000000000000000000000000000000000000000', CAST('{}' AS BLOB))")
			.execute(pool)
			.await
			.unwrap();
		sqlx::query(
			"INSERT INTO game_feed_response (kind, game_id, url, fetched_at, status, sha256, size)
			 VALUES ('summary', ?1, 'u', 'then', 200, '0000000000000000000000000000000000000000000000000000000000000000', 2)",
		)
		.bind(game)
		.execute(pool)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO game_feed_play (game_id, espn_play_id, response_id, seen_at)
			 VALUES (?1, hex(randomblob(4)), (SELECT MAX(response_id) FROM game_feed_response), 'then')",
		)
		.bind(game)
		.execute(pool)
		.await
		.unwrap();
	}

	/// The day bites due under `engine`, by note.
	async fn due(conn: &mut sqlx::SqliteConnection, engine: i64) -> Vec<String> {
		day_bites_to_place(conn, engine).await.unwrap().read.into_iter().map(|bite| bite.note_id).collect()
	}

	/// GWB22, C1846: a bite said with no game known is never listed as a
	/// game by its day. Unplaced, the decision is final: no play anywhere
	/// lists it again, only an engine bump. Placed, it is a bite of its game,
	/// read and listed under that game by the game's rules, until a bump.
	#[tokio::test]
	async fn a_day_bite_is_due_until_placed_and_then_a_bite_of_its_game() {
		let pool = pool().await;
		bite(&pool, "a", "day", "day:2026-12-07", Some("in.third-long"), "offered").await;
		bite(&pool, "a", "game", "401", Some("in.sack"), "just-happened").await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(games_with_bites_to_match(&mut conn, 2).await.unwrap(), ["401"], "a day is no game");
		assert_eq!(due(&mut conn, 2).await, ["day"]);

		let unplaced = Match {
			scenario: Some("in.third-long".to_owned()),
			play: None,
			method: Method::Unmatched,
			gap_seconds: None,
			engine_version: 2,
			log_row: None,
			placed_in: None,
			reason: Some(Reason::NoGameInPlay),
		};
		add_match(&mut conn, "a", "day", &unplaced, NOW).await.unwrap();
		assert_eq!(newest_match(&mut conn, "a", "day").await.unwrap().as_ref(), Some(&unplaced));
		drop(conn);
		play(&pool, "402").await;
		let mut conn = pool.acquire().await.unwrap();
		assert!(due(&mut conn, 2).await.is_empty(), "unplaced is final: a play anywhere lists nothing");
		assert_eq!(due(&mut conn, 3).await, ["day"], "an engine bump places it again");

		let placed = Match {
			placed_in: Some("402".to_owned()),
			reason: None,
			..unplaced.clone()
		};
		add_match(&mut conn, "a", "day", &placed, NOW).await.unwrap();
		assert!(due(&mut conn, 2).await.is_empty(), "placed: no longer the day listing's");
		let of_game = bites_of_game(&mut conn, "402", 2).await.unwrap().read;
		assert_eq!(
			of_game.iter().map(|b| (b.note_id.as_str(), b.day.as_deref())).collect::<Vec<_>>(),
			[("day", Some("day:2026-12-07"))],
			"a bite of the game it was placed in"
		);
		assert_eq!(bite_state(&mut conn, "402", 2).await.unwrap().bites, 1);
		assert_eq!(
			games_with_bites_to_match(&mut conn, 2).await.unwrap(),
			["401", "402"],
			"unmatched, and its game's log is past its row"
		);
		let caught_up = Match {
			log_row: Some(1),
			..placed.clone()
		};
		add_match(&mut conn, "a", "day", &caught_up, NOW).await.unwrap();
		assert_eq!(games_with_bites_to_match(&mut conn, 2).await.unwrap(), ["401"]);
		drop(conn);
		play(&pool, "403").await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(games_with_bites_to_match(&mut conn, 2).await.unwrap(), ["401"], "another game's log grew, not its own");
		drop(conn);
		play(&pool, "402").await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(games_with_bites_to_match(&mut conn, 2).await.unwrap(), ["401", "402"], "its game's log grew past the row");

		assert!(bites_of_game(&mut conn, "402", 3).await.unwrap().read.is_empty(), "placed under an older engine");
		assert_eq!(due(&mut conn, 3).await, ["day"], "and so placed again first");
	}

	#[tokio::test]
	async fn matches_and_mappings_leave_with_the_account() {
		let pool = pool().await;
		bite(&pool, "a", "n1", "401", None, "said-first").await;
		bite(&pool, "b", "n2", "401", Some("in.third-long"), "offered").await;
		let mut conn = pool.acquire().await.unwrap();
		add_mapping(&mut conn, "a", "n1", &mapping("in.sack"), NOW).await.unwrap();
		add_match(&mut conn, "a", "n1", &nearest("p1", 3), NOW).await.unwrap();
		add_match(&mut conn, "b", "n2", &nearest("p1", 3), NOW).await.unwrap();
		drop(conn);
		sqlx::query("DELETE FROM account WHERE subject_id = 'a'").execute(&pool).await.unwrap();
		assert_eq!((rows(&pool, "bite_match").await, rows(&pool, "bite_mapping").await), (1, 0));
	}
}
