//! The reconciler (paulgsc/some-ui#2081, GWB7): each game bite matched to the
//! play it was about, and a scenario proposed for a bite said first checked
//! before home keeps it.
//!
//! The phone keeps only what it can be sure of: the scenario, the game, when
//! the owner started talking. A time alone cannot say which of the last few
//! plays was meant, and the TV runs behind the real game; "the last third and
//! long in this game at or before that time" can. So [`reconcile`] takes each
//! bite of a game, asks the scenario engine which plays that scenario's rule
//! says were one (`scenario_engine::plays_that_were`, the rule "just
//! happened" uses, SE3), and picks its play by when it was said
//! (`scenario_engine::its_play`). A bite said on an offer of the snap to come
//! (a third and long, a fourth down, a field goal try) is about that snap: the
//! first snap home had not seen when the offer was on its screen (at the
//! bite's start, or [`LAG`] before it if home had moved on since), if the
//! rule accepts it, within [`WINDOW`] either side; for a first possession or
//! a red-zone trip, the play that ends that drive; for the coin toss, the
//! opening kickoff (`next`, #3040). A bite from "just happened" is about the
//! nearest at or before the bite's start on home's clock, within [`WINDOW`]
//! (`nearest`); one picked from the whole set, or said first and mapped, the
//! nearer of the plays either side (`nearest` or `next`).
//!
//! BM5's Tolerance: in the [`LAG`] after home sees a snap, a scenario still on
//! offer for the next one (a play call, a drive) is read as the newer offer,
//! since nothing the bite keeps says which one the phone was showing.
//! What it finds is a `bite_match` row (`voice_repo::bite_match`); a bite with
//! no such play is kept, marked `unmatched` (GW15). Nothing is ever edited: a
//! later pass adds a row, and only when the match changed.
//!
//! A bite said with no game known (a `day:YYYY-MM-DD` ref, GWB22) is first
//! placed: in the one game in play when it was said on home's clock, of any
//! day, or the one of several with a followed team ([`place`]), then matched
//! there as that game's bites are; or kept unplaced, with why
//! (docs/game-feed.md, "A bite said with no game known").
//!
//! [`propose`] is what the shot writer (GWB9) calls for a bite said first:
//! the scenario must be in home's set and the engine, replayed at the bite's
//! time, must say it could have been happening then
//! (`scenario_engine::could_be`). Only then is it a `bite_mapping` row; a
//! refused proposal adds nothing, so the bite stays unmapped, never
//! mislabelled.
//!
//! Logs carry counts and kinds only: never a bite's strip, a play's text or
//! whose bite it was (docs/identity.md).

use crate::{
	failure::{self, Failure, Step},
	settings::{self, GameTeams, Teams},
	websocket::game_live::offer::game_at,
	AppState,
};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use game_scenarios::{Scenario, CATALOG_VERSION};
use scenario_engine::{about_a_play, could_be, its_play, offered_said, on_offer, Said, Watching, ENGINE_VERSION};
use sqlx::{SqliteConnection, SqlitePool};
use std::{collections::HashMap, time::Duration};
use tracing::{error, info, warn};
use voice_repo::{
	bite_match::{self, GameBite, Mapping, Match, Method, Reason},
	VoiceError,
};

/// How far from a bite the play it was about may be.
///
/// Before it, the broadcast's delay plus the time to start talking; after
/// it, for a bite on the snap to come, the time to the snap. About 90 s, to
/// be tuned on real Sundays (#2081).
pub(crate) const WINDOW: TimeDelta = TimeDelta::seconds(90);

/// How long after home the phone may hear of a play.
///
/// So how long an offer of the snap to come can still show once that snap
/// reached home: the socket's push plus the clock offset's error (GW5's 2 s).
/// A bite whose scenario home was no longer offering at its start, but was
/// this long before, is read as taken on that earlier offer.
pub(crate) const LAG: TimeDelta = TimeDelta::seconds(5);

/// How long a bite may wait for its game's final before it counts as
/// overdue (paulgsc/server#1347).
///
/// A day from when the owner started saying it: a game runs about 3.5 hours
/// and the feed keeps its final within minutes, and a bite said before
/// kickoff (a pregame take on a night game) may precede the final by half a
/// day. Policy, not a deployment constant.
pub(crate) const OVERDUE: TimeDelta = TimeDelta::hours(24);

/// What one pass over a game did, in counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Reconciled {
	/// The game's bites.
	pub bites: usize,
	/// Of those, matched to a play, before or after it.
	pub matched: usize,
	/// Rows added: bites whose match changed or was new.
	pub added: usize,
	/// Of the rows added, `unmatched` ones of a bite that missed its play's
	/// window on a phone clock home never measured: each counted (#1355).
	pub unmeasured: usize,
	/// Bites left out because their row does not read (#1348).
	pub unreadable: usize,
}

/// The most games one pass reconciles (#1353, R1): policy, not a
/// deployment constant. A pass's work is this many games' logs and bites;
/// an engine bump over every game with a bite finishes across passes, a
/// tick apart, the oldest first.
pub(crate) const BATCH: usize = 20;

/// How often the worker looks for games gone final. A bite is matched
/// within this of its game's final, or of reaching home after it.
pub(crate) const TICK: Duration = Duration::from_secs(600);

/// Start the worker. It always runs, as the feed does.
///
/// With the feed paused (`settings::GameFeed`) no new game goes final at
/// home, so a pass finds little, but a bite of a game home already kept final
/// is still matched.
///
/// The worker is its own task, apart from the game feed's, so the feed still
/// reads and writes no person's data (`docs/game-feed.md`, GF4; call C160 on
/// paulgsc/server's GWB7 PR).
pub(crate) fn start(state: &AppState) {
	let cancel = state.core.cancel_token.clone();
	let db = state.core.shared_db.clone();
	tokio::spawn(async move {
		info!(tick_secs = TICK.as_secs(), "bite reconciler started");
		let mut done = Done::default();
		let mut ticker = tokio::time::interval(TICK);
		ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
		loop {
			tokio::select! {
				() = cancel.cancelled() => {
					info!("bite reconciler cancelled");
					return;
				}
				_ = ticker.tick() => {
					let passed = pass(&db, &mut done, chrono::Utc::now()).await;
					hold_open(&passed);
					log_pass(&passed);
				}
			}
		}
	});
}

/// Sets what the pass could not match, as it found it: bites waiting on a
/// final (#1347), bites that do not read and games whose reconcile failed
/// (#1348). Each is a level,
/// set afresh by each pass that looked, so one fixed clears itself
/// (`failure::open`). A pass that failed looked at nothing whole and leaves
/// them as they stand; [`log_pass`] says it at error.
fn hold_open(passed: &Result<Pass, VoiceError>) {
	if let Ok(passed) = passed {
		failure::open(Step::BiteNoFinal, passed.no_final);
		failure::open(Step::BiteNeverFetched, passed.never_fetched);
		failure::open(Step::BiteUnreadable, passed.unreadable);
		failure::open(Step::BiteGameFailed, passed.failed);
	}
}

/// The pass's one log line, when it reconciled a game or one failed. A bite
/// waiting on a final is the level [`hold_open`] sets, not a line each tick.
fn log_pass(passed: &Result<Pass, VoiceError>) {
	match passed {
		Ok(Pass {
			games: 0,
			failed: 0,
			placed: 0,
			unplaced: 0,
			..
		}) => {}
		Ok(passed) if passed.failed > 0 => warn!(
			games = passed.games,
			bites = passed.bites,
			matched = passed.matched,
			added = passed.added,
			failed = passed.failed,
			no_final = passed.no_final,
			never_fetched = passed.never_fetched,
			unreadable = passed.unreadable,
			carried = passed.carried,
			placed = passed.placed,
			unplaced = passed.unplaced,
			waiting = passed.waiting,
			days_carried = passed.days_carried,
			"bite reconciler pass: a game's reconcile failed, tried again next pass"
		),
		Ok(passed) => info!(
			games = passed.games,
			bites = passed.bites,
			matched = passed.matched,
			added = passed.added,
			failed = passed.failed,
			no_final = passed.no_final,
			never_fetched = passed.never_fetched,
			unreadable = passed.unreadable,
			carried = passed.carried,
			placed = passed.placed,
			unplaced = passed.unplaced,
			waiting = passed.waiting,
			days_carried = passed.days_carried,
			"bite reconciler pass"
		),
		Err(_) => error!(error = "storage", "bite reconciler pass failed"),
	}
}

/// What a finished game's reconcile depends on that can change: its bites
/// and mappings, and its play log (#1351).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct State {
	bites: bite_match::BiteState,
	/// Its newest play-log row: more plays may hold an unmatched bite's play.
	log: Option<i64>,
}

/// Each game the worker reconciled since it started, with its [`State`] then
/// and how many of its bites did not read.
///
/// The unreadable ones have no match row, so after a restart their game is
/// reconciled again and counted afresh; between, `Done` holds the count, so a
/// pass that skips the game still reports them (#1348).
#[derive(Debug, Clone, Default)]
pub(crate) struct Done(HashMap<String, (State, usize)>);

/// What one worker pass did, in counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Pass {
	/// Games reconciled.
	pub games: usize,
	pub bites: usize,
	pub matched: usize,
	pub added: usize,
	/// Games, or day bites (GWB22), whose reconcile failed: tried again
	/// next pass. A `game-teams` setting that does not read fails the pass's
	/// day bites as one.
	pub failed: usize,
	/// Games due that this pass left for the next, past [`BATCH`].
	pub carried: usize,
	/// Bites past [`OVERDUE`] with no match, of a game fetched but not final
	/// (`failure::Step::BiteNoFinal`).
	pub no_final: usize,
	/// Bites past [`OVERDUE`] with no match, of a game never fetched
	/// (`failure::Step::BiteNeverFetched`).
	pub never_fetched: usize,
	/// Bites left out because their row does not read, over every game
	/// the worker has reconciled and every day bite due
	/// (`failure::Step::BiteUnreadable`).
	pub unreadable: usize,
	/// Bites said with no game known (GWB22) placed in a game this pass,
	/// and matched there.
	pub placed: usize,
	/// Such bites found in no game, or in several: kept, unplaced.
	pub unplaced: usize,
	/// Such bites left without a row because a game in play when they were
	/// said holds no whole final yet: due again next pass.
	pub waiting: usize,
	/// Such bites due that this pass left for the next, past [`BATCH`].
	pub days_carried: usize,
}

/// One worker pass.
///
/// The games looked at are those of the newest week home kept, and any game
/// with a bite no pass has matched since it was said or mapped (a bite that
/// reached home late, a game that left the newest scoreboard first, a
/// mapping added after, or a match made under an older `ENGINE_VERSION`,
/// redone once per bump). Each whose newest summary
/// says it is final is reconciled, unless it already was with the same
/// [`State`] (its bites, their mappings and its play log). A restart
/// reconciles again, which adds nothing unchanged.
///
/// At most [`BATCH`] due games are reconciled, oldest first; the rest are
/// counted in [`Pass::carried`] and due next pass.
///
/// A game whose reconcile fails is counted in [`Pass::failed`] and tried
/// again next pass; within the batch it does not hold up the games after it,
/// though a game failing every pass keeps its place in the batch.
///
/// A game with a bite to match that holds no final is skipped, and its bites
/// past [`OVERDUE`] are counted by why (#1347): [`Pass::no_final`] when home
/// fetched the game, [`Pass::never_fetched`] when it never did.
///
/// # Errors
/// A storage failure while choosing the games.
pub(crate) async fn pass(db: &SqlitePool, done: &mut Done, now: DateTime<Utc>) -> Result<Pass, VoiceError> {
	let as_of = now.to_rfc3339_opts(SecondsFormat::Millis, true);
	let overdue_before = (now - OVERDUE).to_rfc3339_opts(SecondsFormat::Millis, true);
	let mut due = Vec::new();
	let mut listed = Vec::new();
	let mut passed = Pass::default();
	{
		let mut conn = db.acquire().await?;
		let week = game_feed_repo::week(&mut conn, &as_of).await?.unwrap_or_default();
		let mut games: Vec<String> = week.games.into_iter().map(|game| game.id).collect();
		let to_match = bite_match::games_with_bites_to_match(&mut conn, i64::from(ENGINE_VERSION)).await?;
		for game in &to_match {
			if !games.contains(game) {
				games.push(game.clone());
			}
		}
		listed.clone_from(&games);
		for game in games {
			if !game_feed_repo::holds_final(&mut conn, &game).await? {
				if to_match.contains(&game) {
					let waiting = bite_match::unmatched_before(&mut conn, &game, &overdue_before).await?;
					if game_feed_repo::fetched_summary(&mut conn, &game).await? {
						passed.no_final += waiting;
					} else {
						passed.never_fetched += waiting;
					}
				}
				continue;
			}
			let state = State {
				bites: bite_match::bite_state(&mut conn, &game).await?,
				log: game_feed_repo::newest_play_row(&mut conn, &game).await?,
			};
			if done.0.get(&game).map(|(held, _)| *held) != Some(state) {
				due.push((game, state));
			}
		}
	}
	// R1 (#1353): at most BATCH games a pass, oldest first (ESPN's event ids
	// rise with the schedule); the rest are still due at the next tick,
	// since `Done` holds only the games reconciled.
	due.sort_by(|(a, _), (b, _)| a.cmp(b));
	passed.carried = due.len().saturating_sub(BATCH);
	due.truncate(BATCH);
	for (game, state) in due {
		let Ok(reconciled) = reconcile(db, &game, now).await else {
			passed.failed += 1;
			continue;
		};
		passed.games += 1;
		passed.bites += reconciled.bites;
		passed.matched += reconciled.matched;
		passed.added += reconciled.added;
		done.0.insert(game, (state, reconciled.unreadable));
	}
	// A game no longer listed is looked at by no pass, so what `Done` held of
	// it is let go: its unreadable bites were deleted, or it would still be
	// listed (it has a bite with no match row). So the sum is of now.
	done.0.retain(|game, _| listed.contains(game));
	passed.unreadable = done.0.values().map(|(_, unreadable)| unreadable).sum();
	place_days(db, now, &mut passed).await?;
	Ok(passed)
}

/// Where a bite said with no game known was placed (GWB22).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Placement {
	/// In this game, the one in play when it was said (or the one of several
	/// with a followed team).
	In(String),
	/// In none, and why.
	Unplaced(Reason),
	/// Not yet: a game in play then holds no whole final.
	Waits,
}

/// What placing one day bite did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placed {
	/// Placed and matched: whether a row was added, and whether its match
	/// is a play.
	In { added: bool, matched: bool },
	/// Unplaced: whether a row was added.
	Unplaced { added: bool },
	/// Waiting on a final; no row.
	Waits,
}

/// Place and match the bites said with no game known that are due
/// (paulgsc/some-ui#3721, GWB22), at most [`BATCH`] a pass, oldest first,
/// the rest counted in [`Pass::days_carried`] (R1).
///
/// The `game-teams` setting is read once, as of this pass: a later change
/// places nothing again until an engine bump. One that does not read leaves
/// every day bite due, said at error and counted in [`Pass::failed`].
///
/// # Errors
/// A storage failure while listing them.
async fn place_days(db: &SqlitePool, now: DateTime<Utc>, passed: &mut Pass) -> Result<(), VoiceError> {
	let mut due = {
		let mut conn = db.acquire().await?;
		bite_match::day_bites_to_place(&mut conn, i64::from(ENGINE_VERSION)).await?
	};
	passed.unreadable += due.unreadable;
	if due.read.is_empty() {
		return Ok(());
	}
	let teams = match settings::read::<GameTeams>(db).await {
		Ok(standing) => standing.value.teams,
		Err(err) => {
			error!(error = %err, "bite reconciler: the game-teams setting does not read; day bites wait");
			passed.failed += 1;
			return Ok(());
		}
	};
	passed.days_carried = due.read.len().saturating_sub(BATCH);
	due.read.truncate(BATCH);
	for bite in &due.read {
		match place_one(db, bite, &teams, now).await {
			Ok(Placed::In { added, matched }) => {
				passed.placed += 1;
				passed.added += usize::from(added);
				passed.matched += usize::from(matched);
			}
			Ok(Placed::Unplaced { added }) => {
				passed.unplaced += 1;
				passed.added += usize::from(added);
			}
			Ok(Placed::Waits) => passed.waiting += 1,
			Err(_) => passed.failed += 1,
		}
	}
	Ok(())
}

/// Place `bite`, said with no game known, by when it was said on home's
/// clock, and match it in the game it is placed in exactly as a bite of that
/// game is matched ([`match_one`]); or keep it unplaced, with why.
///
/// An unplaced row records the whole play log's newest row as `log_row`,
/// read before the games are, so a play kept between the reads lists it
/// again rather than being claimed by it (R2). A placed one records its
/// game's, as [`reconcile`] does.
async fn place_one(db: &SqlitePool, bite: &GameBite, teams: &Teams, now: DateTime<Utc>) -> Result<Placed, VoiceError> {
	let mut conn = db.acquire().await?;
	let newest = game_feed_repo::newest_row(&mut conn).await?;
	let found = match started_at_home(bite) {
		Some(at) => place(&mut conn, at, teams).await?,
		None => Placement::Unplaced(Reason::NoGameInPlay),
	};
	let (matched, missed_the_window) = match found {
		Placement::Waits => return Ok(Placed::Waits),
		Placement::Unplaced(reason) => (
			Match {
				scenario: bite.scenario().map(str::to_owned),
				play: None,
				method: if bite.scenario().is_some() { Method::Unmatched } else { Method::NoScenario },
				gap_seconds: None,
				engine_version: i64::from(ENGINE_VERSION),
				log_row: newest,
				placed_in: None,
				reason: Some(reason),
			},
			false,
		),
		Placement::In(game) => {
			let log_row = game_feed_repo::newest_play_row(&mut conn, &game).await?;
			let log = game_feed_repo::game_log(&mut conn, &game).await?;
			let (matched, missed) = match_one(&mut conn, &game, bite, &log, log_row, now).await?;
			(Match { placed_in: Some(game), ..matched }, missed)
		}
	};
	let stamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
	let (added, _) = record(&mut conn, bite, &matched, missed_the_window, &stamp).await?;
	Ok(if matched.reason.is_some() {
		Placed::Unplaced { added }
	} else {
		Placed::In {
			added,
			matched: matches!(matched.method, Method::Nearest | Method::Next),
		}
	})
}

/// Which game, of any day, was in play at `at` on home's clock (GWB22).
///
/// The candidates are the games of the week home's newest scoreboard by
/// `at` lists (`game_feed_repo::week`, as [`game_at`] reads it). A game was
/// in play when it had kicked off by `at` and its last kept play (ESPN's
/// wallclock) was no more than [`WINDOW`] before it: each game's plays read
/// by `game_feed_play_by_game`, a few hundred rows, about 16 games a week.
/// The bite's day and time zone are only hints, never read here.
///
/// If a game in play then holds no whole final, the bite waits, as a bite
/// of that game would. Of one game in play, it is placed there; of several,
/// only in the one with a team `teams` names, if exactly one has; else it
/// is unplaced. Never a guess.
async fn place(conn: &mut SqliteConnection, at: DateTime<Utc>, teams: &Teams) -> Result<Placement, VoiceError> {
	let as_of = at.to_rfc3339_opts(SecondsFormat::Millis, true);
	let week = game_feed_repo::week(conn, &as_of).await?.unwrap_or_default();
	let mut in_play = Vec::new();
	for game in week.games {
		if game.kickoff.is_none_or(|kickoff| kickoff > at) {
			continue;
		}
		let mut last: Option<DateTime<Utc>> = None;
		for wallclock in game_feed_repo::wallclocks(conn, &game.id).await? {
			// ESPN's text: one that does not read says nothing of when the
			// game was, never an error (as `scenario_engine` reads it).
			if let Ok(played) = DateTime::parse_from_rfc3339(&wallclock) {
				last = last.max(Some(played.with_timezone(&Utc)));
			}
		}
		if last.is_some_and(|last| at <= last + WINDOW) {
			in_play.push(game);
		}
	}
	for game in &in_play {
		if !game_feed_repo::holds_final(conn, &game.id).await? {
			return Ok(Placement::Waits);
		}
	}
	Ok(match in_play.as_slice() {
		[] => Placement::Unplaced(Reason::NoGameInPlay),
		[one] => Placement::In(one.id.clone()),
		several => {
			let followed: Vec<_> = several
				.iter()
				.filter(|game| !teams.is_empty() && teams.follows(game.home.team.as_deref(), game.away.team.as_deref()))
				.collect();
			match followed.as_slice() {
				[one] => Placement::In(one.id.clone()),
				_ => Placement::Unplaced(Reason::SeveralInPlay),
			}
		}
	})
}

/// Add `matched` as `bite`'s newest match unless it already is, and count
/// a miss on the phone's own clock once, when its verdict is new (C1844,
/// #1355). Returns whether a row was added and whether it was so counted.
///
/// The bite's offset is never measured later, so such a miss is an event,
/// not a level that could clear. An engine bump adds the row again, and
/// counts it again; a log that grew past an `unmatched` row adds one with a
/// newer `log_row` (#1353, R2) but the same miss, which is not counted
/// again. A day bite (GWB22) placed in the same game is the same miss too.
async fn record(conn: &mut SqliteConnection, bite: &GameBite, matched: &Match, missed_the_window: bool, stamp: &str) -> Result<(bool, bool), VoiceError> {
	// `add_match` checks the newest match, then inserts: IMMEDIATE takes
	// the write lock before the check, so no other writer lands between
	// them and the upgrade cannot fail as busy.
	let mut tx = sqlx::Connection::begin_with(&mut *conn, "BEGIN IMMEDIATE").await?;
	let before = bite_match::newest_match(&mut tx, &bite.subject, &bite.note_id).await?;
	let added = bite_match::add_match(&mut tx, &bite.subject, &bite.note_id, matched, stamp).await?;
	tx.commit().await?;
	let same_miss = before.is_some_and(|before| {
		Match {
			log_row: matched.log_row,
			..before
		} == *matched
	});
	let counted = added && !same_miss && missed_the_window && bite.bite.offset.is_none();
	if counted {
		Failure::alone(Step::BiteUnmeasuredClock, &"a bite said without the live connection missed its play's window");
	}
	Ok((added, counted))
}

/// When `bite` started, on home's clock: the phone's time plus home's clock
/// minus the phone's, when the live connection measured it. With none
/// measured the phone's clock is taken as exact, and the window is not
/// widened for it (C1844, #1355): a wider one would match more bites to the
/// wrong play. One that so misses its play's window is counted once, when
/// that verdict is new (`failure::Step::BiteUnmeasuredClock`).
fn started_at_home(bite: &GameBite) -> Option<DateTime<Utc>> {
	let phone = DateTime::parse_from_rfc3339(&bite.bite.started).ok()?.with_timezone(&Utc);
	Some(phone + TimeDelta::milliseconds(bite.bite.offset.unwrap_or(0)))
}

/// Match every bite of `game` to its play, as of `now`, adding a
/// `bite_match` row for each bite whose match is new or changed.
///
/// The worker's pass is its only caller outside tests: after the game is
/// final, again when its bites or their mappings change, and after a
/// restart.
///
/// # Errors
/// Any storage failure. A pass that fails part way has added the rows it
/// added; the next pass carries on from them.
pub(crate) async fn reconcile(db: &SqlitePool, game: &str, now: DateTime<Utc>) -> Result<Reconciled, VoiceError> {
	let mut conn = db.acquire().await?;
	let bite_match::Bites { read: bites, unreadable } = bite_match::bites_of_game(&mut conn, game).await?;
	// The row first: a play the feed commits between the two reads is then
	// in the log but past the row, so it lists the game again rather than
	// an `unmatched` row claiming plays its log never reached.
	let log_row = game_feed_repo::newest_play_row(&mut conn, game).await?;
	let log = game_feed_repo::game_log(&mut conn, game).await?;
	let stamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
	let mut done = Reconciled {
		bites: bites.len(),
		unreadable,
		..Reconciled::default()
	};
	for bite in &bites {
		let (matched, missed_the_window) = match_one(&mut conn, game, bite, &log, log_row, now).await?;
		done.matched += usize::from(matches!(matched.method, Method::Nearest | Method::Next));
		let (added, counted) = record(&mut conn, bite, &matched, missed_the_window, &stamp).await?;
		done.added += usize::from(added);
		done.unmeasured += usize::from(counted);
	}
	Ok(done)
}

/// `bite`'s match against `log`, which holds every row up to `log_row`, and
/// whether it is `unmatched` because no play its rule accepts fell within
/// [`WINDOW`] of it (not for a scenario or a time home could not read, or a
/// game it held no view of). An `unmatched` one records `log_row`, so its game
/// is listed again only once the log passes it (#1353, R2).
async fn match_one(
	conn: &mut sqlx::SqliteConnection,
	game_id: &str,
	bite: &GameBite,
	log: &[nfl_feed::log::Entry],
	log_row: Option<i64>,
	now: DateTime<Utc>,
) -> Result<(Match, bool), VoiceError> {
	let engine_version = i64::from(ENGINE_VERSION);
	let unmatched = |scenario: Option<&str>, method| Match {
		scenario: scenario.map(str::to_owned),
		play: None,
		method,
		gap_seconds: None,
		engine_version,
		log_row: (method == Method::Unmatched).then_some(log_row).flatten(),
		placed_in: None,
		reason: None,
	};
	let Some(named) = bite.scenario() else {
		return Ok((unmatched(None, Method::NoScenario), false));
	};
	// A scenario home's set does not hold (said under a newer set) has no
	// rule here to match it by: kept, unmatched.
	let (Some(scenario), Some(at)) = (Scenario::from_id(named), started_at_home(bite)) else {
		return Ok((unmatched(Some(named), Method::Unmatched), false));
	};
	if !about_a_play(scenario) {
		return Ok((unmatched(Some(named), Method::NotAPlay), false));
	}
	let Some(game) = game_at(conn, game_id, at).await? else {
		return Ok((unmatched(Some(named), Method::Unmatched), false));
	};
	// Only an offer can be of the snap to come. The offer the bite took was
	// on home's screen at its start, or, if the phone had not yet heard that
	// home moved on, up to LAG before; the engine, replayed then, says
	// whether it was of the snap to come (BM5).
	// Whether the offer was stale on the phone: home, knowing the snap to
	// come, offered the scenario neither when the bite started nor LAG
	// before. Without a situation home could not say, and the moment's
	// direction stands.
	let mut stale = false;
	let (said, offered) = if bite.bite.how == voice_repo::How::Offered {
		let earlier = at - LAG;
		let now_on = on_offer(&game, log, at, scenario);
		let then = match game_at(conn, game_id, earlier).await? {
			Some(before) if !now_on && on_offer(&before, log, earlier, scenario) => (before, earlier),
			before => {
				stale = !now_on && game.situation.is_some() && before.is_some_and(|before| before.situation.is_some());
				(game.clone(), at)
			}
		};
		(offered_said(&then.0, log, then.1, scenario), then.1)
	} else if bite.bite.how == voice_repo::How::JustHappened {
		(Said::After, at)
	} else {
		// Picked from the whole set, or said first and mapped later: nothing
		// says which side of its play it was said on.
		(Said::Either, at)
	};
	// A stale offer's snap is already in home's log: it is the nearest at or
	// before, never one ahead (#3040's earlier behaviour).
	let said = if stale { Said::After } else { said };
	let found = its_play(&game, log, now, scenario, said, at, offered, WINDOW).map(|found| (said, found));
	Ok(match found {
		Some((said, (was, gap))) => (
			Match {
				scenario: Some(named.to_owned()),
				// `next` whenever the bite was said ahead of its play: by its offer,
				// or a bite not tied to one whose nearer play came after it.
				method: if was.at > at || matches!(said, Said::BeforeTheSnap | Said::BeforeTheDrive | Said::BeforeTheKickoff) {
					Method::Next
				} else {
					Method::Nearest
				},
				play: Some(was.play_id),
				gap_seconds: Some(gap),
				engine_version,
				log_row: None,
				placed_in: None,
				reason: None,
			},
			false,
		),
		None => (unmatched(Some(named), Method::Unmatched), true),
	})
}

/// What became of a proposed scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Proposal {
	/// Accepted: the bite's newest mapping.
	Mapped,
	/// Not a scenario of home's set.
	NotInSet,
	/// The engine, replayed at the bite's time, says it could not have been
	/// happening then.
	CouldNotHaveBeen,
	/// The bite was not said first, or the owner picked its scenario after
	/// speaking: only a bite left for later is mapped.
	NotLeftForLater,
	/// No bite of that game with that id reads: none has it, or its row does
	/// not read back (#1348; the reconciler counts that one as `unreadable`).
	NoSuchBite,
}

/// Check a scenario the shot writer (GWB9) proposes for a bite said first,
/// and keep it as a `bite_mapping` row only if it passes.
///
/// It passes when the bite was said first and left for later, the scenario
/// is in home's set, and replaying the engine at the bite's time on home's
/// clock says it could have been happening then (`could_be`). The owner's
/// UTC offset is not kept with a bite, so the replay reads the day in UTC;
/// only Full mode's 8 AM pregame window depends on it.
///
/// # Errors
/// Any storage failure.
#[cfg_attr(
	not(test),
	expect(
		dead_code,
		reason = "GWB9's shot writer is its first caller; until then some-ui's assurance ledger holds its rule by this module's tests"
	)
)]
pub(crate) async fn propose(db: &SqlitePool, game: &str, subject: &str, note_id: &str, scenario_id: &str, now: DateTime<Utc>) -> Result<Proposal, VoiceError> {
	let mut conn = db.acquire().await?;
	let bites = bite_match::bites_of_game(&mut conn, game).await?.read;
	let Some(bite) = bites.iter().find(|bite| bite.subject == subject && bite.note_id == note_id) else {
		return Ok(Proposal::NoSuchBite);
	};
	if bite.bite.how != voice_repo::How::SaidFirst || bite.bite.scenario.is_some() {
		return Ok(Proposal::NotLeftForLater);
	}
	let Some(scenario) = Scenario::from_id(scenario_id) else {
		return Ok(Proposal::NotInSet);
	};
	let Some(at) = started_at_home(bite) else {
		return Ok(Proposal::CouldNotHaveBeen);
	};
	let Some(engine_game) = game_at(&mut conn, game, at).await? else {
		return Ok(Proposal::CouldNotHaveBeen);
	};
	let log = game_feed_repo::game_log(&mut conn, game).await?;
	let watching = if bite.bite.watching { Watching::Watched } else { Watching::Skipped };
	if !could_be(&engine_game, &log, at.fixed_offset(), watching).contains(&scenario) {
		return Ok(Proposal::CouldNotHaveBeen);
	}
	let mapping = Mapping {
		scenario: scenario.id().to_owned(),
		proposed_by: "shot-writer",
		catalog_version: i64::from(CATALOG_VERSION),
		engine_version: i64::from(ENGINE_VERSION),
	};
	bite_match::add_mapping(&mut conn, subject, note_id, &mapping, &now.to_rfc3339_opts(SecondsFormat::Millis, true)).await?;
	Ok(Proposal::Mapped)
}

#[cfg(test)]
mod tests {
	use super::{hold_open, pass, propose, reconcile, Done, Pass, Proposal, Reconciled, BATCH, OVERDUE};
	use crate::failure::{self, held, Step};
	use admin_setting_repo::SetBy;
	use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
	use game_feed_repo::{Fetched, Response};
	use metrics_util::debugging::DebuggingRecorder;
	use nfl_feed::summary::Play;
	use scenario_engine::ENGINE_VERSION;
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use voice_repo::bite_match;
	use voice_repo::bite_match::{newest_match, Match, Method, Reason};
	use voice_repo::VoiceError;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const FINAL: &[u8] = include_bytes!("../../../../crates/nfl_feed/testdata/summary-401873010-final.json");
	const GAME: &str = "401873010";
	const SUBJECT: &str = "s";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	fn at(time: &str) -> DateTime<Utc> {
		DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc)
	}

	fn plays() -> Vec<Play> {
		nfl_feed::summary::parse(FINAL).unwrap().plays
	}

	fn wall(play: &Play) -> DateTime<Utc> {
		at(play.wallclock.as_deref().unwrap())
	}

	/// The week, with the recorded game in it (SF reads it wanting neither).
	fn board() -> Vec<u8> {
		let side = |home_away: &str, team: &str| json!({ "homeAway": home_away, "team": { "abbreviation": team }, "score": "0" });
		json!({
			"season": { "year": 2026, "type": 2 }, "week": { "number": 8 },
			"events": [{
				"id": GAME, "date": "2026-10-23T00:15Z", "shortName": "NE @ CHI",
				"status": { "type": { "state": "pre", "completed": false } },
				"competitions": [{ "competitors": [side("home", "CHI"), side("away", "NE")] }],
			}],
		})
		.to_string()
		.into_bytes()
	}

	/// The summary as ESPN served it live once `upto` had happened.
	fn live_through(upto: &Play) -> Vec<u8> {
		let sequence = upto.sequence.unwrap();
		let mut page: Value = serde_json::from_slice(FINAL).unwrap();
		for drive in page["drives"]["previous"].as_array_mut().unwrap() {
			drive["plays"].as_array_mut().unwrap().retain(|play| {
				play["sequenceNumber"]
					.as_str()
					.and_then(|n| n.parse::<i64>().ok())
					.or_else(|| play["sequenceNumber"].as_i64())
					.is_some_and(|n| n <= sequence)
			});
		}
		// The team with the ball for the snap after `upto`, as ESPN marks it.
		let all = plays();
		let next = all.iter().skip_while(|p| p.id != upto.id).nth(1).and_then(|p| p.possession.clone());
		let competition = &mut page["header"]["competitions"][0];
		competition["status"]["type"]["state"] = json!("in");
		competition["status"]["type"]["completed"] = json!(false);
		for side in competition["competitors"].as_array_mut().unwrap() {
			let team = side["team"]["abbreviation"].as_str().map(str::to_owned);
			side["possession"] = json!(team.is_some() && team == next);
		}
		page.to_string().into_bytes()
	}

	async fn keep(db: &SqlitePool, fetched: Fetched<'_>, body: &[u8], fetched_at: DateTime<Utc>) {
		let fetched_at = fetched_at.to_rfc3339_opts(SecondsFormat::Millis, true);
		let mut tx = db.begin_with("BEGIN IMMEDIATE").await.unwrap();
		let response = Response {
			fetched,
			url: "https://site.api.espn.com/apis/site/v2/sports/football/nfl/",
			fetched_at: &fetched_at,
			status: 200,
			body,
		};
		game_feed_repo::keep(&mut tx, &response).await.unwrap();
		tx.commit().await.unwrap();
	}

	/// The recorded game kept as home would have: the week before kickoff,
	/// the summary 5 s after `third_long`, and the final.
	async fn kept_game(db: &SqlitePool, third_long: &Play) {
		let plays = plays();
		keep(db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
		keep(db, Fetched::Summary(GAME), &live_through(third_long), wall(third_long) + TimeDelta::seconds(5)).await;
		keep(db, Fetched::Summary(GAME), FINAL, wall(plays.last().unwrap()) + TimeDelta::minutes(5)).await;
	}

	/// A bite said `how` about `scenario`, started at `started` on the phone's
	/// clock, with home's clock `offset_ms` ahead of it.
	async fn bite(db: &SqlitePool, note: &str, scenario: Option<&str>, how: &str, started: DateTime<Utc>, offset_ms: Option<i64>) {
		bite_on(db, GAME, note, scenario, how, started, offset_ms).await;
	}

	/// [`bite`], on `game`.
	async fn bite_on(db: &SqlitePool, game: &str, note: &str, scenario: Option<&str>, how: &str, started: DateTime<Utc>, offset_ms: Option<i64>) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'game', ?3, ?2, 'audio/webm', 1, 's', 'now')",
		)
		.bind(SUBJECT)
		.bind(note)
		.bind(game)
		.execute(db)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO game_bite (subject_id, note_id, scenario_id, how, live_strip, watching, started_at, clock_offset_ms, mode, catalog_version)
			 VALUES (?1, ?2, ?3, ?4, '', 1, ?5, ?6, 'standard', 1)",
		)
		.bind(SUBJECT)
		.bind(note)
		.bind(scenario)
		.bind(how)
		.bind(started.to_rfc3339_opts(SecondsFormat::Millis, true))
		.bind(offset_ms)
		.execute(db)
		.await
		.unwrap();
	}

	fn third_long(plays: &[Play]) -> Play {
		plays
			.iter()
			.find(|p| p.down == Some(3) && p.distance.is_some_and(|d| d >= 7) && p.play_type.as_deref() == Some("Pass Incompletion"))
			.unwrap()
			.clone()
	}

	async fn matched(db: &SqlitePool, note: &str) -> (Method, Option<String>, Option<i64>) {
		let mut conn = db.acquire().await.unwrap();
		let held = newest_match(&mut conn, SUBJECT, note).await.unwrap().unwrap();
		(held.method, held.play, held.gap_seconds)
	}

	#[tokio::test]
	async fn each_bite_is_matched_to_its_play_or_marked_and_kept() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		bite(&db, "on-time", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		// The phone's clock a minute fast: home's is 60 s behind it.
		bite(&db, "fast-phone", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(90), Some(-60_000)).await;
		bite(&db, "too-late", Some("in.third-long"), "just-happened", t + TimeDelta::minutes(30), None).await;
		bite(&db, "pregame", Some("pre.weather"), "offered", at("2026-10-22T23:30:00Z"), None).await;
		bite(&db, "left-for-later", None, "said-first", t + TimeDelta::seconds(10), Some(0)).await;
		bite(&db, "newer-set", Some("in.something-new"), "every-scenario", t, None).await;

		let now = wall(plays.last().unwrap()) + TimeDelta::minutes(10);
		let done = reconcile(&db, GAME, now).await.unwrap();
		// `too-late`, unmeasured and outside the window, is the one counted:
		// home cannot tell a late bite from a slow phone (#1355).
		assert_eq!(
			done,
			Reconciled {
				bites: 6,
				matched: 2,
				added: 6,
				unmeasured: 1,
				unreadable: 0
			}
		);
		assert_eq!(matched(&db, "on-time").await, (Method::Nearest, Some(play.id.clone()), Some(30)));
		assert_eq!(matched(&db, "fast-phone").await, (Method::Nearest, Some(play.id.clone()), Some(30)));
		assert_eq!(matched(&db, "pregame").await, (Method::NotAPlay, None, None));
		assert_eq!(matched(&db, "left-for-later").await, (Method::NoScenario, None, None));
		assert_eq!(matched(&db, "newer-set").await, (Method::Unmatched, None, None));
		let (late, ..) = matched(&db, "too-late").await;
		assert_eq!(late, Method::Unmatched, "no third and long within the window: kept, marked");

		let again = reconcile(&db, GAME, now + TimeDelta::hours(1)).await.unwrap();
		assert_eq!(again.added, 0, "a pass that changes nothing adds nothing");
	}

	/// BM5 (#3040): a bite said on the offer of a third and long, before its
	/// snap, is matched to that snap, the gap negative; a bite on the same
	/// play said after it, from "just happened", still looks back to it.
	#[tokio::test]
	async fn a_bite_on_the_snap_to_come_is_matched_to_that_snap() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let before = &plays[plays.iter().position(|p| p.id == play.id).unwrap() - 1];
		// Home had the play before it when the owner started talking.
		keep(&db, Fetched::Summary(GAME), &live_through(before), wall(before) + TimeDelta::seconds(5)).await;
		kept_game(&db, &play).await;
		let t = wall(&play);
		let ahead = t - TimeDelta::seconds(20);
		assert!(ahead > wall(before) + TimeDelta::seconds(5), "the bite starts after home saw the play before");
		bite(&db, "before-the-snap", Some("in.third-long"), "offered", ahead, Some(0)).await;
		bite(&db, "after-it", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(15), Some(0)).await;
		// Picked from the whole set before the snap: not tied to an offer, so
		// it takes the nearer play either side, the snap 20 s after it.
		bite(&db, "from-the-set", Some("in.third-long"), "every-scenario", ahead, Some(0)).await;

		let now = wall(plays.last().unwrap()) + TimeDelta::minutes(10);
		let done = reconcile(&db, GAME, now).await.unwrap();
		assert_eq!((done.bites, done.matched), (3, 3));
		assert_eq!(matched(&db, "before-the-snap").await, (Method::Next, Some(play.id.clone()), Some(-20)));
		assert_eq!(matched(&db, "after-it").await, (Method::Nearest, Some(play.id.clone()), Some(15)));
		assert_eq!(matched(&db, "from-the-set").await, (Method::Next, Some(play.id.clone()), Some(-20)));
	}

	/// BM5: the phone heard of the snap a moment after home did, so the owner
	/// took the third and long offer 2 s after home had moved on. The offer was
	/// on home's screen LAG before the bite, so the bite is about that snap.
	#[tokio::test]
	async fn a_bite_on_an_offer_home_just_moved_on_from_is_about_its_snap() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let before = &plays[plays.iter().position(|p| p.id == play.id).unwrap() - 1];
		keep(&db, Fetched::Summary(GAME), &live_through(before), wall(before) + TimeDelta::seconds(5)).await;
		kept_game(&db, &play).await;
		let t = wall(&play);
		// Home saw the snap at t + 5 s.
		bite(&db, "phone-behind", Some("in.third-long"), "offered", t + TimeDelta::seconds(7), Some(0)).await;
		// Long after home moved on, on a phone that never heard: home offered
		// no third and long then, so it is the one just gone, 40 s before.
		bite(&db, "stale", Some("in.third-long"), "offered", t + TimeDelta::seconds(40), Some(0)).await;
		let now = wall(plays.last().unwrap()) + TimeDelta::minutes(10);
		reconcile(&db, GAME, now).await.unwrap();
		assert_eq!(matched(&db, "phone-behind").await, (Method::Next, Some(play.id.clone()), Some(7)));
		assert_eq!(matched(&db, "stale").await, (Method::Nearest, Some(play.id.clone()), Some(40)));
	}

	/// A bite matched under an older engine is matched again once, by the
	/// worker, whatever week it was in: a rule change reaches every bite.
	#[tokio::test]
	async fn a_bite_matched_under_an_older_engine_is_matched_again_once() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		bite(&db, "old", Some("in.third-long"), "just-happened", wall(&play) + TimeDelta::seconds(30), Some(0)).await;
		let older = scenario_engine::ENGINE_VERSION - 1;
		sqlx::query(
			"INSERT INTO bite_match (subject_id, note_id, scenario_id, play_id, method, gap_seconds, engine_version, matched_at)
			 VALUES (?1, 'old', 'in.third-long', NULL, 'unmatched', NULL, ?2, '2026-10-23T05:00:00.000Z')",
		)
		.bind(SUBJECT)
		.bind(older)
		.execute(&db)
		.await
		.unwrap();
		// The next week: the game is no longer on the newest scoreboard.
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let next_week = json!({ "season": { "year": 2026, "type": 2 }, "week": { "number": 9 }, "events": [] }).to_string();
		keep(&db, Fetched::Scoreboard, next_week.as_bytes(), end + TimeDelta::days(3)).await;
		let later = end + TimeDelta::days(3) + TimeDelta::minutes(1);
		let mut done = Done::default();
		let first = pass(&db, &mut done, later).await.unwrap();
		assert_eq!((first.games, first.added), (1, 1), "found by its old match");
		assert_eq!(matched(&db, "old").await, (Method::Nearest, Some(play.id.clone()), Some(30)));
		assert_eq!(pass(&db, &mut Done::default(), later).await.unwrap(), Pass::default(), "once: a restart finds nothing left");
	}

	#[tokio::test]
	async fn a_proposal_is_kept_only_if_it_could_have_been_happening() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		bite(&db, "later", None, "said-first", t + TimeDelta::seconds(20), Some(0)).await;
		bite(&db, "picked", Some("in.sack"), "said-first", t + TimeDelta::seconds(20), Some(0)).await;
		let now = wall(plays.last().unwrap()) + TimeDelta::minutes(10);
		let ask = |note: &'static str, scenario: &'static str| propose(&db, GAME, SUBJECT, note, scenario, now);

		assert_eq!(ask("later", "in.made-up").await.unwrap(), Proposal::NotInSet);
		assert_eq!(ask("later", "post.result").await.unwrap(), Proposal::CouldNotHaveBeen);
		assert_eq!(ask("picked", "in.third-long").await.unwrap(), Proposal::NotLeftForLater);
		assert_eq!(ask("nobody", "in.third-long").await.unwrap(), Proposal::NoSuchBite);
		let mappings = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM bite_mapping").fetch_one(&db);
		assert_eq!(mappings().await.unwrap(), 0, "a refused proposal adds nothing");

		assert_eq!(ask("later", "in.third-long").await.unwrap(), Proposal::Mapped);
		assert_eq!(mappings().await.unwrap(), 1);
		reconcile(&db, GAME, now).await.unwrap();
		assert_eq!(matched(&db, "later").await, (Method::Nearest, Some(play.id.clone()), Some(20)), "matched under its mapping");
	}

	#[tokio::test]
	async fn the_worker_reconciles_a_final_game_again_only_when_it_has_new_bites() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let t = wall(&play);
		keep(&db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
		keep(&db, Fetched::Summary(GAME), &live_through(&play), t + TimeDelta::seconds(5)).await;
		bite(&db, "first", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		let mut done = Done::default();
		assert_eq!(pass(&db, &mut done, t + TimeDelta::minutes(1)).await.unwrap(), Pass::default(), "not final yet");

		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		keep(&db, Fetched::Summary(GAME), FINAL, end).await;
		let first = pass(&db, &mut done, end).await.unwrap();
		assert_eq!(
			first,
			Pass {
				games: 1,
				bites: 1,
				matched: 1,
				added: 1,
				failed: 0,
				..Pass::default()
			}
		);
		assert_eq!(pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap(), Pass::default(), "nothing new");

		bite(&db, "after", Some("post.result"), "offered", end + TimeDelta::minutes(2), None).await;
		let again = pass(&db, &mut done, end + TimeDelta::minutes(20)).await.unwrap();
		assert_eq!(
			again,
			Pass {
				games: 1,
				bites: 2,
				matched: 1,
				added: 1,
				failed: 0,
				..Pass::default()
			},
			"only the new bite adds a row"
		);
		assert_eq!(matched(&db, "after").await, (Method::NotAPlay, None, None));
	}

	/// #1347: a bite whose game home holds no final is skipped every pass, so
	/// once it has waited past `OVERDUE` it is counted, by why.
	#[tokio::test]
	async fn a_bite_waiting_on_a_final_that_never_came_is_counted_by_why() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let t = wall(&play);
		keep(&db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
		// Home saw the game live, then never kept its final.
		keep(&db, Fetched::Summary(GAME), &live_through(&play), t + TimeDelta::seconds(5)).await;
		bite(&db, "live", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		// A game the feed never fetched: one it does not follow, or a wrong ref.
		bite_on(&db, "401873999", "elsewhere", Some("in.third-long"), "just-happened", t, Some(0)).await;

		let mut done = Done::default();
		let soon = pass(&db, &mut done, t + OVERDUE).await.unwrap();
		assert_eq!((soon.no_final, soon.never_fetched, soon.games), (0, 0, 0), "not yet overdue: {soon:?}");

		let late = pass(&db, &mut done, t + OVERDUE + TimeDelta::minutes(1)).await.unwrap();
		assert_eq!((late.no_final, late.never_fetched, late.games), (1, 1, 0), "{late:?}");
		assert_eq!(
			pass(&db, &mut done, t + OVERDUE + TimeDelta::minutes(11)).await.unwrap(),
			late,
			"a level, met again each pass"
		);

		// The final arrives: its bite is matched and no longer counted.
		keep(&db, Fetched::Summary(GAME), FINAL, t + OVERDUE + TimeDelta::minutes(15)).await;
		let after = pass(&db, &mut done, t + OVERDUE + TimeDelta::minutes(20)).await.unwrap();
		assert_eq!((after.no_final, after.never_fetched, after.games, after.added), (0, 1, 1, 1), "{after:?}");
	}

	/// #1347: each count reaches its own step, a failed pass leaves both,
	/// and a pass with none clears them.
	#[test]
	fn the_waiting_bites_are_held_open_by_why() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		metrics::with_local_recorder(&recorder, || {
			hold_open(&Ok(Pass {
				no_final: 2,
				never_fetched: 3,
				unreadable: 4,
				failed: 5,
				..Pass::default()
			}));
		});
		let seen = held::seen(&snapshotter);
		assert_eq!((seen.open(Step::BiteNoFinal), seen.open(Step::BiteNeverFetched)), (Some(2.0), Some(3.0)));
		assert_eq!((seen.open(Step::BiteUnreadable), seen.open(Step::BiteGameFailed)), (Some(4.0), Some(5.0)));

		metrics::with_local_recorder(&recorder, || {
			failure::open(Step::BiteNoFinal, 2);
			failure::open(Step::BiteNeverFetched, 3);
			hold_open(&Err(VoiceError::Unreadable));
		});
		let seen = held::seen(&snapshotter);
		assert_eq!(
			(seen.open(Step::BiteNoFinal), seen.open(Step::BiteNeverFetched)),
			(Some(2.0), Some(3.0)),
			"a failed pass leaves them"
		);

		metrics::with_local_recorder(&recorder, || {
			failure::open(Step::BiteNoFinal, 2);
			failure::open(Step::BiteNeverFetched, 3);
			hold_open(&Ok(Pass::default()));
		});
		let seen = held::seen(&snapshotter);
		assert_eq!((seen.open(Step::BiteNoFinal), seen.open(Step::BiteNeverFetched)), (Some(0.0), Some(0.0)));
	}

	/// #1355, C1844: a bite with no measured clock offset is read on the
	/// phone's own clock, the window not widened for it. One that so misses
	/// its play's window is counted once, when its row is added; one that
	/// matches, one measured, and one unmatched for another reason are not.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_bite_that_missed_its_window_on_an_unmeasured_clock_is_counted_once() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		// The phone's clock three minutes slow, and never measured.
		bite(
			&db,
			"slow",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30) - TimeDelta::minutes(3),
			None,
		)
		.await;
		bite(&db, "right", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), None).await;
		bite(
			&db,
			"measured",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30) - TimeDelta::minutes(3),
			Some(0),
		)
		.await;
		// Unmatched, but by a scenario home's set does not hold, not its clock.
		bite(&db, "newer-set", Some("in.not-in-this-set"), "just-happened", t, None).await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let first = metrics::with_local_recorder(&recorder, || {
			tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(reconcile(&db, GAME, end)))
		})
		.unwrap();
		assert_eq!(matched(&db, "slow").await.0, Method::Unmatched);
		assert_eq!(matched(&db, "right").await.0, Method::Nearest);
		assert_eq!(matched(&db, "newer-set").await.0, Method::Unmatched);
		assert_eq!(first.unmeasured, 1, "{first:?}");
		assert_eq!(held::seen(&snapshotter).counted(Step::BiteUnmeasuredClock), Some(1));
		let again = reconcile(&db, GAME, end).await.unwrap();
		assert_eq!((again.added, again.unmeasured), (0, 0), "counted once, not each pass");
	}

	/// #1355 with #1353's R2: an unmeasured miss whose game's log grows gets a
	/// row with the newer `log_row`, but it is the same miss, so it is not
	/// counted again.
	#[tokio::test(flavor = "multi_thread")]
	async fn an_unmeasured_miss_is_not_counted_again_when_its_log_grows() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		bite(
			&db,
			"slow",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30) - TimeDelta::minutes(3),
			None,
		)
		.await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		assert_eq!(reconcile(&db, GAME, end).await.unwrap().unmeasured, 1);
		// ESPN revises a play: the log grows past the miss's row.
		let mut revised: Value = serde_json::from_slice(FINAL).unwrap();
		revised["drives"]["previous"][0]["plays"][0]["text"] = json!("A revised play.");
		keep(&db, Fetched::Summary(GAME), revised.to_string().as_bytes(), end + TimeDelta::minutes(30)).await;
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let grown = metrics::with_local_recorder(&recorder, || {
			tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(reconcile(&db, GAME, end + TimeDelta::minutes(40))))
		})
		.unwrap();
		assert_eq!((grown.added, grown.unmeasured), (1, 0), "a newer row, the same miss: {grown:?}");
		assert_eq!(matched(&db, "slow").await.0, Method::Unmatched, "still a miss, not a match");
		assert_eq!(held::seen(&snapshotter).counted(Step::BiteUnmeasuredClock), None);
	}

	/// The same, for a miss recorded before #1353: its row has no `log_row`,
	/// so the first pass after the deploy adds one with it, the same miss,
	/// and does not count it again.
	#[tokio::test(flavor = "multi_thread")]
	async fn an_unmeasured_miss_recorded_before_log_rows_is_not_counted_again() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		bite(
			&db,
			"slow",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30) - TimeDelta::minutes(3),
			None,
		)
		.await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		assert_eq!(reconcile(&db, GAME, end).await.unwrap().unmeasured, 1);
		// The row as a build before #1353 wrote it: the same miss, no log_row.
		sqlx::query(
			"INSERT INTO bite_match (subject_id, note_id, scenario_id, play_id, method, gap_seconds, engine_version, matched_at, log_row)
			 SELECT subject_id, note_id, scenario_id, play_id, method, gap_seconds, engine_version, matched_at, NULL
			 FROM bite_match WHERE note_id = 'slow' ORDER BY match_id DESC LIMIT 1",
		)
		.execute(&db)
		.await
		.unwrap();
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let after = metrics::with_local_recorder(&recorder, || {
			tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(reconcile(&db, GAME, end + TimeDelta::minutes(10))))
		})
		.unwrap();
		assert_eq!((after.added, after.unmeasured), (1, 0), "the row gains its log_row, the same miss: {after:?}");
		assert_eq!(matched(&db, "slow").await.0, Method::Unmatched);
		assert_eq!(held::seen(&snapshotter).counted(Step::BiteUnmeasuredClock), None);
	}

	/// #1348: a bite that does not read is left out, its game's other bites
	/// are matched, and it stays counted while later passes skip the game.
	#[tokio::test]
	async fn a_bite_that_does_not_read_holds_up_no_other_and_stays_counted() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		bite(&db, "good", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		bite(&db, "drifted", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		// The table refuses a name no build reads, so the drift is planted.
		let mut conn = db.acquire().await.unwrap();
		sqlx::query("PRAGMA ignore_check_constraints = ON").execute(&mut *conn).await.unwrap();
		sqlx::query("DROP TRIGGER game_bite_is_append_only").execute(&mut *conn).await.unwrap();
		sqlx::query("UPDATE game_bite SET mode = 'loud' WHERE note_id = 'drifted'")
			.execute(&mut *conn)
			.await
			.unwrap();
		drop(conn);

		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let mut done = Done::default();
		let first = pass(&db, &mut done, end).await.unwrap();
		assert_eq!((first.games, first.bites, first.added, first.failed, first.unreadable), (1, 1, 1, 0, 1), "{first:?}");
		assert_eq!(matched(&db, "good").await.0, Method::Nearest);
		let again = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((again.games, again.unreadable), (0, 1), "skipped, still counted: {again:?}");
	}

	/// #1348, a fresh review: an unreadable bite deleted once its game left
	/// the week is no longer counted, though no pass looks at the game again.
	#[tokio::test]
	async fn an_unreadable_bite_deleted_after_the_week_moved_on_is_let_go() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		bite(&db, "drifted", Some("in.third-long"), "just-happened", wall(&play), Some(0)).await;
		let mut conn = db.acquire().await.unwrap();
		sqlx::query("PRAGMA ignore_check_constraints = ON").execute(&mut *conn).await.unwrap();
		sqlx::query("DROP TRIGGER game_bite_is_append_only").execute(&mut *conn).await.unwrap();
		sqlx::query("UPDATE game_bite SET how = 'shouted' WHERE note_id = 'drifted'")
			.execute(&mut *conn)
			.await
			.unwrap();
		drop(conn);
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let mut done = Done::default();
		assert_eq!(pass(&db, &mut done, end).await.unwrap().unreadable, 1);

		let next_week = json!({ "season": { "year": 2026, "type": 2 }, "week": { "number": 9 }, "events": [] }).to_string();
		keep(&db, Fetched::Scoreboard, next_week.as_bytes(), end + TimeDelta::days(3)).await;
		let later = end + TimeDelta::days(3) + TimeDelta::minutes(1);
		assert_eq!(pass(&db, &mut done, later).await.unwrap().unreadable, 1, "still listed by its unmatched bite");

		sqlx::query("DELETE FROM game_bite WHERE note_id = 'drifted'").execute(&db).await.unwrap();
		sqlx::query("DELETE FROM voice_note WHERE note_id = 'drifted'").execute(&db).await.unwrap();
		assert_eq!(pass(&db, &mut done, later).await.unwrap().unreadable, 0, "gone, and let go");
	}

	/// The game's final summary without `missing`: a final that reads as whole
	/// (at least `MIN_FINAL_PLAYS`, #1350) but lacks one play. It stands in for
	/// any growth of a held final's log; in production that is a game held as a
	/// short final before #1350, which the feed now reads again.
	fn short_final(missing: &Play) -> Vec<u8> {
		let mut page: Value = serde_json::from_slice(FINAL).unwrap();
		for drive in page["drives"]["previous"].as_array_mut().unwrap() {
			drive["plays"].as_array_mut().unwrap().retain(|play| play["id"].as_str() != Some(missing.id.as_str()));
		}
		page.to_string().into_bytes()
	}

	/// #1351: a bite unmatched against a short play log is matched once the
	/// log holds its play, though the week has moved on and nothing about its
	/// bites changed.
	#[tokio::test]
	async fn an_unmatched_bite_is_matched_once_its_games_log_grows() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let t = wall(&play);
		keep(&db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
		keep(&db, Fetched::Summary(GAME), &short_final(&play), t + TimeDelta::minutes(1)).await;
		bite(&db, "waiting", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		let mut done = Done::default();
		let first = pass(&db, &mut done, t + TimeDelta::minutes(2)).await.unwrap();
		assert_eq!((first.games, first.added), (1, 1));
		assert_eq!(matched(&db, "waiting").await.0, Method::Unmatched, "its play is not in the log yet");

		let next_week = json!({ "season": { "year": 2026, "type": 2 }, "week": { "number": 9 }, "events": [] }).to_string();
		keep(&db, Fetched::Scoreboard, next_week.as_bytes(), t + TimeDelta::days(3)).await;
		let later = t + TimeDelta::days(3) + TimeDelta::minutes(1);
		assert_eq!(pass(&db, &mut done, later).await.unwrap(), Pass::default(), "nothing changed");

		keep(&db, Fetched::Summary(GAME), FINAL, later).await;
		let grown = pass(&db, &mut done, later + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((grown.games, grown.added), (1, 1), "{grown:?}");
		assert_eq!(matched(&db, "waiting").await, (Method::Nearest, Some(play.id.clone()), Some(30)));
		assert_eq!(pass(&db, &mut done, later + TimeDelta::minutes(20)).await.unwrap(), Pass::default(), "and only once");
	}

	/// #1351, a fresh review: a game still in the week whose play log grows is
	/// read again, though its bites are as they were (`State::log`).
	#[tokio::test]
	async fn a_game_of_the_week_whose_log_grows_is_read_again() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let t = wall(&play);
		keep(&db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
		keep(&db, Fetched::Summary(GAME), &short_final(&play), t + TimeDelta::minutes(1)).await;
		bite(&db, "waiting", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		let mut done = Done::default();
		assert_eq!(pass(&db, &mut done, t + TimeDelta::minutes(2)).await.unwrap().added, 1);
		assert_eq!(matched(&db, "waiting").await.0, Method::Unmatched);

		keep(&db, Fetched::Summary(GAME), FINAL, t + TimeDelta::minutes(3)).await;
		let grown = pass(&db, &mut done, t + TimeDelta::minutes(12)).await.unwrap();
		assert_eq!((grown.games, grown.added), (1, 1), "{grown:?}");
		assert_eq!(matched(&db, "waiting").await, (Method::Nearest, Some(play.id.clone()), Some(30)));
	}

	/// #1351: a bite deleted and another said between two passes is a change,
	/// though the game holds as many bites as before.
	#[tokio::test]
	async fn a_bite_deleted_and_another_said_is_a_change() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		bite(&db, "first", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let mut done = Done::default();
		assert_eq!(pass(&db, &mut done, end).await.unwrap().added, 1);

		// My data's delete (`voice_repo::delete`): the note goes, and what home
		// made of it stays, so the game holds one bite less.
		sqlx::query("DELETE FROM voice_note WHERE note_id = 'first'").execute(&db).await.unwrap();
		bite(&db, "second", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		let again = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((again.games, again.added), (1, 1), "{again:?}");
	}

	/// #1353, R1: a pass reconciles at most BATCH games, oldest first; the
	/// rest wait for the next tick and are not lost.
	#[tokio::test]
	async fn a_pass_reconciles_at_most_batch_games_and_carries_the_rest() {
		let db = pool().await;
		let plays = plays();
		let t = wall(&third_long(&plays));
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let games: Vec<String> = (0..BATCH + 3).map(|n| (401_870_000 + n).to_string()).collect();
		for game in &games {
			keep(&db, Fetched::Summary(game), FINAL, end).await;
			bite_on(&db, game, &["bite-", game].concat(), Some("in.third-long"), "just-happened", t, Some(0)).await;
		}
		let mut done = Done::default();
		let first = pass(&db, &mut done, end).await.unwrap();
		assert_eq!((first.games, first.carried), (BATCH, 3), "{first:?}");
		let carried: Vec<&String> = games.iter().filter(|game| !done.0.contains_key(*game)).collect();
		assert_eq!(carried, games[BATCH..].iter().collect::<Vec<_>>(), "the newest ids wait, oldest first");
		let second = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((second.games, second.carried), (3, 0), "the rest, a tick later: {second:?}");
		assert_eq!(pass(&db, &mut done, end + TimeDelta::minutes(20)).await.unwrap().games, 0);
	}

	/// #1353, R2: an unmatched bite's match records the log row it was made
	/// against, so its game is listed again only once the log passes it, and
	/// a re-match that leaves it unmatched settles it again.
	#[tokio::test]
	async fn an_unmatched_bite_is_listed_again_only_when_its_log_grows() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		// Thirty minutes out: unmatched whatever the log holds.
		bite(&db, "far", Some("in.third-long"), "just-happened", wall(&play) + TimeDelta::minutes(30), Some(0)).await;
		let listed = |db: SqlitePool| async move {
			let mut conn = db.acquire().await.unwrap();
			bite_match::games_with_bites_to_match(&mut conn, i64::from(ENGINE_VERSION)).await.unwrap()
		};
		reconcile(&db, GAME, end).await.unwrap();
		assert_eq!(matched(&db, "far").await.0, Method::Unmatched);
		assert!(listed(db.clone()).await.is_empty(), "nothing grew since its match");
		// ESPN revises a play: the log grows.
		let mut revised: Value = serde_json::from_slice(FINAL).unwrap();
		revised["drives"]["previous"][0]["plays"][0]["text"] = json!("A revised play.");
		keep(&db, Fetched::Summary(GAME), revised.to_string().as_bytes(), end + TimeDelta::minutes(30)).await;
		assert_eq!(listed(db.clone()).await, [GAME.to_owned()]);
		assert_eq!(
			reconcile(&db, GAME, end + TimeDelta::minutes(40)).await.unwrap().added,
			1,
			"the new row records the newer log"
		);
		assert!(listed(db.clone()).await.is_empty(), "and settles");
	}

	#[tokio::test]
	async fn a_late_bite_or_a_new_mapping_is_matched_after_the_week_moved_on() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let mut done = Done::default();
		assert_eq!(pass(&db, &mut done, end).await.unwrap().bites, 0, "no bites yet");

		// The next week's scoreboard no longer lists the game.
		let next_week = json!({ "season": { "year": 2026, "type": 2 }, "week": { "number": 9 }, "events": [] }).to_string();
		keep(&db, Fetched::Scoreboard, next_week.as_bytes(), end + TimeDelta::days(3)).await;
		bite(&db, "uploaded-late", None, "said-first", t + TimeDelta::seconds(20), Some(0)).await;
		let later = end + TimeDelta::days(3) + TimeDelta::minutes(1);
		let first = pass(&db, &mut done, later).await.unwrap();
		assert_eq!((first.games, first.added), (1, 1), "found by its unmatched bite");
		assert_eq!(matched(&db, "uploaded-late").await.0, Method::NoScenario);
		assert_eq!(pass(&db, &mut done, later).await.unwrap(), Pass::default());

		assert_eq!(propose(&db, GAME, SUBJECT, "uploaded-late", "in.third-long", later).await.unwrap(), Proposal::Mapped);
		// The week moved on, and the mapping still brings the game back.
		let after = pass(&db, &mut done, later).await.unwrap();
		assert_eq!((after.games, after.added), (1, 1));
		assert_eq!(pass(&db, &mut done, later).await.unwrap(), Pass::default(), "and only once");
		assert_eq!(matched(&db, "uploaded-late").await, (Method::Nearest, Some(play.id.clone()), Some(20)));
	}

	#[tokio::test]
	async fn a_new_mapping_brings_a_game_of_the_week_back() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		bite(&db, "later", None, "said-first", wall(&play) + TimeDelta::seconds(20), Some(0)).await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let mut done = Done::default();
		assert_eq!(pass(&db, &mut done, end).await.unwrap().added, 1);
		assert_eq!(propose(&db, GAME, SUBJECT, "later", "in.third-long", end).await.unwrap(), Proposal::Mapped);
		let again = pass(&db, &mut done, end).await.unwrap();
		assert_eq!((again.games, again.added), (1, 1), "the mapping changed the game's state");
		assert_eq!(matched(&db, "later").await.0, Method::Nearest);
	}

	/// GWB22: a second game of the week, kicked off with the first.
	const OTHER: &str = "401873011";

	/// The week with [`GAME`] and [`OTHER`], `SF @ SEA`, kicked off together.
	fn board_of_two() -> Vec<u8> {
		let side = |home_away: &str, team: &str| json!({ "homeAway": home_away, "team": { "abbreviation": team }, "score": "0" });
		let event = |id: &str, name: &str, home: &str, away: &str| {
			json!({
				"id": id, "date": "2026-10-23T00:15Z", "shortName": name,
				"status": { "type": { "state": "pre", "completed": false } },
				"competitions": [{ "competitors": [side("home", home), side("away", away)] }],
			})
		};
		json!({
			"season": { "year": 2026, "type": 2 }, "week": { "number": 8 },
			"events": [event(GAME, "NE @ CHI", "CHI", "NE"), event(OTHER, "SF @ SEA", "SEA", "SF")],
		})
		.to_string()
		.into_bytes()
	}

	/// A bite said with no game known: its `ref` is `day`, its time zone `tz`.
	#[expect(clippy::too_many_arguments, reason = "a bite's fields, as `bite_on` takes them, and its time zone")]
	async fn day_bite(db: &SqlitePool, note: &str, day: &str, scenario: Option<&str>, how: &str, started: DateTime<Utc>, offset_ms: Option<i64>, tz: Option<i64>) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'game', ?3, ?2, 'audio/webm', 1, 's', 'now')",
		)
		.bind(SUBJECT)
		.bind(note)
		.bind(day)
		.execute(db)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO game_bite (subject_id, note_id, scenario_id, how, live_strip, watching, started_at, clock_offset_ms, mode, catalog_version, tz_minutes)
			 VALUES (?1, ?2, ?3, ?4, '', 1, ?5, ?6, 'standard', 1, ?7)",
		)
		.bind(SUBJECT)
		.bind(note)
		.bind(scenario)
		.bind(how)
		.bind(started.to_rfc3339_opts(SecondsFormat::Millis, true))
		.bind(offset_ms)
		.bind(tz)
		.execute(db)
		.await
		.unwrap();
	}

	/// The bite's newest match, whole.
	async fn newest(db: &SqlitePool, note: &str) -> Match {
		let mut conn = db.acquire().await.unwrap();
		newest_match(&mut conn, SUBJECT, note).await.unwrap().unwrap()
	}

	/// The owner follows `teams` (`settings::GameTeams`), as JSON.
	async fn follow(db: &SqlitePool, teams: &str) {
		admin_setting_repo::append(&mut db.acquire().await.unwrap(), "game-teams", teams, SetBy::Owner, "2026-10-01T00:00:00Z")
			.await
			.unwrap();
	}

	/// GWB22: a bite said with no game known, while one game was in play, is
	/// placed in that game and matched there as its own bites are; the next
	/// pass, with nothing new, adds nothing.
	#[tokio::test]
	async fn a_day_bite_is_placed_in_the_one_game_in_play_and_matched_there() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		day_bite(
			&db,
			"day",
			"day:2026-10-23",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30),
			Some(0),
			None,
		)
		.await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(10);
		let mut done = Done::default();
		let first = pass(&db, &mut done, end).await.unwrap();
		assert_eq!((first.placed, first.unplaced, first.waiting, first.added, first.matched), (1, 0, 0, 1, 1), "{first:?}");
		let held = newest(&db, "day").await;
		assert_eq!(
			(held.placed_in.as_deref(), held.reason, held.method, held.play.as_deref(), held.gap_seconds),
			(Some(GAME), None, Method::Nearest, Some(play.id.as_str()), Some(30))
		);
		let again = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((again.placed, again.added), (0, 0), "nothing new: not placed again");
	}

	/// GWB22, the Sunday-night case: a game kicked off on one day and ran
	/// past the owner's midnight, so the phone said the next day. The bite is
	/// placed by when it was said, in the game in play then, whatever day it
	/// names: kickoff was 22:15 on 2026-10-22 at the phone's UTC-2, the play
	/// at 00:26 on 2026-10-23 there.
	#[tokio::test]
	async fn a_day_bite_said_past_midnight_is_placed_in_the_game_that_kicked_off_the_day_before() {
		let db = pool().await;
		let plays = plays();
		let late = plays.iter().find(|p| p.wallclock.as_deref() == Some("2026-10-23T02:26:10Z")).unwrap().clone();
		keep(&db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		keep(&db, Fetched::Summary(GAME), FINAL, end).await;
		day_bite(
			&db,
			"past-midnight",
			"day:2026-10-23",
			Some("in.third-long"),
			"just-happened",
			wall(&late) + TimeDelta::seconds(20),
			Some(0),
			Some(-120),
		)
		.await;
		let passed = pass(&db, &mut Done::default(), end + TimeDelta::minutes(5)).await.unwrap();
		assert_eq!(passed.placed, 1, "{passed:?}");
		let held = newest(&db, "past-midnight").await;
		assert_eq!(
			(held.placed_in.as_deref(), held.method, held.play.as_deref()),
			(Some(GAME), Method::Nearest, Some(late.id.as_str()))
		);
	}

	/// GWB22: of two games in play, a day bite is placed only in the one with
	/// a followed team, when exactly one has; with every game followed (no
	/// team named) or both followed it is unplaced, `several_in_play`, never
	/// a guess. The setting is read as of the placing pass: a bite unplaced
	/// before the owner chose a team is not placed again for it.
	#[tokio::test]
	async fn of_two_games_in_play_a_day_bite_is_placed_only_by_one_followed_team() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let t = wall(&play);
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		keep(&db, Fetched::Scoreboard, &board_of_two(), at("2026-10-22T23:00:00Z")).await;
		keep(&db, Fetched::Summary(GAME), FINAL, end).await;
		keep(&db, Fetched::Summary(OTHER), FINAL, end).await;
		let mut done = Done::default();

		day_bite(
			&db,
			"every",
			"day:2026-10-22",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30),
			Some(0),
			Some(-300),
		)
		.await;
		let first = pass(&db, &mut done, end + TimeDelta::minutes(1)).await.unwrap();
		assert_eq!((first.placed, first.unplaced, first.added), (0, 1, 1), "{first:?}");
		let mut conn = db.acquire().await.unwrap();
		let newest_row = game_feed_repo::newest_row(&mut conn).await.unwrap();
		drop(conn);
		let unplaced = newest(&db, "every").await;
		assert_eq!(
			(unplaced.method, unplaced.reason, unplaced.placed_in.as_deref(), unplaced.play.as_deref(), unplaced.log_row),
			(Method::Unmatched, Some(Reason::SeveralInPlay), None, None, newest_row),
			"marked with the whole log's newest row"
		);

		follow(&db, r#"{"teams":["SF"]}"#).await;
		day_bite(
			&db,
			"sf",
			"day:2026-10-22",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30),
			Some(0),
			None,
		)
		.await;
		let second = pass(&db, &mut done, end + TimeDelta::minutes(2)).await.unwrap();
		assert_eq!((second.placed, second.unplaced, second.added), (1, 0, 1), "only the new bite: {second:?}");
		let placed = newest(&db, "sf").await;
		assert_eq!((placed.placed_in.as_deref(), placed.method), (Some(OTHER), Method::Nearest), "SF's game");
		assert_eq!(newest(&db, "every").await, unplaced, "placed as of its pass, not again for a new setting");

		follow(&db, r#"{"teams":["CHI","SF"]}"#).await;
		day_bite(
			&db,
			"both",
			"day:2026-10-22",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30),
			Some(0),
			None,
		)
		.await;
		pass(&db, &mut done, end + TimeDelta::minutes(3)).await.unwrap();
		assert_eq!(newest(&db, "both").await.reason, Some(Reason::SeveralInPlay), "each game in play has a followed team");
	}

	/// GWB22: a day bite said while no game was in play is unplaced, marked
	/// with the whole log's newest row, and not looked at again until that
	/// log grows; then it is placed in the game whose plays came. It is
	/// never counted as waiting on a final of a game "day:…", and a bite
	/// said first and never mapped is unplaced too, with no scenario.
	#[tokio::test]
	async fn a_day_bite_with_no_game_in_play_is_placed_once_the_log_passes_its_mark() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let t = wall(&play);
		keep(&db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
		day_bite(
			&db,
			"early",
			"day:2026-10-22",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30),
			Some(0),
			None,
		)
		.await;
		day_bite(&db, "unsaid", "day:2026-10-22", None, "said-first", t + TimeDelta::seconds(30), Some(0), None).await;
		let mut done = Done::default();
		let first = pass(&db, &mut done, t + TimeDelta::minutes(2)).await.unwrap();
		assert_eq!((first.unplaced, first.added), (2, 2), "{first:?}");
		let early = newest(&db, "early").await;
		assert_eq!((early.method, early.reason, early.log_row), (Method::Unmatched, Some(Reason::NoGameInPlay), None));
		let unsaid = newest(&db, "unsaid").await;
		assert_eq!((unsaid.method, unsaid.scenario, unsaid.reason), (Method::NoScenario, None, Some(Reason::NoGameInPlay)));

		let later = t + OVERDUE + TimeDelta::minutes(1);
		let quiet = pass(&db, &mut done, later).await.unwrap();
		assert_eq!(
			(quiet.unplaced, quiet.added, quiet.no_final, quiet.never_fetched),
			(0, 0, 0, 0),
			"not due: the log has not grown; and no game \"day:...\" waits on a final: {quiet:?}"
		);

		keep(&db, Fetched::Summary(GAME), FINAL, later).await;
		let grown = pass(&db, &mut done, later + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!(grown.placed, 2, "{grown:?}");
		let placed = newest(&db, "early").await;
		assert_eq!((placed.placed_in.as_deref(), placed.method, placed.reason), (Some(GAME), Method::Nearest, None));
		assert_eq!(newest(&db, "unsaid").await.placed_in.as_deref(), Some(GAME));
	}

	/// GWB22 with R1: a pass places at most `BATCH` day bites, oldest first,
	/// and counts the rest, which the next pass takes.
	#[tokio::test]
	async fn a_pass_places_at_most_batch_day_bites_and_carries_the_rest() {
		let db = pool().await;
		keep(&db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
		let t = at("2026-10-23T01:00:00Z");
		for n in 0..BATCH + 2 {
			let note = ["d", &(100 + n).to_string()].concat();
			day_bite(&db, &note, "day:2026-10-22", Some("in.sack"), "just-happened", t, Some(0), None).await;
		}
		let mut done = Done::default();
		let first = pass(&db, &mut done, t + TimeDelta::minutes(1)).await.unwrap();
		assert_eq!((first.unplaced, first.days_carried), (BATCH, 2), "{first:?}");
		let second = pass(&db, &mut done, t + TimeDelta::minutes(11)).await.unwrap();
		assert_eq!((second.unplaced, second.days_carried), (2, 0), "{second:?}");
	}

	/// GWB22: a day bite said while a game was in play that holds no whole
	/// final yet waits, with no row, as a bite of that game would; it is
	/// placed once the final is kept.
	#[tokio::test]
	async fn a_day_bite_waits_while_a_game_in_play_holds_no_whole_final() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let t = wall(&play);
		keep(&db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
		keep(&db, Fetched::Summary(GAME), &live_through(&play), t + TimeDelta::seconds(5)).await;
		day_bite(
			&db,
			"live",
			"day:2026-10-22",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30),
			Some(0),
			None,
		)
		.await;
		let mut done = Done::default();
		for minutes in [2, 12] {
			let waiting = pass(&db, &mut done, t + TimeDelta::minutes(minutes)).await.unwrap();
			assert_eq!((waiting.waiting, waiting.added, waiting.placed, waiting.unplaced), (1, 0, 0, 0), "{waiting:?}");
		}
		let mut conn = db.acquire().await.unwrap();
		assert_eq!(newest_match(&mut conn, SUBJECT, "live").await.unwrap(), None, "no row while it waits");
		drop(conn);
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		keep(&db, Fetched::Summary(GAME), FINAL, end).await;
		let placed = pass(&db, &mut done, end + TimeDelta::minutes(1)).await.unwrap();
		assert_eq!((placed.placed, placed.waiting), (1, 0), "{placed:?}");
		assert_eq!(newest(&db, "live").await.play.as_deref(), Some(play.id.as_str()));
	}

	/// GWB22 with #1355: a day bite placed in a game, said on an unmeasured
	/// clock and missing its play's window, is counted once; when its game's
	/// log grows it is matched again there (R2), the same miss, not counted
	/// again.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_placed_day_bites_unmeasured_miss_is_counted_once() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play);
		day_bite(
			&db,
			"slow",
			"day:2026-10-22",
			Some("in.third-long"),
			"just-happened",
			t + TimeDelta::seconds(30) - TimeDelta::minutes(3),
			None,
			None,
		)
		.await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let mut done = Done::default();
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let first = metrics::with_local_recorder(&recorder, || {
			tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(pass(&db, &mut done, end)))
		})
		.unwrap();
		assert_eq!(first.placed, 1, "{first:?}");
		let missed = newest(&db, "slow").await;
		assert_eq!((missed.placed_in.as_deref(), missed.method), (Some(GAME), Method::Unmatched));
		assert_eq!(held::seen(&snapshotter).counted(Step::BiteUnmeasuredClock), Some(1));

		let mut revised: Value = serde_json::from_slice(FINAL).unwrap();
		revised["drives"]["previous"][0]["plays"][0]["text"] = json!("A revised play.");
		keep(&db, Fetched::Summary(GAME), revised.to_string().as_bytes(), end + TimeDelta::minutes(30)).await;
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let grown = metrics::with_local_recorder(&recorder, || {
			tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(pass(&db, &mut done, end + TimeDelta::minutes(40))))
		})
		.unwrap();
		assert_eq!((grown.placed, grown.added), (1, 1), "matched again in its game: {grown:?}");
		let again = newest(&db, "slow").await;
		assert!(again.log_row > missed.log_row, "a newer row of its game's log");
		assert_eq!(held::seen(&snapshotter).counted(Step::BiteUnmeasuredClock), None, "the same miss");
	}
}
