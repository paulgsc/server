//! Placing a bite said with no game known (paulgsc/some-ui#3721, GWB22,
//! paulgsc/server#1388) in the game in play when it was said, by ESPN's
//! league calendar.
//!
//! A day bite's `ref` is `day:YYYY-MM-DD`, which names no game. Its week W is
//! a lookup of its instant t (its start on home's clock) in the calendar the
//! scoreboard carries (`leagues[0].calendar`, each week's start and end),
//! never inferred from which boards bracket t. W's games come from a board
//! of W; the week before's games that kicked off within
//! `game_feed::pass::POST_GRACE` of t are candidates too, which covers a game
//! played after ESPN rolled its board (2020's BAL–PIT). The bite is decided
//! once now is past t + `POST_GRACE` and each candidate that kicked off by t
//! holds its whole final or is called off:
//!
//! - no game in play at t: `no_game_in_play`;
//! - one: placed in it, and matched there as a bite of that game;
//! - more: placed in the one with a followed team (`game-teams`), if exactly
//!   one has; otherwise `several_in_play`. Never a guess.
//!
//! The decision is a `bite_match` row, final short of an `ENGINE_VERSION`
//! bump; a mapping only renames an unplaced one. Until then the bite waits
//! under a [`Basis`], everything its decision reads, so a pass whose basis
//! for it is unchanged does no work for it and takes no `BATCH` slot
//! (docs/game-feed.md, R1 and R3).
//!
//! Everything here is in the worker's memory ([`Days`]), lost on a restart
//! by design; the listing's first pass reads every day bite due again.

use super::{match_one, record, started_at_home, Pass, OVERDUE, WINDOW};
use crate::{
	game_feed::pass::POST_GRACE,
	settings::{self, GameTeams, Teams},
};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use nfl_feed::scoreboard::{Calendar, Scoreboard, Week, OFF_SEASON};
use scenario_engine::ENGINE_VERSION;
use sqlx::{SqliteConnection, SqlitePool};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tracing::warn;
use voice_repo::{
	bite_match::{self, BiteKey, DayBites, GameBite, Match, Method, Reason},
	VoiceError,
};

/// How far outside its week a board of the week may have been fetched: ESPN
/// rolls its scoreboard on its own schedule, around the calendar's week
/// change, so a board of W can be kept a little before W starts or after it
/// ends. Bounds the walk for W's boards to W plus this either side. Policy,
/// not a deployment constant.
pub(crate) const ROLL: TimeDelta = TimeDelta::days(2);

/// Later than every `fetched_at`: where a walk back from the newest starts.
const NEWEST: &str = "9999-12-31T23:59:59.999Z";

/// Earlier than every `fetched_at`.
const OLDEST: &str = "";

/// Where a scoreboard sits in fetch order: its `fetched_at`, then its id.
/// Compared as `SQLite` orders them (`game_feed_response_scoreboard_by_time`).
type Position = (String, i64);

fn stamp(at: DateTime<Utc>) -> String {
	at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What the worker holds of the day bites between passes.
#[derive(Debug, Clone, Default)]
pub(crate) struct Days {
	/// Each day bite due to be placed (or renamed), by its key.
	pending: BTreeMap<BiteKey, Waiting>,
	/// The league calendars read so far.
	calendars: Calendars,
	/// The boards read of each week a waiting bite needs, and its games'
	/// ends.
	weeks: HashMap<Week, Seen>,
	/// The day bites due whose row does not read (#1348): set by the whole
	/// read, added to by a watermark read, and read again by key each pass,
	/// so one deleted, or read since, leaves.
	unreadable: BTreeSet<BiteKey>,
}

/// A day bite due, and what it waits under once a pass looked at it.
#[derive(Debug, Clone)]
struct Waiting {
	bite: GameBite,
	/// Why it is unplaced, when its newest match under this engine says so:
	/// then it is due only to be renamed.
	unplaced: Option<Reason>,
	/// The basis it was last found waiting under, and whether it counts
	/// overdue then (`Some(true)` waiting on a game home fetched).
	held: Option<(Basis, Option<bool>)>,
}

impl Days {
	/// Every day bite due, read whole (a fresh worker's first pass, or the
	/// newest bite gone): it replaces the pending set, each bite still due
	/// keeping what it waits under.
	pub(crate) fn whole(&mut self, read: DayBites) {
		let mut pending = BTreeMap::new();
		for (bite, unplaced) in read.read {
			let key = (bite.subject.clone(), bite.note_id.clone());
			let held = self
				.pending
				.remove(&key)
				.filter(|was| was.bite == bite && was.unplaced == unplaced)
				.and_then(|was| was.held);
			pending.insert(key, Waiting { bite, unplaced, held });
		}
		self.pending = pending;
		self.unreadable = read.unreadable_keys.into_iter().collect();
	}

	/// A day bite a watermark read found due: added, or refreshed (a new
	/// mapping) and looked at afresh.
	pub(crate) fn add(&mut self, read: DayBites) {
		for (bite, unplaced) in read.read {
			let key = (bite.subject.clone(), bite.note_id.clone());
			self.pending.insert(key, Waiting { bite, unplaced, held: None });
		}
		self.unreadable.extend(read.unreadable_keys);
	}

	/// Read each day bite held as unreadable again by its key: one gone, or
	/// no longer due, leaves; one that reads now is due like any other.
	/// All are read before any is let go, so a storage failure part way
	/// keeps every one held.
	async fn recheck_unreadable(&mut self, conn: &mut SqliteConnection) -> Result<(), VoiceError> {
		let mut reads = Vec::with_capacity(self.unreadable.len());
		for key in &self.unreadable {
			reads.push(bite_match::day_bite_due(conn, key, i64::from(ENGINE_VERSION)).await?);
		}
		self.unreadable.clear();
		for read in reads {
			self.add(read);
		}
		Ok(())
	}

	/// How many day bites are due.
	#[cfg(test)]
	pub(crate) fn due(&self) -> usize {
		self.pending.len()
	}
}

/// The most scoreboards one pass reads to place day bites: every walk below
/// (the calendars', each week's) takes from it, and a walk it cuts short
/// resumes where it stopped next pass. A bite whose reads were cut short is
/// left for the next pass, counted in `Pass::days_carried`, never decided
/// or counted overdue on half a reading (R1). Policy, not env.
pub(crate) const READS: usize = 200;

/// What a pass may still read ([`READS`]).
#[derive(Debug)]
struct Budget(usize);

impl Budget {
	/// Take one read, if any is left.
	fn take(&mut self) -> bool {
		self.0.checked_sub(1).is_some_and(|left| {
			self.0 = left;
			true
		})
	}
}

/// The league calendars home has read, one per season, and how far the
/// walks for them have read.
#[derive(Debug, Clone, Default)]
struct Calendars {
	/// Each season's calendar, from its newest readable board, oldest first.
	held: Vec<Calendar>,
	/// The newest board the walk from the newest has looked at: a later pass
	/// reads only boards past it.
	top: Option<Position>,
	/// Whether the walk from the newest ran to its end this pass, or found
	/// a calendar; false when [`READS`] cut it short.
	whole: bool,
	/// How far the walk for an older season has read down, and whether it
	/// reached the first board home kept.
	older: Option<Position>,
	older_done: bool,
}

/// Where a bite's instant falls in the calendars read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lookup {
	/// In this week.
	Week(Week),
	/// In the Off Season, a gap within a calendar, or between two seasons'
	/// calendars: no game was scheduled.
	NoGame,
	/// Past the newest calendar read, or before every one with none older:
	/// home has not seen the calendar that holds it.
	Unknown,
}

impl Calendars {
	/// Hold `calendar` as its season's, replacing an older read of it.
	fn hold(&mut self, calendar: Calendar) {
		let season = calendar.weeks.first().map(|week| week.season);
		self.held.retain(|held| held.weeks.first().map(|week| week.season) != season);
		self.held.push(calendar);
		self.held.sort_by_key(Calendar::start);
	}

	/// Read the boards kept since the last pass, newest first, to the first
	/// whose calendar reads: the newest calendar wins (a calendar ESPN edits
	/// mid-season is read from its next board). Each board is read once per
	/// process: a walk stops at the newest one an earlier pass looked at. One
	/// cut short by `budget` moves on all the same, so boards past the cut
	/// are passed over for good: only a run of [`READS`] boards with no
	/// calendar that reads does that, and while none is held the day bites
	/// wait, `never_fetched` once overdue.
	async fn refresh(&mut self, conn: &mut SqliteConnection, budget: &mut Budget) -> Result<(), VoiceError> {
		let mut cursor: Position = (NEWEST.to_owned(), i64::MAX);
		let mut first = None;
		let after = self.top.clone().unwrap_or_else(|| (OLDEST.to_owned(), i64::MIN));
		self.whole = false;
		loop {
			if !budget.take() {
				break;
			}
			let Some(kept) = game_feed_repo::board_before(conn, &cursor.0, cursor.1, &after.0, after.1).await? else {
				self.whole = true;
				break;
			};
			let at: Position = (kept.fetched_at, kept.id);
			first.get_or_insert_with(|| at.clone());
			if let Some(calendar) = kept.board.and_then(|board| board.calendar) {
				self.hold(calendar);
				self.whole = true;
				break;
			}
			cursor = at;
		}
		if first.is_some() {
			self.top = first;
		}
		Ok(())
	}

	/// Read back from the oldest calendar held for an older season's: the
	/// newest readable board before that calendar starts whose calendar
	/// starts earlier. Each board is read once per process; a walk `budget`
	/// cuts short resumes there next pass.
	async fn older(&mut self, conn: &mut SqliteConnection, budget: &mut Budget) -> Result<(), VoiceError> {
		let Some(oldest) = self.held.first().and_then(Calendar::start) else {
			return Ok(());
		};
		let mut cursor = self.older.clone().unwrap_or_else(|| (stamp(oldest), i64::MIN));
		while budget.take() {
			let Some(kept) = game_feed_repo::board_before(conn, &cursor.0, cursor.1, OLDEST, i64::MIN).await? else {
				self.older_done = true;
				break;
			};
			cursor = (kept.fetched_at, kept.id);
			if let Some(calendar) = kept
				.board
				.and_then(|board| board.calendar)
				.filter(|calendar| calendar.start().is_some_and(|start| start < oldest))
			{
				self.hold(calendar);
				self.older = None;
				return Ok(());
			}
		}
		self.older = Some(cursor);
		Ok(())
	}

	/// Where `at` falls, or `None` when it cannot be said this pass: before
	/// every calendar held while an older one may yet be read, or with none
	/// held while the walk for one was cut short.
	fn lookup(&self, at: DateTime<Utc>) -> Option<Lookup> {
		let (Some(first), Some(last)) = (self.held.first(), self.held.last()) else {
			return self.whole.then_some(Lookup::Unknown);
		};
		// Newest first: where two seasons' spans meet, the newer wins.
		if let Some(calendar) = self
			.held
			.iter()
			.rev()
			.find(|calendar| calendar.start().is_some_and(|start| start <= at) && calendar.end().is_some_and(|end| at < end))
		{
			return Some(match calendar.week_of(at) {
				Some(week) if week.season_type != OFF_SEASON && week.week.is_some() => Lookup::Week(*week),
				_ => Lookup::NoGame,
			});
		}
		if last.end().is_some_and(|end| at >= end) {
			// A newer calendar may be past a walk cut short.
			return self.whole.then_some(Lookup::Unknown);
		}
		if first.start().is_some_and(|start| at < start) {
			return self.older_done.then_some(Lookup::Unknown);
		}
		Some(Lookup::NoGame)
	}

	/// The week before `week` in its calendar, if it has one.
	fn before(&self, week: &Week) -> Option<Week> {
		self.held.iter().rev().find_map(|calendar| calendar.before(week).copied())
	}
}

/// What home has read of one week: the newest readable board of it, found
/// within its fetch window, and its games' ends.
#[derive(Debug, Clone, Default)]
struct Seen {
	/// The window's boards read so far are those from `floor` to `top`, one
	/// run: newer ones are read up from `top`, older ones down from `floor`.
	top: Option<Position>,
	floor: Option<Position>,
	/// Whether the walk down reached the window's start.
	bottom: bool,
	/// The newest readable board of the week read, and where it sits.
	board: Option<(Position, Scoreboard)>,
	/// Each game holding a whole final: its last play plus [`WINDOW`], or
	/// `None` when no wallclock reads. A whole final is not taken back.
	ends: HashMap<String, Option<DateTime<Utc>>>,
}

impl Seen {
	/// Read the boards of `week`'s fetch window (its span widened by
	/// [`ROLL`] either side) not read yet: those kept since, oldest first,
	/// then, while no board of the week is held, those below what was read,
	/// newest first, to the first of the week that reads. One seek of
	/// `game_feed_response_scoreboard_by_time` each; a board that does not
	/// read, or is of another week, is passed over, and each is read once
	/// per process. Returns whether the reading is whole: a board of the
	/// week held, or none in the window; false when `budget` cut it short.
	async fn refresh(&mut self, conn: &mut SqliteConnection, week: &Week, budget: &mut Budget) -> Result<bool, VoiceError> {
		let start = stamp(week.start - ROLL);
		let end = stamp(week.end + ROLL);
		// Up from what was read; from the window's start when a walk down
		// found it empty, so boards kept in it since are still read.
		while let Some(top) = self.top.clone().or_else(|| self.bottom.then(|| (start.clone(), i64::MIN))) {
			if !budget.take() {
				return Ok(false);
			}
			let Some(kept) = game_feed_repo::board_after(conn, &top.0, top.1, &end).await? else {
				break;
			};
			let at: Position = (kept.fetched_at, kept.id);
			self.top = Some(at.clone());
			if let Some(board) = kept.board.filter(|board| week.is_of(board)) {
				self.board = Some((at, board));
			}
		}
		while self.board.is_none() && !self.bottom {
			if !budget.take() {
				return Ok(false);
			}
			let floor = self.floor.clone().unwrap_or_else(|| (end.clone(), i64::MAX));
			let Some(kept) = game_feed_repo::board_before(conn, &floor.0, floor.1, &start, i64::MIN).await? else {
				self.bottom = true;
				break;
			};
			let at: Position = (kept.fetched_at, kept.id);
			self.top.get_or_insert_with(|| at.clone());
			self.floor = Some(at.clone());
			if let Some(board) = kept.board.filter(|board| week.is_of(board)) {
				self.board = Some((at, board));
			}
		}
		Ok(true)
	}
}

/// How a candidate game stands, as far as home knows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stands {
	/// The scoreboard gives no kickoff that reads: whether it was in play
	/// cannot be said.
	NoKickoff,
	/// No whole final yet; whether home fetched a summary of it at all.
	Open { fetched: bool },
	/// Its whole final is held: in play until its last play plus
	/// [`WINDOW`]; `None` when no wallclock reads, so never.
	Ended(Option<DateTime<Utc>>),
}

/// A game that could have been in play when a bite was said.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
	id: String,
	home: Option<String>,
	away: Option<String>,
	stands: Stands,
}

/// Whether a readable board of a bite's week is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoardOf {
	Held,
	/// None yet, and ESPN has not had [`ROLL`] past the week's start to roll
	/// its board to it: not overdue.
	NotYet,
	/// None, though it has: overdue past `OVERDUE`, as `never_fetched`.
	Missing,
}

/// Everything a day bite's decision reads: a pass that finds it unchanged
/// does nothing for the bite. Coarse: never a response id, so a board kept
/// every ten minutes that says the same changes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Basis {
	lookup: Lookup,
	/// Whether a readable board of its week is held.
	board: BoardOf,
	/// Whether now is past its instant plus `POST_GRACE`.
	ready: bool,
	/// Whether the `game-teams` setting read this pass.
	teams_read: bool,
	/// The games that kicked off by its instant, less than `POST_GRACE`
	/// before it, and are not called off, and those whose kickoff does not
	/// read; of its week's newest readable board and the week before's.
	games: Vec<Candidate>,
}

/// What a day bite's basis decides.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Decision {
	/// In this game.
	In(String),
	/// In none, for this reason: final.
	Unplaced(Reason),
	/// Not yet; and when it counts overdue, whether home fetched a game it
	/// waits on.
	Waits(Option<bool>),
}

/// Whether the scoreboard says `status` is of a game called off: `post` and
/// not completed, postponed or cancelled. A `completed` that does not read
/// says nothing, and the game stays a candidate.
fn called_off(status: &nfl_feed::Status) -> bool {
	status.state == Some(nfl_feed::GameState::Post) && status.completed == Some(false)
}

/// The decision `basis` gives a bite said at `at`, with the `game-teams`
/// setting as this pass read it (`None` when it did not read). Pure.
fn decide(basis: &Basis, teams: Option<&Teams>) -> Decision {
	let Lookup::Week(_) = basis.lookup else {
		return match basis.lookup {
			Lookup::NoGame => Decision::Unplaced(Reason::NoGameInPlay),
			Lookup::Week(_) | Lookup::Unknown => Decision::Waits(Some(false)),
		};
	};
	match basis.board {
		BoardOf::Held => {}
		// ESPN may not have rolled to it yet.
		BoardOf::NotYet => return Decision::Waits(None),
		// A week home never kept a readable board of.
		BoardOf::Missing => return Decision::Waits(Some(false)),
	}
	if basis.games.iter().any(|game| game.stands == Stands::NoKickoff) {
		return Decision::Waits(Some(false));
	}
	let open: Vec<bool> = basis
		.games
		.iter()
		.filter_map(|game| match game.stands {
			Stands::Open { fetched } => Some(fetched),
			Stands::NoKickoff | Stands::Ended(_) => None,
		})
		.collect();
	if !open.is_empty() {
		return Decision::Waits(Some(open.contains(&true)));
	}
	if !basis.ready {
		return Decision::Waits(None);
	}
	let in_play: Vec<&Candidate> = basis.games.iter().filter(|game| matches!(game.stands, Stands::Ended(Some(_)))).collect();
	match in_play.as_slice() {
		[] => Decision::Unplaced(Reason::NoGameInPlay),
		[one] => Decision::In(one.id.clone()),
		several => {
			if !basis.teams_read {
				return Decision::Waits(None);
			}
			let followed: Vec<_> = several
				.iter()
				.filter(|game| teams.is_some_and(|teams| !teams.is_empty() && teams.follows(game.home.as_deref(), game.away.as_deref())))
				.collect();
			match followed.as_slice() {
				[one] => Decision::In(one.id.clone()),
				_ => Decision::Unplaced(Reason::SeveralInPlay),
			}
		}
	}
}

/// `bite` kept unplaced, for `reason`: `unmatched` under its scenario, or
/// `no-scenario` for a bite said first that nothing mapped.
fn unplaced(bite: &GameBite, reason: Reason) -> Match {
	Match {
		scenario: bite.scenario().map(str::to_owned),
		play: None,
		method: if bite.scenario().is_some() { Method::Unmatched } else { Method::NoScenario },
		gap_seconds: None,
		engine_version: i64::from(ENGINE_VERSION),
		log_row: None,
		placed_in: None,
		reason: Some(reason),
	}
}

/// The bites a pass reads the games of, by week, and the per-pass memo of
/// games with no whole final.
struct Looking<'a> {
	conn: &'a mut SqliteConnection,
	weeks: &'a mut HashMap<Week, Seen>,
	open: HashMap<String, bool>,
	/// The boards this pass may still read ([`READS`]).
	budget: Budget,
	/// Each week brought up to date this pass, and whether its reading is
	/// whole.
	read: HashMap<Week, bool>,
}

impl Looking<'_> {
	/// How `game` stands: its whole final's end (held once read), or open,
	/// read once a pass.
	async fn stands(&mut self, week: Week, game: &str) -> Result<Stands, VoiceError> {
		let seen = self.weeks.entry(week).or_default();
		if let Some(end) = seen.ends.get(game) {
			return Ok(Stands::Ended(*end));
		}
		if let Some(fetched) = self.open.get(game) {
			return Ok(Stands::Open { fetched: *fetched });
		}
		if game_feed_repo::holds_final(self.conn, game).await? {
			let mut last: Option<DateTime<Utc>> = None;
			for wallclock in game_feed_repo::wallclocks(self.conn, game).await? {
				// ESPN's text: one that does not read says nothing of when the
				// game was, never an error (as `scenario_engine` reads it).
				if let Ok(played) = DateTime::parse_from_rfc3339(&wallclock) {
					last = last.max(Some(played.with_timezone(&Utc)));
				}
			}
			let end = last.map(|last| last + WINDOW);
			self.weeks.entry(week).or_default().ends.insert(game.to_owned(), end);
			return Ok(Stands::Ended(end));
		}
		let fetched = game_feed_repo::fetched_summary(self.conn, game).await?;
		self.open.insert(game.to_owned(), fetched);
		Ok(Stands::Open { fetched })
	}

	/// A bite said at `at`'s basis as of `now` but for `teams_read`, which
	/// the caller sets: its week by the calendars (an older season's read
	/// when it is before every one held), and that week's and the week
	/// before's boards brought up to date once a pass. `None` when [`READS`]
	/// cut a reading it needs short: the bite is looked at next pass.
	async fn basis(&mut self, calendars: &mut Calendars, at: DateTime<Utc>, now: DateTime<Utc>) -> Result<Option<Basis>, VoiceError> {
		let lookup = match calendars.lookup(at) {
			Some(lookup) => lookup,
			None if calendars.held.is_empty() => return Ok(None),
			None => {
				calendars.older(self.conn, &mut self.budget).await?;
				let Some(lookup) = calendars.lookup(at) else { return Ok(None) };
				lookup
			}
		};
		let (board, games) = if let Lookup::Week(week) = lookup {
			let before = calendars.before(&week);
			// Both weeks are read, so neither loses its place when the other
			// is cut short.
			let mut whole = true;
			for of in std::iter::once(week).chain(before) {
				whole &= if let Some(read) = self.read.get(&of) {
					*read
				} else {
					let read = self.weeks.entry(of).or_default().refresh(self.conn, &of, &mut self.budget).await?;
					self.read.insert(of, read);
					read
				};
			}
			if !whole {
				return Ok(None);
			}
			let board = if self.weeks.get(&week).is_some_and(|seen| seen.board.is_some()) {
				BoardOf::Held
			} else if now >= week.start + ROLL {
				BoardOf::Missing
			} else {
				BoardOf::NotYet
			};
			(board, self.candidates(at, week, before).await?)
		} else {
			(BoardOf::Missing, Vec::new())
		};
		Ok(Some(Basis {
			lookup,
			board,
			ready: now >= at + POST_GRACE,
			teams_read: false,
			games,
		}))
	}

	/// The candidates of a bite said at `at` in `week`, `before` the week
	/// before it: each game of `week`'s newest readable board, and of
	/// `before`'s not on it, that kicked off by `at` less than `POST_GRACE`
	/// before, or whose kickoff does not read, and that is not called off.
	async fn candidates(&mut self, at: DateTime<Utc>, week: Week, before: Option<Week>) -> Result<Vec<Candidate>, VoiceError> {
		let mut listed = HashSet::new();
		let mut found = Vec::new();
		for of in std::iter::once(week).chain(before) {
			let games = self
				.weeks
				.get(&of)
				.and_then(|seen| seen.board.as_ref())
				.map(|(_, board)| board.games.clone())
				.unwrap_or_default();
			for game in games {
				if !listed.insert(game.id.clone()) || called_off(&game.status) {
					continue;
				}
				let stands = match game.kickoff {
					None => Stands::NoKickoff,
					Some(kickoff) if kickoff <= at && at - kickoff < POST_GRACE => self.stands(of, &game.id).await?,
					Some(_) => continue,
				};
				found.push(Candidate {
					id: game.id,
					home: game.home.team,
					away: game.away.team,
					stands: match stands {
						Stands::Ended(Some(end)) if at > end => Stands::Ended(None),
						stands => stands,
					},
				});
			}
		}
		found.sort_by(|a, b| a.id.cmp(&b.id));
		Ok(found)
	}
}

/// Place, or rename, the day bites due, with at most `budget` of them
/// decided this pass (R1: the slots the games left of `BATCH`); the rest
/// whose basis changed are counted in [`Pass::days_carried`] and looked at
/// again next pass. A bite whose basis is unchanged is counted waiting and
/// costs nothing. One whose start does not read is counted unreadable.
///
/// # Errors
/// A storage failure while reading the calendars, boards or games. A
/// failure on one bite's row is counted in [`Pass::failed`] and holds up no
/// other.
pub(crate) async fn place_days(db: &SqlitePool, days: &mut Days, now: DateTime<Utc>, budget: usize, passed: &mut Pass) -> Result<(), VoiceError> {
	if days.pending.is_empty() && days.unreadable.is_empty() {
		days.weeks.clear();
		return Ok(());
	}
	// Read before a connection is held: the setting takes its own.
	// One that does not read holds only the bites with several games in
	// play (their basis says so); the feed says it at error each pass too.
	let read = settings::read::<GameTeams>(db).await;
	let teams = if let Ok(standing) = read {
		Some(standing.value.teams)
	} else {
		warn!(error = "setting", "bite reconciler: game-teams did not read; day bites in several games wait");
		None
	};
	let mut conn = db.acquire().await?;
	let mut reads = Budget(READS);
	days.calendars.refresh(&mut conn, &mut reads).await?;
	days.recheck_unreadable(&mut conn).await?;
	passed.unreadable += days.unreadable.len();
	let mut decided = Vec::new();
	let mut gone = Vec::new();
	let mut looking = Looking {
		conn: &mut conn,
		weeks: &mut days.weeks,
		open: HashMap::new(),
		budget: reads,
		read: HashMap::new(),
	};
	for (key, waiting) in &mut days.pending {
		if let Some(reason) = waiting.unplaced {
			// Unplaced under this engine, its scenario renamed by a newer
			// mapping: the reason stands, and nothing is placed again.
			decided.push((key.clone(), Decision::Unplaced(reason)));
			continue;
		}
		let Some(at) = started_at_home(&waiting.bite) else {
			passed.unreadable += 1;
			continue;
		};
		let Some(mut basis) = looking.basis(&mut days.calendars, at, now).await? else {
			passed.days_carried += 1;
			continue;
		};
		basis.teams_read = teams.is_some();
		let (overdue, held) = if let Some((_, overdue)) = waiting.held.as_ref().filter(|(held, _)| *held == basis) {
			(*overdue, true)
		} else {
			passed.placings += 1;
			match decide(&basis, teams.as_ref()) {
				Decision::Waits(overdue) => (overdue, false),
				decision => {
					decided.push((key.clone(), decision));
					continue;
				}
			}
		};
		// A bite counted overdue is read again by its key first, so one
		// deleted while it waited is let go, not counted for good. Only an
		// overdue one, which the owner is told of, costs the read.
		if overdue.is_some() && at < now - OVERDUE && bite_match::day_bite_due(looking.conn, key, i64::from(ENGINE_VERSION)).await?.read.is_empty() {
			gone.push(key.clone());
			continue;
		}
		count_waiting(passed, at, now, overdue);
		if !held {
			waiting.held = Some((basis, overdue));
		}
	}
	let needed: HashSet<Week> = looking.read.into_keys().collect();
	for key in gone {
		days.pending.remove(&key);
	}
	// A week no waiting bite needs any more is let go.
	days.weeks.retain(|week, _| needed.contains(week));
	settle_all(&mut conn, days, decided, now, budget, passed).await;
	Ok(())
}

/// Write each decided bite's row, at most `budget` a pass (R1); the rest
/// are counted in [`Pass::days_carried`].
async fn settle_all(conn: &mut SqliteConnection, days: &mut Days, decided: Vec<(BiteKey, Decision)>, now: DateTime<Utc>, budget: usize, passed: &mut Pass) {
	for (key, decision) in decided {
		if passed.placed + passed.unplaced + passed.failed_days >= budget {
			passed.days_carried += 1;
			continue;
		}
		match settle(conn, &key, decision, now).await {
			Ok(Settled::Placed { added, matched }) => {
				passed.placed += 1;
				passed.added += usize::from(added);
				passed.matched += usize::from(matched);
				days.pending.remove(&key);
			}
			Ok(Settled::Unplaced { added }) => {
				passed.unplaced += 1;
				passed.added += usize::from(added);
				days.pending.remove(&key);
			}
			Ok(Settled::Gone) => {
				days.pending.remove(&key);
			}
			Err(_) => {
				passed.failed += 1;
				passed.failed_days += 1;
			}
		}
	}
}

/// Count a day bite said at `at` waiting, and overdue past [`OVERDUE`] when
/// it counts so: `no_final` waiting on a game home fetched, `never_fetched`
/// otherwise (a week, or a calendar, home never saw).
fn count_waiting(passed: &mut Pass, at: DateTime<Utc>, now: DateTime<Utc>, overdue: Option<bool>) {
	passed.waiting += 1;
	if at < now - OVERDUE {
		match overdue {
			Some(true) => passed.no_final += 1,
			Some(false) => passed.never_fetched += 1,
			None => {}
		}
	}
}

/// What settling a decided bite did.
enum Settled {
	/// Placed and matched in its game: whether a row was added, and whether
	/// its match is a play.
	Placed { added: bool, matched: bool },
	/// Kept unplaced: whether a row was added.
	Unplaced { added: bool },
	/// No longer due (deleted, or matched since): nothing written.
	Gone,
}

/// Everything placing a day bite reads, whatever the teams chosen: what a
/// prune compares, over every body and over only what would stay
/// ([`super::prune`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Placing(Basis);

impl Placing {
	/// The games it could be placed in.
	pub(super) fn games(&self) -> impl Iterator<Item = &str> {
		self.0.games.iter().map(|game| game.id.as_str())
	}
}

/// The calendars and boards read so far, for the bites of one run that reads
/// one snapshot.
#[derive(Debug, Default)]
pub(super) struct Placer {
	calendars: Calendars,
	weeks: HashMap<Week, Seen>,
}

impl Placer {
	/// What placing a bite said at `at` reads as of `now`, with no bound on
	/// its reads: for a run of its own, never a pass.
	///
	/// # Errors
	/// Any storage failure.
	pub(super) async fn placing(&mut self, conn: &mut SqliteConnection, at: DateTime<Utc>, now: DateTime<Utc>) -> Result<Placing, VoiceError> {
		self.calendars.refresh(conn, &mut Budget(usize::MAX)).await?;
		let mut looking = Looking {
			conn,
			weeks: &mut self.weeks,
			open: HashMap::new(),
			budget: Budget(usize::MAX),
			read: HashMap::new(),
		};
		// None only while an older season's calendar may yet be read: each
		// try reads one more, or finds there is none.
		loop {
			if let Some(basis) = looking.basis(&mut self.calendars, at, now).await? {
				return Ok(Placing(basis));
			}
		}
	}
}

/// Write `decision` for the bite `key`, read again first by its key so a
/// bite deleted, or settled, since it was listed is let go.
async fn settle(conn: &mut SqliteConnection, key: &BiteKey, decision: Decision, now: DateTime<Utc>) -> Result<Settled, VoiceError> {
	let read = bite_match::day_bite_due(conn, key, i64::from(ENGINE_VERSION)).await?;
	let Some((bite, _)) = read.read.into_iter().next() else {
		return Ok(Settled::Gone);
	};
	let stamp = stamp(now);
	match decision {
		Decision::In(game) => {
			let log_row = game_feed_repo::newest_play_row(conn, &game).await?;
			let log = game_feed_repo::game_log(conn, &game).await?;
			let (matched, missed) = match_one(conn, &game, &bite, &log, log_row, now).await?;
			let matched = Match { placed_in: Some(game), ..matched };
			let found = matches!(matched.method, Method::Nearest | Method::Next);
			let added = record(conn, &bite, &matched, missed, &stamp).await?;
			Ok(Settled::Placed { added, matched: found })
		}
		Decision::Unplaced(reason) => {
			let added = record(conn, &bite, &unplaced(&bite, reason), false, &stamp).await?;
			Ok(Settled::Unplaced { added })
		}
		Decision::Waits(_) => Ok(Settled::Gone),
	}
}

#[cfg(test)]
mod tests {
	use super::{decide, Basis, BoardOf, Candidate, Decision, Lookup, Stands};
	use crate::settings::Teams;
	use chrono::{DateTime, Utc};
	use nfl_feed::scoreboard::Week;
	use voice_repo::bite_match::Reason;

	fn at(time: &str) -> DateTime<Utc> {
		DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc)
	}

	fn week() -> Week {
		Week {
			season: 2026,
			season_type: 2,
			week: Some(8),
			start: at("2026-10-28T07:00:00Z"),
			end: at("2026-11-04T08:00:00Z"),
		}
	}

	fn game(id: &str, home: &str, stands: Stands) -> Candidate {
		Candidate {
			id: id.to_owned(),
			home: Some(home.to_owned()),
			away: Some("XX".to_owned()),
			stands,
		}
	}

	fn basis(games: Vec<Candidate>) -> Basis {
		Basis {
			lookup: Lookup::Week(week()),
			board: BoardOf::Held,
			ready: true,
			teams_read: true,
			games,
		}
	}

	fn ended() -> Stands {
		Stands::Ended(Some(at("2026-11-02T04:00:00Z")))
	}

	#[test]
	fn none_one_or_several_in_play_decide_and_never_guess() {
		let teams = Teams::try_from(vec!["SF".to_owned()]).unwrap();
		assert_eq!(decide(&basis(vec![]), Some(&teams)), Decision::Unplaced(Reason::NoGameInPlay));
		assert_eq!(
			decide(&basis(vec![game("1", "GB", Stands::Ended(None))]), Some(&teams)),
			Decision::Unplaced(Reason::NoGameInPlay),
			"over by then"
		);
		assert_eq!(decide(&basis(vec![game("1", "GB", ended())]), Some(&teams)), Decision::In("1".to_owned()));
		let two = vec![game("1", "GB", ended()), game("2", "SF", ended())];
		assert_eq!(decide(&basis(two.clone()), Some(&teams)), Decision::In("2".to_owned()), "the one with a followed team");
		let every = Teams::default();
		assert_eq!(
			decide(&basis(two.clone()), Some(&every)),
			Decision::Unplaced(Reason::SeveralInPlay),
			"every game followed tells none apart"
		);
		let both = Teams::try_from(vec!["GB".to_owned(), "SF".to_owned()]).unwrap();
		assert_eq!(decide(&basis(two.clone()), Some(&both)), Decision::Unplaced(Reason::SeveralInPlay));
		let unread = Basis { teams_read: false, ..basis(two) };
		assert_eq!(decide(&unread, None), Decision::Waits(None), "several wait on the setting that did not read");
		assert_eq!(
			decide(
				&Basis {
					teams_read: false,
					..basis(vec![game("1", "GB", ended())])
				},
				None
			),
			Decision::In("1".to_owned()),
			"one needs no setting"
		);
	}

	#[test]
	fn it_waits_on_a_board_finals_a_kickoff_and_the_grace() {
		let open = |fetched| basis(vec![game("1", "GB", ended()), game("2", "SF", Stands::Open { fetched })]);
		assert_eq!(decide(&open(true), None), Decision::Waits(Some(true)), "no_final past OVERDUE");
		assert_eq!(decide(&open(false), None), Decision::Waits(Some(false)), "never_fetched past OVERDUE");
		assert_eq!(decide(&basis(vec![game("1", "GB", Stands::NoKickoff)]), None), Decision::Waits(Some(false)));
		assert_eq!(
			decide(
				&Basis {
					board: BoardOf::Missing,
					..basis(vec![])
				},
				None
			),
			Decision::Waits(Some(false)),
			"a week home never saw"
		);
		assert_eq!(
			decide(
				&Basis {
					board: BoardOf::NotYet,
					..basis(vec![])
				},
				None
			),
			Decision::Waits(None),
			"not overdue before ESPN can have rolled"
		);
		assert_eq!(
			decide(
				&Basis {
					ready: false,
					..basis(vec![game("1", "GB", ended())])
				},
				None
			),
			Decision::Waits(None),
			"not overdue"
		);
		assert_eq!(
			decide(
				&Basis {
					lookup: Lookup::NoGame,
					..basis(vec![])
				},
				None
			),
			Decision::Unplaced(Reason::NoGameInPlay)
		);
		assert_eq!(
			decide(
				&Basis {
					lookup: Lookup::Unknown,
					..basis(vec![])
				},
				None
			),
			Decision::Waits(Some(false))
		);
	}
}
