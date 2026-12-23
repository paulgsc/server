//! Home's record of ESPN's NFL feed (paulgsc/some-ui#2076, GWB2):
//! `game_feed_response`, `game_feed_body`, `game_feed_play` and `game_feed_state`.
//!
//! `20261028000200_create_game_feed.up.sql`,
//! `20261029000200_store_each_game_feed_body_once.up.sql`,
//! `20261207000100_add_schedule_to_game_feed_response.up.sql`,
//! `20261224000100_create_game_feed_state.up.sql` and
//! `20261225000100_let_a_kept_summary_go.up.sql` record the design; in short:
//!
//! - **Every response is kept, first.** [`keep`] stores the bytes as they
//!   arrived (a 429 and an HTML error page included), then reads them, then
//!   appends what they add to the play log, in one transaction the caller
//!   opens. Besides it, only [`read_states`] adds rows, for answers kept before
//!   `game_feed_state` was, and only [`let_go`] deletes any.
//! - **Each body once, by content** (STORAGE4, paulgsc/server#544). Every
//!   fetch is its own `game_feed_response` row, naming its bytes by SHA-256;
//!   the bytes are a `game_feed_body` row, written `INSERT OR IGNORE`, so a
//!   body ESPN sends again unchanged adds a response row and no body. The
//!   store grows with the unique bodies per followed game (and each chosen
//!   team's season about daily), not the fetches.
//! - **Append-only.** No row is updated or deleted (the triggers abort both),
//!   but a summary's body once all it said is kept ([`let_go`]).
//!   A play ESPN revises is a new row superseding the one before
//!   ([`nfl_feed::log::changes`]); a play seen again unchanged adds nothing.
//! - **Replayable** (GW10). Which responses are read, and how, is one rule
//!   ([`read`]), so [`replay`] over the kept responses gives the log [`log`]
//!   reads back, `seen_at` included: it is the response's `fetched_at`. Until
//!   a prune lets a body go ([`let_go`]): from then on the log stands alone.
//! - **What a summary said of its game is a row** ([`Standing`], call C2910).
//!   Its status, the snap to come (paulgsc/server#570), the weather and the
//!   teams, beside the plays: `game_feed_state`, one row per answer and
//!   version of the reading ([`READING`]). [`summary`] reads that row, so it
//!   says the same once the answer itself is gone.
//! - **A team's season is kept like any fetch** (paulgsc/server#1346, CLK8).
//!   A `schedule` response is one team's season, found again by its URL
//!   ([`schedule`]); it adds nothing to the play log.
//! - **Nobody's record.** Public game data, not subject-scoped.

use nfl_feed::{
	log::{changes, Entry, PlayLog},
	schedule::{self as season, Schedule},
	scoreboard::{self, Scoreboard},
	situation::Situation,
	summary::{self, Play, Summary},
	FeedError,
};
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;
pub use standing::{prove, read_states, Proof, ReadBack, Standing, READING};
use std::collections::HashMap;

mod standing;

/// What was fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetched<'a> {
	Scoreboard,
	/// One game's summary, by its ESPN event id.
	Summary(&'a str),
	/// One team's season, by its abbreviation (`SF`).
	Schedule(&'a str),
}

/// A response as it arrived.
#[derive(Debug, Clone, Copy)]
pub struct Response<'a> {
	pub fetched: Fetched<'a>,
	pub url: &'a str,
	/// ISO-8601 UTC.
	pub fetched_at: &'a str,
	pub status: u16,
	pub body: &'a [u8],
}

/// What a response said, by [`read`]'s rule.
#[derive(Debug)]
pub enum Read {
	/// A status other than 200: kept, not read.
	Status(u16),
	/// A 200 whose body this crate cannot read: kept, not read.
	Unreadable(FeedError),
	Scoreboard(Scoreboard),
	/// Boxed: a summary is far larger than the other variants.
	Summary(Box<Summary>),
	Schedule(Schedule),
}

impl Read {
	/// The kind, which is all a log line or a metric carries.
	#[must_use]
	pub const fn kind(&self) -> &'static str {
		match self {
			Self::Status(429) => "rate_limited",
			Self::Status(_) => "status",
			Self::Unreadable(err) => err.kind(),
			Self::Scoreboard(_) => "scoreboard",
			Self::Summary(_) => "summary",
			Self::Schedule(_) => "schedule",
		}
	}
}

/// The one rule for which responses are read and how: a 200 is parsed as
/// what was fetched; anything else is not read.
#[must_use]
pub fn read(fetched: Fetched<'_>, status: u16, body: &[u8]) -> Read {
	if status != 200 {
		return Read::Status(status);
	}
	let parsed = match fetched {
		Fetched::Scoreboard => scoreboard::parse(body).map(Read::Scoreboard),
		Fetched::Summary(_) => summary::parse(body).map(|summary| Read::Summary(Box::new(summary))),
		Fetched::Schedule(team) => season::parse_for(body, team).map(Read::Schedule),
	};
	parsed.unwrap_or_else(Read::Unreadable)
}

/// What [`keep`] did.
#[derive(Debug)]
pub struct Kept {
	pub response_id: i64,
	pub read: Read,
	/// Play-log rows the response added.
	pub added: usize,
}

/// Keep `response`, then read it, then append the plays it adds.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the response and the rows
/// read from it land together, and the latest rows it compares against are
/// the ones it appends after.
///
/// # Errors
/// Any `sqlx` failure; nothing is written then, once the caller rolls back.
pub async fn keep(conn: &mut SqliteConnection, response: &Response<'_>) -> Result<Kept, sqlx::Error> {
	let (kind, game_id) = match response.fetched {
		Fetched::Scoreboard => ("scoreboard", None),
		Fetched::Summary(game) => ("summary", Some(game)),
		Fetched::Schedule(_) => ("schedule", None),
	};
	let sha256 = hex::encode(Sha256::digest(response.body));
	let size = i64::try_from(response.body.len()).unwrap_or(i64::MAX);
	let body = response.body;
	sqlx::query!("INSERT OR IGNORE INTO game_feed_body (sha256, body) VALUES (?1, ?2)", sha256, body)
		.execute(&mut *conn)
		.await?;
	let response_id = sqlx::query!(
		"INSERT INTO game_feed_response (kind, game_id, url, fetched_at, status, sha256, size)
		 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
		kind,
		game_id,
		response.url,
		response.fetched_at,
		response.status,
		sha256,
		size
	)
	.execute(&mut *conn)
	.await?
	.last_insert_rowid();
	let read = read(response.fetched, response.status, response.body);
	if response.status == 200 && kind == "summary" {
		standing::keep(conn, response_id, Standing::read(&read).as_ref()).await?;
	}
	let added = match (&read, game_id) {
		(Read::Summary(summary), Some(game)) => append(conn, game, response_id, response.fetched_at, &summary.plays).await?,
		_ => 0,
	};
	Ok(Kept { response_id, read, added })
}

/// One stored play row, in the columns' order.
struct PlayRow {
	row_id: i64,
	game_id: String,
	espn_play_id: String,
	sequence: Option<i64>,
	wallclock: Option<String>,
	period: Option<i64>,
	clock: Option<String>,
	down: Option<i64>,
	distance: Option<i64>,
	yard_line: Option<i64>,
	yards_to_endzone: Option<i64>,
	possession: Option<String>,
	play_type: Option<String>,
	scoring: Option<bool>,
	away_score: Option<i64>,
	home_score: Option<i64>,
	text: Option<String>,
	response_id: i64,
	supersedes: Option<i64>,
	seen_at: String,
}

impl PlayRow {
	fn play(&self) -> Play {
		Play {
			id: self.espn_play_id.clone(),
			sequence: self.sequence,
			wallclock: self.wallclock.clone(),
			period: self.period,
			clock: self.clock.clone(),
			down: self.down,
			distance: self.distance,
			yard_line: self.yard_line,
			yards_to_endzone: self.yards_to_endzone,
			possession: self.possession.clone(),
			play_type: self.play_type.clone(),
			scoring: self.scoring,
			away_score: self.away_score,
			home_score: self.home_score,
			text: self.text.clone(),
		}
	}
}

/// Append what `plays` add to `game`'s log; returns how many rows.
async fn append(conn: &mut SqliteConnection, game: &str, response_id: i64, seen_at: &str, plays: &[Play]) -> Result<usize, sqlx::Error> {
	// The latest version of each of the game's plays: the rows nothing
	// supersedes.
	let rows = sqlx::query_as!(
		PlayRow,
		r#"SELECT row_id AS "row_id!", game_id, espn_play_id, sequence, wallclock, period, clock, down, distance, yard_line,
		          yards_to_endzone, possession, play_type, scoring AS "scoring: bool", away_score, home_score, text,
		          response_id, supersedes, seen_at
		   FROM game_feed_play p
		   WHERE p.game_id = ?1
		     AND NOT EXISTS (SELECT 1 FROM game_feed_play s WHERE s.supersedes = p.row_id)"#,
		game
	)
	.fetch_all(&mut *conn)
	.await?;
	let latest: HashMap<String, (i64, Play)> = rows.iter().map(|row| (row.espn_play_id.clone(), (row.row_id, row.play()))).collect();
	let added = changes(plays, |id| latest.get(id).map(|(row, play)| (*row, play)));
	for change in &added {
		let play = change.play;
		sqlx::query!(
			"INSERT INTO game_feed_play
			   (game_id, espn_play_id, sequence, wallclock, period, clock, down, distance, yard_line, yards_to_endzone,
			    possession, play_type, scoring, away_score, home_score, text, response_id, supersedes, seen_at)
			 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
			game,
			play.id,
			play.sequence,
			play.wallclock,
			play.period,
			play.clock,
			play.down,
			play.distance,
			play.yard_line,
			play.yards_to_endzone,
			play.possession,
			play.play_type,
			play.scoring,
			play.away_score,
			play.home_score,
			play.text,
			response_id,
			change.supersedes,
			seen_at
		)
		.execute(&mut *conn)
		.await?;
	}
	Ok(added.len())
}

/// Let the body `sha256` go: the one delete of the feed's tables
/// (paulgsc/server#1668). Returns whether it went.
///
/// It stays when a response fetched after `newest` names it, since whoever
/// decided it could go had not seen that one. Its rows in
/// `game_feed_response` and `game_feed_state` stay.
///
/// # Errors
/// Any `sqlx` failure, the table's own refusal included: a body goes only when
/// it is a summary's and what every fetch of it said is kept (GF7).
pub async fn let_go(conn: &mut SqliteConnection, sha256: &str, newest: i64) -> Result<bool, sqlx::Error> {
	let gone = sqlx::query!(
		"DELETE FROM game_feed_body WHERE sha256 = ?1 AND NOT EXISTS (SELECT 1 FROM game_feed_response WHERE sha256 = ?1 AND response_id > ?2)",
		sha256,
		newest
	)
	.execute(&mut *conn)
	.await?;
	Ok(gone.rows_affected() > 0)
}

/// What the newest summary kept for a game says of it.
enum Newest {
	/// None was kept with a 200.
	Never,
	/// It did not read, by [`read`]'s rule.
	Unreadable,
	/// Home holds neither its reading nor its body (GF6).
	Gone,
	Read(Box<Standing>),
}

/// The newest summary kept for `game` with a 200 and fetched at or before
/// `as_of` (ISO-8601 UTC, in `fetched_at`'s spelling): never an older one in
/// its place (GF6). Its row by this version of the reading, or a later one;
/// else its body, read now; else its row by the last version that read it,
/// which leaves unknown what that version did not read.
async fn newest_summary(conn: &mut SqliteConnection, game: &str, as_of: &str) -> Result<Newest, sqlx::Error> {
	let newest = sqlx::query!(
		r#"SELECT response_id AS "response_id!", sha256 FROM game_feed_response
		 WHERE game_id = ?1 AND kind = 'summary' AND status = 200 AND fetched_at <= ?2
		 ORDER BY response_id DESC LIMIT 1"#,
		game,
		as_of
	)
	.fetch_optional(&mut *conn)
	.await?;
	let Some(newest) = newest else { return Ok(Newest::Never) };
	let kept = standing::kept(conn, newest.response_id).await?;
	let standing = match kept {
		Some(kept) if kept.reading >= READING => kept.standing,
		older => {
			let body = sqlx::query_scalar!("SELECT body FROM game_feed_body WHERE sha256 = ?1", newest.sha256)
				.fetch_optional(&mut *conn)
				.await?;
			match (body, older) {
				(Some(body), _) => Standing::read(&read(Fetched::Summary(game), 200, &body)),
				(None, Some(older)) => older.standing,
				(None, None) => return Ok(Newest::Gone),
			}
		}
	};
	Ok(standing.map_or(Newest::Unreadable, |standing| Newest::Read(Box::new(standing))))
}

/// The latest time a `fetched_at` can be: every kept response is at or
/// before it.
pub const ANY_TIME: &str = "9999";

/// The fewest plays a final summary holds to be taken as the whole game.
///
/// paulgsc/server#1350. An NFL game runs 120 to 180 plays, so a final that
/// reads fewer is ESPN's body missing its drives (`drives.previous`), not
/// the game: it is fetched again rather than kept as the game's end, since
/// the feed reads nothing of a game once its final is held, and every bite
/// of it would be matched against what is missing. Policy, not a deployment
/// constant.
pub const MIN_FINAL_PLAYS: i64 = 60;

/// Whether `summary` is the game's whole end: final, and holding at least
/// [`MIN_FINAL_PLAYS`] plays.
#[must_use]
pub fn whole_final(summary: &Standing) -> bool {
	summary.status.is_final() && summary.plays >= MIN_FINAL_PLAYS
}

/// Whether the newest summary kept for `game` with a 200 says the game is
/// over with its plays whole ([`whole_final`]), so a restarted worker need
/// not fetch it again.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn holds_final(conn: &mut SqliteConnection, game: &str) -> Result<bool, sqlx::Error> {
	Ok(summary(conn, game, ANY_TIME).await?.is_some_and(|summary| whole_final(&summary)))
}

/// The newest row of `game`'s play log, if it has one: it grows with every
/// play home first sees and every revision, so the reconciler reads a game
/// again once it changes (paulgsc/server#1351).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn newest_play_row(conn: &mut SqliteConnection, game: &str) -> Result<Option<i64>, sqlx::Error> {
	sqlx::query_scalar!(r#"SELECT MAX(row_id) AS "row?: i64" FROM game_feed_play WHERE game_id = ?1"#, game)
		.fetch_one(&mut *conn)
		.await
}

/// Whether home ever fetched a summary of `game`, whatever ESPN answered.
///
/// The reconciler names a game home never fetched apart from one fetched but
/// with no final kept (paulgsc/server#1347). The feed fetches a game no team
/// chose only once the scoreboard calls it completed, so a game never fetched
/// may be any game whose end home did not see.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn fetched_summary(conn: &mut SqliteConnection, game: &str) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM game_feed_response WHERE game_id = ?1 AND kind = 'summary') AS "fetched!: bool""#,
		game
	)
	.fetch_one(&mut *conn)
	.await
}

/// What the newest summary kept for `game` with a 200 and fetched by `as_of`
/// says of it.
///
/// Its status, the snap to come and the rest of [`Standing`] (GWB4 reads the
/// status, which moves every live fetch, where the scoreboard's moves every
/// ten minutes). `as_of` is ISO-8601 UTC, in `fetched_at`'s spelling
/// (`2026-10-23T00:36:50.000Z`): GWB4 passes now, and a replay at a bite's
/// time (GWB7) passes that time and gets what the phone could have been shown
/// then. `None` when none was kept, it did not read, or it was let go
/// ([`summary_let_go`]).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn summary(conn: &mut SqliteConnection, game: &str, as_of: &str) -> Result<Option<Standing>, sqlx::Error> {
	Ok(match newest_summary(conn, game, as_of).await? {
		Newest::Read(standing) => Some(*standing),
		Newest::Never | Newest::Unreadable | Newest::Gone => None,
	})
}

/// The snap to come in `game` as of `as_of` (paulgsc/server#570): the
/// [`summary`]'s, `None` when the game was not live in it.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn situation(conn: &mut SqliteConnection, game: &str, as_of: &str) -> Result<Option<Situation>, sqlx::Error> {
	Ok(summary(conn, game, as_of).await?.and_then(|summary| summary.situation))
}

/// Whether the newest summary of `game` as of `as_of` was let go.
///
/// It is the newest kept with a 200 and fetched by then, and home holds
/// neither its body nor its reading: [`summary`] then says `None`, as it
/// does for a game never fetched, and a reader that has something older to
/// fall back to asks this first (GF6).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn summary_let_go(conn: &mut SqliteConnection, game: &str, as_of: &str) -> Result<bool, sqlx::Error> {
	Ok(matches!(newest_summary(conn, game, as_of).await?, Newest::Gone))
}

/// The week, as the newest scoreboard kept with a 200 and fetched by `as_of` says.
///
/// `as_of` is in `fetched_at`'s spelling; the body is read by [`read`]'s
/// rule: the games home follows, which GWB4 offers the phone. `None` when none
/// was kept, its body does not read, or home no longer holds it (GF6). One seek
/// of `game_feed_response_scoreboard_by_time`, whatever was kept since `as_of`
/// (paulgsc/server#1390, call C1870); of two fetched in the same
/// millisecond, the one kept last.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn week(conn: &mut SqliteConnection, as_of: &str) -> Result<Option<Scoreboard>, sqlx::Error> {
	let body = sqlx::query_scalar!(
		r#"SELECT b.body AS "body?" FROM game_feed_response r LEFT JOIN game_feed_body b ON b.sha256 = r.sha256
		 WHERE r.kind = 'scoreboard' AND r.status = 200 AND r.fetched_at <= ?1
		 ORDER BY r.fetched_at DESC, r.response_id DESC LIMIT 1"#,
		as_of
	)
	.fetch_optional(&mut *conn)
	.await?
	.flatten();
	Ok(body.and_then(|body| board(&body)))
}

/// A body read as a scoreboard by [`read`]'s rule.
fn board(body: &[u8]) -> Option<Scoreboard> {
	match read(Fetched::Scoreboard, 200, body) {
		Read::Scoreboard(board) => Some(board),
		_ => None,
	}
}

/// A scoreboard kept with a 200: where it sits in fetch order, and the
/// board, `None` when its body does not read by [`read`]'s rule.
///
/// One whose
/// body home no longer holds is passed over, as if never kept: a walk over
/// boards takes each with its own `fetched_at`, so an older one is never told
/// as a newer (GF6), and a run of boards let go costs a walk no reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptBoard {
	/// ISO-8601 UTC, the response's `fetched_at`.
	pub fetched_at: String,
	pub id: i64,
	pub board: Option<Scoreboard>,
}

/// The scoreboard kept with a 200 just before `(at, id)` in fetch order.
///
/// It is also just after `(after, after_id)`: fetched before `at`, or at
/// `at` with a smaller response id; and after `after`, or at it with a
/// larger one.
///
/// One seek of `game_feed_response_scoreboard_by_time`, bounded both ways;
/// a caller walking back passes the one it got as `(at, id)`, and the
/// newest it read before as the lower bound, so a walk that finds nothing
/// new reads no body (GWB22, paulgsc/server#1388). `None` once none is
/// left between them.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn board_before(conn: &mut SqliteConnection, at: &str, id: i64, after: &str, after_id: i64) -> Result<Option<KeptBoard>, sqlx::Error> {
	let row = sqlx::query!(
		r#"SELECT r.response_id AS "id!: i64", r.fetched_at, b.body
		   FROM game_feed_response r JOIN game_feed_body b ON b.sha256 = r.sha256
		   WHERE r.kind = 'scoreboard' AND r.status = 200 AND r.fetched_at >= ?3 AND r.fetched_at <= ?1
		     AND (r.fetched_at < ?1 OR r.response_id < ?2)
		     AND (r.fetched_at > ?3 OR r.response_id > ?4)
		   ORDER BY r.fetched_at DESC, r.response_id DESC LIMIT 1"#,
		at,
		id,
		after,
		after_id
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(row.map(|row| KeptBoard {
		board: board(&row.body),
		fetched_at: row.fetched_at,
		id: row.id,
	}))
}

/// The scoreboard kept with a 200 just after `(after, after_id)` in fetch
/// order.
///
/// It is fetched at or before `upto`: one seek of
/// `game_feed_response_scoreboard_by_time`, the walk [`board_before`] makes
/// the other way (GWB22). `None` once none is left.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn board_after(conn: &mut SqliteConnection, after: &str, after_id: i64, upto: &str) -> Result<Option<KeptBoard>, sqlx::Error> {
	let row = sqlx::query!(
		r#"SELECT r.response_id AS "id!: i64", r.fetched_at, b.body
		   FROM game_feed_response r JOIN game_feed_body b ON b.sha256 = r.sha256
		   WHERE r.kind = 'scoreboard' AND r.status = 200 AND r.fetched_at >= ?1 AND r.fetched_at <= ?3
		     AND (r.fetched_at > ?1 OR r.response_id > ?2)
		   ORDER BY r.fetched_at, r.response_id LIMIT 1"#,
		after,
		after_id,
		upto
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(row.map(|row| KeptBoard {
		board: board(&row.body),
		fetched_at: row.fetched_at,
		id: row.id,
	}))
}

/// ESPN's wallclock of every row of `game`'s play log, revisions included,
/// read by `game_feed_play_by_game`: when its plays were, which says when
/// the game was in play (GWB22).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn wallclocks(conn: &mut SqliteConnection, game: &str) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(r#"SELECT wallclock AS "wallclock!" FROM game_feed_play WHERE game_id = ?1 AND wallclock IS NOT NULL"#, game)
		.fetch_all(&mut *conn)
		.await
}

/// A team's season as home last kept it: the schedule and when it was
/// fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptSchedule {
	/// ISO-8601 UTC, the response's `fetched_at`.
	pub fetched_at: String,
	pub schedule: Schedule,
}

/// The newest schedule kept for `team` with a 200 and fetched by `as_of`
/// that reads by [`read`]'s rule.
///
/// Found by its URL (`nfl_feed::schedule_url`), the one place a `schedule`
/// row names its team, through `game_feed_response_schedule_by_url`. A 200
/// that does not read (`not_asked`: another team's, or none's, or no game)
/// says nothing of the season, so the newest one that did still stands,
/// however old: its `fetched_at` says so. The rows are walked newest first
/// by key, one body at a time, so the usual case (the newest reads) is one
/// row and one body, and a run of stray answers costs one more of each per
/// stray (a refusal costs one index lookup and no body). A team's backoff
/// keeps about six or seven strays on the first day of a run, and one a day
/// after, and each restart starts that again, so a long run of strays makes
/// this read grow with it (`not_asked` on the game feed's dashboard says
/// when). `None` when none reads.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn schedule(conn: &mut SqliteConnection, team: &str, as_of: &str) -> Result<Option<KeptSchedule>, sqlx::Error> {
	let url = nfl_feed::schedule_url(team);
	let mut below = i64::MAX;
	loop {
		let row = sqlx::query!(
			r#"SELECT r.response_id AS "response_id!", r.fetched_at, b.body AS "body?"
			   FROM game_feed_response r LEFT JOIN game_feed_body b ON b.sha256 = r.sha256
			   WHERE r.kind = 'schedule' AND r.url = ?1 AND r.status = 200 AND r.fetched_at <= ?2 AND r.response_id < ?3
			   ORDER BY r.response_id DESC LIMIT 1"#,
			url,
			as_of,
			below
		)
		.fetch_optional(&mut *conn)
		.await?;
		let Some(row) = row else { return Ok(None) };
		if let Some(Read::Schedule(schedule)) = row.body.map(|body| read(Fetched::Schedule(team), 200, &body)) {
			return Ok(Some(KeptSchedule {
				fetched_at: row.fetched_at,
				schedule,
			}));
		}
		below = row.response_id;
	}
}

/// One game's play log as stored: [`log`] for `game` alone.
///
/// Oldest row first, `supersedes` as a position in it, read by
/// `game_feed_play_by_game`. A revision supersedes a row of its own game, so
/// every position is in it.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn game_log(conn: &mut SqliteConnection, game: &str) -> Result<Vec<Entry>, sqlx::Error> {
	let rows = sqlx::query_as!(
		PlayRow,
		r#"SELECT row_id AS "row_id!", game_id, espn_play_id, sequence, wallclock, period, clock, down, distance, yard_line,
		          yards_to_endzone, possession, play_type, scoring AS "scoring: bool", away_score, home_score, text,
		          response_id, supersedes, seen_at
		   FROM game_feed_play WHERE game_id = ?1 ORDER BY row_id"#,
		game
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(entries(&rows))
}

/// Rows as log entries, `supersedes` as a position among `rows`.
fn entries(rows: &[PlayRow]) -> Vec<Entry> {
	let position: HashMap<i64, usize> = rows.iter().enumerate().map(|(at, row)| (row.row_id, at)).collect();
	rows
		.iter()
		.map(|row| Entry {
			game_id: row.game_id.clone(),
			play: row.play(),
			response_id: row.response_id,
			seen_at: row.seen_at.clone(),
			supersedes: row.supersedes.and_then(|row| position.get(&row).copied()),
		})
		.collect()
}

/// The play log as stored, oldest row first, `supersedes` as a position in
/// it.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn log(conn: &mut SqliteConnection) -> Result<Vec<Entry>, sqlx::Error> {
	let rows = sqlx::query_as!(
		PlayRow,
		r#"SELECT row_id AS "row_id!", game_id, espn_play_id, sequence, wallclock, period, clock, down, distance, yard_line,
		          yards_to_endzone, possession, play_type, scoring AS "scoring: bool", away_score, home_score, text,
		          response_id, supersedes, seen_at
		   FROM game_feed_play ORDER BY row_id"#
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(entries(&rows))
}

/// The play log rebuilt from the kept responses alone.
///
/// Each is read through its hash to the body it names, by the rule [`keep`] follows. Equal to [`log`]
/// while every body is held (GW10); a response whose body is gone adds nothing.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn replay(conn: &mut SqliteConnection) -> Result<Vec<Entry>, sqlx::Error> {
	let responses = sqlx::query!(
		r#"SELECT r.response_id AS "response_id!", r.game_id AS "game_id!", r.fetched_at, r.status, b.body
		   FROM game_feed_response r JOIN game_feed_body b ON b.sha256 = r.sha256
		   WHERE r.kind = 'summary' ORDER BY r.response_id"#
	)
	.fetch_all(&mut *conn)
	.await?;
	let mut log = PlayLog::default();
	for response in responses {
		let status = u16::try_from(response.status).unwrap_or(0);
		if let Read::Summary(summary) = read(Fetched::Summary(&response.game_id), status, &response.body) {
			log.apply(&response.game_id, response.response_id, &response.fetched_at, &summary.plays);
		}
	}
	Ok(log.entries().to_vec())
}

#[cfg(test)]
mod tests {
	use super::*;
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

	const FINAL: &[u8] = include_bytes!("../../../nfl_feed/testdata/summary-401873010-final.json");
	const PRE: &[u8] = include_bytes!("../../../nfl_feed/testdata/summary-401873023-pre.json");
	const BOARD: &[u8] = include_bytes!("../../../nfl_feed/testdata/scoreboard-2026-week8.json");
	const LIVE: &[u8] = include_bytes!("../../../nfl_feed/testdata/cfb-summary-401856734-live.json");
	const SEASON: &[u8] = include_bytes!("../../../nfl_feed/testdata/schedule-sf-2026.json");
	const GAME: &str = "401873010";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	fn summary<'a>(body: &'a [u8], at: &'a str) -> Response<'a> {
		Response {
			fetched: Fetched::Summary(GAME),
			url: "https://site.api.espn.com/apis/site/v2/sports/football/nfl/summary?event=401873010",
			fetched_at: at,
			status: 200,
			body,
		}
	}

	/// The real summary with one play revised, as ESPN does after a review.
	fn revised() -> Vec<u8> {
		let text = std::str::from_utf8(FINAL).unwrap();
		let from = "C.Santos kicks 60 yards from CHI 35 to NE 5. C.Kiner to NE 31 for 26 yards";
		assert!(text.contains(from));
		text
			.replacen(from, "C.Santos kicks 60 yards from CHI 35 to NE 5. C.Kiner to NE 33 for 28 yards", 1)
			.into_bytes()
	}

	async fn keep_one(pool: &SqlitePool, response: &Response<'_>) -> Kept {
		let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
		let kept = keep(&mut tx, response).await.unwrap();
		tx.commit().await.unwrap();
		kept
	}

	#[tokio::test]
	async fn a_game_is_logged_once_revised_by_a_new_row_and_replays_to_the_same_log() {
		let pool = pool().await;
		let revised = revised();
		let board = Response {
			fetched: Fetched::Scoreboard,
			url: "https://site.api.espn.com/apis/site/v2/sports/football/nfl/scoreboard",
			fetched_at: "2026-10-23T00:00:00.000Z",
			status: 200,
			body: BOARD,
		};
		assert!(matches!(keep_one(&pool, &board).await.read, Read::Scoreboard(_)));
		assert_eq!(keep_one(&pool, &summary(PRE, "2026-10-23T00:10:00.000Z")).await.added, 0);
		assert_eq!(keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:00.000Z")).await.added, 180);
		assert_eq!(keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:15.000Z")).await.added, 0);
		let limited = Response {
			status: 429,
			..summary(b"Too Many Requests", "2026-10-23T03:30:30.000Z")
		};
		assert_eq!(keep_one(&pool, &limited).await.read.kind(), "rate_limited");
		let html = summary(b"<html>busy</html>", "2026-10-23T03:30:45.000Z");
		assert_eq!(keep_one(&pool, &html).await.read.kind(), "not_json");
		assert_eq!(keep_one(&pool, &summary(&revised, "2026-10-23T03:31:00.000Z")).await.added, 1);

		let mut conn = pool.acquire().await.unwrap();
		let stored = log(&mut conn).await.unwrap();
		assert_eq!(stored.len(), 181);
		let revision = stored.last().unwrap();
		assert_eq!((revision.supersedes, revision.seen_at.as_str()), (Some(0), "2026-10-23T03:31:00.000Z"));
		assert_eq!(revision.play.id, stored[0].play.id);
		assert_eq!(stored[0].seen_at, "2026-10-23T03:30:00.000Z");
		assert_eq!(replay(&mut conn).await.unwrap(), stored);

		let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_response").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(kept, 7, "every response is kept, the 429 and the HTML page included");
		let bodies: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_body").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(bodies, 6, "the final summary fetched twice is one body");
		assert!(holds_final(&mut conn, GAME).await.unwrap());
		assert!(!holds_final(&mut conn, "401873023").await.unwrap());
	}

	/// GF6: a body home no longer holds is never read as an older one, in
	/// each read that picks the newest response by a time.
	#[tokio::test]
	async fn a_body_let_go_is_not_held_and_never_an_older_one() {
		const THEN: &str = "2026-10-23T00:10:00.000Z";
		const LATER: &str = "2026-10-23T03:30:00.000Z";
		let pool = pool().await;
		let url = nfl_feed::schedule_url("SF");
		// Each kind kept twice, the later one a body of its own.
		let again = |body: &[u8]| [body, b" "].concat();
		for (fetched, body) in [(Fetched::Summary(GAME), FINAL), (Fetched::Scoreboard, BOARD), (Fetched::Schedule("SF"), SEASON)] {
			let later = again(body);
			for (fetched_at, body) in [(THEN, body), (LATER, later.as_slice())] {
				let response = Response {
					fetched,
					url: &url,
					fetched_at,
					status: 200,
					body,
				};
				assert!(!matches!(keep_one(&pool, &response).await.read.kind(), "not_json" | "not_asked"));
			}
		}

		let mut conn = pool.acquire().await.unwrap();
		assert!(holds_final(&mut conn, GAME).await.unwrap());
		// What a body let go leaves behind, a scoreboard and a season among them.
		sqlx::raw_sql(
			"DROP TRIGGER game_feed_body_goes_once_kept;
			 DELETE FROM game_feed_body WHERE sha256 IN (SELECT sha256 FROM game_feed_response WHERE fetched_at LIKE '%T03:30%');",
		)
		.execute(&mut *conn)
		.await
		.unwrap();
		let told = Standing::from(&summary::parse(FINAL).unwrap());
		assert_eq!(super::summary(&mut conn, GAME, ANY_TIME).await.unwrap(), Some(told), "its reading outlives it");
		assert!(holds_final(&mut conn, GAME).await.unwrap());
		assert!(!summary_let_go(&mut conn, GAME, ANY_TIME).await.unwrap());

		// With its reading gone too, nothing older stands in for it.
		sqlx::raw_sql("DROP TRIGGER game_feed_state_no_delete; DELETE FROM game_feed_state")
			.execute(&mut *conn)
			.await
			.unwrap();
		assert_eq!(super::summary(&mut conn, GAME, ANY_TIME).await.unwrap(), None);
		assert!(summary_let_go(&mut conn, GAME, ANY_TIME).await.unwrap());
		assert!(!summary_let_go(&mut conn, GAME, THEN).await.unwrap());
		assert!(!summary_let_go(&mut conn, "401873023", ANY_TIME).await.unwrap(), "never fetched");
		assert!(!holds_final(&mut conn, GAME).await.unwrap(), "so the feed fetches the final again");
		assert!(super::summary(&mut conn, GAME, THEN).await.unwrap().is_some(), "the one held is still read at its time");
		assert_eq!(week(&mut conn, ANY_TIME).await.unwrap(), None);
		assert!(week(&mut conn, THEN).await.unwrap().is_some());
		// A walk over boards, and a team's season, say how old what they
		// return is, so the newest one held still stands.
		let before = board_before(&mut conn, ANY_TIME, i64::MAX, "", i64::MIN).await.unwrap().unwrap();
		assert_eq!((before.fetched_at.as_str(), before.board.is_some()), (THEN, true));
		assert_eq!(board_after(&mut conn, THEN, i64::MAX, ANY_TIME).await.unwrap(), None);
		let held = schedule(&mut conn, "SF", ANY_TIME).await.unwrap().unwrap();
		assert_eq!(held.fetched_at, THEN);
	}

	#[tokio::test]
	async fn the_snap_to_come_is_the_newest_summarys_by_the_time_asked() {
		const LIVE_GAME: &str = "401856734";
		let pool = pool().await;
		let response = |body, fetched_at, status| Response {
			fetched: Fetched::Summary(LIVE_GAME),
			url: "https://site.api.espn.com/apis/site/v2/sports/football/college-football/summary?event=401856734",
			fetched_at,
			status,
			body,
		};
		keep_one(&pool, &response(LIVE, "2026-10-31T21:38:00.000Z", 200)).await;
		keep_one(&pool, &response(b"Too Many Requests", "2026-10-31T21:38:15.000Z", 429)).await;
		let mut conn = pool.acquire().await.unwrap();
		let live = summary::parse(LIVE).unwrap().situation.unwrap();
		assert_eq!(live.down, Some(2));
		assert_eq!(situation(&mut conn, LIVE_GAME, "2026-10-31T21:37:59.999Z").await.unwrap(), None, "nothing kept yet");
		assert_eq!(situation(&mut conn, LIVE_GAME, "2026-10-31T21:38:00.000Z").await.unwrap().as_ref(), Some(&live));
		let after_refusal = situation(&mut conn, LIVE_GAME, "2026-10-31T21:38:20.000Z").await.unwrap();
		assert_eq!(after_refusal.as_ref(), Some(&live), "a refusal leaves the last answer");
		drop(conn);

		// The same game's summary once it is over says no snap is to come.
		let over = String::from_utf8(LIVE.to_vec()).unwrap().replacen(r#""state":"in""#, r#""state":"post""#, 1);
		keep_one(&pool, &response(over.as_bytes(), "2026-10-31T21:38:30.000Z", 200)).await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(situation(&mut conn, LIVE_GAME, "2026-10-31T21:38:30.000Z").await.unwrap(), None);
		assert_eq!(situation(&mut conn, LIVE_GAME, "2026-10-31T21:38:29.000Z").await.unwrap(), Some(live), "replayed earlier");
		assert_eq!(situation(&mut conn, GAME, "2026-10-31T21:38:30.000Z").await.unwrap(), None, "another game");
	}

	#[tokio::test]
	async fn the_week_and_one_games_log_are_read_as_of_a_time() {
		let pool = pool().await;
		let board = |fetched_at, status, body| Response {
			fetched: Fetched::Scoreboard,
			url: "https://site.api.espn.com/apis/site/v2/sports/football/nfl/scoreboard",
			fetched_at,
			status,
			body,
		};
		keep_one(&pool, &board("2026-10-23T00:00:00.000Z", 200, BOARD)).await;
		keep_one(&pool, &board("2026-10-23T00:10:00.000Z", 429, b"Too Many Requests")).await;
		keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:00.000Z")).await;
		let other = Response {
			fetched: Fetched::Summary("401873023"),
			..summary(PRE, "2026-10-23T03:30:05.000Z")
		};
		keep_one(&pool, &other).await;
		keep_one(&pool, &summary(&revised(), "2026-10-23T03:31:00.000Z")).await;

		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(week(&mut conn, "2026-10-22T23:59:59.999Z").await.unwrap(), None, "nothing kept yet");
		let read = week(&mut conn, "2026-10-23T00:20:00.000Z").await.unwrap().unwrap();
		assert_eq!(read, scoreboard::parse(BOARD).unwrap(), "a refusal leaves the last week");
		assert!(read.games.iter().any(|game| game.id == "401873023"));

		let one = game_log(&mut conn, GAME).await.unwrap();
		let all = log(&mut conn).await.unwrap();
		assert_eq!(one.len(), 181);
		assert!(one.iter().all(|entry| entry.game_id == GAME));
		assert_eq!(one.last().unwrap().supersedes, Some(0), "a revision's place is in the game's own log");
		assert_eq!(one, all.into_iter().filter(|entry| entry.game_id == GAME).collect::<Vec<_>>());
		assert!(game_log(&mut conn, "401873023").await.unwrap().is_empty(), "a game not started has no plays");

		let newest = summary_at(&mut conn, "2026-10-23T03:30:30.000Z").await;
		assert!(newest.status.is_final());
		assert_eq!(super::summary(&mut conn, GAME, "2026-10-23T03:29:59.000Z").await.unwrap(), None);
	}

	/// The version of the reading by which each fixture was read as pinned
	/// here. A change to any line means the reading moved: raise [`READING`],
	/// so the answers home still holds are read again and a row made before
	/// says which reading made it.
	#[test]
	fn a_changed_reading_raises_its_version() {
		use nfl_feed::{GameState, Status, Weather};
		let read = |body| Standing::from(&summary::parse(body).unwrap());
		let team = |team: &str| Some(String::from(team));
		assert_eq!(READING, 1);
		let live = Standing {
			reading: 1,
			status: Status {
				state: Some(GameState::In),
				completed: Some(false),
				period: Some(3),
				clock: Some(String::from("14:52")),
			},
			situation: Some(Situation {
				possession: team("FLA"),
				down: Some(2),
				distance: Some(10),
				yard_line: Some(92),
				yards_to_endzone: Some(92),
				home_timeouts: Some(2),
				away_timeouts: Some(2),
			}),
			weather: None,
			plays: 2,
			home: team("UGA"),
			away: team("FLA"),
			kickoff: None,
		};
		assert_eq!(read(LIVE), live);
		let before = Standing {
			reading: 1,
			status: Status {
				state: Some(GameState::Pre),
				completed: Some(false),
				..Status::default()
			},
			weather: Some(Weather {
				temperature: Some(52),
				condition_id: Some(String::from("38")),
				display: None,
				gust: Some(13),
				precipitation: Some(13),
			}),
			home: team("GB"),
			away: team("CAR"),
			kickoff: "2026-10-30T00:15:00Z".parse().map(Some).unwrap(),
			..Standing::default()
		};
		assert_eq!(read(PRE), before);
		let over = Standing {
			reading: 1,
			status: Status {
				state: Some(GameState::Post),
				completed: Some(true),
				..Status::default()
			},
			plays: 180,
			home: team("CHI"),
			away: team("NE"),
			kickoff: "2026-10-23T00:15:00Z".parse().map(Some).unwrap(),
			..Standing::default()
		};
		assert_eq!(read(FINAL), over);
	}

	/// Each column holds its own field: every value here differs, and a snap or
	/// weather given empty is not one not given.
	#[tokio::test]
	async fn every_field_of_a_reading_comes_back_as_itself() {
		use nfl_feed::{GameState, Status, Weather};
		let text = |text: &str| Some(String::from(text));
		let whole = Standing {
			reading: READING,
			status: Status {
				state: Some(GameState::In),
				completed: Some(false),
				period: Some(1),
				clock: text("clock"),
			},
			situation: Some(Situation {
				possession: text("possession"),
				down: Some(2),
				distance: Some(3),
				yard_line: Some(4),
				yards_to_endzone: Some(5),
				home_timeouts: Some(6),
				away_timeouts: Some(7),
			}),
			weather: Some(Weather {
				temperature: Some(8),
				condition_id: text("condition"),
				display: text("display"),
				gust: Some(9),
				precipitation: Some(10),
			}),
			plays: 11,
			home: text("home"),
			away: text("away"),
			kickoff: "2026-10-30T00:15:00.25Z".parse().map(Some).unwrap(),
		};
		let empty = Standing {
			reading: READING,
			situation: Some(Situation::default()),
			weather: Some(Weather::default()),
			..Standing::default()
		};
		let none = Standing {
			reading: READING,
			..Standing::default()
		};
		let pool = pool().await;
		for (standing, at) in [(whole, "2026-10-23T00:10:00.000Z"), (empty, "2026-10-23T00:10:15.000Z"), (none, "2026-10-23T00:10:30.000Z")] {
			let response = keep_one(&pool, &summary(PRE, at)).await.response_id;
			let mut conn = pool.acquire().await.unwrap();
			sqlx::raw_sql("DROP TRIGGER IF EXISTS game_feed_state_no_delete; DELETE FROM game_feed_state")
				.execute(&mut *conn)
				.await
				.unwrap();
			super::standing::keep(&mut conn, response, Some(&standing)).await.unwrap();
			assert_eq!(super::summary(&mut conn, GAME, at).await.unwrap(), Some(standing));
		}
	}

	/// Every field, both ways through the table: with the row deleted from
	/// under it the body is read, and with the body deleted the row is, and
	/// the two say the same.
	#[tokio::test]
	async fn what_a_summary_said_is_read_the_same_from_its_row_and_its_body() {
		const AT: &str = "2026-10-23T00:10:00.000Z";
		for body in [LIVE, PRE, FINAL, b"<html>busy</html>"] {
			let pool = pool().await;
			keep_one(&pool, &summary(body, AT)).await;
			let mut conn = pool.acquire().await.unwrap();
			sqlx::raw_sql("DROP TRIGGER game_feed_body_goes_once_kept; DROP TRIGGER game_feed_state_no_delete")
				.execute(&mut *conn)
				.await
				.unwrap();
			let said = Standing::read(&read(Fetched::Summary(GAME), 200, body));
			sqlx::raw_sql("DELETE FROM game_feed_state").execute(&mut *conn).await.unwrap();
			assert_eq!(super::summary(&mut conn, GAME, AT).await.unwrap(), said, "from the body");
			assert_eq!(read_states(&mut conn, 0, 10).await.unwrap(), ReadBack { kept: 1, after: None });
			sqlx::raw_sql("DELETE FROM game_feed_body").execute(&mut *conn).await.unwrap();
			assert_eq!(super::summary(&mut conn, GAME, AT).await.unwrap(), said, "from the row");
			assert!(!summary_let_go(&mut conn, GAME, AT).await.unwrap(), "one that never read is not one let go");
		}
	}

	/// A row of an older reading stands only where the body is gone, and a row
	/// of this one is never read over.
	#[tokio::test]
	async fn an_older_reading_stands_only_once_the_answer_is_gone() {
		const AT: &str = "2026-10-23T00:10:00.000Z";
		let pool = pool().await;
		keep_one(&pool, &summary(FINAL, AT)).await;
		let mut conn = pool.acquire().await.unwrap();
		// As a version before this one left it: `plays` tells them apart.
		sqlx::raw_sql(
			"PRAGMA ignore_check_constraints = ON;
			 DROP TRIGGER game_feed_body_goes_once_kept; DROP TRIGGER game_feed_state_no_update;
			 UPDATE game_feed_state SET reading = reading - 1, plays = 7;",
		)
		.execute(&mut *conn)
		.await
		.unwrap();
		let plays = |standing: Option<Standing>| standing.unwrap().plays;
		assert_eq!(plays(super::summary(&mut conn, GAME, AT).await.unwrap()), 180, "the answer in hand is read by this reading");
		assert_eq!(read_states(&mut conn, 0, 10).await.unwrap().kept, 1, "so it gets a row of its own");
		let rows: Vec<(i64, i64)> = sqlx::query_as("SELECT reading, plays FROM game_feed_state ORDER BY reading")
			.fetch_all(&mut *conn)
			.await
			.unwrap();
		assert_eq!(rows, [(READING - 1, 7), (READING, 180)], "and the older one stays");

		sqlx::raw_sql("DROP TRIGGER game_feed_state_no_delete; DELETE FROM game_feed_state WHERE plays = 180; DELETE FROM game_feed_body")
			.execute(&mut *conn)
			.await
			.unwrap();
		let older = super::summary(&mut conn, GAME, AT).await.unwrap().unwrap();
		assert_eq!((older.reading, older.plays), (READING - 1, 7), "and it says which reading it is");
		let left = read_states(&mut conn, 0, 10).await.unwrap();
		assert_eq!(left, ReadBack { kept: 0, after: None }, "nothing to read it from");
	}

	/// The answers kept before the table are read a few at a time, oldest
	/// first, each once, and no other kind of answer.
	#[tokio::test]
	async fn the_answers_kept_before_are_read_a_few_at_a_time() {
		let pool = pool().await;
		for (body, at) in [
			(PRE, "2026-10-23T00:10:00.000Z"),
			(b"<html>busy</html>".as_slice(), "2026-10-23T00:10:15.000Z"),
			(LIVE, "2026-10-23T00:10:30.000Z"),
			(FINAL, "2026-10-23T03:30:00.000Z"),
			(FINAL, "2026-10-23T03:30:15.000Z"),
		] {
			keep_one(&pool, &summary(body, at)).await;
		}
		let refused = Response {
			status: 429,
			..summary(b"Too Many Requests", "2026-10-23T03:30:30.000Z")
		};
		keep_one(&pool, &refused).await;
		let mut conn = pool.acquire().await.unwrap();
		let rows = "SELECT response_id, readable, plays FROM game_feed_state ORDER BY response_id";
		let kept: Vec<(i64, bool, Option<i64>)> = sqlx::query_as(rows).fetch_all(&mut *conn).await.unwrap();
		assert_eq!(
			kept.iter().map(|row| (row.0, row.1)).collect::<Vec<_>>(),
			[(1, true), (2, false), (3, true), (4, true), (5, true)]
		);
		sqlx::raw_sql("DROP TRIGGER game_feed_state_no_delete; DELETE FROM game_feed_state WHERE response_id <> 3")
			.execute(&mut *conn)
			.await
			.unwrap();

		let first = read_states(&mut conn, 0, 2).await.unwrap();
		assert_eq!(first, ReadBack { kept: 2, after: Some(2) });
		let second = read_states(&mut conn, 2, 2).await.unwrap();
		assert_eq!(second, ReadBack { kept: 2, after: None });
		assert_eq!(sqlx::query_as::<_, (i64, bool, Option<i64>)>(rows).fetch_all(&mut *conn).await.unwrap(), kept);
		assert_eq!(read_states(&mut conn, 0, 2).await.unwrap(), ReadBack { kept: 0, after: None }, "each once");
	}

	/// The answer that first leaves a play out, and the one that lists it again,
	/// are known by the play log, so the same ones are once the answers between
	/// have gone.
	#[tokio::test]
	async fn the_proof_keeps_what_shows_a_play_withdrawn_after_others_have_gone() {
		let pool = pool().await;
		for (minute, listed) in [&[0][..], &[0, 1], &[0, 1, 2], &[0, 2], &[0, 2, 3], &[0, 1, 2, 3], &[0, 1, 2, 3, 4]]
			.into_iter()
			.enumerate()
		{
			let mut page: serde_json::Value = serde_json::from_slice(FINAL).unwrap();
			let mut first = page["drives"]["previous"][0].clone();
			let all: Vec<_> = page["drives"]["previous"]
				.as_array()
				.unwrap()
				.iter()
				.flat_map(|drive| drive["plays"].as_array().unwrap())
				.collect();
			first["plays"] = listed.iter().map(|play| all[*play].clone()).collect();
			page["drives"]["previous"] = serde_json::Value::Array(vec![first]);
			let at = ["2026-10-23T01:0", &minute.to_string(), ":00.000Z"].concat();
			keep_one(&pool, &summary(page.to_string().as_bytes(), &at)).await;
		}
		let mut conn = pool.acquire().await.unwrap();
		let shows: Vec<String> = sqlx::query_scalar("SELECT sha256 FROM game_feed_response WHERE response_id IN (4, 6) ORDER BY response_id")
			.fetch_all(&mut *conn)
			.await
			.unwrap();
		let proof = prove(&mut conn).await.unwrap();
		assert!(proof.holds() && proof.in_part == shows, "{proof:?}");
		sqlx::raw_sql(
			"DROP TRIGGER game_feed_body_goes_once_kept;
			 DELETE FROM game_feed_body WHERE sha256 IN (SELECT sha256 FROM game_feed_response WHERE response_id IN (2, 3, 5))",
		)
		.execute(&mut *conn)
		.await
		.unwrap();
		let after = prove(&mut conn).await.unwrap();
		assert_eq!((after.checked, after.holds()), (4, true), "{after:?}");
		assert_eq!((after.in_part, after.unread), (proof.in_part, proof.unread));
	}

	/// A play revised and revised back is three rows: with the last one lost,
	/// every version is in the log and the newest answer is still told wrong.
	#[tokio::test]
	async fn the_proof_sees_a_revision_lost() {
		let pool = pool().await;
		for (body, at) in [
			(FINAL.to_vec(), "2026-10-23T03:30:00.000Z"),
			(revised(), "2026-10-23T03:30:15.000Z"),
			(FINAL.to_vec(), "2026-10-23T03:30:30.000Z"),
		] {
			keep_one(&pool, &summary(&body, at)).await;
		}
		let mut conn = pool.acquire().await.unwrap();
		let whole = prove(&mut conn).await.unwrap();
		assert_eq!((whole.summaries, whole.checked, whole.unreadable, whole.holds()), (3, 3, 0, true));
		sqlx::raw_sql("DROP TRIGGER game_feed_play_no_delete; DELETE FROM game_feed_play WHERE row_id = (SELECT MAX(row_id) FROM game_feed_play)")
			.execute(&mut *conn)
			.await
			.unwrap();
		let lost = prove(&mut conn).await.unwrap();
		assert_eq!((lost.plays_differ, lost.holds()), (1, false));
		drop(conn);
		keep_one(&pool, &summary(b"<html>busy</html>", "2026-10-23T03:31:00.000Z")).await;
		assert_eq!(prove(&mut pool.acquire().await.unwrap()).await.unwrap().unreadable, 1);
	}

	async fn summary_at(conn: &mut SqliteConnection, as_of: &str) -> Standing {
		super::summary(conn, GAME, as_of).await.unwrap().unwrap()
	}

	#[tokio::test]
	async fn the_same_body_stored_twice_is_one_body_row() {
		let pool = pool().await;
		let first = keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:00.000Z")).await;
		let second = keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:15.000Z")).await;
		assert_ne!(first.response_id, second.response_id);
		let mut conn = pool.acquire().await.unwrap();
		let bodies: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_body").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(bodies, 1);
		let named: Vec<(String, i64)> = sqlx::query_as("SELECT sha256, size FROM game_feed_response ORDER BY response_id")
			.fetch_all(&mut *conn)
			.await
			.unwrap();
		let expected = (hex::encode(Sha256::digest(FINAL)), i64::try_from(FINAL.len()).unwrap());
		assert_eq!(named, [expected.clone(), expected], "each fetch keeps its row, naming the one body");
		let held: Vec<u8> = sqlx::query_scalar("SELECT body FROM game_feed_body").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(held, FINAL);
	}

	#[tokio::test]
	async fn nothing_kept_is_rewritten_or_deleted() {
		let pool = pool().await;
		keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:00.000Z")).await;
		let mut conn = pool.acquire().await.unwrap();
		for statement in [
			"UPDATE game_feed_response SET status = 500",
			"DELETE FROM game_feed_response",
			"UPDATE game_feed_play SET text = 'x'",
			"DELETE FROM game_feed_play",
			"UPDATE game_feed_body SET body = x'00'",
			"UPDATE game_feed_state SET plays = 1",
			"DELETE FROM game_feed_state",
		] {
			let err = sqlx::query(statement).execute(&mut *conn).await.unwrap_err();
			assert!(err.to_string().contains("append-only"), "{statement}: {err}");
		}
		// An insert over a held body, whatever its conflict clause, keeps the
		// first; a response names a body already kept, at its length.
		let sha256 = hex::encode(Sha256::digest(FINAL));
		sqlx::query("INSERT OR REPLACE INTO game_feed_body (sha256, body) VALUES (?1, x'00')")
			.bind(&sha256)
			.execute(&mut *conn)
			.await
			.unwrap();
		let held: Vec<u8> = sqlx::query_scalar("SELECT body FROM game_feed_body").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(held, FINAL);
		for (sha256, size) in [("0".repeat(64), 0), (sha256, 1)] {
			let orphan = sqlx::query("INSERT INTO game_feed_response (kind, url, fetched_at, status, sha256, size) VALUES ('scoreboard', 'u', 'now', 200, ?1, ?2)")
				.bind(sha256)
				.bind(size)
				.execute(&mut *conn)
				.await
				.unwrap_err();
			assert!(orphan.to_string().contains("kept first"), "{orphan}");
		}
		let foreign = sqlx::query("INSERT INTO game_feed_play (game_id, espn_play_id, response_id, supersedes, seen_at) VALUES ('401873010', 'another', 1, 1, 'now')")
			.execute(&mut *conn)
			.await
			.unwrap_err();
		assert!(foreign.to_string().contains("same play"), "{foreign}");
	}

	/// The table holds the rule for a body going: a summary kept with a 200,
	/// every fetch of it with its row. Its fetches and rows stay.
	#[tokio::test]
	async fn a_body_goes_only_once_all_it_said_is_kept() {
		let pool = pool().await;
		let board = Response {
			fetched: Fetched::Scoreboard,
			..summary(BOARD, "2026-10-23T00:00:00.000Z")
		};
		let refused = Response {
			status: 429,
			..summary(b"Too Many Requests", "2026-10-23T00:00:15.000Z")
		};
		keep_one(&pool, &board).await;
		keep_one(&pool, &refused).await;
		keep_one(&pool, &summary(b"<html>busy</html>", "2026-10-23T00:00:30.000Z")).await;
		let first = keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:00.000Z")).await.response_id;
		let again = keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:15.000Z")).await.response_id;
		let mut conn = pool.acquire().await.unwrap();
		let sha = |body: &[u8]| hex::encode(Sha256::digest(body));
		for body in [BOARD, b"Too Many Requests", b"<html>busy</html>"] {
			let err = let_go(&mut conn, &sha(body), i64::MAX).await.unwrap_err();
			assert!(err.to_string().contains("is kept"), "{err}");
		}
		assert!(!let_go(&mut conn, &sha(FINAL), first).await.unwrap(), "fetched again since");
		sqlx::raw_sql("DROP TRIGGER game_feed_state_no_delete; CREATE TEMP TABLE aside AS SELECT * FROM game_feed_state")
			.execute(&mut *conn)
			.await
			.unwrap();
		sqlx::query("DELETE FROM game_feed_state WHERE response_id = ?1")
			.bind(again)
			.execute(&mut *conn)
			.await
			.unwrap();
		assert!(let_go(&mut conn, &sha(FINAL), again).await.is_err(), "one of its fetches has nothing kept");
		sqlx::raw_sql("INSERT INTO game_feed_state SELECT * FROM aside").execute(&mut *conn).await.unwrap();
		let before = super::summary(&mut conn, GAME, ANY_TIME).await.unwrap();
		assert!(let_go(&mut conn, &sha(FINAL), again).await.unwrap());
		assert!(!let_go(&mut conn, &sha(FINAL), again).await.unwrap(), "gone already");
		assert_eq!(super::summary(&mut conn, GAME, ANY_TIME).await.unwrap(), before);
		let fetches: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_response").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(fetches, 5);
		drop(conn);
		keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:30.000Z")).await;
		let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_body").fetch_one(&pool).await.unwrap();
		assert_eq!(held, 4, "fetched again, it is kept again");
	}

	/// `20261225000100` rebuilt `game_feed_response` without its reference to
	/// `game_feed_body`. Undone and run again over a recorded game, it keeps
	/// every row, id, index and trigger; and once a body has gone it cannot be
	/// undone, and changes nothing.
	#[tokio::test]
	async fn dropping_the_reference_keeps_every_row_and_is_undone_only_while_all_are_held() {
		const BEFORE: i64 = 20_261_224_000_100;
		type Row = (i64, String, Option<String>, String, String, i64, String, i64);
		let pool = pool().await;
		for (body, at) in [(PRE, "2026-10-23T00:10:00.000Z"), (FINAL, "2026-10-23T03:30:00.000Z")] {
			keep_one(&pool, &summary(body, at)).await;
		}
		let sf = nfl_feed::schedule_url("SF");
		keep_one(&pool, &season("SF", &sf, SF, "2026-12-06T10:00:00.000Z", 200)).await;
		let rows = "SELECT response_id, kind, game_id, url, fetched_at, status, sha256, size FROM game_feed_response ORDER BY response_id";
		let parts = "SELECT name || ': ' || COALESCE(sql, '') FROM sqlite_master WHERE tbl_name LIKE 'game_feed_%' ORDER BY name";
		let kept = || async {
			(
				sqlx::query_as::<_, Row>(rows).fetch_all(&pool).await.unwrap(),
				sqlx::query_scalar::<_, String>(parts).fetch_all(&pool).await.unwrap(),
				log(&mut pool.acquire().await.unwrap()).await.unwrap(),
			)
		};
		let after = kept().await;
		MIGRATOR.undo(&pool, BEFORE).await.unwrap();
		let before = kept().await;
		assert_eq!((&before.0, &before.2), (&after.0, &after.2));
		assert!(before.1.iter().any(|part| part.contains("REFERENCES game_feed_body")));
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(kept().await, after);

		assert!(let_go(&mut pool.acquire().await.unwrap(), &hex::encode(Sha256::digest(PRE)), i64::MAX).await.unwrap());
		assert!(MIGRATOR.undo(&pool, BEFORE).await.is_err());
		assert_eq!(kept().await, after);
		assert_eq!(keep_one(&pool, &summary(FINAL, "2026-12-07T10:00:00.000Z")).await.response_id, 4);
	}

	const SF: &[u8] = include_bytes!("../../../nfl_feed/testdata/schedule-sf-2026.json");

	fn season<'a>(team: &'a str, url: &'a str, body: &'a [u8], at: &'a str, status: u16) -> Response<'a> {
		Response {
			fetched: Fetched::Schedule(team),
			url,
			fetched_at: at,
			status,
			body,
		}
	}

	#[tokio::test]
	async fn a_teams_season_is_kept_and_its_newest_200_read_back_by_team() {
		let pool = pool().await;
		let sf = nfl_feed::schedule_url("SF");
		let kept = keep_one(&pool, &season("SF", &sf, SF, "2026-12-07T10:00:00.000Z", 200)).await;
		assert_eq!((kept.read.kind(), kept.added), ("schedule", 0), "a season adds no play");
		let limited = keep_one(&pool, &season("SF", &sf, b"Too Many Requests", "2026-12-08T10:00:00.000Z", 429)).await;
		assert_eq!(limited.read.kind(), "rate_limited");

		let mut conn = pool.acquire().await.unwrap();
		let newest = schedule(&mut conn, "SF", "2026-12-09T00:00:00.000Z").await.unwrap().unwrap();
		assert_eq!(newest.fetched_at, "2026-12-07T10:00:00.000Z", "a refusal leaves the last season");
		assert_eq!(newest.schedule, nfl_feed::schedule::parse(SF).unwrap());
		assert_eq!(schedule(&mut conn, "SF", "2026-12-07T09:59:59.999Z").await.unwrap(), None, "none kept by then");
		assert_eq!(schedule(&mut conn, "LAR", "2026-12-09T00:00:00.000Z").await.unwrap(), None, "another team's is its own");
		let row: (Option<String>, String) = sqlx::query_as("SELECT game_id, kind FROM game_feed_response WHERE response_id = ?1")
			.bind(kept.response_id)
			.fetch_one(&mut *conn)
			.await
			.unwrap();
		assert_eq!(row, (None, String::from("schedule")));
		assert_eq!(week(&mut conn, "2026-12-09T00:00:00.000Z").await.unwrap(), None, "a season is not the week");
		assert!(replay(&mut conn).await.unwrap().is_empty());
		drop(conn);

		// A stray 200 after a good season leaves the good one standing.
		keep_one(&pool, &season("SF", &sf, b"<html>busy</html>", "2026-12-09T10:00:00.000Z", 200)).await;
		keep_one(&pool, &season("SF", &sf, br#"{"team":{"abbreviation":"SF"},"events":[]}"#, "2026-12-09T11:00:00.000Z", 200)).await;
		let mut conn = pool.acquire().await.unwrap();
		let standing = schedule(&mut conn, "SF", "2026-12-10T00:00:00.000Z").await.unwrap().unwrap();
		assert_eq!(standing.fetched_at, "2026-12-07T10:00:00.000Z", "stray answers are passed over");
		drop(conn);
		// However many: the good season stands until a newer one reads.
		for at in ["2026-12-10T00:00:00.000Z", "2026-12-11T00:00:00.000Z", "2026-12-12T00:00:00.000Z"] {
			keep_one(&pool, &season("SF", &sf, b"{}", at, 200)).await;
		}
		let mut conn = pool.acquire().await.unwrap();
		let standing = schedule(&mut conn, "SF", "2026-12-13T00:00:00.000Z").await.unwrap().unwrap();
		assert_eq!(standing.fetched_at, "2026-12-07T10:00:00.000Z");
		drop(conn);
		// Strays alone are no season.
		let lar = nfl_feed::schedule_url("LAR");
		keep_one(&pool, &season("LAR", &lar, b"{}", "2026-12-12T00:00:00.000Z", 200)).await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(schedule(&mut conn, "LAR", "2026-12-13T00:00:00.000Z").await.unwrap(), None);
	}

	/// `20261207000100` widened `kind` by rebuilding `game_feed_response`.
	/// Undone and run again over a recorded game, it keeps every row and id,
	/// and the game replays to the same log. Undoing it leaves the seasons
	/// behind, and no id is handed out twice.
	#[tokio::test]
	async fn widening_the_kinds_keeps_every_row_and_the_replay() {
		const BEFORE: i64 = 20_261_130_000_100;
		type Row = (i64, String, Option<String>, String, String, i64, String, i64);
		let pool = pool().await;
		keep_one(&pool, &summary(PRE, "2026-10-23T00:10:00.000Z")).await;
		keep_one(&pool, &summary(FINAL, "2026-10-23T03:30:00.000Z")).await;
		let rows = "SELECT response_id, kind, game_id, url, fetched_at, status, sha256, size FROM game_feed_response ORDER BY response_id";
		let mut conn = pool.acquire().await.unwrap();
		let stored = log(&mut conn).await.unwrap();
		let responses: Vec<Row> = sqlx::query_as(rows).fetch_all(&mut *conn).await.unwrap();
		drop(conn);
		let sf = nfl_feed::schedule_url("SF");
		assert_eq!(keep_one(&pool, &season("SF", &sf, SF, "2026-12-06T10:00:00.000Z", 200)).await.response_id, 3);

		MIGRATOR.undo(&pool, BEFORE).await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(sqlx::query_as::<_, Row>(rows).fetch_all(&mut *conn).await.unwrap(), responses);
		assert_eq!(log(&mut conn).await.unwrap(), stored);
		assert_eq!(replay(&mut conn).await.unwrap(), stored);
		drop(conn);
		let next = keep_one(&pool, &season("SF", &sf, SF, "2026-12-07T10:00:00.000Z", 200)).await;
		assert_eq!(next.response_id, 4, "ids continue where they were, the season left behind included");
	}

	/// `20261029000200` moved the bodies out of `game_feed_response`. Undone
	/// and run again over a recorded game, it keeps every row and id, and the
	/// game replays to the same log.
	#[tokio::test]
	async fn moving_the_bodies_keeps_every_row_and_the_replay() {
		const BEFORE: i64 = 20_261_029_000_100;
		type Row = (i64, String, Option<String>, String, String, i64, String, i64);
		let pool = pool().await;
		let revised = revised();
		for (body, at) in [
			(PRE, "2026-10-23T00:10:00.000Z"),
			(FINAL, "2026-10-23T03:30:00.000Z"),
			(FINAL, "2026-10-23T03:30:15.000Z"),
			(&revised, "2026-10-23T03:31:00.000Z"),
		] {
			keep_one(&pool, &summary(body, at)).await;
		}
		let rows = "SELECT response_id, kind, game_id, url, fetched_at, status, sha256, size FROM game_feed_response ORDER BY response_id";
		let mut conn = pool.acquire().await.unwrap();
		let stored = log(&mut conn).await.unwrap();
		assert_eq!(stored.len(), 181);
		assert_eq!(replay(&mut conn).await.unwrap(), stored);
		let responses: Vec<Row> = sqlx::query_as(rows).fetch_all(&mut *conn).await.unwrap();
		drop(conn);

		MIGRATOR.undo(&pool, BEFORE).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		let inline: Vec<Vec<u8>> = sqlx::query_scalar("SELECT body FROM game_feed_response ORDER BY response_id")
			.fetch_all(&mut *conn)
			.await
			.unwrap();
		assert_eq!(inline, [PRE, FINAL, FINAL, revised.as_slice()], "undone, each row holds its bytes again");
		drop(conn);

		MIGRATOR.run(&pool).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(sqlx::query_as::<_, Row>(rows).fetch_all(&mut *conn).await.unwrap(), responses);
		let bodies: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_body").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(bodies, 3, "the final summary held twice became one body");
		assert_eq!(log(&mut conn).await.unwrap(), stored);
		assert_eq!(replay(&mut conn).await.unwrap(), stored);
		drop(conn);
		let next = keep_one(&pool, &summary(FINAL, "2026-10-23T03:31:15.000Z")).await;
		assert_eq!(next.response_id, 5, "ids continue where they were");
	}
}
