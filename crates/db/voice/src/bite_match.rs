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
	/// that game, and a match made there names the game as `placed_in`.
	pub day: Option<String>,
}

/// A bite's key: its subject and note.
pub type BiteKey = (String, String);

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

/// The rows of a query naming `game_bite`'s columns, the note's `of_ref` and
/// `mapped`, as [`Bites`]: one place reads a bite's row, whichever read found
/// it.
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
/// placed in it (GWB22, paulgsc/server#1388): those whose newest match, made
/// under `engine_version` or a newer one, names the game as `placed_in` (by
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
		   WHERE pm.placed_in = ?1 AND pm.engine_version >= ?2
		     AND pm.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = pm.subject_id AND l.note_id = pm.note_id)
		   ORDER BY 4, 1, 2"#,
		game,
		engine_version
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(read_bites!(rows))
}

/// The rule a bite said with no game known (a `day:` ref, GWB22) is due to be
/// placed by, spliced into each read that applies it, as
/// `query_scalar_with_rule!` is: true when no match of it was made under
/// `?1`, the running `ENGINE_VERSION`, or newer (none yet, or an older
/// engine's: placing is part of the matching rule, so a bump places every day
/// bite again); or, unplaced, when the scenario its newest mapping names is
/// not the one its row names, which the reconciler then renames, its reason
/// kept, placing nothing (a mapping only renames). Compared by scenario, not
/// by when, so a mapping lists it once at most. Once placed it is a bite of
/// its game ([`bites_of_game`]), never due here again short of a bump.
macro_rules! query_with_day_rule {
	($before:tt, $after:tt $(, $arg:expr)* $(,)?) => {
		sqlx::query!(
			$before
				+ r#"(NOT EXISTS (SELECT 1 FROM bite_match m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id)
		              OR EXISTS (SELECT 1 FROM bite_match m
		                         WHERE m.match_id = (SELECT MAX(l.match_id) FROM bite_match l
		                                             WHERE l.subject_id = b.subject_id AND l.note_id = b.note_id)
		                           AND (m.engine_version < ?1
		                                OR (m.reason IS NOT NULL AND b.scenario_id IS NULL
		                                    AND (SELECT p.scenario_id FROM bite_mapping p WHERE p.subject_id = b.subject_id AND p.note_id = b.note_id
		                                         ORDER BY p.mapping_id DESC LIMIT 1) IS NOT m.scenario_id))))"#
				+ $after
			$(, $arg)*
		)
	};
}

/// Bites said with no game known that are due to be placed.
#[derive(Debug, Clone, Default)]
pub struct DayBites {
	/// Every one that read, oldest note first, with why it is unplaced when
	/// its newest match, made under the running engine or newer, says so:
	/// then it is due only to be renamed (a newer mapping), never placed
	/// again.
	pub read: Vec<(GameBite, Option<Reason>)>,
	/// The ones whose row does not read ([`Bites::unreadable`]).
	pub unreadable: usize,
	/// Their keys, so the reconciler can read each again.
	pub unreadable_keys: Vec<BiteKey>,
}

/// The rows of a day read, which name `read_bites!`'s columns and
/// `unplaced`, as [`DayBites`].
macro_rules! day_bites {
	($rows:expr) => {{
		let rows = $rows;
		let unplaced: std::collections::HashMap<BiteKey, Reason> = rows
			.iter()
			.filter_map(|row| Some(((row.subject_id.clone(), row.note_id.clone()), Reason::named(row.unplaced.as_deref()?)?)))
			.collect();
		let all: Vec<BiteKey> = rows.iter().map(|row| (row.subject_id.clone(), row.note_id.clone())).collect();
		let bites = read_bites!(rows);
		let read: std::collections::HashSet<(&str, &str)> = bites.read.iter().map(|bite| (bite.subject.as_str(), bite.note_id.as_str())).collect();
		let unreadable_keys = all.into_iter().filter(|key| !read.contains(&(key.0.as_str(), key.1.as_str()))).collect();
		DayBites {
			unreadable_keys,
			read: bites
				.read
				.into_iter()
				.map(|bite| {
					let reason = unplaced.get(&(bite.subject.clone(), bite.note_id.clone())).copied();
					(bite, reason)
				})
				.collect(),
			unreadable: bites.unreadable,
		}
	}};
}

/// Every day bite due to be placed.
///
/// Every bite said with no game known that is due (the rule of
/// `query_with_day_rule!`, `engine_version` the running engine's), oldest
/// note first; the ones whose row does not read are counted
/// ([`Bites::unreadable`]).
///
/// The day refs are one range of `voice_note_by_ref`. The reconciler reads
/// it once per process start, as it reads every game bite (#1370), and past
/// watermarks after ([`day_bite_due`]).
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure.
pub async fn day_bites_to_place(conn: &mut SqliteConnection, engine_version: i64) -> Result<DayBites, VoiceError> {
	let rows = query_with_day_rule!(
		r#"SELECT b.subject_id AS "subject_id!: String", b.note_id AS "note_id!: String", n.of_ref AS "of_ref!: String",
		          b.scenario_id AS "scenario_id?: String", b.how AS "how!: String",
		          b.offer_seq AS "offer_seq?: i64", b.live_strip AS "live_strip!: String", b.context_line AS "context_line?: String",
		          b.watching AS "watching!: i64", b.started_at AS "started_at!: String", b.clock_offset_ms AS "clock_offset_ms?: i64",
		          b.mode AS "mode!: String", b.catalog_version AS "catalog_version!: i64", b.unit AS "unit?: String",
		          b.unit_side AS "unit_side?: String", b.tz_minutes AS "tz_minutes?: i64",
		          (SELECT m.scenario_id FROM bite_mapping m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id
		           ORDER BY m.mapping_id DESC LIMIT 1) AS "mapped?: String",
		          (SELECT CASE WHEN m.engine_version >= ?1 THEN m.reason END FROM bite_match m
		           WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id ORDER BY m.match_id DESC LIMIT 1) AS "unplaced?: String"
		   FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		   WHERE n.of_kind = 'game' AND n.of_ref >= 'day:' AND n.of_ref < 'day;' AND "#,
		" ORDER BY n.recorded_at, n.subject_id, n.note_id",
		engine_version
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(day_bites!(rows))
}

/// The bite `key`, if it is a day bite due to be placed.
///
/// Due by the rule [`day_bites_to_place`] applies: one read by its key. The
/// reconciler asks it of each day bite a watermark read finds (a new bite, a
/// new mapping).
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure.
pub async fn day_bite_due(conn: &mut SqliteConnection, key: &BiteKey, engine_version: i64) -> Result<DayBites, VoiceError> {
	let rows = query_with_day_rule!(
		r#"SELECT b.subject_id AS "subject_id!: String", b.note_id AS "note_id!: String", n.of_ref AS "of_ref!: String",
		          b.scenario_id AS "scenario_id?: String", b.how AS "how!: String",
		          b.offer_seq AS "offer_seq?: i64", b.live_strip AS "live_strip!: String", b.context_line AS "context_line?: String",
		          b.watching AS "watching!: i64", b.started_at AS "started_at!: String", b.clock_offset_ms AS "clock_offset_ms?: i64",
		          b.mode AS "mode!: String", b.catalog_version AS "catalog_version!: i64", b.unit AS "unit?: String",
		          b.unit_side AS "unit_side?: String", b.tz_minutes AS "tz_minutes?: i64",
		          (SELECT m.scenario_id FROM bite_mapping m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id
		           ORDER BY m.mapping_id DESC LIMIT 1) AS "mapped?: String",
		          (SELECT CASE WHEN m.engine_version >= ?1 THEN m.reason END FROM bite_match m
		           WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id ORDER BY m.match_id DESC LIMIT 1) AS "unplaced?: String"
		   FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		   WHERE b.subject_id = ?2 AND b.note_id = ?3 AND n.of_kind = 'game' AND n.of_ref >= 'day:' AND n.of_ref < 'day;' AND "#,
		"",
		engine_version,
		key.0,
		key.1
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(day_bites!(rows))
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BiteState {
	/// How many bites the game holds.
	pub bites: i64,
	/// The newest bite, by rowid, with its key. The rowid alone is not
	/// enough: `game_bite` gives a deleted newest bite's rowid to the next
	/// one ([`BiteMark`]), so a bite deleted and another said in the same
	/// game can hold the same rowid; its key differs (paulgsc/server#1370).
	pub newest_bite: Option<BiteMark>,
	/// How many mappings its bites have, all of them.
	pub mappings: i64,
	/// The newest of those mappings' ids.
	pub newest_mapping: Option<i64>,
}

/// [`BiteState`] of `game`'s bites now: those [`bites_of_game`] reads, the
/// day bites placed in it under `engine_version` or newer included.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn bite_state(conn: &mut SqliteConnection, game: &str, engine_version: i64) -> Result<BiteState, sqlx::Error> {
	let row = sqlx::query!(
		r#"WITH its AS (
		     SELECT b.subject_id AS subject_id, b.note_id AS note_id
		     FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		     WHERE n.of_kind = 'game' AND n.of_ref = ?1
		     UNION ALL
		     SELECT pm.subject_id, pm.note_id FROM bite_match pm
		     WHERE pm.placed_in = ?1 AND pm.engine_version >= ?2
		       AND pm.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = pm.subject_id AND l.note_id = pm.note_id)
		   )
		   SELECT COUNT(*) AS "bites!: i64",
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
	let newest = sqlx::query!(
		r#"SELECT b.rowid AS "rowid!: i64", b.subject_id AS "subject_id!: String", b.note_id AS "note_id!: String"
		   FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		   WHERE n.of_kind = 'game' AND n.of_ref = ?1
		   UNION ALL
		   SELECT b.rowid, b.subject_id, b.note_id FROM bite_match pm
		   JOIN game_bite b ON b.subject_id = pm.subject_id AND b.note_id = pm.note_id
		   WHERE pm.placed_in = ?1 AND pm.engine_version >= ?2
		     AND pm.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = pm.subject_id AND l.note_id = pm.note_id)
		   ORDER BY 1 DESC LIMIT 1"#,
		game,
		engine_version
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(BiteState {
		bites: row.bites,
		newest_bite: newest.map(|newest| BiteMark {
			rowid: newest.rowid,
			subject: newest.subject_id,
			note_id: newest.note_id,
		}),
		mappings: row.mappings,
		newest_mapping: row.newest_mapping,
	})
}

/// Where the newest game bite sits in `game_bite`: its rowid, and whose bite
/// it is (paulgsc/server#1370).
///
/// The reconciler's listing reads new bites past a rowid. `game_bite` has no
/// `INTEGER PRIMARY KEY`, let alone `AUTOINCREMENT`, so a new row gets one
/// more than the largest rowid the table holds: once the newest bites are
/// deleted (they leave with their account), a later bite can take a rowid at
/// or below a mark already read past. The key is kept with the rowid so the
/// listing can tell ([`bite_still_at`]). Subjects are random and never come
/// back, so the same key cannot return under the same rowid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiteMark {
	pub rowid: i64,
	pub subject: String,
	pub note_id: String,
}

/// The newest game bite's [`BiteMark`], if there is any bite: one read at
/// the end of the rowid's b-tree.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn newest_bite(conn: &mut SqliteConnection) -> Result<Option<BiteMark>, sqlx::Error> {
	let row = sqlx::query!(r#"SELECT rowid AS "rowid!: i64", subject_id AS "subject_id!", note_id AS "note_id!" FROM game_bite ORDER BY rowid DESC LIMIT 1"#)
		.fetch_optional(&mut *conn)
		.await?;
	Ok(row.map(|row| BiteMark {
		rowid: row.rowid,
		subject: row.subject_id,
		note_id: row.note_id,
	}))
}

/// Whether `mark`'s bite still holds its rowid: one read by rowid. When it
/// does not, the newest bites were deleted since, and a bite said after may
/// hold a rowid at or below the mark.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn bite_still_at(conn: &mut SqliteConnection, mark: &BiteMark) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM game_bite WHERE rowid = ?1 AND subject_id = ?2 AND note_id = ?3) AS "held!: bool""#,
		mark.rowid,
		mark.subject,
		mark.note_id
	)
	.fetch_one(&mut *conn)
	.await
}

/// The newest `bite_mapping.mapping_id`, 0 with none: one read at the end of
/// its key. `AUTOINCREMENT`, so an id is never given twice, even after the
/// newest rows left with their account.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn newest_mapping(conn: &mut SqliteConnection) -> Result<i64, sqlx::Error> {
	sqlx::query_scalar!(r#"SELECT COALESCE(MAX(mapping_id), 0) AS "newest!: i64" FROM bite_mapping"#)
		.fetch_one(&mut *conn)
		.await
}

/// The newest `game_feed_play.row_id` of any game, 0 with none: one read at
/// the end of its key. `AUTOINCREMENT`, and the play log is never deleted
/// from.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn newest_play(conn: &mut SqliteConnection) -> Result<i64, sqlx::Error> {
	sqlx::query_scalar!(r#"SELECT COALESCE(MAX(row_id), 0) AS "newest!: i64" FROM game_feed_play"#)
		.fetch_one(&mut *conn)
		.await
}

/// The games a read listed, and how many rows it read to find them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
	/// Each game once, in id order. Never a `day:` ref (GWB22).
	pub games: Vec<String>,
	/// The bites said with no game known among the rows read, each once in
	/// key order ([`games_of_bites`], [`games_of_mappings`]; GWB22): the
	/// reconciler reads each by its key, to place or to list its game.
	pub days: Vec<BiteKey>,
	/// Rows read, whether they listed a game or not: one per bite or per
	/// mapping, and for [`games_logged`] one per game whose log gained rows
	/// (the distinct games, not the play rows).
	pub read: usize,
}

impl Listed {
	fn of(rows: Vec<Option<String>>) -> Self {
		let read = rows.len();
		let mut games: Vec<String> = rows.into_iter().flatten().collect();
		games.sort_unstable();
		games.dedup();
		Self { games, read, days: Vec::new() }
	}

	/// [`Listed::of`] rows naming a game or a day bite's key.
	fn with_days(rows: Vec<(Option<String>, Option<BiteKey>)>) -> Self {
		let mut days: Vec<BiteKey> = rows.iter().filter_map(|(_, day)| day.clone()).collect();
		days.sort_unstable();
		days.dedup();
		Self {
			days,
			..Self::of(rows.into_iter().map(|(game, _)| game).collect())
		}
	}
}

/// The games of the bites whose `game_bite` rowid is in `(after, upto]`: a
/// range read on the rowid. A new bite has no match, so its game needs one.
///
/// Never a `day:` ref, nor a note that is not a game's.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn games_of_bites(conn: &mut SqliteConnection, after: i64, upto: i64) -> Result<Listed, sqlx::Error> {
	let rows = sqlx::query!(
		r#"SELECT CASE WHEN n.of_kind = 'game' AND NOT (n.of_ref >= 'day:' AND n.of_ref < 'day;') THEN n.of_ref END AS "game?: String",
		          (n.of_kind = 'game' AND n.of_ref >= 'day:' AND n.of_ref < 'day;') AS "day?: bool",
		          b.subject_id AS "subject_id!: String", b.note_id AS "note_id!: String"
		   FROM game_bite b LEFT JOIN voice_note n ON n.subject_id = b.subject_id AND n.note_id = b.note_id
		   WHERE b.rowid > ?1 AND b.rowid <= ?2"#,
		after,
		upto
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(Listed::with_days(
		rows
			.into_iter()
			.map(|row| (row.game, (row.day == Some(true)).then_some((row.subject_id, row.note_id))))
			.collect(),
	))
}

/// The games of the bites given a mapping whose `mapping_id` is in
/// `(after, upto]`: a range read on the key, each bite then read by its own.
///
/// Never a `day:` ref.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn games_of_mappings(conn: &mut SqliteConnection, after: i64, upto: i64) -> Result<Listed, sqlx::Error> {
	let rows = sqlx::query!(
		r#"SELECT CASE WHEN b.note_id IS NOT NULL AND n.of_kind = 'game' AND NOT (n.of_ref >= 'day:' AND n.of_ref < 'day;')
		               THEN n.of_ref END AS "game?: String",
		          (b.note_id IS NOT NULL AND n.of_kind = 'game' AND n.of_ref >= 'day:' AND n.of_ref < 'day;') AS "day?: bool",
		          m.subject_id AS "subject_id!: String", m.note_id AS "note_id!: String"
		   FROM bite_mapping m
		   LEFT JOIN game_bite b ON b.subject_id = m.subject_id AND b.note_id = m.note_id
		   LEFT JOIN voice_note n ON n.subject_id = m.subject_id AND n.note_id = m.note_id
		   WHERE m.mapping_id > ?1 AND m.mapping_id <= ?2"#,
		after,
		upto
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(Listed::with_days(
		rows
			.into_iter()
			.map(|row| (row.game, (row.day == Some(true)).then_some((row.subject_id, row.note_id))))
			.collect(),
	))
}

/// The games whose play log gained a row with `row_id` in `(after, upto]`:
/// a range read on the key. [`Listed::read`] counts the distinct games, not
/// the play rows.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn games_logged(conn: &mut SqliteConnection, after: i64, upto: i64) -> Result<Listed, sqlx::Error> {
	let rows = sqlx::query_scalar!(
		r#"SELECT DISTINCT game_id AS "game?: String" FROM game_feed_play WHERE row_id > ?1 AND row_id <= ?2"#,
		after,
		upto
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(Listed::of(rows))
}

/// `sqlx::query_scalar!` over SQL with the per-bite rule spliced in: the one
/// source of the rule every listing read applies (paulgsc/server#1370).
///
/// The rule is true for a bite (`game_bite` as `b`, its note as `n`) that
/// needs a match:
/// - no pass has matched it;
/// - a mapping was added at or after its newest match (by the clock both
///   were stamped with, as since GWB7);
/// - its newest match was made under an engine older than `?1`, the running
///   `ENGINE_VERSION` (#3040);
/// - its newest match is `unmatched` and was made against a play-log row
///   older than its game's newest (paulgsc/server#1351, #1353): plays that
///   came later may hold its play.
///
/// Each part is read through `bite_match_by_bite`, `bite_mapping_by_bite` and
/// `game_feed_play_by_game`. `query_scalar!` takes literals joined by `+`,
/// not a `const` or a nested macro, so the rule is a literal here, pasted by
/// the expansion; the queries cannot drift from it, or from each other.
macro_rules! query_scalar_with_rule {
	($before:tt, $after:tt $(, $arg:expr)* $(,)?) => {
		sqlx::query_scalar!(
			$before
				+ r#"(NOT EXISTS (SELECT 1 FROM bite_match m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id)
		              OR (SELECT MAX(p.mapped_at) FROM bite_mapping p WHERE p.subject_id = b.subject_id AND p.note_id = b.note_id)
		                 >= (SELECT MAX(m.matched_at) FROM bite_match m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id)
		              OR (SELECT m.engine_version FROM bite_match m WHERE m.subject_id = b.subject_id AND m.note_id = b.note_id
		                  ORDER BY m.match_id DESC LIMIT 1) < ?1
		              OR EXISTS (SELECT 1 FROM bite_match m
		                         WHERE m.match_id = (SELECT MAX(l.match_id) FROM bite_match l
		                                             WHERE l.subject_id = b.subject_id AND l.note_id = b.note_id)
		                           AND m.method = 'unmatched'
		                           AND (SELECT MAX(p.row_id) FROM game_feed_play p WHERE p.game_id = n.of_ref) > COALESCE(m.log_row, -1)))"#
				+ $after
			$(, $arg)*
		)
	};
}

/// `sqlx::query_scalar!` over SQL with the rule a day bite placed in a game
/// (GWB22) is listed under that game by, spliced in as
/// `query_scalar_with_rule!` splices its own: its newest match (`pm`), made
/// under `?1` or newer, names the game as `placed_in`, and a mapping was
/// added at or after it, or it is `unmatched` and was made against a
/// play-log row older than the game's newest. The same parts as
/// `query_scalar_with_rule!`'s, read by `bite_match_by_placed_game`, with the
/// game its `placed_in` rather than its `ref`; a bite with no match, or one
/// under an older engine, is the day listing's ([`day_bites_to_place`]).
macro_rules! query_scalar_with_placed_rule {
	($before:tt, $after:tt $(, $arg:expr)* $(,)?) => {
		sqlx::query_scalar!(
			$before
				+ r#"((SELECT MAX(p.mapped_at) FROM bite_mapping p WHERE p.subject_id = pm.subject_id AND p.note_id = pm.note_id) >= pm.matched_at
		              OR (pm.method = 'unmatched'
		                  AND (SELECT MAX(p.row_id) FROM game_feed_play p WHERE p.game_id = pm.placed_in) > COALESCE(pm.log_row, -1)))"#
				+ $after
			$(, $arg)*
		)
	};
}

/// Whether a game's bites need a match, and how many bites were read to say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Probe {
	pub needs: bool,
	/// The game's bites, each read by its key.
	pub read: usize,
}

/// Whether a bite of `game` needs a match, by the rule every listing read
/// applies (`query_scalar_with_rule!`), `engine_version` the running
/// engine's.
///
/// Read by the game's own bites, found by `voice_note_by_ref`, and the day
/// bites placed in it (`query_scalar_with_placed_rule!`, by `bite_match_by_placed_game`): a
/// game with no bites costs those two probes. The reconciler asks it of a
/// game whose play log grew, and of a game waiting on its final.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn needs_match(conn: &mut SqliteConnection, game: &str, engine_version: i64) -> Result<Probe, sqlx::Error> {
	let mut rows: Vec<bool> = query_scalar_with_rule!(
		"SELECT ",
		r#" AS "needs!: bool"
		   FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		   WHERE n.of_kind = 'game' AND n.of_ref = ?2"#,
		engine_version,
		game
	)
	.fetch_all(&mut *conn)
	.await?;
	let placed: Vec<bool> = query_scalar_with_placed_rule!(
		"SELECT ",
		r#" AS "needs!: bool" FROM bite_match pm
		   WHERE pm.placed_in = ?2 AND pm.engine_version >= ?1
		     AND pm.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = pm.subject_id AND l.note_id = pm.note_id)"#,
		engine_version,
		game
	)
	.fetch_all(&mut *conn)
	.await?;
	rows.extend(placed);
	Ok(Probe {
		needs: rows.contains(&true),
		read: rows.len(),
	})
}

/// Every game with a bite that needs a match, by the rule
/// (`query_scalar_with_rule!`), `engine_version` the running engine's: one
/// read over every game bite.
///
/// The reconciler reads it once per process start, the only time
/// `ENGINE_VERSION` can change, and when a newest bite's rowid may have been
/// given again ([`BiteMark`]); between, it reads past watermarks
/// (paulgsc/server#1370). [`Listed::read`] counts the bites.
///
/// A bite said with no game known (a `day:YYYY-MM-DD` ref, GWB22) is never
/// listed by its `ref`, which names no game: its day read as a game's id
/// would hold it as `never_fetched` for good. Until placed it is
/// [`day_bites_to_place`]'s; once placed it is listed under its game by
/// `query_scalar_with_placed_rule!`, read over `bite_match_by_placed_game`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn games_to_match(conn: &mut SqliteConnection, engine_version: i64) -> Result<Listed, sqlx::Error> {
	let mut rows: Vec<Option<String>> = query_scalar_with_rule!(
		"SELECT CASE WHEN ",
		r#" THEN n.of_ref END AS "game?: String"
		   FROM voice_note n JOIN game_bite b ON b.subject_id = n.subject_id AND b.note_id = n.note_id
		   WHERE n.of_kind = 'game' AND NOT (n.of_ref >= 'day:' AND n.of_ref < 'day;')"#,
		engine_version
	)
	.fetch_all(&mut *conn)
	.await?;
	let placed: Vec<Option<String>> = query_scalar_with_placed_rule!(
		"SELECT CASE WHEN ",
		r#" THEN pm.placed_in END AS "game?: String" FROM bite_match pm
		   WHERE pm.placed_in IS NOT NULL AND pm.engine_version >= ?1
		     AND pm.match_id = (SELECT MAX(l.match_id) FROM bite_match l WHERE l.subject_id = pm.subject_id AND l.note_id = pm.note_id)"#,
		engine_version
	)
	.fetch_all(&mut *conn)
	.await?;
	rows.extend(placed);
	Ok(Listed::of(rows))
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
	/// row, and a game is listed again only once its log passes it.
	pub log_row: Option<i64>,
	/// For a bite said with no game known (a `day:` ref, GWB22), the game home
	/// placed it in, which the match is in; `None` otherwise
	/// (paulgsc/server#1388).
	pub placed_in: Option<String>,
	/// For such a bite home could not place, why; `None` otherwise. Only
	/// with [`Method::Unmatched`], or [`Method::NoScenario`] for a bite said
	/// first that nothing mapped, and never with `placed_in`.
	pub reason: Option<Reason>,
}

/// Why a bite said with no game known was not placed in a game (GWB22,
/// paulgsc/server#1388), as the wire names it (`about.match.reason`).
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
	use super::{
		add_mapping, add_match, bites_of_game, games_of_bites, games_of_mappings, games_to_match, needs_match, newest_bite, newest_match, Mapping, Match, Method, Reason,
	};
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

	async fn rows(pool: &SqlitePool, table: &'static str) -> i64 {
		// Safe: `'static`, so `table` is a name this file writes.
		sqlx::query_scalar(sqlx::AssertSqlSafe(["SELECT COUNT(*) FROM ", table].concat()))
			.fetch_one(pool)
			.await
			.unwrap()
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
		// The columns placing will write (C1847) hold their rules already.
		let unplaced_but_matched = Match {
			reason: Some(Reason::NoGameInPlay),
			..nearest("p1", 1)
		};
		assert!(add_match(&mut conn, "a", "n1", &unplaced_but_matched, NOW).await.is_err(), "a reason only on a miss");
		let placed_and_unplaced = Match {
			play: None,
			gap_seconds: None,
			placed_in: Some("401".to_owned()),
			reason: Some(Reason::SeveralInPlay),
			..unmatched_with_play.clone()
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

	/// GWB22, C1847: a bite said with no game known names no game, so it is
	/// never listed as one, matched or not.
	#[tokio::test]
	async fn a_day_bite_is_never_listed_as_a_game() {
		let pool = pool().await;
		bite(&pool, "a", "day", "day:2026-12-07", Some("in.third-long"), "offered").await;
		bite(&pool, "a", "game", "401", Some("in.sack"), "just-happened").await;
		let mut conn = pool.acquire().await.unwrap();
		add_mapping(&mut conn, "a", "day", &mapping("in.sack"), NOW).await.unwrap();
		let upto = newest_bite(&mut conn).await.unwrap().unwrap().rowid;
		let bites = games_of_bites(&mut conn, 0, upto).await.unwrap();
		assert_eq!((bites.games, bites.read), (vec!["401".to_owned()], 2), "a day is no game, though read");
		let mappings = games_of_mappings(&mut conn, 0, 1).await.unwrap();
		assert_eq!((mappings.games.len(), mappings.read), (0, 1), "nor is its mapping's");
		let whole = games_to_match(&mut conn, 2).await.unwrap();
		assert_eq!((whole.games, whole.read), (vec!["401".to_owned()], 1), "the whole read leaves it out");
	}

	/// A play-log row of `game`, kept as the feed keeps one.
	async fn logged(pool: &SqlitePool, game: &str) {
		let sha = "0".repeat(64);
		sqlx::query("INSERT OR IGNORE INTO game_feed_body (sha256, body) VALUES (?1, x'00')")
			.bind(&sha)
			.execute(pool)
			.await
			.unwrap();
		sqlx::query(
			"INSERT INTO game_feed_response (kind, game_id, url, fetched_at, status, sha256, size)
			 VALUES ('summary', ?1, 'u', 'now', 200, ?2, 1)",
		)
		.bind(game)
		.bind(&sha)
		.execute(pool)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO game_feed_play (game_id, espn_play_id, response_id, seen_at)
			 VALUES (?1, 'p' || (SELECT COUNT(*) FROM game_feed_play), (SELECT MAX(response_id) FROM game_feed_response), 'now')",
		)
		.bind(game)
		.execute(pool)
		.await
		.unwrap();
	}

	/// #1370: the rule is one source, so every read that applies it agrees on
	/// each of its four cases, and on a bite that needs none of them.
	#[tokio::test]
	async fn every_read_of_the_rule_holds_its_four_cases() {
		let pool = pool().await;
		for (note, game) in [("none", "401"), ("mapped", "402"), ("old", "403"), ("behind", "404"), ("settled", "405"), ("level", "406")] {
			bite(&pool, "a", note, game, Some("in.sack"), "just-happened").await;
		}
		logged(&pool, "404").await;
		logged(&pool, "406").await;
		let level_row: i64 = sqlx::query_scalar("SELECT MAX(row_id) FROM game_feed_play").fetch_one(&pool).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		let unmatched = |log_row: Option<i64>| Match {
			scenario: Some("in.sack".to_owned()),
			play: None,
			method: Method::Unmatched,
			gap_seconds: None,
			engine_version: 2,
			log_row,
			placed_in: None,
			reason: None,
		};
		// A mapping at or after its newest match.
		add_match(&mut conn, "a", "mapped", &nearest("p1", 1), "2026-11-16T00:00:00.000Z").await.unwrap();
		add_mapping(&mut conn, "a", "mapped", &mapping("in.sack"), "2026-11-16T00:00:01.000Z").await.unwrap();
		// Under an older engine than the running one (2).
		let old = Match {
			engine_version: 1,
			..nearest("p1", 1)
		};
		add_match(&mut conn, "a", "old", &old, NOW).await.unwrap();
		// Unmatched before the log held any row.
		add_match(&mut conn, "a", "behind", &unmatched(None), NOW).await.unwrap();
		add_match(&mut conn, "a", "settled", &nearest("p1", 1), NOW).await.unwrap();
		// Unmatched against the log's newest row: nothing grew since.
		add_match(&mut conn, "a", "level", &unmatched(Some(level_row)), NOW).await.unwrap();

		let mut needing = Vec::new();
		for game in ["401", "402", "403", "404", "405", "406"] {
			let probe = needs_match(&mut conn, game, 2).await.unwrap();
			assert_eq!(probe.read, 1, "{game}");
			if probe.needs {
				needing.push(game.to_owned());
			}
		}
		let four = ["401", "402", "403", "404"].map(str::to_owned).to_vec();
		assert_eq!(needing, four, "needs_match");
		let whole = games_to_match(&mut conn, 2).await.unwrap();
		assert_eq!((whole.games, whole.read), (four, 6), "games_to_match");
		assert!(!needs_match(&mut conn, "407", 2).await.unwrap().needs, "a game with no bites");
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
