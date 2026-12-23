//! What a prune of the saved ESPN answers would let go, and a check that every
//! bite that reads does so the same without it (paulgsc/server#1668).
//! And the prune itself ([`carry_out`]), of one list the owner has said yes to.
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
//! A prune makes the list before it deletes, holding no lock, and then asks at
//! each transaction what could have changed since: a game that nears, a bite, or
//! an answer that names a body again.
//!
//! The dry run's connection is opened read-only; its temporary tables are its
//! own.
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
use nfl_feed::{scoreboard::Game, GameState};
use scenario_engine::ENGINE_VERSION;
use sha2::{Digest, Sha256};
use sqlx::{sqlite::SqliteConnectOptions, ConnectOptions, Connection, Row, SqliteConnection};
use std::{
	fmt, io,
	str::FromStr,
	time::{Duration, Instant},
};
use voice_repo::bite_match::{self, GameBite, Match, Method};

/// How far either side of a bite its game's summaries stay. Policy: past the
/// matching's own `WINDOW` (90 s) and a phone clock's likely error.
const AROUND: TimeDelta = TimeDelta::minutes(5);

/// How long every answer stays, whatever it is. Policy.
const RECENT: TimeDelta = TimeDelta::days(7);

/// How many of the things not read a dry run says, the commonest first.
const UNREAD_SAID: usize = 60;

/// The most one transaction of a prune lets go, in bytes of bodies and in time.
///
/// The server's own writes wait while it holds the write lock, and give up
/// after 5 s (`db::connect_options`). Whichever comes first ends it. Policy.
const BATCH: Batch = Batch {
	bytes: 50_000_000,
	held: Duration::from_millis(500),
};

/// How long it rests after each, so the server's own writes go between. Policy.
const REST: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 250 });

/// How long a prune waits for the server to finish a write.
const WAIT: Duration = Duration::from_secs(60);

/// How long before a kickoff a prune may no longer start: it reads and frees
/// some 18 GB. Policy.
const BEFORE_KICKOFF: TimeDelta = TimeDelta::hours(2);

/// How old the scoreboard may be that says no game is near: the feed asks for
/// one at least once a day (`game_feed`), so an older one is a feed that is
/// off or refused, and says nothing of today. Policy.
const BOARD_AGE: TimeDelta = TimeDelta::hours(36);

/// Where one transaction of a prune ends: once it has let this much go, or has
/// held the write lock this long.
#[derive(Debug, Clone, Copy)]
pub(super) struct Batch {
	pub bytes: i64,
	pub held: Duration,
}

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
	/// What the prune itself needs of the run.
	basis: Basis,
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

/// What a run was made from, for a prune to act on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Basis {
	/// Every body that would go, and its bytes.
	goes: Vec<(String, i64)>,
	/// The newest answer the run saw.
	newest: i64,
	games: Vec<String>,
	reading: Reading,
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
	/// A hash of which bites and recordings of them there are, and of the
	/// newest match and mapping: one gone as another comes changes no count.
	which: String,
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

/// What a prune did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LetGo {
	pub gone: Weight,
	/// Of the list, what stayed.
	pub left: Weight,
	/// Why it stopped before the end of the list, if it did.
	pub stopped: Option<String>,
	/// The readings of a game or a bite that differ from before it: any is a
	/// fault. `None` when they could not be compared: it stopped, or a bite or
	/// a match has come since.
	pub differ: Option<usize>,
}

impl LetGo {
	/// Say `why` too, after why it stopped already, if it had.
	fn also(&mut self, why: &str) {
		self.stopped = Some(self.stopped.take().map_or_else(|| why.to_owned(), |first| [&first, "; and ", why].concat()));
	}

	/// Whether it got to the end of the list, where only a body fetched again
	/// stays, and every game and bite was read again and reads as before.
	///
	/// # Errors
	/// What is not so, in words: a run that was not compared is not one that
	/// was checked.
	pub const fn whole(&self) -> Result<(), &'static str> {
		match (&self.stopped, self.differ) {
			(Some(_), _) => Err("stopped: see above for what had gone"),
			(None, None) => Err("it got to the end of the list, but what was read before can no longer be compared, by a new list neither: a bite, a recording or a match came or went meanwhile. What the run proved before it let anything go still stands"),
			(None, Some(0)) => Ok(()),
			(None, Some(_)) => Err("something reads otherwise than before"),
		}
	}
}

impl fmt::Display for LetGo {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(f, "gone: {}", self.gone)?;
		writeln!(f, "left of the list: {}", self.left)?;
		if let Some(why) = &self.stopped {
			writeln!(f, "stopped: {why}")?;
		}
		match self.differ {
			Some(differ) => writeln!(f, "games and bites that read otherwise than before: {differ}")?,
			None => writeln!(f, "games and bites not compared with before: a bite or a match came meanwhile, or it stopped")?,
		}
		writeln!(f, "the file is as large as before: the room is free inside it")
	}
}

/// Why a prune let nothing go.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
	#[error("that is not a list's code: <time> <hash>, as --game-feed-prune-plan prints it")]
	NotACode,
	#[error("a game is in play or starts within two hours, or no scoreboard of the last 36 hours says")]
	Game,
	#[error("home holds no bite, or something would read differently or is not kept yet")]
	DoesNotHold,
	#[error("this is another list than the one said yes to: something has come since")]
	AnotherList,
	#[error(transparent)]
	Storage(#[from] VoiceError),
}

impl From<sqlx::Error> for Refused {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err.into())
	}
}

/// Let go the one list `approved` names, in the database at `database_url`.
///
/// # Errors
/// [`Refused`], and then nothing has gone. A failure once something has is
/// [`LetGo::stopped`].
pub async fn carry_out_at(database_url: &str, approved: &str) -> Result<LetGo, Refused> {
	let mut conn = crate::db::connect_options(database_url)?.busy_timeout(WAIT).connect().await?;
	let mut done = carry_out(&mut conn, approved, Utc::now, BATCH, |gone| {
		use std::io::Write as _;
		writeln!(std::io::stderr(), "gone so far: {gone}")
	})
	.await?;
	// No refusal: what went has gone.
	if let Err(err) = conn.close().await {
		done.also(&["the database did not close: ", &err.to_string()].concat());
	}
	Ok(done)
}

/// Make the run again as of `approved`'s time, and let its list go if it holds
/// and is the one `approved` names.
///
/// The proof and the list are made before the first delete, holding no write
/// lock. Then a transaction for each `batch`. Before each it asks again whether
/// a game is near, and in each whether a bite, a recording or a match has come
/// or gone since the list was made: then it stops, and what is left is another
/// list. A body fetched again since stays (`game_feed_repo::let_go`). `tell`
/// is told what has gone after each, so a run that is killed has said it.
/// After it, every game and bite is read again as before it.
pub(super) async fn carry_out(
	conn: &mut SqliteConnection,
	approved: &str,
	now: impl Fn() -> DateTime<Utc>,
	batch: Batch,
	tell: impl FnMut(Weight) -> io::Result<()>,
) -> Result<LetGo, Refused> {
	let Some((time, _)) = approved.split_once(' ') else { return Err(Refused::NotACode) };
	let Ok(as_of) = DateTime::parse_from_rfc3339(time) else { return Err(Refused::NotACode) };
	let as_of = as_of.to_utc();
	if as_of > now() {
		return Err(Refused::NotACode);
	}
	if !clear_of_games(conn, now()).await? {
		return Err(Refused::Game);
	}
	let run = plan(conn, as_of).await?;
	let Some(code) = &run.code else { return Err(Refused::DoesNotHold) };
	if code != approved {
		return Err(Refused::AnotherList);
	}

	let list = run.basis.goes.iter().fold(Weight::default(), |all, (_, bytes)| Weight {
		bodies: all.bodies + 1,
		bytes: all.bytes + bytes,
	});
	let mut done = LetGo::default();
	match let_list_go(conn, &run, batch, now, tell, &mut done.gone).await {
		Ok(stopped) => done.stopped = stopped.map(String::from),
		Err(err) if done.gone.bodies == 0 => return Err(err.into()),
		// Each transaction before it stands, so what went is said.
		Err(err) => done.stopped = Some(err.to_string()),
	}
	done.left = list.less(done.gone);
	if done.stopped.is_none() {
		// Everything has gone: a failure here is no refusal either.
		match differs(conn, &run, as_of).await {
			Ok(differ) => done.differ = differ,
			Err(err) => done.stopped = Some(["all of the list went, but the games and bites could not be read again: ", &err.to_string()].concat()),
		}
	}
	Ok(done)
}

/// Let `run`'s list go, adding each transaction to `gone` once it stands and
/// then telling it. Returns why it stopped before the end, if it did.
///
/// Freeing a body reads each of its pages, and on home's disk that is most of
/// the work, so a transaction's bodies are read before it, while the server can
/// still write.
async fn let_list_go(
	conn: &mut SqliteConnection,
	run: &Plan,
	batch: Batch,
	now: impl Fn() -> DateTime<Utc>,
	mut tell: impl FnMut(Weight) -> io::Result<()>,
	gone: &mut Weight,
) -> Result<Option<&'static str>, VoiceError> {
	let mut left = run.basis.goes.as_slice();
	while !left.is_empty() {
		if !clear_of_games(conn, now()).await? {
			return Ok(Some(
				"a game is in play or starts within two hours, or no scoreboard of the last 36 hours says: make a new list for the rest",
			));
		}
		let (mut next, mut bytes) = (0, 0);
		for (_, size) in left {
			if bytes >= batch.bytes {
				break;
			}
			bytes += size;
			next += 1;
		}
		for (body, _) in &left[..next] {
			sqlx::query("SELECT body FROM game_feed_body WHERE sha256 = ?1")
				.bind(body)
				.fetch_optional(&mut *conn)
				.await?;
		}

		let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
		let held = Instant::now();
		if !run.records.same_bites(&records(&mut tx).await?) {
			return Ok(Some("a bite, a recording or a match came or went since the list was made: make a new list for the rest"));
		}
		let (mut went, mut looked) = (Weight::default(), 0);
		for (body, bytes) in &left[..next] {
			if game_feed_repo::let_go(&mut tx, body, run.basis.newest).await? {
				went.bodies += 1;
				went.bytes += bytes;
			}
			looked += 1;
			if held.elapsed() >= batch.held {
				break;
			}
		}
		tx.commit().await?;
		left = &left[looked..];
		gone.bodies += went.bodies;
		gone.bytes += went.bytes;
		if tell(*gone).is_err() {
			return Ok(Some("nobody can be told how much has gone"));
		}
		tokio::time::sleep(REST).await;
	}
	Ok(None)
}

/// How many games and bites read otherwise than in `run`, in one snapshot, over
/// the answers there were then: one fetched since would alone read otherwise,
/// and the feed fetches all the while. `None` when a bite or a match has come
/// or gone since.
async fn differs(conn: &mut SqliteConnection, run: &Plan, as_of: DateTime<Utc>) -> Result<Option<usize>, VoiceError> {
	let mut tx = conn.begin().await?;
	if !run.records.same_bites(&records(&mut tx).await?) {
		return Ok(None);
	}
	answers_until(&mut tx, run.basis.newest).await?;
	let after = read(&mut tx, &run.basis.games, as_of).await?;
	tx.rollback().await?;
	Ok(Some(run.basis.reading.differs_from(&after)))
}

/// From here `conn` reads only the answers up to `newest`, and what they told,
/// as [`shadow`] hides bodies.
async fn answers_until(conn: &mut SqliteConnection, newest: i64) -> Result<(), VoiceError> {
	sqlx::query("CREATE TEMP TABLE prune_newest AS SELECT ?1 AS response_id")
		.bind(newest)
		.execute(&mut *conn)
		.await?;
	sqlx::raw_sql(
		"CREATE TEMP VIEW game_feed_response AS SELECT * FROM main.game_feed_response WHERE response_id <= (SELECT response_id FROM temp.prune_newest);
		 CREATE TEMP VIEW game_feed_play AS SELECT * FROM main.game_feed_play WHERE response_id <= (SELECT response_id FROM temp.prune_newest);
		 CREATE TEMP VIEW game_feed_state AS SELECT * FROM main.game_feed_state WHERE response_id <= (SELECT response_id FROM temp.prune_newest);",
	)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

/// Whether the newest scoreboard says no game is in play at `now` or soon
/// after. Not when there is none of the last [`BOARD_AGE`], when now is not in
/// its week, when it lists no game, or when it leaves unsaid of any whether it
/// is on: one postponed may be back on. One it has not called begun is taken
/// to be over [`POST_GRACE`] after its kickoff. Nor when the feed's own newest answers
/// say a game is on, which a board may not list (one moved past its week).
pub(super) async fn clear_of_games(conn: &mut SqliteConnection, now: DateTime<Utc>) -> Result<bool, VoiceError> {
	let at = stamp(now);
	let on: bool = sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM (SELECT response_id, fetched_at FROM game_feed_response ORDER BY response_id DESC LIMIT 1000) r
		   JOIN game_feed_state s ON s.response_id = r.response_id WHERE s.state = 'in' AND r.fetched_at >= ?1)",
	)
	.bind(stamp(now - TimeDelta::minutes(30)))
	.fetch_one(&mut *conn)
	.await?;
	if on {
		return Ok(false);
	}
	let fetched: Option<String> = sqlx::query_scalar("SELECT MAX(fetched_at) FROM game_feed_response WHERE kind = 'scoreboard' AND status = 200 AND fetched_at <= ?1")
		.bind(&at)
		.fetch_one(&mut *conn)
		.await?;
	if fetched.is_none_or(|fetched| fetched < stamp(now - BOARD_AGE)) {
		return Ok(false);
	}
	let Some(week) = game_feed_repo::week(conn, &at).await? else { return Ok(false) };
	let clear = |game: &Game| match game.status.state {
		Some(GameState::Post) => game.status.is_final(),
		Some(GameState::In) => false,
		Some(GameState::Pre) | None => game.kickoff.is_some_and(|kickoff| now < kickoff - BEFORE_KICKOFF || now - kickoff >= POST_GRACE),
	};
	let its_week = week.calendar.as_ref().and_then(|calendar| calendar.weeks.iter().find(|held| held.is_of(&week)));
	Ok(its_week.is_some_and(|held| held.holds(now)) && week.skipped == 0 && !week.games.is_empty() && week.games.iter().all(clear))
}

impl Records {
	/// Whether `other` counts the same bites, recordings of them and matches,
	/// and they are the same ones: other kinds of recording may come and go.
	fn same_bites(&self, other: &Self) -> bool {
		self.game_recordings == other.game_recordings
			&& self.without_bite == other.without_bite
			&& self.bites == other.bites
			&& self.without_recording == other.without_recording
			&& self.matches == other.matches
			&& self.mappings == other.mappings
			&& self.deleted_game_recordings == other.deleted_game_recordings
			&& self.which == other.which
	}
}

/// What the bites and games read, over the bodies `conn` sees.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
	/// How many readings of a game or a bite are otherwise in `after`.
	fn differs_from(&self, after: &Self) -> usize {
		differing(&self.finals, &after.finals)
			+ differing(&self.matches().collect::<Vec<_>>(), &after.matches().collect::<Vec<_>>())
			+ differing(&self.placings().collect::<Vec<_>>(), &after.placings().collect::<Vec<_>>())
	}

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
	// Rows are only added, or let go by a prune, which the proof allows for:
	// so it holds for the snapshot after it, and reading every answer does not
	// hold one.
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
	let newest: Option<i64> = sqlx::query_scalar("SELECT MAX(response_id) FROM game_feed_response").fetch_one(&mut *tx).await?;
	plan.basis = Basis {
		goes,
		newest: newest.unwrap_or_default(),
		games,
		reading: before,
	};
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
	let keys: Vec<String> = sqlx::query_scalar(
		"SELECT 'recording ' || subject_id || ' ' || note_id FROM voice_note WHERE of_kind = 'game'
		 UNION ALL SELECT 'bite ' || subject_id || ' ' || note_id FROM game_bite
		 UNION ALL SELECT 'match ' || COALESCE(MAX(match_id), 0) FROM bite_match
		 UNION ALL SELECT 'mapping ' || COALESCE(MAX(mapping_id), 0) FROM bite_mapping
		 ORDER BY 1",
	)
	.fetch_all(&mut *conn)
	.await?;
	let mut which = Sha256::new();
	for key in keys {
		which.update(key);
		which.update([0]);
	}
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
		which: hex::encode(which.finalize()),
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
async fn goes(conn: &mut SqliteConnection) -> Result<Vec<(String, i64)>, VoiceError> {
	Ok(
		sqlx::query_as(
			"SELECT b.sha256, COALESCE((SELECT r.size FROM game_feed_response r WHERE r.sha256 = b.sha256 LIMIT 1), 0) FROM game_feed_body b
			 WHERE b.sha256 NOT IN (SELECT sha256 FROM temp.prune_keep) ORDER BY b.sha256",
		)
		.fetch_all(&mut *conn)
		.await?,
	)
}

/// The name of the list `goes` as of `now`, under the versions of the reading
/// and of the engine that decided it.
fn code(now: DateTime<Utc>, reading: i64, engine: u32, goes: &[(String, i64)]) -> String {
	let now = stamp(now);
	let mut hash = Sha256::new();
	hash.update(&now);
	hash.update(reading.to_be_bytes());
	hash.update(engine.to_be_bytes());
	for (body, _) in goes {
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
		self.differ = before.differs_from(after);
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
	use super::{code, LetGo};
	use chrono::DateTime;

	#[test]
	fn a_code_is_of_its_time_its_versions_and_its_list() {
		let at = |second| DateTime::from_timestamp(second, 0).unwrap();
		let [a, b] = ["a", "b"].map(|body| (String::from(body), 1));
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

	#[test]
	fn a_prune_is_whole_only_when_compared_and_the_same() {
		let done = |stopped: Option<&str>, differ| LetGo {
			stopped: stopped.map(String::from),
			differ,
			..LetGo::default()
		};
		assert!(done(None, Some(0)).whole().is_ok());
		for not in [done(None, None), done(None, Some(1)), done(Some("a bite came"), None)] {
			assert!(not.whole().is_err(), "{not}");
		}
	}

	#[test]
	fn a_prune_that_stopped_and_did_not_close_says_both() {
		let mut done = LetGo::default();
		done.also("a bite came");
		assert_eq!(done.stopped.as_deref(), Some("a bite came"));
		done.also("the database did not close");
		assert_eq!(done.stopped.as_deref(), Some("a bite came; and the database did not close"));
	}
}
