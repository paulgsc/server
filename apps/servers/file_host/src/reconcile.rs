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
	websocket::game_live::offer::game_at,
	AppState,
};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use game_scenarios::{Scenario, CATALOG_VERSION};
use scenario_engine::{about_a_play, could_be, its_play, offered_said, on_offer, Said, Watching, ENGINE_VERSION};
use sqlx::SqlitePool;
use std::{collections::HashMap, time::Duration};
use tracing::{error, info, warn};
use voice_repo::{
	bite_match::{self, GameBite, Mapping, Match, Method},
	VoiceError,
};

mod listing;
mod place;
pub(crate) mod prune;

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
/// tick apart, the oldest first. The games a restart's whole listing finds
/// past it stay pending and are reconciled over the passes after (#1370).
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
			days_carried: 0,
			..
		}) => {}
		Ok(passed) if passed.failed > 0 => warn!(
			games = passed.games,
			listing_reads = passed.listing_reads,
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
			listing_reads = passed.listing_reads,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct State {
	bites: bite_match::BiteState,
	/// Its newest play-log row: more plays may hold an unmatched bite's play.
	log: Option<i64>,
}

/// What the worker holds between passes, in memory only: lost on a restart
/// by design, and rebuilt by the listing's one whole read in a fresh
/// worker's first pass (#1370).
#[derive(Debug, Clone, Default)]
pub(crate) struct Done {
	/// Each game the worker reconciled since it started, with its [`State`]
	/// then and how many of its bites did not read.
	///
	/// The unreadable ones have no match row, so after a restart their game
	/// is reconciled again and counted afresh; between, `Done` holds the
	/// count, so a pass that skips the game still reports them (#1348).
	games: HashMap<String, (State, usize)>,
	/// How many bites do not read, of each game due but carried past
	/// [`BATCH`] and not in [`Done::games`]: read once per process, when it
	/// is first carried, so a restart's first pass counts every game's
	/// unreadable bites, not only the reconciled ones' (#1370). Not read
	/// again while the game stays carried (unlike [`Done::games`], refreshed
	/// on a change and a reconcile); let go once the game is reconciled or no
	/// longer listed.
	carried: HashMap<String, usize>,
	/// Which games need a match: the watermarks and the pending set (#1370,
	/// R2).
	listing: listing::Listing,
	/// The bites said with no game known due to be placed, and what home has
	/// read to place them (GWB22, #1388).
	days: place::Days,
	/// The day bites' levels as the last pass that placed them whole left
	/// them, held through a pass whose placing failed.
	day_levels: DayLevels,
}

/// What the day bites add to a pass's levels (`hold_open`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct DayLevels {
	waiting: usize,
	no_final: usize,
	never_fetched: usize,
	unreadable: usize,
}

impl DayLevels {
	const fn of(days: &Pass) -> Self {
		Self {
			waiting: days.waiting,
			no_final: days.no_final,
			never_fetched: days.never_fetched,
			unreadable: days.unreadable,
		}
	}
}

impl Pass {
	/// Add what placing the day bites did: its events as counted, its
	/// levels as `levels` says.
	const fn add_days(&mut self, days: &Self, levels: DayLevels) {
		self.matched += days.matched;
		self.added += days.added;
		self.failed += days.failed;
		self.placed += days.placed;
		self.unplaced += days.unplaced;
		self.days_carried += days.days_carried;
		self.failed_days += days.failed_days;
		self.placings += days.placings;
		self.waiting += levels.waiting;
		self.no_final += levels.no_final;
		self.never_fetched += levels.never_fetched;
		self.unreadable += levels.unreadable;
	}
}

/// What one worker pass did, in counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Pass {
	/// Games reconciled.
	pub games: usize,
	pub bites: usize,
	pub matched: usize,
	pub added: usize,
	/// Games whose reconcile failed: tried again next pass.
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
	/// the worker has reconciled and every game it carries past [`BATCH`]
	/// (`failure::Step::BiteUnreadable`).
	pub unreadable: usize,
	/// Rows the listing read to find the games needing a match (#1370):
	/// bites, mappings and the games whose play log grew past its marks
	/// (one row per game, not per play), every game bite in a fresh
	/// worker's first pass, and the bites of the games it probed. None in a
	/// later pass in which nothing changed and nothing waits on a final.
	pub listing_reads: usize,
	/// Bites said with no game known (GWB22) placed in a game this pass, and
	/// matched there.
	pub placed: usize,
	/// Such bites kept in no game, or in several, this pass, or renamed by a
	/// newer mapping: final, short of an engine bump.
	pub unplaced: usize,
	/// Such bites not yet decided: counted overdue past [`OVERDUE`] in
	/// [`Pass::no_final`] or [`Pass::never_fetched`] by what they wait on.
	pub waiting: usize,
	/// Such bites decided but left for the next pass, past [`BATCH`].
	pub days_carried: usize,
	/// Such bites whose row failed to write this pass (also in
	/// [`Pass::failed`]).
	pub failed_days: usize,
	/// Such bites whose decision was worked out afresh this pass, their basis
	/// new or changed; one whose basis held costs nothing and is not counted.
	pub placings: usize,
}

/// One worker pass.
///
/// The games looked at are those of the newest week home kept, and any game
/// with a bite no pass has matched since it was said or mapped (a bite that
/// reached home late, a game that left the newest scoreboard first, a
/// mapping added after, a match made under an older `ENGINE_VERSION`, redone
/// once per bump, or an `unmatched` match its game's log grew past). Those
/// are found by [`list`]: by one read over every bite in a fresh worker's
/// first pass, past watermarks after, and kept pending until reconciled
/// (#1370, R2). Each whose newest summary
/// says it is final is reconciled, unless it already was with the same
/// [`State`] (its bites, their mappings and its play log). A restart
/// reconciles again, which adds nothing unchanged.
///
/// At most [`BATCH`] due games are reconciled, oldest first; the rest are
/// counted in [`Pass::carried`], stay pending, and are due next pass.
///
/// A game whose reconcile fails is counted in [`Pass::failed`], stays
/// pending, and is tried again next pass; within the batch it does not hold
/// up the games after it, though a game failing every pass keeps its place
/// in the batch.
///
/// A pending game that holds no final is skipped, and stays pending while a
/// bite of it needs a match; its bites past [`OVERDUE`] are counted by why
/// (#1347): [`Pass::no_final`] when home fetched the game,
/// [`Pass::never_fetched`] when it never did.
///
/// # Errors
/// A storage failure while choosing the games.
pub(crate) async fn pass(db: &SqlitePool, done: &mut Done, now: DateTime<Utc>) -> Result<Pass, VoiceError> {
	let as_of = now.to_rfc3339_opts(SecondsFormat::Millis, true);
	let overdue_before = (now - OVERDUE).to_rfc3339_opts(SecondsFormat::Millis, true);
	let engine_version = i64::from(ENGINE_VERSION);
	let mut due = Vec::new();
	let mut listed = Vec::new();
	let mut passed = Pass::default();
	{
		let mut conn = db.acquire().await?;
		let to_match = list(&mut conn, &mut done.listing, &mut done.days, &mut passed).await?;
		let week = game_feed_repo::week(&mut conn, &as_of).await?.unwrap_or_default();
		let mut games: Vec<String> = week.games.into_iter().map(|game| game.id).collect();
		for game in &to_match {
			if !games.contains(game) {
				games.push(game.clone());
			}
		}
		listed.clone_from(&games);
		for game in games {
			let pending = to_match.binary_search(&game).is_ok();
			if !game_feed_repo::holds_final(&mut conn, &game).await? {
				if pending {
					// Pending until no bite of it needs a match: its bites
					// deleted, say. Read by its own bites (R2).
					let probe = bite_match::needs_match(&mut conn, &game, engine_version).await?;
					passed.listing_reads += probe.read;
					if !probe.needs {
						done.listing.settle(&game);
						continue;
					}
					let waiting = bite_match::unmatched_before(&mut conn, &game, &overdue_before).await?;
					if game_feed_repo::fetched_summary(&mut conn, &game).await? {
						passed.no_final += waiting;
					} else {
						passed.never_fetched += waiting;
					}
				}
				continue;
			}
			match done.games.get(&game) {
				// R3: reconciled already at this state. A game with a bite
				// that does not read stays pending: that bite has no match
				// row, so it still needs one, and its game is looked at each
				// pass, as before #1370, so it stays counted.
				Some((held, unreadable)) => {
					let state = state_of(&mut conn, &game).await?;
					if *held != state {
						due.push((game, Some(state)));
					} else if *unreadable == 0 {
						done.listing.settle(&game);
					}
				}
				// Never reconciled since the start: due, whatever its state,
				// which is read only if this pass reconciles it.
				None => due.push((game, None)),
			}
		}
		// R1 (#1353): at most BATCH games a pass, oldest first (ESPN's event
		// ids rise with the schedule); the rest stay pending, so are due at
		// the next tick.
		due.sort_by(|(a, _), (b, _)| a.cmp(b));
		let carried = due.split_off(BATCH.min(due.len()));
		passed.carried = carried.len();
		for (game, held) in carried {
			if held.is_none() && !done.carried.contains_key(&game) {
				let unreadable = bite_match::bites_of_game(&mut conn, &game, i64::from(ENGINE_VERSION)).await?.unreadable;
				done.carried.insert(game, unreadable);
			}
		}
	}
	for (game, held) in due {
		// The state before the reconcile reads the bites, so a bite said
		// between the two is a change the next pass sees.
		// A storage failure reading it is the game's failure, like its
		// reconcile's: it does not hold up the games after it.
		let state = if let Some(state) = held {
			state
		} else {
			let Ok(state) = read_state(db, &game).await else {
				passed.failed += 1;
				continue;
			};
			state
		};
		let Ok(reconciled) = reconcile(db, &game, now).await else {
			passed.failed += 1;
			continue;
		};
		passed.games += 1;
		passed.bites += reconciled.bites;
		passed.matched += reconciled.matched;
		passed.added += reconciled.added;
		if reconciled.unreadable == 0 {
			done.listing.settle(&game);
		}
		done.carried.remove(&game);
		done.games.insert(game, (state, reconciled.unreadable));
	}
	// The day bites (GWB22) take the slots the games left of BATCH (R1).
	let used = passed.games + passed.failed;
	place_days(db, done, now, BATCH.saturating_sub(used), &mut passed).await;
	// A game no longer listed is looked at by no pass, so what `Done` held of
	// it is let go: its unreadable bites were deleted, or it would still be
	// pending (it has a bite with no match row). So the sum is of now.
	done.games.retain(|game, _| listed.contains(game));
	done.carried.retain(|game, _| listed.contains(game));
	passed.unreadable += done.games.values().map(|(_, unreadable)| unreadable).sum::<usize>() + done.carried.values().sum::<usize>();
	Ok(passed)
}

/// Place the day bites due (GWB22) with at most `budget` decided, and add
/// what that did to `passed`.
async fn place_days(db: &SqlitePool, done: &mut Done, now: DateTime<Utc>, budget: usize, passed: &mut Pass) {
	// A storage failure among them fails their half alone: the games' levels
	// are still set, the day bites' are held as the last whole pass left them
	// (`hold_open`: a pass that failed looked at nothing whole), and they are
	// looked at again next pass.
	let mut days = Pass::default();
	let placed = place::place_days(db, &mut done.days, now, budget, &mut days).await;
	let levels = match placed {
		Ok(()) => {
			done.day_levels = DayLevels::of(&days);
			done.day_levels
		}
		Err(error) => {
			days.failed += 1;
			warn!(error = %error, "bite reconciler: placing day bites failed, tried again next pass");
			done.day_levels
		}
	};
	passed.add_days(&days, levels);
}

/// `game`'s [`State`] now: per-bite work, so read only for a game the pass
/// reconciles or one [`Done`] holds a state of to compare (R3).
async fn state_of(conn: &mut sqlx::SqliteConnection, game: &str) -> Result<State, VoiceError> {
	Ok(State {
		bites: bite_match::bite_state(conn, game, i64::from(ENGINE_VERSION)).await?,
		log: game_feed_repo::newest_play_row(conn, game).await?,
	})
}

/// [`state_of`] on a connection of its own, released before the reconcile
/// takes one.
///
/// # Errors
/// Any storage failure.
async fn read_state(db: &SqlitePool, game: &str) -> Result<State, VoiceError> {
	let mut conn = db.acquire().await?;
	state_of(&mut conn, game).await
}

/// The games that need a match, as far as the listing knows: every pending
/// one, after adding what changed since the last pass (#1370, R2).
///
/// The marks are taken first, then each read is of rows at or below them,
/// so a row committed mid-pass is past them and read next pass. The deltas
/// are primary-key range reads: new `game_bite` rows by rowid (a new bite
/// has no match), new `bite_mapping` rows by `mapping_id`, and new
/// `game_feed_play` rows by `row_id`, whose games are each probed by their
/// own bites for one that needs a match. In a fresh worker's first pass, or
/// once the bite at the mark is gone, every game bite is read by the rule
/// instead ([`listing::Phase::Fresh`]). Every row read is counted in
/// [`Pass::listing_reads`].
///
/// The same reads find the bites said with no game known that are due to be
/// placed (GWB22): every one in the whole read, and past the marks a new day
/// bite, or one given a mapping, each read by its key. A day bite placed in
/// a game is listed under that game by the rule
/// (`bite_match::needs_match`); one given a mapping lists it.
async fn list(conn: &mut sqlx::SqliteConnection, listing: &mut listing::Listing, days: &mut place::Days, passed: &mut Pass) -> Result<Vec<String>, VoiceError> {
	let plan = plan(conn, listing).await?;
	let read = read(conn, listing, days, &plan, passed).await?;
	Ok(listing.step(plan, read))
}

/// [`list`]'s marks, taken before any of its reads, and what to read past
/// them.
async fn plan(conn: &mut sqlx::SqliteConnection, listing: &listing::Listing) -> Result<listing::Plan, VoiceError> {
	let marks = listing::Marks {
		bite: bite_match::newest_bite(conn).await?,
		mapping: bite_match::newest_mapping(conn).await?,
		play: bite_match::newest_play(conn).await?,
	};
	let moved = match listing.bite_mark() {
		Some(mark) => !bite_match::bite_still_at(conn, mark).await?,
		None => false,
	};
	Ok(listing.plan(marks, moved))
}

/// [`list`]'s reads, as `plan` says, each of rows at or below its marks.
async fn read(
	conn: &mut sqlx::SqliteConnection,
	listing: &listing::Listing,
	day_bites: &mut place::Days,
	plan: &listing::Plan,
	passed: &mut Pass,
) -> Result<listing::Read, VoiceError> {
	let mut read = listing::Read::default();
	let engine_version = i64::from(ENGINE_VERSION);
	if let Some(after) = &plan.after {
		let bites = bite_match::games_of_bites(conn, after.bite_row(), plan.marks.bite_row()).await?;
		let mappings = bite_match::games_of_mappings(conn, after.mapping, plan.marks.mapping).await?;
		let mut days = bites.days.clone();
		days.extend(mappings.days.iter().cloned());
		days.sort_unstable();
		days.dedup();
		for key in days {
			let due = bite_match::day_bite_due(conn, &key, engine_version).await?;
			passed.listing_reads += 1;
			if due.read.is_empty() && due.unreadable == 0 {
				// Placed under this engine: a mapping lists its game.
				if let Some(game) = bite_match::newest_match(conn, &key.0, &key.1).await?.and_then(|matched| matched.placed_in) {
					read.deltas.push(game);
				}
			} else {
				day_bites.add(due);
			}
		}
		let logged = bite_match::games_logged(conn, after.play, plan.marks.play).await?;
		passed.listing_reads += bites.read + mappings.read + logged.read;
		read.deltas.extend(bites.games);
		read.deltas.extend(mappings.games);
		for game in logged.games {
			if listing.is_pending(&game) || read.deltas.contains(&game) {
				continue;
			}
			let probe = bite_match::needs_match(conn, &game, i64::from(ENGINE_VERSION)).await?;
			passed.listing_reads += probe.read;
			if probe.needs {
				read.deltas.push(game);
			}
		}
	} else {
		let whole = bite_match::games_to_match(conn, engine_version).await?;
		passed.listing_reads += whole.read;
		read.whole = Some(whole);
		let due = bite_match::day_bites_to_place(conn, engine_version).await?;
		passed.listing_reads += due.read.len() + due.unreadable;
		day_bites.whole(due);
	}
	Ok(read)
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
	let bite_match::Bites { read: bites, unreadable } = bite_match::bites_of_game(&mut conn, game, i64::from(ENGINE_VERSION)).await?;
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
		// A day bite placed in this game (GWB22) is one of its bites, and its
		// match names the game it was placed in.
		let matched = Match {
			placed_in: bite.day.is_some().then(|| game.to_owned()),
			..matched
		};
		done.matched += usize::from(matches!(matched.method, Method::Nearest | Method::Next));
		let (added, counted) = record_counted(&mut conn, bite, &matched, missed_the_window, &stamp).await?;
		done.added += usize::from(added);
		done.unmeasured += usize::from(counted);
	}
	Ok(done)
}

/// Add `matched` as `bite`'s newest match unless it already is, and count a
/// miss on the phone's own clock once, when its verdict is new. Returns
/// whether a row was added.
///
/// # Errors
/// Any storage failure.
pub(crate) async fn record(conn: &mut sqlx::SqliteConnection, bite: &GameBite, matched: &Match, missed_the_window: bool, stamp: &str) -> Result<bool, VoiceError> {
	Ok(record_counted(conn, bite, matched, missed_the_window, stamp).await?.0)
}

/// [`record`], and whether the miss was counted.
async fn record_counted(conn: &mut sqlx::SqliteConnection, bite: &GameBite, matched: &Match, missed_the_window: bool, stamp: &str) -> Result<(bool, bool), VoiceError> {
	// `add_match` checks the newest match, then inserts: IMMEDIATE takes
	// the write lock before the check, so no other writer lands between
	// them and the upgrade cannot fail as busy.
	let mut tx = sqlx::Connection::begin_with(&mut *conn, "BEGIN IMMEDIATE").await?;
	let before = bite_match::newest_match(&mut tx, &bite.subject, &bite.note_id).await?;
	let added = bite_match::add_match(&mut tx, &bite.subject, &bite.note_id, matched, stamp).await?;
	tx.commit().await?;
	// A miss on the phone's own clock, counted once, when its verdict is
	// new (C1844, #1355): the bite's offset is never measured later, so
	// it is an event, not a level that could clear. An engine bump adds
	// the row again, and counts it again; a log that grew past an
	// `unmatched` row adds one with a newer `log_row` (#1353, R2) but the
	// same miss, which is not counted again.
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
	let bites = bite_match::bites_of_game(&mut conn, game, i64::from(ENGINE_VERSION)).await?.read;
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
	use super::{hold_open, listing::Phase, pass, plan, propose, read, reconcile, Done, Pass, Proposal, Reconciled, BATCH, OVERDUE};
	use crate::failure::{self, held, Step};
	use crate::game_feed::pass::POST_GRACE;
	use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
	use game_feed_repo::{Fetched, Response};
	use game_scenarios::CATALOG_VERSION;
	use metrics_util::debugging::DebuggingRecorder;
	use nfl_feed::summary::Play;
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqliteConnection, SqlitePool};
	use voice_repo::bite_match;
	use voice_repo::bite_match::{newest_match, Mapping, Match, Method, Reason};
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

	/// What a pass did, but the listing's reads, which tests of what it
	/// reconciled leave aside (a fresh `Done` reads every bite, #1370).
	fn work(passed: Pass) -> Pass {
		Pass { listing_reads: 0, ..passed }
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

	/// #1668: what a prune would let go is nearly every live summary, and no
	/// bite's match needs one: matched with only what stays, each bite's
	/// match is the one it has. Nothing is deleted or written.
	#[tokio::test]
	async fn a_prune_would_let_go_only_what_no_bite_reads() {
		let db = pool().await;
		let plays = plays();
		let third = third_long(&plays);
		keep(&db, Fetched::Scoreboard, &week8(), wall(&third) - TimeDelta::hours(2)).await;
		// The game live every 30 s for an hour either side, each a body of
		// its own: the bite's own minutes among them.
		for tick in -120..120 {
			let page = [live_through(&third), vec![b' '; usize::try_from(tick + 121).unwrap()]].concat();
			keep(&db, Fetched::Summary(GAME), &page, wall(&third) + TimeDelta::seconds(i64::from(tick) * 30 + 7)).await;
		}
		let last = wall(plays.last().unwrap()) + TimeDelta::minutes(6);
		keep(&db, Fetched::Summary(GAME), &[FINAL, b" "].concat(), last).await;
		bite(&db, "n1", Some("in.third-long"), "offered", wall(&third) - TimeDelta::seconds(20), Some(0)).await;
		let later = last + TimeDelta::days(30);
		reconcile(&db, GAME, later).await.unwrap();
		let before = matched(&db, "n1").await;
		let bodies = "SELECT COUNT(*) FROM main.game_feed_body";
		let held: i64 = sqlx::query_scalar(bodies).fetch_one(&db).await.unwrap();

		let mut conn = db.acquire().await.unwrap();
		let plan = super::prune::plan(&mut conn, later).await.unwrap();
		assert_eq!((plan.matches, plan.differ, plan.unplaced, plan.unreadable), (1, 0, 0, 0), "{plan}");
		assert_eq!((plan.proof.summaries, plan.proof.checked, plan.holds()), (241, 241, true), "{plan}");
		assert_eq!(plan.stays.bodies + plan.goes.bodies, held);
		// Ten minutes of ticks, the newest before them, the newest of all,
		// and the scoreboard.
		assert!((20..=26).contains(&plan.stays.bodies), "{plan}");
		assert!(plan.goes.bodies > 200, "{plan}");
		drop(conn);
		assert_eq!(sqlx::query_scalar::<_, i64>(bodies).fetch_one(&db).await.unwrap(), held, "nothing was deleted");
		assert_eq!(matched(&db, "n1").await, before);
	}

	/// What a prune would let go read both ways, after `cut` takes more from
	/// what stays: how many matches were read, and how many readings differ.
	async fn read_without(db: &SqlitePool, now: DateTime<Utc>, cut: &'static str) -> (usize, usize) {
		let mut conn = db.acquire().await.unwrap();
		let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
		let mut plan = super::prune::Plan::default();
		let games = super::prune::keep(&mut tx, now, &mut plan).await.unwrap();
		let before = super::prune::read(&mut tx, &games, now).await.unwrap();
		sqlx::query(cut).execute(&mut *tx).await.unwrap();
		super::prune::shadow(&mut tx, super::prune::Shadow::WithWhatTheySaid).await.unwrap();
		let after = super::prune::read(&mut tx, &games, now).await.unwrap();
		plan.compare(&before, &after);
		plan.records.bites = 1;
		assert_eq!(plan.holds(), plan.differ == 0, "{plan}");
		(plan.matches, plan.differ)
	}

	/// The check can fail: with the bodies around a bite missing from what
	/// stays its match differs, and with a game's newest missing the game.
	#[tokio::test]
	async fn a_prune_that_lets_go_what_a_bite_reads_is_seen() {
		let db = pool().await;
		let third = third_long(&plays());
		kept_game(&db, &third).await;
		bite(&db, "n1", Some("in.third-long"), "offered", wall(&third) + TimeDelta::seconds(20), Some(0)).await;
		let now = wall(&third) + TimeDelta::days(30);
		let newest = "DELETE FROM temp.prune_keep WHERE sha256 NOT IN (SELECT sha256 FROM game_feed_response WHERE kind = 'summary' ORDER BY response_id DESC LIMIT 1)";
		for (cut, differ) in [("DELETE FROM temp.prune_keep WHERE 0", 0), (newest, 1), ("DELETE FROM temp.prune_keep", 2)] {
			assert_eq!(read_without(&db, now, cut).await, (1, differ), "{cut}");
		}
	}

	/// Every scoreboard stays, and a bite said with no game named, settled or
	/// not, on a clock hours off or not, is placed from what stays as it is
	/// from it all; without the boards of its week it is not, and the check
	/// sees it.
	#[tokio::test]
	async fn a_prune_keeps_every_board_and_places_every_day_bite_the_same() {
		for offset in [TimeDelta::zero(), TimeDelta::hours(-10)] {
			let db = pool().await;
			kept_week8(&db).await;
			let t = wall(&third_long(&plays())) + TimeDelta::seconds(30);
			// Every two hours from the Monday before to the second after, over
			// both of ESPN's moves, each a body of its own.
			let monday = at("2026-10-19T00:30:00Z");
			for tick in 0..168_usize {
				let when = monday + TimeDelta::hours(2 * i64::try_from(tick).unwrap());
				let week = if when < at("2026-10-21T15:00:00Z") {
					board_of(7, &[("401873001", "2026-10-18T17:00Z", "KC", "BUF")])
				} else if when < at("2026-10-28T15:00:00Z") {
					week8()
				} else {
					board_of(9, &[("401873020", "2026-10-30T00:15Z", "KC", "BUF")])
				};
				keep(&db, Fetched::Scoreboard, &[week, vec![b' '; tick + 1]].concat(), when).await;
			}
			let ms = Some(offset.num_milliseconds());
			day_bite(&db, "in-play", Some("in.third-long"), "just-happened", t - offset, ms).await;
			day_bite(&db, "none", Some("in.third-long"), "just-happened", at("2026-10-27T02:00:00Z") - offset, ms).await;
			let now = at("2026-12-23T12:00:00Z");
			pass(&db, &mut Done::default(), now).await.unwrap();
			assert_eq!(newest(&db, "in-play").await.unwrap().placed_in.as_deref(), Some(GAME));
			assert_eq!(newest(&db, "none").await.unwrap().reason, Some(Reason::NoGameInPlay));

			let plan = super::prune::plan(&mut db.acquire().await.unwrap(), now).await.unwrap();
			// The one placed is matched as its game's bite, and as any other
			// said with no game named; the other has no game to match in.
			assert_eq!((plan.matches, plan.placings, plan.differ), (2, 2, 0), "{plan}");
			let boards = plan.kinds.iter().find(|(kind, _, _)| kind == "scoreboard").unwrap();
			assert_eq!(boards.2.bodies, 0, "{plan}");
			let cut = "DELETE FROM temp.prune_keep WHERE sha256 IN (SELECT sha256 FROM game_feed_response WHERE kind = 'scoreboard' AND fetched_at < '2026-10-31')";
			assert!(read_without(&db, now, cut).await.1 >= 2);
		}
	}

	/// The recorded game live every ten minutes for twelve hours either side of
	/// its third and long, each answer a body of its own, then whole.
	async fn kept_a_day_live(db: &SqlitePool) -> DateTime<Utc> {
		let third = third_long(&plays());
		let t = wall(&third);
		keep(db, Fetched::Scoreboard, &week8(), t - TimeDelta::hours(13)).await;
		for tick in 0..144_usize {
			let page = [live_through(&third), vec![b' '; tick + 1]].concat();
			let when = t + TimeDelta::minutes(10 * i64::try_from(tick).unwrap() - 720) + TimeDelta::seconds(10);
			keep(db, Fetched::Summary(GAME), &page, when).await;
		}
		keep(db, Fetched::Summary(GAME), FINAL, t + TimeDelta::hours(13)).await;
		t
	}

	/// A bite said with no game named, ten days old, already matched or only
	/// just home: everything near it stays, what is further goes, and it reads
	/// the same either way.
	#[tokio::test]
	async fn a_ten_day_old_bite_with_no_game_named_keeps_what_was_live_around_it() {
		for matched in [true, false] {
			let db = pool().await;
			let t = kept_a_day_live(&db).await;
			let now = t + TimeDelta::days(10);
			day_bite(&db, "n1", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(20), Some(0)).await;
			if matched {
				pass(&db, &mut Done::default(), now).await.unwrap();
				assert_eq!(newest(&db, "n1").await.unwrap().placed_in.as_deref(), Some(GAME));
			}
			let plan = super::prune::plan(&mut db.acquire().await.unwrap(), now).await.unwrap();
			assert_eq!((plan.placings, plan.unplaced, plan.holds()), (1, usize::from(!matched), true), "{plan}");
			assert!(plan.matches >= 1, "{plan}");
			// Eight hours either side is 96 of the 144.
			assert!((40..=48).contains(&plan.goes.bodies), "{plan}");
		}
	}

	/// An answer read only in part stays, and the run says why; and so does
	/// one stamped before what came earlier, by a clock that was wrong.
	#[tokio::test]
	async fn what_was_read_in_part_or_stamped_wrong_stays() {
		let third = third_long(&plays());
		let t = wall(&third);
		let now = t + TimeDelta::days(10);
		let live: Value = serde_json::from_slice(&live_through(&third)).unwrap();
		let mut unknown = live.clone();
		unknown["header"]["competitions"][0]["status"]["type"]["state"] = json!("suspended");
		let mut withdrawn = live.clone();
		withdrawn["drives"]["previous"][0]["plays"].as_array_mut().unwrap().remove(0);
		let whole = [live.clone(), live.clone(), live.clone()];
		let mut goes = Vec::new();
		// Three answers before the rest of the day, whole or not. Each of the
		// second set stays, and so does the one after the play withdrawn, the
		// first of the day, which lists it again.
		for first in [whole, [live.clone(), unknown, withdrawn]] {
			let db = pool().await;
			for (second, page) in (0_u8..).zip(&first) {
				let body = [page.to_string().into_bytes(), vec![b'\n'; usize::from(second) + 1]].concat();
				keep(&db, Fetched::Summary(GAME), &body, t - TimeDelta::hours(14) + TimeDelta::seconds(second.into())).await;
			}
			kept_a_day_live(&db).await;
			bite(&db, "n0", Some("in.third-long"), "offered", t + TimeDelta::hours(5), Some(0)).await;
			let plan = super::prune::plan(&mut db.acquire().await.unwrap(), now).await.unwrap();
			assert!(plan.holds(), "{plan}");
			goes.push((plan.goes.bodies, plan.proof.in_part.len()));
			if goes.len() == 2 {
				let said: Vec<_> = plan.proof.unread.iter().map(|(what, held)| (what.as_str(), *held)).collect();
				let (gone, again) = ("plays: one told before is gone", "plays: one that was gone is listed again");
				let left = "competitor.possession: not taken when the game is not on";
				assert_eq!(said, [(left, (1, 2)), (again, (1, 5)), (gone, (1, 3)), ("status.type.state: not known", (1, 2))], "{plan}");
				assert!(
					plan.to_string().contains("not read in 1 of them, answer 2 the first: status.type.state: not known"),
					"{plan}"
				);
			}
		}
		assert_eq!(goes[0].1, 0);
		assert_eq!(goes[1], (goes[0].0 - 3, 3));

		// Another game, all stamped 1970 and then no more wrong. Its first
		// gained the plays and its last is its newest: the one between stays
		// only for being stamped before what came earlier.
		let db = pool().await;
		kept_a_day_live(&db).await;
		bite(&db, "n0", Some("in.third-long"), "offered", t + TimeDelta::hours(5), Some(0)).await;
		let before = super::prune::plan(&mut db.acquire().await.unwrap(), now).await.unwrap();
		let other = live.to_string().replace(GAME, "401873099").into_bytes();
		for minute in 0_u8..3 {
			let page = [other.clone(), vec![b' '; usize::from(minute)]].concat();
			keep(&db, Fetched::Summary("401873099"), &page, DateTime::UNIX_EPOCH + TimeDelta::minutes(minute.into())).await;
		}
		let plan = super::prune::plan(&mut db.acquire().await.unwrap(), now).await.unwrap();
		assert_eq!((plan.holds(), plan.proof.in_part.len(), plan.stamped_back, plan.goes), (true, 0, 3, before.goes), "{plan}");
	}

	/// A bite home did not have when the answers went is matched as if they had
	/// not: by what each said, kept (GF7). Hidden too, it would not be.
	#[tokio::test]
	async fn a_bite_that_comes_after_the_answers_went_is_matched_the_same() {
		use super::prune::Shadow;
		let db = pool().await;
		let t = kept_a_day_live(&db).await;
		let now = t + TimeDelta::days(10);
		let mut conn = db.acquire().await.unwrap();
		let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
		let games = super::prune::keep(&mut tx, now, &mut super::prune::Plan::default()).await.unwrap();
		let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM temp.prune_keep").fetch_one(&mut *tx).await.unwrap();
		assert_eq!(kept, 2, "the board and the final");
		tx.commit().await.unwrap();
		drop(conn);

		bite(&db, "named", Some("in.third-long"), "offered", t + TimeDelta::seconds(20), Some(0)).await;
		day_bite(&db, "gameless", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(20), Some(0)).await;
		let mut conn = db.acquire().await.unwrap();
		let whole = super::prune::read(&mut conn, &games, now).await.unwrap();
		super::prune::shadow(&mut conn, Shadow::Bodies).await.unwrap();
		assert_eq!(super::prune::read(&mut conn, &games, now).await.unwrap(), whole);
		sqlx::raw_sql("DROP VIEW temp.game_feed_body").execute(&mut *conn).await.unwrap();
		super::prune::shadow(&mut conn, Shadow::WithWhatTheySaid).await.unwrap();
		assert_ne!(super::prune::read(&mut conn, &games, now).await.unwrap(), whole);
	}

	/// The list's code is its own: the same as of the same time, a new answer
	/// or not, and another once a bite comes that keeps more.
	#[tokio::test]
	async fn a_list_keeps_its_code_until_a_bite_changes_it() {
		let db = pool().await;
		let t = kept_a_day_live(&db).await;
		let now = t + TimeDelta::days(10);
		let plan = |db: SqlitePool| async move { super::prune::plan(&mut db.acquire().await.unwrap(), now).await.unwrap() };
		// None has reached home, so any may be on its way: no list.
		let none = plan(db.clone()).await;
		assert!(!none.holds() && none.code.is_none() && none.differ == 0 && none.proof.holds(), "{none}");
		bite(&db, "n0", Some("in.third-long"), "offered", t + TimeDelta::hours(5), Some(0)).await;
		let first = plan(db.clone()).await;
		assert!(first.holds() && first.code.is_some(), "{first}");
		// Two old answers of another game that did not read: both stay, the
		// one that is not its newest too.
		for body in [b"<html>busy</html>".as_slice(), b"<html>still busy</html>"] {
			keep(&db, Fetched::Summary("401873001"), body, t).await;
		}
		let unread = plan(db.clone()).await;
		assert_eq!((unread.proof.unreadable, unread.holds(), unread.goes), (2, true, first.goes), "{unread}");
		assert_eq!(unread.code, first.code);
		keep(&db, Fetched::Scoreboard, &board(), now + TimeDelta::hours(1)).await;
		keep(&db, Fetched::Summary("401873023"), b"{}", now + TimeDelta::hours(1)).await;
		assert_eq!(plan(db.clone()).await.code, first.code);
		bite(&db, "n1", Some("in.third-long"), "offered", t, Some(0)).await;
		let second = plan(db.clone()).await;
		assert!(second.holds() && second.code != first.code, "{second}");
	}

	/// One answer with nothing kept of what it said, its body held or not, one
	/// kept otherwise, or one play not in the log: any of them alone and the
	/// list has no code. A body gone with its row kept does not.
	#[tokio::test]
	async fn a_list_with_anything_not_kept_has_no_code() {
		let row = "DELETE FROM game_feed_state WHERE response_id = 5;";
		let body = "DELETE FROM game_feed_body WHERE sha256 = (SELECT sha256 FROM game_feed_response WHERE response_id = 5);";
		let both = "DELETE FROM game_feed_state WHERE response_id = 5; \
			DELETE FROM game_feed_body WHERE sha256 = (SELECT sha256 FROM game_feed_response WHERE response_id = 5);";
		let older = "PRAGMA ignore_check_constraints = ON; UPDATE game_feed_state SET reading = reading - 1 WHERE response_id = 5;";
		let older_alone = "PRAGMA ignore_check_constraints = ON; UPDATE game_feed_state SET reading = reading - 1 WHERE response_id = 5; \
			DELETE FROM game_feed_body WHERE sha256 = (SELECT sha256 FROM game_feed_response WHERE response_id = 5);";
		for (broken, proof, holds) in [
			(body, (145, 144, 0, 0, false), true),
			(row, (145, 145, 1, 0, false), false),
			(both, (145, 144, 1, 0, false), false),
			("UPDATE game_feed_state SET down = 9 WHERE response_id = 5;", (145, 145, 0, 1, false), false),
			// An older reading's row is enough only once the body is gone.
			(older, (145, 145, 1, 0, false), false),
			(older_alone, (145, 144, 0, 0, false), true),
			("UPDATE game_feed_play SET text = 'x' WHERE row_id = 1;", (145, 145, 0, 0, true), false),
			("UPDATE game_feed_play SET seen_at = 'then' WHERE row_id = 1;", (145, 145, 0, 0, true), false),
			// Told only from a later answer than the one that first had it.
			("UPDATE game_feed_play SET response_id = 3 WHERE row_id = 1;", (145, 145, 0, 0, true), false),
		] {
			let db = pool().await;
			let t = kept_a_day_live(&db).await;
			bite(&db, "n0", Some("in.third-long"), "offered", t + TimeDelta::hours(5), Some(0)).await;
			sqlx::raw_sql(
				"DROP TRIGGER game_feed_state_no_update; DROP TRIGGER game_feed_state_no_delete;
				 DROP TRIGGER game_feed_play_no_update; DROP TRIGGER game_feed_body_goes_once_kept;",
			)
			.execute(&db)
			.await
			.unwrap();
			sqlx::raw_sql(broken).execute(&db).await.unwrap();
			let plan = super::prune::plan(&mut db.acquire().await.unwrap(), t + TimeDelta::days(10)).await.unwrap();
			let read = &plan.proof;
			assert_eq!((read.summaries, read.checked, read.missing, read.differ, read.plays_differ > 0), proof, "{broken}: {plan}");
			assert_eq!((plan.differ, plan.holds(), plan.code.is_some()), (0, holds, holds), "{broken}: {plan}");
			assert_eq!(plan.stays.bodies + plan.goes.bodies, i64::try_from(read.checked).unwrap() + 1, "and the board: {broken}");
		}
	}

	/// A scoreboard kept at `now` that says no game is near.
	async fn quiet(db: &SqlitePool, now: DateTime<Utc>) {
		let later = (now + TimeDelta::days(3)).format("%Y-%m-%dT%H:%MZ").to_string();
		keep(db, Fetched::Scoreboard, &board_of(9, &[("401873099", &later, "SF", "LAR")]), now).await;
	}

	/// Which scoreboard lets a prune run: one of now, of this week, that says
	/// of each game it lists that it is not on.
	#[tokio::test]
	async fn a_prune_runs_only_while_a_scoreboard_says_no_game_is_on() {
		use super::prune::clear_of_games;
		let now = at("2026-11-09T12:00:00Z");
		let game = |kickoff: &str| board_of(10, &[("401873099", kickoff, "SF", "LAR")]);
		let (old, soon) = ("2026-11-05T01:15Z", "2026-11-09T13:30Z");
		for (what, board, kept_at, clear) in [
			("over", with_status(&game(old), "401873099", "post", true), now, true),
			("to come", game("2026-11-10T01:15Z"), now, true),
			("a day old", game("2026-11-10T01:15Z"), now - TimeDelta::hours(35), true),
			("two days old", game("2026-11-10T01:15Z"), now - TimeDelta::hours(37), false),
			("soon", game(soon), now, false),
			("on", with_status(&game(old), "401873099", "in", false), now, false),
			("postponed", with_status(&game(old), "401873099", "post", false), now, false),
			("no game", board_of(10, &[]), now, false),
			(
				"last week's",
				with_status(&board_of(9, &[("401873099", old, "SF", "LAR")]), "401873099", "post", true),
				now,
				false,
			),
			("next week's", board_of(11, &[("401873099", "2026-11-15T18:00Z", "SF", "LAR")]), now, false),
			("no week", b"{}".to_vec(), now, false),
		] {
			let db = pool().await;
			keep(&db, Fetched::Scoreboard, &board, kept_at).await;
			assert_eq!(clear_of_games(&mut db.acquire().await.unwrap(), now).await.unwrap(), clear, "{what}");
			if clear {
				// The feed is following a game the board does not list.
				keep(&db, Fetched::Summary(GAME), &live_through(&third_long(&plays())), now - TimeDelta::minutes(1)).await;
				assert!(!clear_of_games(&mut db.acquire().await.unwrap(), now).await.unwrap(), "{what}, and a game on");
			}
		}
	}

	/// A prune on `conn`, a transaction ending at `bytes` alone, heard by nobody.
	async fn prune(conn: &mut SqliteConnection, code: &str, at: DateTime<Utc>, bytes: i64) -> Result<super::prune::LetGo, super::prune::Refused> {
		let held = std::time::Duration::from_secs(60);
		super::prune::carry_out(conn, code, || at, super::prune::Batch { bytes, held }, |_| Ok(())).await
	}

	/// What a prune does, of the list its code names and no other: those bodies
	/// go, every bite reads as before, one that comes later too, and the run
	/// after it holds with nothing left to go.
	#[tokio::test]
	async fn a_prune_lets_its_one_list_go_and_every_bite_reads_the_same() {
		use super::prune::{plan, Refused};
		let db = pool().await;
		let t = kept_a_day_live(&db).await;
		let now = t + TimeDelta::days(10);
		bite(&db, "n1", Some("in.third-long"), "offered", t + TimeDelta::seconds(20), Some(0)).await;
		reconcile(&db, GAME, now).await.unwrap();
		let before = matched(&db, "n1").await;
		quiet(&db, now).await;
		let mut conn = db.acquire().await.unwrap();
		let list = plan(&mut conn, now).await.unwrap();
		let code = list.code.clone().unwrap();
		assert!(list.goes.bodies > 100, "{list}");

		let later = now + TimeDelta::hours(1);
		for (approved, at) in [("yes", later), ("2026-12-01 yes", later), (code.as_str(), now - TimeDelta::hours(1))] {
			assert!(matches!(prune(&mut conn, approved, at, i64::MAX).await, Err(Refused::NotACode)), "{approved}");
		}
		let (start, digit) = code.split_at(code.len() - 1);
		let other = [start, if digit == "0" { "1" } else { "0" }].concat();
		assert!(matches!(prune(&mut conn, &other, later, i64::MAX).await, Err(Refused::AnotherList)));
		let held = "SELECT COUNT(*) FROM game_feed_body";
		assert_eq!(sqlx::query_scalar::<_, i64>(held).fetch_one(&mut *conn).await.unwrap(), 147, "a refusal deletes nothing");

		let done = prune(&mut conn, &code, later, 1_000_000).await.unwrap();
		assert_eq!((done.gone, done.left.bodies, &done.stopped, done.differ), (list.goes, 0, &None, Some(0)), "{done}");
		assert_eq!(sqlx::query_scalar::<_, i64>(held).fetch_one(&mut *conn).await.unwrap(), list.stays.bodies);
		let again = plan(&mut conn, later).await.unwrap();
		assert!(again.holds() && again.goes.bodies == 0, "{again}");
		assert!(matches!(prune(&mut conn, &code, later, i64::MAX).await, Err(Refused::AnotherList)));
		drop(conn);
		assert_eq!(matched(&db, "n1").await, before);
		bite(&db, "n2", Some("in.third-long"), "offered", t + TimeDelta::seconds(21), Some(0)).await;
		reconcile(&db, GAME, later).await.unwrap();
		assert_eq!(matched(&db, "n2").await.1, before.1);
	}

	/// A list is refused once a bite has come, when an answer has nothing kept
	/// of it, and near a game; and nothing goes.
	#[tokio::test]
	async fn a_prune_refuses_a_list_that_is_no_longer_so() {
		use super::prune::{plan, Refused};
		for case in ["bite", "not kept", "game soon", "in play", "no board", "empty board", "half a board", "old board"] {
			let db = pool().await;
			let t = kept_a_day_live(&db).await;
			bite(&db, "n0", Some("in.third-long"), "offered", t + TimeDelta::hours(5), Some(0)).await;
			let now = t + TimeDelta::days(10);
			quiet(&db, now).await;
			let code = plan(&mut db.acquire().await.unwrap(), now).await.unwrap().code.unwrap();
			let mut at = now;
			match case {
				"old board" => at = now + TimeDelta::hours(37),
				"empty board" => keep(&db, Fetched::Scoreboard, b"{}", now).await,
				"half a board" => {
					let week = board_of(9, &[("401873099", "2026-10-20T00:15Z", "SF", "LAR")]);
					let mut page: Value = serde_json::from_slice(&with_status(&week, "401873099", "suspended", false)).unwrap();
					page["events"][0]["date"] = json!("TBD");
					keep(&db, Fetched::Scoreboard, page.to_string().as_bytes(), now).await;
				}
				"bite" => bite(&db, "n1", Some("in.third-long"), "offered", t, Some(0)).await,
				"in play" => {
					let week = board_of(9, &[("401873099", "2026-10-20T00:15Z", "SF", "LAR")]);
					keep(&db, Fetched::Scoreboard, &with_status(&week, "401873099", "in", false), now).await;
				}
				"no board" => keep(&db, Fetched::Scoreboard, b"<html>busy</html>", now).await,
				"game soon" => {
					let soon = (now + TimeDelta::minutes(90)).format("%Y-%m-%dT%H:%MZ").to_string();
					keep(&db, Fetched::Scoreboard, &board_of(9, &[("401873099", &soon, "SF", "LAR")]), now).await;
				}
				_ => {
					sqlx::raw_sql("DROP TRIGGER game_feed_state_no_delete; DELETE FROM game_feed_state WHERE response_id = 5")
						.execute(&db)
						.await
						.unwrap();
				}
			}
			let refused = prune(&mut db.acquire().await.unwrap(), &code, at, i64::MAX).await.unwrap_err();
			let right = match case {
				"bite" => matches!(refused, Refused::AnotherList),
				"not kept" => matches!(refused, Refused::DoesNotHold),
				_ => matches!(refused, Refused::Game),
			};
			assert!(right, "{case}: {refused}");
			let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_body WHERE length(body) > 10000")
				.fetch_one(&db)
				.await
				.unwrap();
			assert_eq!(held, 145, "{case}");
		}
	}

	/// A transaction ends on time as well as on size, so the server's writes
	/// never wait long; each is told; and a prune nobody hears stops.
	#[tokio::test]
	async fn a_prune_holds_the_lock_for_a_time_and_tells_each_transaction() {
		use super::prune::{carry_out, plan, Batch};
		for heard in [true, false] {
			let db = pool().await;
			let t = kept_a_day_live(&db).await;
			bite(&db, "n0", Some("in.third-long"), "offered", t + TimeDelta::hours(5), Some(0)).await;
			let now = t + TimeDelta::days(10);
			quiet(&db, now).await;
			let mut conn = db.acquire().await.unwrap();
			let list = plan(&mut conn, now).await.unwrap();
			let batch = Batch {
				bytes: i64::MAX,
				held: std::time::Duration::ZERO,
			};
			let mut told = Vec::new();
			let done = carry_out(
				&mut conn,
				&list.code.unwrap(),
				|| now,
				batch,
				|gone| {
					told.push(gone.bodies);
					if heard {
						Ok(())
					} else {
						Err(std::io::ErrorKind::BrokenPipe.into())
					}
				},
			)
			.await
			.unwrap();
			let batches = if heard { list.goes.bodies } else { 1 };
			assert_eq!(told, (1..=batches).collect::<Vec<_>>(), "one body each, out of time after the first");
			assert_eq!((done.gone.bodies, done.stopped.is_none(), done.whole().is_ok()), (batches, heard, heard), "{done}");
		}
	}

	/// The clock is read before each transaction: a prune that began well before
	/// a kickoff stops once it is near.
	#[tokio::test]
	async fn a_prune_stops_as_a_kickoff_nears() {
		use super::prune::{carry_out, plan, Batch};
		let db = pool().await;
		let t = kept_a_day_live(&db).await;
		bite(&db, "n0", Some("in.third-long"), "offered", t + TimeDelta::hours(5), Some(0)).await;
		let now = t + TimeDelta::days(10);
		quiet(&db, now).await;
		let kickoff = (now + TimeDelta::hours(3)).format("%Y-%m-%dT%H:%MZ").to_string();
		keep(&db, Fetched::Scoreboard, &board_of(9, &[("401873099", &kickoff, "SF", "LAR")]), now).await;
		let mut conn = db.acquire().await.unwrap();
		let code = plan(&mut conn, now).await.unwrap().code.unwrap();
		let clock = std::cell::Cell::new(now);
		let batch = Batch {
			bytes: 1,
			held: std::time::Duration::from_secs(60),
		};
		let told = |_| {
			clock.set(now + TimeDelta::minutes(90));
			Ok(())
		};
		let done = carry_out(&mut conn, &code, || clock.get(), batch, told).await.unwrap();
		assert_eq!((done.gone.bodies, done.stopped.is_some(), done.whole().is_ok()), (1, true, false), "{done}");
	}

	/// While a prune runs: a body fetched again stays, and is no reason not to
	/// compare; a bite that comes, or a game that nears, stops it before its
	/// next transaction, what it had not reached staying; and a bite that reads
	/// otherwise after it is counted.
	#[tokio::test]
	async fn what_comes_during_a_prune_is_heeded() {
		for case in ["bite", "one for another", "game soon", "changed", "fetched again"] {
			let dir = tempfile::tempdir().unwrap();
			let url = ["sqlite://", dir.path().join("home.db").to_str().unwrap()].concat();
			let options = crate::db::connect_options(&url).unwrap().create_if_missing(true);
			let db = SqlitePoolOptions::new().max_connections(2).connect_with(options).await.unwrap();
			MIGRATOR.run(&db).await.unwrap();
			let t = kept_a_day_live(&db).await;
			bite(&db, "n0", Some("in.third-long"), "offered", t + TimeDelta::hours(5), Some(0)).await;
			let now = t + TimeDelta::days(10);
			quiet(&db, now).await;
			let list = super::prune::plan(&mut db.acquire().await.unwrap(), now).await.unwrap();
			let code = list.code.clone().unwrap();
			let held = "SELECT COUNT(*) FROM game_feed_body";
			let prune = async {
				let mut conn = db.acquire().await.unwrap();
				// One body a transaction, so there is always a next one.
				prune(&mut conn, &code, now, 1).await.unwrap()
			};
			let meanwhile = async {
				while sqlx::query_scalar::<_, i64>(held).fetch_one(&db).await.unwrap() == 147 {
					tokio::time::sleep(std::time::Duration::from_millis(20)).await;
				}
				if case == "bite" {
					bite(&db, "n1", Some("in.third-long"), "offered", t, Some(0)).await;
					return;
				}
				if case == "one for another" {
					// As many bites and recordings as before, but not the same.
					sqlx::raw_sql(
						"PRAGMA foreign_keys = OFF; DROP TRIGGER game_bite_is_append_only; DROP TRIGGER voice_note_is_append_only;
						 BEGIN; UPDATE game_bite SET note_id = 'n9'; UPDATE voice_note SET note_id = 'n9'; COMMIT;",
					)
					.execute(&db)
					.await
					.unwrap();
					return;
				}
				if case == "game soon" {
					let soon = (now + TimeDelta::minutes(90)).format("%Y-%m-%dT%H:%MZ").to_string();
					keep(&db, Fetched::Scoreboard, &board_of(9, &[("401873099", &soon, "SF", "LAR")]), now).await;
					return;
				}
				if case == "changed" {
					let said = (t + TimeDelta::seconds(20)).to_rfc3339_opts(SecondsFormat::Millis, true);
					sqlx::query("DROP TRIGGER game_bite_is_append_only").execute(&db).await.unwrap();
					sqlx::query("UPDATE game_bite SET started_at = ?1").bind(said).execute(&db).await.unwrap();
					return;
				}
				// The last of the list, so not reached yet: of those before `t`,
				// which all go. The final and those near the bite stay.
				let unreached: Vec<u8> = sqlx::query_scalar(
					"SELECT b.body FROM game_feed_body b JOIN game_feed_response r ON r.sha256 = b.sha256
					 WHERE r.kind = 'summary' AND r.fetched_at < ?1 ORDER BY b.sha256 DESC LIMIT 1",
				)
				.bind(t.to_rfc3339_opts(SecondsFormat::Millis, true))
				.fetch_one(&db)
				.await
				.unwrap();
				// An hour ago: one of a game on now would stop it.
				keep(&db, Fetched::Summary(GAME), &unreached, now - TimeDelta::hours(1)).await;
			};
			let (done, ()) = tokio::join!(prune, meanwhile);
			let stops = matches!(case, "bite" | "one for another" | "game soon");
			assert_eq!(
				(done.stopped.is_some(), done.differ.is_none(), done.whole().is_ok()),
				(stops, stops, case == "fetched again"),
				"{case}: {done}"
			);
			assert_eq!(done.differ.is_some_and(|differ| differ > 0), case == "changed", "{done}");
			assert!(done.gone.bodies >= 1 && (stops || done.left.bodies == i64::from(case == "fetched again")), "{case}: {done}");
			assert_eq!(done.left.bodies >= 1, case != "changed", "{case}: {done}");
			assert_eq!(done.gone.bodies + done.left.bodies, list.goes.bodies);
			let came = i64::from(case == "game soon");
			assert_eq!(sqlx::query_scalar::<_, i64>(held).fetch_one(&db).await.unwrap(), 147 + came - done.gone.bodies);
		}
	}

	/// A game is kept whole while a prune cannot know what its bites need:
	/// its final not held, or a bite still to be placed near it; and so is
	/// anything a week old or less.
	#[tokio::test]
	async fn a_prune_keeps_every_body_of_an_unsettled_or_recent_game() {
		for case in ["no final", "to place", "placed nowhere", "recent", "no bite row", "no recording", "no time"] {
			let db = pool().await;
			let plays = plays();
			let third = third_long(&plays);
			keep(&db, Fetched::Scoreboard, &board(), at("2026-10-22T23:00:00Z")).await;
			for tick in 0..20 {
				let page = [live_through(&third), vec![b' '; tick + 1]].concat();
				keep(&db, Fetched::Summary(GAME), &page, wall(&third) + TimeDelta::minutes(i64::try_from(tick).unwrap() * 5)).await;
			}
			let mut now = wall(&third) + TimeDelta::days(30);
			match case {
				"no final" => bite(&db, "n1", Some("in.third-long"), "offered", wall(&third), Some(0)).await,
				"to place" => bite_on(&db, "day:2026-10-22", "n1", Some("in.third-long"), "every-scenario", wall(&third), Some(0)).await,
				// Settled, but an engine bump decides it again, under the
				// teams chosen then.
				"placed nowhere" => {
					// On a phone ten hours fast: only home's clock is near.
					let fast = TimeDelta::hours(10);
					let phone = wall(&third) + fast;
					bite_on(&db, "day:2026-10-22", "n1", Some("in.third-long"), "every-scenario", phone, Some(-fast.num_milliseconds())).await;
					sqlx::query(
						"INSERT INTO bite_match (subject_id, note_id, scenario_id, method, engine_version, matched_at, reason)
						 VALUES (?1, 'n1', 'in.third-long', 'unmatched', ?2, 'then', 'several_in_play')",
					)
					.bind(SUBJECT)
					.bind(i64::from(scenario_engine::ENGINE_VERSION))
					.execute(&db)
					.await
					.unwrap();
				}
				"recent" => now = wall(&third) + TimeDelta::days(6),
				"no time" => {
					bite_on(&db, "day:2026-10-22", "n1", Some("in.third-long"), "every-scenario", wall(&third), Some(0)).await;
					sqlx::raw_sql("DROP TRIGGER game_bite_is_append_only; UPDATE game_bite SET started_at = 'soon'")
						.execute(&db)
						.await
						.unwrap();
				}
				// Half a bite, whichever half: no matching reads it, so only
				// its own time keeps what was near it.
				half => {
					// `bite` gives a note's id as its time.
					bite(&db, &wall(&third).to_rfc3339(), Some("in.third-long"), "offered", wall(&third), Some(0)).await;
					let gone = if half == "no bite row" { "DELETE FROM game_bite" } else { "DELETE FROM voice_note" };
					sqlx::query(gone).execute(&db).await.unwrap();
				}
			}
			let plan = super::prune::plan(&mut db.acquire().await.unwrap(), now).await.unwrap();
			assert_eq!(plan.waiting, usize::from(case == "no final"), "{case}");
			assert_eq!(plan.timeless, usize::from(case == "no time"), "{case}");
			assert_eq!(
				(plan.records.without_bite, plan.records.without_recording),
				(i64::from(case == "no bite row"), i64::from(case == "no recording")),
				"{case}"
			);
			assert_eq!((plan.goes.bodies, plan.differ), (0, 0), "{case}: {plan}");
		}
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
		assert_eq!(
			work(pass(&db, &mut Done::default(), later).await.unwrap()),
			Pass::default(),
			"once: a restart finds nothing left"
		);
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
		assert_eq!(work(pass(&db, &mut done, t + TimeDelta::minutes(1)).await.unwrap()), Pass::default(), "not final yet");

		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		keep(&db, Fetched::Summary(GAME), FINAL, end).await;
		let first = pass(&db, &mut done, end).await.unwrap();
		assert_eq!(
			work(first),
			Pass {
				games: 1,
				bites: 1,
				matched: 1,
				added: 1,
				failed: 0,
				..Pass::default()
			}
		);
		assert_eq!(work(pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap()), Pass::default(), "nothing new");

		bite(&db, "after", Some("post.result"), "offered", end + TimeDelta::minutes(2), None).await;
		let again = pass(&db, &mut done, end + TimeDelta::minutes(20)).await.unwrap();
		assert_eq!(
			work(again),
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
		// #1370: a restart's first pass counts them as fully, so the level
		// never clears on a restart.
		let restarted = pass(&db, &mut Done::default(), t + OVERDUE + TimeDelta::minutes(11)).await.unwrap();
		assert_eq!((restarted.no_final, restarted.never_fetched), (1, 1), "{restarted:?}");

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
		assert_eq!(work(pass(&db, &mut done, later).await.unwrap()), Pass::default(), "nothing changed");

		keep(&db, Fetched::Summary(GAME), FINAL, later).await;
		let grown = pass(&db, &mut done, later + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((grown.games, grown.added), (1, 1), "{grown:?}");
		assert_eq!(matched(&db, "waiting").await, (Method::Nearest, Some(play.id.clone()), Some(30)));
		assert_eq!(work(pass(&db, &mut done, later + TimeDelta::minutes(20)).await.unwrap()), Pass::default(), "and only once");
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
		// A fresh worker: its first pass lists every game (#1370), and R1
		// still bounds what it reconciles.
		let mut done = Done::default();
		let first = pass(&db, &mut done, end).await.unwrap();
		assert_eq!((first.games, first.carried), (BATCH, 3), "{first:?}");
		let carried: Vec<&String> = games.iter().filter(|game| !done.games.contains_key(*game)).collect();
		assert_eq!(carried, games[BATCH..].iter().collect::<Vec<_>>(), "the newest ids wait, oldest first");
		assert!(done.listing.is_pending(&games[BATCH]), "carried, still pending");
		let second = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!(
			(second.games, second.carried, second.listing_reads),
			(3, 0, 0),
			"the rest, a tick later, read again from nothing but the pending set: {second:?}"
		);
		assert_eq!(pass(&db, &mut done, end + TimeDelta::minutes(20)).await.unwrap().games, 0);
	}

	/// #1370: a restart's first pass counts the unreadable bites of every
	/// due game, though R1 leaves some games for later passes.
	#[tokio::test]
	async fn a_restarts_first_pass_counts_a_carried_games_unreadable_bite() {
		let db = pool().await;
		let plays = plays();
		let t = wall(&third_long(&plays));
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let games: Vec<String> = (0..BATCH + 3).map(|n| (401_870_000 + n).to_string()).collect();
		for game in &games {
			keep(&db, Fetched::Summary(game), FINAL, end).await;
			bite_on(&db, game, &["bite-", game].concat(), Some("in.third-long"), "just-happened", t, Some(0)).await;
		}
		// The newest game, past the batch, holds a bite that does not read.
		let last = games.last().unwrap();
		bite_on(&db, last, "drifted", Some("in.third-long"), "just-happened", t, Some(0)).await;
		let mut conn = db.acquire().await.unwrap();
		sqlx::query("PRAGMA ignore_check_constraints = ON").execute(&mut *conn).await.unwrap();
		sqlx::query("DROP TRIGGER game_bite_is_append_only").execute(&mut *conn).await.unwrap();
		sqlx::query("UPDATE game_bite SET mode = 'loud' WHERE note_id = 'drifted'")
			.execute(&mut *conn)
			.await
			.unwrap();
		drop(conn);

		let mut done = Done::default();
		let first = pass(&db, &mut done, end).await.unwrap();
		assert_eq!((first.games, first.carried, first.unreadable), (BATCH, 3, 1), "counted while carried: {first:?}");
		assert!(!done.games.contains_key(last));
		let second = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((second.games, second.unreadable), (3, 1), "counted once reconciled, not twice: {second:?}");
		assert!(done.carried.is_empty());
		assert_eq!(pass(&db, &mut done, end + TimeDelta::minutes(20)).await.unwrap().unreadable, 1);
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
			bite_match::needs_match(&mut conn, GAME, i64::from(scenario_engine::ENGINE_VERSION)).await.unwrap().needs
		};
		reconcile(&db, GAME, end).await.unwrap();
		assert_eq!(matched(&db, "far").await.0, Method::Unmatched);
		assert!(!listed(db.clone()).await, "nothing grew since its match");
		// ESPN revises a play: the log grows.
		let mut revised: Value = serde_json::from_slice(FINAL).unwrap();
		revised["drives"]["previous"][0]["plays"][0]["text"] = json!("A revised play.");
		keep(&db, Fetched::Summary(GAME), revised.to_string().as_bytes(), end + TimeDelta::minutes(30)).await;
		assert!(listed(db.clone()).await);
		assert_eq!(
			reconcile(&db, GAME, end + TimeDelta::minutes(40)).await.unwrap().added,
			1,
			"the new row records the newer log"
		);
		assert!(!listed(db.clone()).await, "and settles");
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
		assert_eq!(work(pass(&db, &mut done, later).await.unwrap()), Pass::default());

		assert_eq!(propose(&db, GAME, SUBJECT, "uploaded-late", "in.third-long", later).await.unwrap(), Proposal::Mapped);
		// The week moved on, and the mapping still brings the game back.
		let after = pass(&db, &mut done, later).await.unwrap();
		assert_eq!((after.games, after.added), (1, 1));
		assert_eq!(work(pass(&db, &mut done, later).await.unwrap()), Pass::default(), "and only once");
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

	/// A bite on `game` already matched under the running engine, as a
	/// pass would leave it: settled.
	async fn settled_bite(db: &SqlitePool, game: &str, note: &str, started: DateTime<Utc>) {
		bite_on(db, game, note, Some("in.third-long"), "just-happened", started, Some(0)).await;
		sqlx::query(
			"INSERT INTO bite_match (subject_id, note_id, scenario_id, play_id, method, gap_seconds, engine_version, matched_at)
			 VALUES (?1, ?2, 'in.third-long', NULL, 'not-a-play', NULL, ?3, '2026-10-23T05:00:00.000Z')",
		)
		.bind(SUBJECT)
		.bind(note)
		.bind(scenario_engine::ENGINE_VERSION)
		.execute(db)
		.await
		.unwrap();
	}

	/// The next week's scoreboard, which no longer lists the game: only the
	/// listing finds it.
	async fn week_moved_on(db: &SqlitePool, end: DateTime<Utc>) {
		let next_week = json!({ "season": { "year": 2026, "type": 2 }, "week": { "number": 9 }, "events": [] }).to_string();
		keep(db, Fetched::Scoreboard, next_week.as_bytes(), end).await;
	}

	/// #1370: many settled bites cost a pass no listing work once a fresh
	/// worker's first pass has read them all; each change since is read by itself, in
	/// rows of its own: a new bite, a new mapping, a log grown past an
	/// `unmatched` bite's row. Each lists its game, though no week holds it.
	#[tokio::test]
	async fn settled_bites_cost_a_pass_nothing_and_each_change_lists_its_game() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let t = wall(&play);
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		// No scoreboard kept: no week, so only the listing finds a game.
		keep(&db, Fetched::Summary(GAME), FINAL, end).await;
		for n in 0..200 {
			settled_bite(&db, GAME, &["settled-", &n.to_string()].concat(), t).await;
		}
		let mut done = Done::default();
		let first = pass(&db, &mut done, end).await.unwrap();
		assert_eq!(
			first,
			Pass {
				listing_reads: 200,
				..Pass::default()
			},
			"every bite, once"
		);
		assert!(matches!(done.listing.phase(), Phase::Steady { .. }));
		let steady = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!(steady, Pass::default(), "200 settled bites, no listing work");

		// A new bite, in a game held as a short final.
		let other = "401873011";
		keep(&db, Fetched::Summary(other), &short_final(&play), t + TimeDelta::minutes(1)).await;
		bite_on(&db, other, "new", None, "said-first", t + TimeDelta::seconds(20), Some(0)).await;
		let new_bite = pass(&db, &mut done, end + TimeDelta::minutes(20)).await.unwrap();
		// Its bite, and the one game its log's new rows are of (listed by
		// its bite already, so not probed).
		assert_eq!((new_bite.games, new_bite.added, new_bite.listing_reads), (1, 1, 2), "{new_bite:?}");
		assert_eq!(work(pass(&db, &mut done, end + TimeDelta::minutes(30)).await.unwrap()), Pass::default());

		// A new mapping.
		// Mapped as the shot writer would once `propose` accepts it (its replay
		// needs the live summary this game was never kept with).
		let mapping = Mapping {
			scenario: "in.third-long".to_owned(),
			proposed_by: "shot-writer",
			catalog_version: i64::from(CATALOG_VERSION),
			engine_version: i64::from(scenario_engine::ENGINE_VERSION),
		};
		let mut conn = db.acquire().await.unwrap();
		bite_match::add_mapping(&mut conn, SUBJECT, "new", &mapping, "2026-10-23T05:00:00.000Z").await.unwrap();
		drop(conn);
		let mapped = pass(&db, &mut done, end + TimeDelta::minutes(40)).await.unwrap();
		assert_eq!((mapped.games, mapped.added, mapped.listing_reads), (1, 1, 1), "{mapped:?}");
		assert_eq!(matched(&db, "new").await.0, Method::Unmatched, "its play is not in the short log");
		assert_eq!(pass(&db, &mut done, end + TimeDelta::minutes(50)).await.unwrap(), Pass::default());

		// Its log grows past the row the unmatched match was made against:
		// the game's plays read once, its one bite probed.
		keep(&db, Fetched::Summary(other), FINAL, end + TimeDelta::minutes(55)).await;
		let grown = pass(&db, &mut done, end + TimeDelta::minutes(60)).await.unwrap();
		assert_eq!((grown.games, grown.added, grown.listing_reads), (1, 1, 2), "{grown:?}");
		// No board lists the game, so its teams and kickoff come from its
		// summary (`game_at`): matched against the grown log.
		assert_eq!(matched(&db, "new").await.0, Method::Nearest, "its play is in the grown log");
		assert_eq!(pass(&db, &mut done, end + TimeDelta::minutes(70)).await.unwrap(), Pass::default(), "settled again");
	}

	/// #1370: a fresh worker's first pass reads every bite, and lists one
	/// matched under an older engine wherever it is.
	#[tokio::test]
	async fn the_first_pass_reads_every_bite_and_finds_an_older_engines_bite() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let t = wall(&play);
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		kept_game(&db, &play).await;
		week_moved_on(&db, end).await;
		for n in 0..BATCH {
			settled_bite(&db, "401873011", &["settled-", &n.to_string()].concat(), t).await;
		}
		bite(&db, "old", Some("in.third-long"), "just-happened", t + TimeDelta::seconds(30), Some(0)).await;
		sqlx::query(
			"INSERT INTO bite_match (subject_id, note_id, scenario_id, play_id, method, gap_seconds, engine_version, matched_at)
			 VALUES (?1, 'old', 'in.third-long', NULL, 'not-a-play', NULL, ?2, '2026-10-23T05:00:00.000Z')",
		)
		.bind(SUBJECT)
		.bind(scenario_engine::ENGINE_VERSION - 1)
		.execute(&db)
		.await
		.unwrap();

		let mut done = Done::default();
		let first = pass(&db, &mut done, end).await.unwrap();
		assert_eq!((first.games, first.added, first.listing_reads), (1, 1, BATCH + 1), "{first:?}");
		assert!(matches!(done.listing.phase(), Phase::Steady { .. }), "steady after one pass");
		assert_eq!(matched(&db, "old").await, (Method::Nearest, Some(play.id.clone()), Some(30)));
		assert_eq!(pass(&db, &mut done, end).await.unwrap(), Pass::default());
	}

	/// #1370: a pending game that holds no final leaves the pending set once
	/// no bite of it needs a match: here, its one bite deleted.
	#[tokio::test]
	async fn a_game_waiting_on_its_final_whose_bites_are_gone_leaves_pending() {
		let db = pool().await;
		let t = at("2026-10-23T01:00:00Z");
		bite_on(&db, "401873999", "elsewhere", Some("in.third-long"), "just-happened", t, Some(0)).await;
		let mut done = Done::default();
		pass(&db, &mut done, t + TimeDelta::minutes(10)).await.unwrap();
		assert!(done.listing.is_pending("401873999"), "no final: waits, pending");
		pass(&db, &mut done, t + TimeDelta::minutes(20)).await.unwrap();
		assert!(done.listing.is_pending("401873999"), "still");
		sqlx::query("DELETE FROM game_bite WHERE note_id = 'elsewhere'").execute(&db).await.unwrap();
		sqlx::query("DELETE FROM voice_note WHERE note_id = 'elsewhere'").execute(&db).await.unwrap();
		let gone = pass(&db, &mut done, t + TimeDelta::minutes(30)).await.unwrap();
		assert!(!done.listing.is_pending("401873999"), "needs nothing: {gone:?}");
	}

	/// #1370, S1: `game_bite` gives a deleted newest bite's rowid to the next
	/// one, so within one game a bite deleted and another subject's said can
	/// hold the same rowid and leave the count as it was. The newest bite's
	/// key tells them apart, so the game is reconciled again.
	#[tokio::test]
	async fn a_bite_taking_a_deleted_bites_rowid_in_its_game_is_a_change() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		kept_game(&db, &play).await;
		let t = wall(&play) + TimeDelta::seconds(30);
		bite(&db, "first", Some("in.third-long"), "just-happened", t, Some(0)).await;
		bite(&db, "second", Some("in.third-long"), "just-happened", t, Some(0)).await;
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let mut done = Done::default();
		assert_eq!(pass(&db, &mut done, end).await.unwrap().added, 2);
		let rowid = |subject: &'static str, note: &'static str| {
			sqlx::query_scalar::<_, i64>("SELECT rowid FROM game_bite WHERE subject_id = ?1 AND note_id = ?2")
				.bind(subject)
				.bind(note)
				.fetch_one(&db)
		};
		let was = rowid(SUBJECT, "second").await.unwrap();
		sqlx::query("DELETE FROM game_bite WHERE note_id = 'second'").execute(&db).await.unwrap();
		sqlx::query("DELETE FROM voice_note WHERE note_id = 'second'").execute(&db).await.unwrap();
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES ('t', 'third', 'game', ?1, 'third', 'audio/webm', 1, 's', 'now')",
		)
		.bind(GAME)
		.execute(&db)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO game_bite (subject_id, note_id, scenario_id, how, live_strip, watching, started_at, clock_offset_ms, mode, catalog_version)
			 VALUES ('t', 'third', 'in.third-long', 'just-happened', '', 1, ?1, 0, 'standard', 1)",
		)
		.bind(t.to_rfc3339_opts(SecondsFormat::Millis, true))
		.execute(&db)
		.await
		.unwrap();
		assert_eq!(rowid("t", "third").await.unwrap(), was, "the rowid given again, in the same game");
		let again = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((again.games, again.added), (1, 1), "{again:?}");
		let mut conn = db.acquire().await.unwrap();
		assert_eq!(newest_match(&mut conn, "t", "third").await.unwrap().unwrap().method, Method::Nearest);
	}

	/// #1370: a game whose reconcile fails stays pending, though nothing
	/// lists it again, and is reconciled once it can be.
	#[tokio::test]
	async fn a_game_that_fails_stays_pending_until_reconciled() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		keep(&db, Fetched::Summary(GAME), FINAL, end).await;
		let mut done = Done::default();
		assert_eq!(pass(&db, &mut done, end).await.unwrap(), Pass::default());
		bite(&db, "broken", Some("in.third-long"), "just-happened", wall(&play) + TimeDelta::seconds(30), Some(0)).await;
		// A match row no build reads, planted past the table's CHECK: the
		// game's reconcile fails on it.
		let mut conn = db.acquire().await.unwrap();
		sqlx::query("PRAGMA ignore_check_constraints = ON").execute(&mut *conn).await.unwrap();
		sqlx::query(
			"INSERT INTO bite_match (subject_id, note_id, scenario_id, play_id, method, gap_seconds, engine_version, matched_at)
			 VALUES (?1, 'broken', 'in.third-long', NULL, 'shrugged', NULL, 1, '2026-10-23T05:00:00.000Z')",
		)
		.bind(SUBJECT)
		.execute(&mut *conn)
		.await
		.unwrap();
		drop(conn);
		for minutes in [10, 20] {
			let failed = pass(&db, &mut done, end + TimeDelta::minutes(minutes)).await.unwrap();
			assert_eq!((failed.failed, failed.games), (1, 0), "{failed:?}");
			assert!(done.listing.is_pending(GAME));
		}
		sqlx::query("DELETE FROM bite_match WHERE note_id = 'broken'").execute(&db).await.unwrap();
		let fixed = pass(&db, &mut done, end + TimeDelta::minutes(30)).await.unwrap();
		assert_eq!((fixed.failed, fixed.games, fixed.added, fixed.listing_reads), (0, 1, 1, 0), "{fixed:?}");
		assert!(!done.listing.is_pending(GAME));
	}

	/// #1370: a bite committed after a pass took its marks is past them, so
	/// that pass does not read it and the next one lists it.
	#[tokio::test]
	async fn a_bite_committed_after_the_marks_is_read_the_next_pass() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		keep(&db, Fetched::Summary(GAME), FINAL, end).await;
		let mut done = Done::default();
		assert_eq!(pass(&db, &mut done, end).await.unwrap(), Pass::default());

		let mut conn = db.acquire().await.unwrap();
		let marks = plan(&mut conn, &done.listing).await.unwrap();
		drop(conn);
		bite(&db, "mid-pass", Some("in.third-long"), "just-happened", wall(&play) + TimeDelta::seconds(30), Some(0)).await;
		let mut conn = db.acquire().await.unwrap();
		let mut passed = Pass::default();
		let got = read(&mut conn, &done.listing, &mut done.days, &marks, &mut passed).await.unwrap();
		drop(conn);
		assert_eq!(done.listing.step(marks, got), Vec::<String>::new(), "past this pass's marks");
		let next = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((next.games, next.added, next.listing_reads), (1, 1, 1), "{next:?}");
	}

	/// #1370: `game_bite` has no `AUTOINCREMENT`, so once its newest bite is
	/// deleted the next bite takes its rowid. The listing sees the bite at
	/// its mark gone and reads every bite again, so the new bite is listed.
	#[tokio::test]
	async fn a_bite_given_a_deleted_bites_rowid_is_still_listed() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		let end = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		let t = wall(&play) + TimeDelta::seconds(30);
		kept_game(&db, &play).await;
		week_moved_on(&db, end).await;
		settled_bite(&db, "401873011", "kept", t).await;
		settled_bite(&db, "401873011", "leaving", t).await;
		let mut done = Done::default();
		pass(&db, &mut done, end).await.unwrap();
		assert!(matches!(done.listing.phase(), Phase::Steady { .. }));
		let rowid = |note: &'static str| sqlx::query_scalar::<_, i64>("SELECT rowid FROM game_bite WHERE note_id = ?1").bind(note).fetch_one(&db);
		let was = rowid("leaving").await.unwrap();
		// Its account deleted, say.
		sqlx::query("DELETE FROM game_bite WHERE note_id = 'leaving'").execute(&db).await.unwrap();
		bite(&db, "new", Some("in.third-long"), "just-happened", t, Some(0)).await;
		assert_eq!(rowid("new").await.unwrap(), was, "the rowid given again");
		let next = pass(&db, &mut done, end + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((next.games, next.added), (1, 1), "{next:?}");
		assert_eq!(matched(&db, "new").await.0, Method::Nearest);
	}

	// GWB22 (paulgsc/server#1388): a bite said with no game known, placed by
	// ESPN's league calendar.

	/// Another game, `SF @ SEA`, for a bite that could be in either.
	const OTHER: &str = "401873099";

	/// ESPN's minute spelling, as the calendar and kickoffs are written.
	fn minute(at: DateTime<Utc>) -> String {
		at.format("%Y-%m-%dT%H:%MZ").to_string()
	}

	/// The league as the scoreboard carries it (`leagues`), for the 2026
	/// season with regular-season week 1 starting at `week1` (07:00Z on a
	/// Wednesday): four preseason weeks before it, eighteen regular weeks,
	/// four postseason weeks, then the Off Season to 2027-08-01. Each end is
	/// written as its last minute, as ESPN writes it.
	fn league(week1: &str) -> Value {
		let week1 = at(week1);
		let span =
			|value: i64, start: DateTime<Utc>, end: DateTime<Utc>| json!({ "value": value.to_string(), "startDate": minute(start), "endDate": minute(end - TimeDelta::minutes(1)) });
		let run = |from: DateTime<Utc>, count: i64| -> Vec<Value> { (0..count).map(|n| span(n + 1, from + TimeDelta::weeks(n), from + TimeDelta::weeks(n + 1))).collect() };
		let pre = week1 - TimeDelta::weeks(4);
		let post = week1 + TimeDelta::weeks(18);
		let off = post + TimeDelta::weeks(4);
		json!([{
			"season": { "year": 2026 },
			"calendar": [
				{ "value": "1", "entries": run(pre, 4) },
				{ "value": "2", "entries": run(week1, 18) },
				{ "value": "3", "entries": run(post, 4) },
				span(4, off, at("2027-08-01T07:00:00Z")),
			],
		}])
	}

	/// Week 1 of the calendar most tests use: week 8 is 2026-10-21 to
	/// 2026-10-28, which holds the recorded game (2026-10-23T00:15Z).
	const WEEK1: &str = "2026-09-02T07:00:00Z";

	/// A scoreboard of `(season type, week)` under the calendar from
	/// `week1`, listing `games`: id, kickoff as ESPN writes it, home, away.
	fn board_in(week1: &str, week: (i64, i64), games: &[(&str, &str, &str, &str)]) -> Vec<u8> {
		let side = |home_away: &str, team: &str| json!({ "homeAway": home_away, "team": { "abbreviation": team }, "score": "0" });
		let events: Vec<Value> = games
			.iter()
			.map(|(id, kickoff, home, away)| {
				let name = [*away, " @ ", *home].concat();
				json!({
					"id": id, "date": kickoff, "shortName": name,
					"status": { "type": { "state": "pre", "completed": false } },
					"competitions": [{ "competitors": [side("home", home), side("away", away)] }],
				})
			})
			.collect();
		json!({ "leagues": league(week1), "season": { "year": 2026, "type": week.0 }, "week": { "number": week.1 }, "events": events })
			.to_string()
			.into_bytes()
	}

	/// [`board_in`] under [`WEEK1`], a regular-season week.
	fn board_of(week: i64, games: &[(&str, &str, &str, &str)]) -> Vec<u8> {
		board_in(WEEK1, (2, week), games)
	}

	/// Week 8 with the recorded game.
	fn week8() -> Vec<u8> {
		board_of(8, &[(GAME, "2026-10-23T00:15Z", "CHI", "NE")])
	}

	/// `board` with game `id`'s status set.
	fn with_status(board: &[u8], id: &str, state: &str, completed: bool) -> Vec<u8> {
		let mut page: Value = serde_json::from_slice(board).unwrap();
		for event in page["events"].as_array_mut().unwrap() {
			if event["id"] == id {
				event["status"] = json!({ "type": { "state": state, "completed": completed } });
			}
		}
		page.to_string().into_bytes()
	}

	/// The recorded game as home keeps it with a calendar: week 8's board
	/// the evening before, and the final once it is over.
	async fn kept_week8(db: &SqlitePool) {
		let plays = plays();
		keep(db, Fetched::Scoreboard, &week8(), at("2026-10-22T23:00:00Z")).await;
		keep(db, Fetched::Summary(GAME), FINAL, wall(plays.last().unwrap()) + TimeDelta::minutes(5)).await;
	}

	/// A bite said with no game known, on `day`, `how` about `scenario`.
	async fn day_bite(db: &SqlitePool, note: &str, scenario: Option<&str>, how: &str, started: DateTime<Utc>, offset_ms: Option<i64>) {
		let day = ["day:", &started.format("%Y-%m-%d").to_string()].concat();
		bite_on(db, &day, note, scenario, how, started, offset_ms).await;
	}

	/// The bite's newest match, whole.
	async fn newest(db: &SqlitePool, note: &str) -> Option<Match> {
		let mut conn = db.acquire().await.unwrap();
		newest_match(&mut conn, SUBJECT, note).await.unwrap()
	}

	/// How many match rows the bite has.
	async fn rows_of(db: &SqlitePool, note: &str) -> i64 {
		sqlx::query_scalar("SELECT COUNT(*) FROM bite_match WHERE note_id = ?1")
			.bind(note)
			.fetch_one(db)
			.await
			.unwrap()
	}

	/// The owner's `game-teams` setting, stored as `value` whether it reads
	/// or not.
	async fn teams(db: &SqlitePool, value: &str, when: &str) {
		admin_setting_repo::append(&mut db.acquire().await.unwrap(), "game-teams", value, admin_setting_repo::SetBy::Owner, when)
			.await
			.unwrap();
	}

	/// A bite said during the game, on the third and long, measured.
	async fn during(db: &SqlitePool, note: &str) -> DateTime<Utc> {
		let play = third_long(&plays());
		let t = wall(&play) + TimeDelta::seconds(30);
		day_bite(db, note, Some("in.third-long"), "just-happened", t, Some(0)).await;
		t
	}

	/// Placed in the one game in play, and matched there as its own bites
	/// are, once its candidates are final and the grace has passed; the next
	/// pass adds nothing. Before the grace it waits, not overdue.
	#[tokio::test]
	async fn a_day_bite_is_placed_in_the_one_game_in_play_and_matched_there() {
		let db = pool().await;
		kept_week8(&db).await;
		let t = during(&db, "day").await;
		let mut done = Done::default();
		let early = pass(&db, &mut done, t + TimeDelta::hours(1)).await.unwrap();
		assert_eq!((early.waiting, early.placed, early.never_fetched, early.no_final), (1, 0, 0, 0), "{early:?}");
		let now = t + POST_GRACE + TimeDelta::minutes(1);
		let first = pass(&db, &mut done, now).await.unwrap();
		assert_eq!((first.placed, first.unplaced, first.waiting, first.added), (1, 0, 0, 1), "{first:?}");
		let held = newest(&db, "day").await.unwrap();
		let play = third_long(&plays());
		assert_eq!(
			(held.placed_in.as_deref(), held.reason, held.method, held.play.as_deref(), held.gap_seconds),
			(Some(GAME), None, Method::Nearest, Some(play.id.as_str()), Some(30))
		);
		let again = pass(&db, &mut done, now + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((again.placed, again.added), (0, 0), "nothing new: {again:?}");
		assert_eq!(rows_of(&db, "day").await, 1);
		// A restart reads it again as its game's bite, and adds nothing.
		let restarted = pass(&db, &mut Done::default(), now + TimeDelta::minutes(20)).await.unwrap();
		assert_eq!((restarted.placed, restarted.added), (0, 0), "{restarted:?}");
	}

	/// Round 3's M1: the feed paused across a roll. Home kept week 8's board,
	/// then nothing until week 10: the bite's week is a lookup of its instant,
	/// so it is placed, never decided on the wrong week.
	#[tokio::test]
	async fn a_feed_paused_across_a_roll_places_by_the_calendar() {
		let db = pool().await;
		kept_week8(&db).await;
		keep(
			&db,
			Fetched::Scoreboard,
			&board_of(10, &[("401873050", "2026-11-06T01:15Z", "KC", "BUF")]),
			at("2026-11-05T12:00:00Z"),
		)
		.await;
		during(&db, "day").await;
		let passed = pass(&db, &mut Done::default(), at("2026-11-05T13:00:00Z")).await.unwrap();
		assert_eq!(passed.placed, 1, "{passed:?}");
		assert_eq!(newest(&db, "day").await.unwrap().placed_in.as_deref(), Some(GAME));
	}

	/// A week home never kept a readable board of waits, counted
	/// `never_fetched` past OVERDUE, and is never decided on a guess.
	#[tokio::test]
	async fn a_week_home_never_saw_waits_counted_never_fetched() {
		let db = pool().await;
		kept_week8(&db).await;
		keep(
			&db,
			Fetched::Scoreboard,
			&board_of(10, &[("401873050", "2026-11-06T01:15Z", "KC", "BUF")]),
			at("2026-11-05T12:00:00Z"),
		)
		.await;
		let t = at("2026-10-31T18:00:00Z");
		day_bite(&db, "week9", Some("in.third-long"), "just-happened", t, Some(0)).await;
		let mut done = Done::default();
		let passed = pass(&db, &mut done, t + OVERDUE + TimeDelta::hours(1)).await.unwrap();
		assert_eq!((passed.waiting, passed.never_fetched, passed.placed, passed.unplaced), (1, 1, 0, 0), "{passed:?}");
		assert_eq!(newest(&db, "week9").await, None);
	}

	/// A week whose window held no board when first looked at is read again:
	/// a board of it kept later (the feed resumed) decides the bite.
	#[tokio::test]
	async fn a_week_first_seen_empty_reads_a_board_kept_later() {
		let db = pool().await;
		kept_week8(&db).await;
		let t = at("2026-10-29T12:00:00Z");
		day_bite(&db, "week9", Some("in.third-long"), "just-happened", t, Some(0)).await;
		let mut done = Done::default();
		let empty = pass(&db, &mut done, t + POST_GRACE + TimeDelta::hours(1)).await.unwrap();
		assert_eq!((empty.waiting, empty.unplaced), (1, 0), "{empty:?}");
		keep(
			&db,
			Fetched::Scoreboard,
			&board_of(9, &[("401873020", "2026-10-30T00:15Z", "KC", "BUF")]),
			t + TimeDelta::hours(10),
		)
		.await;
		let later = pass(&db, &mut done, t + TimeDelta::hours(11)).await.unwrap();
		assert_eq!((later.unplaced, later.waiting), (1, 0), "{later:?}");
		assert_eq!(newest(&db, "week9").await.unwrap().reason, Some(Reason::NoGameInPlay));
	}

	/// Round 4's M1: no "between weeks". A bite on the Tuesday before the
	/// roll, with week 8's board on both sides of it, is in week 8 by the
	/// calendar and decided; one just after the calendar's week change,
	/// before ESPN rolled, is in week 9 once a board of it is kept.
	#[tokio::test]
	async fn a_bite_between_two_boards_of_the_same_week_is_decided() {
		let db = pool().await;
		kept_week8(&db).await;
		keep(&db, Fetched::Scoreboard, &week8(), at("2026-10-27T20:00:00Z")).await;
		keep(&db, Fetched::Scoreboard, &week8(), at("2026-10-28T09:00:00Z")).await;
		keep(
			&db,
			Fetched::Scoreboard,
			&board_of(9, &[("401873020", "2026-10-30T00:15Z", "KC", "BUF")]),
			at("2026-10-29T12:00:00Z"),
		)
		.await;
		day_bite(&db, "tuesday", Some("in.third-long"), "just-happened", at("2026-10-27T12:00:00Z"), Some(0)).await;
		day_bite(&db, "wednesday", Some("in.third-long"), "just-happened", at("2026-10-28T08:00:00Z"), Some(0)).await;
		let passed = pass(&db, &mut Done::default(), at("2026-10-29T13:00:00Z")).await.unwrap();
		assert_eq!((passed.unplaced, passed.waiting), (2, 0), "{passed:?}");
		for note in ["tuesday", "wednesday"] {
			let held = newest(&db, note).await.unwrap();
			assert_eq!((held.reason, held.placed_in, held.method), (Some(Reason::NoGameInPlay), None, Method::Unmatched), "{note}");
		}
	}

	/// Round 4's M2: an outage from week 17 to the Wild Card. A bite in week
	/// 18 is never read as "the week after 17": no board of week 18 was
	/// kept, so it waits.
	#[tokio::test]
	async fn an_outage_across_a_season_type_change_waits_for_the_missing_week() {
		let db = pool().await;
		keep(
			&db,
			Fetched::Scoreboard,
			&board_of(17, &[("401873170", "2027-01-01T01:15Z", "KC", "BUF")]),
			at("2026-12-31T12:00:00Z"),
		)
		.await;
		keep(
			&db,
			Fetched::Scoreboard,
			&board_in(WEEK1, (3, 1), &[("401873300", "2027-01-09T21:30Z", "KC", "HOU")]),
			at("2027-01-08T12:00:00Z"),
		)
		.await;
		let t = at("2027-01-03T20:00:00Z");
		day_bite(&db, "week18", Some("in.third-long"), "just-happened", t, Some(0)).await;
		let passed = pass(&db, &mut Done::default(), t + OVERDUE + TimeDelta::hours(1)).await.unwrap();
		assert_eq!((passed.waiting, passed.never_fetched, passed.unplaced), (1, 1, 0), "{passed:?}");
	}

	/// Round 4's S1: a game postponed past ESPN's roll (2020's BAL–PIT). The
	/// week before's newest board gives its new kickoff, inside the bite's
	/// week; the bite's own week's board does not list it. It is a
	/// candidate, and the bite is placed in it.
	#[tokio::test]
	async fn a_game_postponed_past_the_roll_is_still_a_candidate() {
		let db = pool().await;
		let plays = plays();
		// Week 9 is 2026-10-21 to 2026-10-28 here; the game was week 8's.
		let week1 = "2026-08-26T07:00:00Z";
		keep(
			&db,
			Fetched::Scoreboard,
			&board_in(week1, (2, 8), &[(GAME, "2026-10-23T00:15Z", "CHI", "NE")]),
			at("2026-10-20T12:00:00Z"),
		)
		.await;
		keep(
			&db,
			Fetched::Scoreboard,
			&board_in(week1, (2, 9), &[("401873020", "2026-10-26T00:15Z", "KC", "BUF")]),
			at("2026-10-21T12:00:00Z"),
		)
		.await;
		keep(&db, Fetched::Summary(GAME), FINAL, wall(plays.last().unwrap()) + TimeDelta::minutes(5)).await;
		let t = during(&db, "late").await;
		let passed = pass(&db, &mut Done::default(), t + POST_GRACE + TimeDelta::minutes(1)).await.unwrap();
		assert_eq!(passed.placed, 1, "{passed:?}");
		let held = newest(&db, "late").await.unwrap();
		let play = third_long(&plays);
		assert_eq!(
			(held.placed_in.as_deref(), held.method, held.play.as_deref()),
			(Some(GAME), Method::Nearest, Some(play.id.as_str())),
			"matched though no board at its time lists the game"
		);
	}

	/// Round 3's M2 and S2: boards that do not read are passed over, the
	/// newest one included, and a game whose kickoff does not read waits.
	#[tokio::test]
	async fn an_unreadable_board_is_passed_over_and_an_unread_kickoff_waits() {
		let db = pool().await;
		kept_week8(&db).await;
		keep(&db, Fetched::Scoreboard, b"<html>", at("2026-10-23T05:00:00Z")).await;
		let t = during(&db, "day").await;
		let passed = pass(&db, &mut Done::default(), t + POST_GRACE + TimeDelta::minutes(1)).await.unwrap();
		assert_eq!(passed.placed, 1, "{passed:?}");

		let db = pool().await;
		keep(&db, Fetched::Scoreboard, &board_of(8, &[(GAME, "Thursday", "CHI", "NE")]), at("2026-10-22T23:00:00Z")).await;
		let plays = plays();
		keep(&db, Fetched::Summary(GAME), FINAL, wall(plays.last().unwrap()) + TimeDelta::minutes(5)).await;
		let t = during(&db, "day").await;
		let passed = pass(&db, &mut Done::default(), t + OVERDUE + TimeDelta::hours(1)).await.unwrap();
		assert_eq!((passed.waiting, passed.never_fetched, passed.placed), (1, 1, 0), "{passed:?}");
	}

	/// Round 1's M1 and round 3's S1: a waiting bite whose basis is unchanged
	/// costs nothing and takes no slot, though an identical board is kept
	/// every pass; a whole final kept is a change, and it is decided.
	#[tokio::test]
	async fn an_unchanged_basis_takes_no_slot_while_identical_boards_land() {
		let db = pool().await;
		keep(&db, Fetched::Scoreboard, &week8(), at("2026-10-22T23:00:00Z")).await;
		let t = during(&db, "day").await;
		let mut done = Done::default();
		let mut now = t + POST_GRACE + TimeDelta::minutes(1);
		let first = pass(&db, &mut done, now).await.unwrap();
		assert_eq!((first.waiting, first.placings), (1, 1), "waits on the game's final: {first:?}");
		for _ in 0..3 {
			now += TimeDelta::minutes(10);
			keep(&db, Fetched::Scoreboard, &week8(), now - TimeDelta::minutes(1)).await;
			let held = pass(&db, &mut done, now).await.unwrap();
			assert_eq!((held.waiting, held.placings, held.placed), (1, 0, 0), "{held:?}");
		}
		let plays = plays();
		keep(&db, Fetched::Summary(GAME), FINAL, wall(plays.last().unwrap()) + TimeDelta::minutes(5)).await;
		let placed = pass(&db, &mut done, now + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((placed.placed, placed.placings), (1, 1), "{placed:?}");
		assert_eq!(done.days.due(), 0);
	}

	/// Several in play: the followed team tells them apart; a setting that
	/// does not read holds only the bites that need it; a game the week's
	/// newest board calls off is not in play.
	#[tokio::test]
	async fn several_in_play_are_told_apart_by_the_followed_team_or_not_at_all() {
		let db = pool().await;
		let plays = plays();
		let two = board_of(8, &[(GAME, "2026-10-23T00:15Z", "CHI", "NE"), (OTHER, "2026-10-23T02:00Z", "SEA", "SF")]);
		keep(&db, Fetched::Scoreboard, &two, at("2026-10-22T23:00:00Z")).await;
		let over = wall(plays.last().unwrap()) + TimeDelta::minutes(5);
		keep(&db, Fetched::Summary(GAME), FINAL, over).await;
		keep(&db, Fetched::Summary(OTHER), FINAL, over).await;
		teams(&db, r#"{"teams":"SEA"}"#, "2026-10-01T00:00:00Z").await;
		day_bite(&db, "one", Some("in.third-long"), "just-happened", at("2026-10-23T01:00:00Z"), Some(0)).await;
		day_bite(&db, "two", Some("in.third-long"), "just-happened", at("2026-10-23T02:30:00Z"), Some(0)).await;
		let mut done = Done::default();
		let now = at("2026-10-23T12:00:00Z");
		let unread = pass(&db, &mut done, now).await.unwrap();
		assert_eq!((unread.placed, unread.waiting), (1, 1), "only the bite of several waits: {unread:?}");
		assert_eq!(newest(&db, "one").await.unwrap().placed_in.as_deref(), Some(GAME));
		assert_eq!(newest(&db, "two").await, None);
		teams(&db, r#"{"teams":["SEA"]}"#, "2026-10-23T12:05:00Z").await;
		let read = pass(&db, &mut done, now + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!(read.placed, 1, "{read:?}");
		assert_eq!(newest(&db, "two").await.unwrap().placed_in.as_deref(), Some(OTHER));

		// Following both tells them apart no more; called off, one is out.
		let db = pool().await;
		keep(&db, Fetched::Scoreboard, &two, at("2026-10-22T23:00:00Z")).await;
		keep(&db, Fetched::Summary(GAME), FINAL, over).await;
		keep(&db, Fetched::Summary(OTHER), FINAL, over).await;
		teams(&db, r#"{"teams":["CHI","SEA"]}"#, "2026-10-01T00:00:00Z").await;
		day_bite(&db, "two", Some("in.third-long"), "just-happened", at("2026-10-23T02:30:00Z"), Some(0)).await;
		pass(&db, &mut Done::default(), now).await.unwrap();
		assert_eq!(newest(&db, "two").await.unwrap().reason, Some(Reason::SeveralInPlay));
		let db = pool().await;
		keep(&db, Fetched::Scoreboard, &two, at("2026-10-22T23:00:00Z")).await;
		keep(&db, Fetched::Scoreboard, &with_status(&two, OTHER, "post", false), at("2026-10-23T05:00:00Z")).await;
		keep(&db, Fetched::Summary(GAME), FINAL, over).await;
		day_bite(&db, "two", Some("in.third-long"), "just-happened", at("2026-10-23T02:30:00Z"), Some(0)).await;
		pass(&db, &mut Done::default(), now).await.unwrap();
		assert_eq!(newest(&db, "two").await.unwrap().placed_in.as_deref(), Some(GAME), "the other called off");
	}

	/// The decision is final: an unplaced bite stays so as its game's log
	/// grows, and a mapping only renames it, its reason kept.
	#[tokio::test]
	async fn an_unplaced_bite_is_final_and_a_mapping_only_renames_it() {
		let db = pool().await;
		kept_week8(&db).await;
		let t = at("2026-10-24T12:00:00Z");
		day_bite(&db, "first", None, "said-first", t, Some(0)).await;
		let mut done = Done::default();
		let now = t + POST_GRACE + TimeDelta::minutes(1);
		pass(&db, &mut done, now).await.unwrap();
		let held = newest(&db, "first").await.unwrap();
		assert_eq!((held.method, held.reason, held.scenario), (Method::NoScenario, Some(Reason::NoGameInPlay), None));
		keep(&db, Fetched::Summary(GAME), &live_through(&third_long(&plays())), now).await;
		pass(&db, &mut done, now + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!(rows_of(&db, "first").await, 1, "the log grew: still final");
		let mapping = Mapping {
			scenario: "in.third-long".to_owned(),
			proposed_by: "shot-writer",
			catalog_version: i64::from(CATALOG_VERSION),
			engine_version: i64::from(scenario_engine::ENGINE_VERSION),
		};
		bite_match::add_mapping(&mut db.acquire().await.unwrap(), SUBJECT, "first", &mapping, "2026-10-25T00:00:00.000Z")
			.await
			.unwrap();
		let renamed = pass(&db, &mut done, now + TimeDelta::minutes(20)).await.unwrap();
		assert_eq!((renamed.unplaced, renamed.placed), (1, 0), "{renamed:?}");
		let held = newest(&db, "first").await.unwrap();
		assert_eq!(
			(held.method, held.reason, held.scenario.as_deref(), held.placed_in),
			(Method::Unmatched, Some(Reason::NoGameInPlay), Some("in.third-long"), None)
		);
		pass(&db, &mut done, now + TimeDelta::minutes(30)).await.unwrap();
		pass(&db, &mut Done::default(), now + TimeDelta::minutes(40)).await.unwrap();
		assert_eq!(rows_of(&db, "first").await, 2, "renamed once, and a restart adds nothing");
	}

	/// A placed bite is a bite of its game: unmatched against a short log,
	/// it is matched again once the log holds its play, still placed there.
	#[tokio::test]
	async fn a_placed_bite_is_matched_again_when_its_games_log_grows() {
		let db = pool().await;
		let plays = plays();
		let play = third_long(&plays);
		keep(&db, Fetched::Scoreboard, &week8(), at("2026-10-22T23:00:00Z")).await;
		keep(&db, Fetched::Summary(GAME), &short_final(&play), wall(plays.last().unwrap()) + TimeDelta::minutes(5)).await;
		let t = during(&db, "day").await;
		let mut done = Done::default();
		let now = t + POST_GRACE + TimeDelta::minutes(1);
		pass(&db, &mut done, now).await.unwrap();
		let held = newest(&db, "day").await.unwrap();
		assert_eq!((held.method, held.placed_in.as_deref()), (Method::Unmatched, Some(GAME)));
		keep(&db, Fetched::Summary(GAME), FINAL, now + TimeDelta::minutes(1)).await;
		let again = pass(&db, &mut done, now + TimeDelta::minutes(10)).await.unwrap();
		assert_eq!((again.games, again.added), (1, 1), "{again:?}");
		let held = newest(&db, "day").await.unwrap();
		assert_eq!(
			(held.method, held.placed_in.as_deref(), held.play.as_deref()),
			(Method::Nearest, Some(GAME), Some(play.id.as_str()))
		);
	}

	/// An engine bump places a day bite again: its old match, made under an
	/// older engine, says nothing now.
	#[tokio::test]
	async fn an_engine_bump_places_a_day_bite_again() {
		let db = pool().await;
		kept_week8(&db).await;
		let t = during(&db, "day").await;
		sqlx::query(
			"INSERT INTO bite_match (subject_id, note_id, scenario_id, method, engine_version, matched_at, reason)
			 VALUES (?1, 'day', 'in.third-long', 'unmatched', ?2, '2026-10-23T12:00:00.000Z', 'several_in_play')",
		)
		.bind(SUBJECT)
		.bind(i64::from(scenario_engine::ENGINE_VERSION) - 1)
		.execute(&db)
		.await
		.unwrap();
		let passed = pass(&db, &mut Done::default(), t + POST_GRACE + TimeDelta::minutes(1)).await.unwrap();
		assert_eq!(passed.placed, 1, "{passed:?}");
		let held = newest(&db, "day").await.unwrap();
		assert_eq!((held.placed_in.as_deref(), held.reason), (Some(GAME), None));
	}

	/// S9 (#1355): a placed bite said on an unmeasured clock that misses its
	/// play's window is counted once, not again each pass.
	#[tokio::test(flavor = "multi_thread")]
	async fn a_placed_bites_unmeasured_miss_is_counted_once() {
		let db = pool().await;
		kept_week8(&db).await;
		let play = third_long(&plays());
		let t = wall(&play) + TimeDelta::seconds(30) - TimeDelta::minutes(3);
		day_bite(&db, "slow", Some("in.third-long"), "just-happened", t, None).await;
		let now = t + POST_GRACE + TimeDelta::minutes(1);
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let mut done = Done::default();
		metrics::with_local_recorder(&recorder, || {
			tokio::task::block_in_place(|| {
				tokio::runtime::Handle::current().block_on(async {
					pass(&db, &mut done, now).await.unwrap();
					pass(&db, &mut done, now + TimeDelta::minutes(10)).await.unwrap();
					pass(&db, &mut Done::default(), now + TimeDelta::minutes(20)).await.unwrap();
				});
			});
		});
		let held = newest(&db, "slow").await.unwrap();
		assert_eq!((held.method, held.placed_in.as_deref()), (Method::Unmatched, Some(GAME)));
		assert_eq!(held::seen(&snapshotter).counted(Step::BiteUnmeasuredClock), Some(1));
	}

	/// A bite said with no game known is never read as a game's id: never
	/// listed under its day, and never counted waiting on a final of it.
	#[tokio::test]
	async fn a_day_bite_is_never_listed_as_a_game() {
		let db = pool().await;
		kept_week8(&db).await;
		let t = during(&db, "day").await;
		bite(&db, "game", Some("in.third-long"), "just-happened", t, Some(0)).await;
		let mut done = Done::default();
		let passed = pass(&db, &mut done, t + POST_GRACE + TimeDelta::minutes(1)).await.unwrap();
		assert_eq!((passed.games, passed.placed, passed.no_final, passed.never_fetched), (1, 1, 0, 0), "{passed:?}");
		assert!(!done.listing.is_pending("day:2026-10-23"));
	}
}
