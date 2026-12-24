//! One pass of the game feed: fetch what is due, keep every response, then
//! read it.
//!
//! - **What is due** is [`Schedule`]'s call, in memory: the scoreboard as
//!   its [`Watch`] says (every [`Cadence::scoreboard`] while a chosen game is
//!   near or a game overruns its end read, else asleep until the soonest of
//!   the next chosen kickoff less [`Cadence::margin`], a listed game's end
//!   read and [`Cadence::refresh`] after the last read); a chosen game's
//!   summary every [`Cadence::live`] while
//!   the game is live, or from its kickoff until a summary says it started
//!   (the scoreboard may be minutes stale at kickoff); once more after it goes
//!   final; and never again once a final summary is kept.
//! - **A chosen team's season** (paulgsc/server#1346, CLK8): each team
//!   `settings::GameTeams` names has its schedule fetched about once a
//!   [`Cadence::refresh`], counted from the newest one kept that reads, so a restart
//!   does not fetch it again. None when the setting names no team (every
//!   game): there is no team's season to keep.
//! - **Kept first.** Each response is stored raw, then read, then its plays
//!   appended, in one transaction (`game_feed_repo::keep`). A fetch that got
//!   no response at all stores nothing and is logged by kind.
//! - **Backs off.** A 429, any other non-200, an unreadable body or no
//!   response pushes that target out exponentially from its own cadence, to
//!   at most [`Cadence::backoff_cap`] (a season: from the scoreboard's
//!   cadence to at most [`Cadence::refresh`]); its next good response resets
//!   it.
//! - **No network in tests.** Fetching is the [`Fetch`] port.

use crate::settings::Teams;
use chrono::{DateTime, Duration as Span, SecondsFormat, Utc};
use game_feed_repo::{Fetched, Read, Response};
use nfl_feed::{scoreboard::Scoreboard, FeedError, GameState};
use sqlx::SqlitePool;
use std::{
	collections::{BTreeMap, BTreeSet},
	future::Future,
	time::Duration,
};

/// How long after kickoff a game the feed still calls `pre` is polled at the
/// live cadence. Past it, the game waits for the scoreboard to say it began
/// (a delayed or postponed game).
pub const PRE_GRACE: Span = Span::hours(4);

/// How long after kickoff a `post` game the scoreboard does not call
/// completed is fetched.
///
/// Such a game was postponed or cancelled; it is left after this, and
/// followed again if the scoreboard says `pre` once more.
pub const POST_GRACE: Span = Span::hours(8);

/// What a fetch answered.
#[derive(Debug, Clone)]
pub struct Answer {
	pub status: u16,
	pub body: Vec<u8>,
}

/// A fetch that got no answer, by kind: never a URL or a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoAnswer(pub &'static str);

/// The network, as the pass sees it.
pub trait Fetch: Send + Sync {
	fn get(&self, url: &str) -> impl Future<Output = Result<Answer, NoAnswer>> + Send;

	/// [`Fetch::get`] for a reader that wants only a 200's body: a 200 whose
	/// body passes `max` bytes is refused as `too_big`, and another status's
	/// body may be left unread.
	///
	/// This default reads the whole answer first, which suits a fake.
	/// [`ReqwestFetch`] stops reading once the body passes `max`, so an answer
	/// over the cap costs home at most `max` bytes and one chunk.
	fn get_at_most(&self, url: &str, max: usize) -> impl Future<Output = Result<Answer, NoAnswer>> + Send {
		async move {
			let answer = self.get(url).await?;
			if answer.status == 200 && answer.body.len() > max {
				return Err(NoAnswer(TOO_BIG));
			}
			Ok(answer)
		}
	}
}

/// The kind of an answer refused for passing its cap.
const TOO_BIG: &str = "too_big";

/// Fetches `url`, at most `max` bytes.
///
/// Its body when it answered 200 within `max`, else the failure's kind:
/// `too_big`, `refused` (a status other than 200), or the [`NoAnswer`]'s.
/// The keepers of `paulgsc/testing`'s files share it (`call_weeks::pass`).
///
/// # Errors
/// The failure's kind, never a URL or a body.
pub async fn fetch_capped<F: Fetch>(fetch: &F, url: &str, max: usize) -> Result<Vec<u8>, &'static str> {
	match fetch.get_at_most(url, max).await {
		Ok(Answer { status: 200, body }) => Ok(body),
		Ok(_) => Err("refused"),
		Err(no_answer) => Err(no_answer.0),
	}
}

/// [`Fetch`] over `reqwest`. [`Fetch::get`] reads a whole answer, whatever
/// its status: the game feed keeps every response raw, uncapped (GA3).
#[derive(Debug, Clone)]
pub struct ReqwestFetch {
	client: outbound::Client,
}

impl ReqwestFetch {
	#[must_use]
	pub const fn new(client: outbound::Client) -> Self {
		Self { client }
	}
}

/// A `reqwest` failure's kind.
fn no_answer(err: &reqwest::Error) -> NoAnswer {
	NoAnswer(if err.is_timeout() {
		"timeout"
	} else if err.is_connect() {
		"connect"
	} else {
		"transport"
	})
}

impl ReqwestFetch {
	/// `url`'s answer, read as [`read_body`] does.
	async fn read(&self, url: &str, max: usize, only_ok: bool) -> Result<Answer, NoAnswer> {
		let response = self.client.get(url).send().await.map_err(|err| no_answer(&err))?;
		read_body(response, max, only_ok).await
	}
}

/// An answer with its body read in chunks to at most `max` bytes; with
/// `only_ok`, another status's body is left unread.
async fn read_body(mut response: reqwest::Response, max: usize, only_ok: bool) -> Result<Answer, NoAnswer> {
	let status = response.status().as_u16();
	if only_ok && status != 200 {
		return Ok(Answer { status, body: Vec::new() });
	}
	// A declared length over the cap is refused before any of the body.
	if response.content_length().is_some_and(|length| usize::try_from(length).map_or(true, |length| length > max)) {
		return Err(NoAnswer(TOO_BIG));
	}
	let mut body = Vec::new();
	while let Some(chunk) = response.chunk().await.map_err(|err| no_answer(&err))? {
		if body.len().saturating_add(chunk.len()) > max {
			return Err(NoAnswer(TOO_BIG));
		}
		body.extend_from_slice(&chunk);
	}
	Ok(Answer { status, body })
}

impl Fetch for ReqwestFetch {
	async fn get(&self, url: &str) -> Result<Answer, NoAnswer> {
		self.read(url, usize::MAX, false).await
	}

	async fn get_at_most(&self, url: &str, max: usize) -> Result<Answer, NoAnswer> {
		self.read(url, max, true).await
	}
}

/// How often each thing is fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cadence {
	/// The scoreboard while a chosen game is near ([`Watch::Awake`]).
	pub scoreboard: Duration,
	pub live: Duration,
	pub backoff_cap: Duration,
	/// How long before a chosen game's kickoff the scoreboard wakes.
	pub margin: Duration,
	/// The longest the scoreboard sleeps between reads, so a game added,
	/// moved or flexed into the week is learnt within it.
	pub refresh: Duration,
}

/// Where the scoreboard stands between reads: the feed's states, one of
/// which holds after every pass ([`Schedule::watch`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
	/// Not read yet, or a chosen game is live, past kickoff and not final, or
	/// within [`Cadence::margin`] of kickoff, or any game was still live at
	/// its end read: next read at `at`, one
	/// [`Cadence::scoreboard`] after the last (at once before the first).
	Awake { at: DateTime<Utc> },
	/// No chosen game near: next read at `until`, the soonest of the next
	/// chosen kickoff less [`Cadence::margin`], any listed game's end read
	/// (its kickoff plus [`PRE_GRACE`], so every game is seen over), and
	/// [`Cadence::refresh`] after the last read; never sooner than
	/// [`Watch::Awake`] would be.
	Asleep { until: DateTime<Utc> },
	/// The last read failed, the first included: next read at `at`, its
	/// backoff, whatever the games.
	BackingOff { at: DateTime<Utc> },
}

impl Watch {
	/// When the scoreboard is next read.
	#[must_use]
	pub const fn due_at(self) -> DateTime<Utc> {
		match self {
			Self::Awake { at } | Self::BackingOff { at } => at,
			Self::Asleep { until } => until,
		}
	}
}

/// When one thing is next fetched, and how many fetches of it in a row went
/// wrong. `call_weeks` schedules its pass with it too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
	next_at: DateTime<Utc>,
	failures: u32,
}

impl Target {
	pub(crate) const fn now(now: DateTime<Utc>) -> Self {
		Self { next_at: now, failures: 0 }
	}

	/// Whether it is due at `now`.
	pub(crate) fn due(&self, now: DateTime<Utc>) -> bool {
		self.next_at <= now
	}

	pub(crate) fn succeeded(&mut self, now: DateTime<Utc>, every: Duration) {
		self.failures = 0;
		self.next_at = now + span(every);
	}

	/// `every` doubled per failure in a row, to at most `cap`.
	pub(crate) fn failed(&mut self, now: DateTime<Utc>, every: Duration, cap: Duration) {
		self.failures = self.failures.saturating_add(1);
		let factor = 2_u32.saturating_pow(self.failures.min(16));
		self.next_at = now + span(every.saturating_mul(factor).min(cap));
	}
}

fn span(duration: Duration) -> Span {
	Span::from_std(duration).unwrap_or(Span::MAX)
}

/// One game the feed follows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Track {
	kickoff: Option<DateTime<Utc>>,
	/// Its sides' teams, home first, as the scoreboard spells them.
	teams: [Option<String>; 2],
	state: Option<GameState>,
	/// The scoreboard says the game is final (`post` and completed).
	completed: bool,
	/// A summary saying the game is final, with its plays whole, is kept:
	/// nothing more to fetch (`game_feed_repo::whole_final`).
	done: bool,
	/// The newest summary said final but held too few plays (#1350): fetched
	/// again, backing off, and held open as `game-feed/short_final`.
	short_final: bool,
	answered: Answered,
	target: Target,
}

/// What is wrong with the answers a game's summary got (#1185).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Answered {
	/// The newest `200` for it did not read as a summary: held open as
	/// `game-feed/unreadable`.
	unreadable: bool,
	/// The game was live at the newest summary, which held no play: held open
	/// as `game-feed/no_plays`.
	no_plays: bool,
}

impl Track {
	/// Whether this game's summary is fetched at all, now.
	fn followed(&self, now: DateTime<Utc>) -> bool {
		match self.state {
			_ if self.done => false,
			Some(GameState::In) => true,
			// A completed game is fetched until its final summary is kept,
			// however late home first sees it; one not completed
			// (postponed or cancelled) only for the grace.
			// A game called off before its kickoff waits for it, so one
			// postponed days ahead does not keep the feed awake until then.
			Some(GameState::Post) => self.completed || self.kickoff.is_some_and(|kickoff| kickoff <= now && now - kickoff < POST_GRACE),
			Some(GameState::Pre) | None => self.kickoff.is_some_and(|kickoff| kickoff <= now && now - kickoff < PRE_GRACE),
		}
	}

	/// Whether its summary is fetched now, for `teams`: a chosen game while
	/// followed, and a game no team chose once the scoreboard calls it
	/// completed, until a summary of it reads final, so the record holds
	/// every game's end and every bite can be matched (the owner, 2026-11-21,
	/// on #3329). Only a chosen game's kickoff wakes the scoreboard
	/// ([`Track::near`]); any game's end does ([`Track::end_read`]).
	fn fetched(&self, now: DateTime<Utc>, teams: &Teams) -> bool {
		self.followed(now) && (self.completed || self.chosen(teams))
	}

	/// Whether `teams` choose this game.
	fn chosen(&self, teams: &Teams) -> bool {
		let [home, away] = &self.teams;
		teams.follows(home.as_deref(), away.as_deref())
	}

	/// Whether the scoreboard stays awake for it: followed now, or not yet
	/// final and within `margin` of its kickoff.
	fn near(&self, now: DateTime<Utc>, margin: Span) -> bool {
		self.followed(now) || (!self.done && self.kickoff.is_some_and(|kickoff| now < kickoff && kickoff - margin <= now))
	}

	/// When the scoreboard reads to see this game over, chosen or not: its
	/// kickoff plus [`PRE_GRACE`], a game's usual length and some. So a game
	/// no team chose is seen completed while the scoreboard still lists it,
	/// and its final summary is kept ([`Track::fetched`]), even when it ends
	/// the week and the scoreboard moves on before the next daily read.
	fn end_read(&self) -> Option<DateTime<Utc>> {
		if self.done || self.completed {
			return None;
		}
		self.kickoff.map(|kickoff| kickoff + PRE_GRACE)
	}

	/// Whether it was live at its end read and has not been read over yet:
	/// the scoreboard stays awake until it is, to at most [`POST_GRACE`]
	/// after kickoff.
	fn overrunning(&self, now: DateTime<Utc>) -> bool {
		self.state == Some(GameState::In) && self.end_read().is_some_and(|end| end <= now) && self.kickoff.is_some_and(|kickoff| now - kickoff < POST_GRACE)
	}
}

/// The later of two states: a scoreboard read before a summary never moves
/// a game back.
fn later(held: Option<GameState>, seen: Option<GameState>) -> Option<GameState> {
	let rank = |state: Option<GameState>| match state {
		None => 0,
		Some(GameState::Pre) => 1,
		Some(GameState::In) => 2,
		Some(GameState::Post) => 3,
	};
	if rank(seen) >= rank(held) {
		seen
	} else {
		held
	}
}

/// What the worker knows between passes: when to fetch what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
	scoreboard: Target,
	/// When the scoreboard was last read well: `None` before the first.
	read_at: Option<DateTime<Utc>>,
	/// The newest `200` for the scoreboard did not read as one (#1185).
	board_unreadable: bool,
	/// Teams the newest `200` for whose season did not read as one (#1185).
	seasons_unreadable: BTreeSet<String>,
	games: BTreeMap<String, Track>,
	/// Each chosen team's season fetch, by team; a team no longer chosen is
	/// dropped, and one chosen again starts from what home kept of it.
	seasons: BTreeMap<String, Target>,
}

impl Schedule {
	/// Nothing known yet: the scoreboard is due at once.
	#[must_use]
	pub const fn new(now: DateTime<Utc>) -> Self {
		Self {
			scoreboard: Target::now(now),
			read_at: None,
			board_unreadable: false,
			seasons_unreadable: BTreeSet::new(),
			games: BTreeMap::new(),
			seasons: BTreeMap::new(),
		}
	}

	/// Chosen games being followed now: live, or past kickoff and not yet
	/// final.
	#[must_use]
	pub fn followed(&self, now: DateTime<Utc>, teams: &Teams) -> usize {
		self.chosen(teams).filter(|track| track.followed(now)).count()
	}

	/// Whether a season fetch now could hold up a chosen game: one followed or
	/// within `margin` of its kickoff, to at most [`POST_GRACE`] after it. A
	/// game stuck past that (a summary that never reads final, #534) never
	/// holds the seasons up for good, and one with no kickoff never holds
	/// them.
	fn holds_seasons(&self, now: DateTime<Utc>, teams: &Teams, margin: Span) -> bool {
		self
			.chosen(teams)
			.any(|track| track.near(now, margin) && track.kickoff.is_some_and(|kickoff| now - kickoff < POST_GRACE))
	}

	/// Whether no chosen game is near or in play at `now`, by a scoreboard read
	/// in this run: what the feed's own upkeep waits for ([`super::back`]). One
	/// in play counts however long ago it kicked off, and with no kickoff.
	pub(super) fn quiet(&self, now: DateTime<Utc>, teams: &Teams, margin: Duration) -> bool {
		let in_play = self.chosen(teams).any(|track| track.state == Some(GameState::In) && !track.done);
		self.read_at.is_some() && !in_play && !self.holds_seasons(now, teams, span(margin))
	}

	/// The week as a scoreboard read at `now` gives it, with no game done.
	#[cfg(test)]
	pub(super) fn learned(&mut self, board: &Scoreboard, now: DateTime<Utc>) {
		self.learn(board, &[], now, &Teams::default());
		self.read_at = Some(now);
	}

	/// How many games the newest summary called final short of their plays
	/// (#1350): each is read again, backing off, until a whole final is kept.
	#[must_use]
	pub fn short_finals(&self) -> usize {
		self.games.values().filter(|track| track.short_final && !track.done).count()
	}

	/// How many of the things the feed still fetches answered, newest, a `200`
	/// it can't read (#1185).
	///
	/// Counted over the scoreboard, each game's summary and each
	/// team's season. Each is asked again, backing off, so it is a level; a
	/// refusal or no answer in between says nothing of the shape, and leaves
	/// it.
	#[must_use]
	pub fn unreadable(&self, now: DateTime<Utc>, teams: &Teams) -> usize {
		usize::from(self.board_unreadable) + self.seasons_unreadable.len() + self.games.values().filter(|track| track.answered.unreadable && track.fetched(now, teams)).count()
	}

	/// How many games the feed still fetches that were live at their newest
	/// summary, which held no play (#1185).
	///
	/// Every game is one for its first minutes.
	#[must_use]
	pub fn without_plays(&self, now: DateTime<Utc>, teams: &Teams) -> usize {
		self.games.values().filter(|track| track.answered.no_plays && track.fetched(now, teams)).count()
	}

	fn chosen<'a>(&'a self, teams: &'a Teams) -> impl Iterator<Item = &'a Track> + 'a {
		self.games.values().filter(move |track| track.chosen(teams))
	}

	/// Where the scoreboard stands at `now`, for the games `teams` choose.
	///
	/// Worked out from what the schedule holds each time it is asked, never
	/// stored, so a change of `teams` moves it at the next pass.
	#[must_use]
	pub fn watch(&self, now: DateTime<Utc>, teams: &Teams, cadence: Cadence) -> Watch {
		let at = self.scoreboard.next_at;
		if self.scoreboard.failures > 0 {
			return Watch::BackingOff { at };
		}
		let Some(read_at) = self.read_at else { return Watch::Awake { at } };
		let margin = span(cadence.margin);
		if self.chosen(teams).any(|track| track.near(now, margin)) || self.games.values().any(|track| track.overrunning(now)) {
			return Watch::Awake { at };
		}
		let next_kickoff = self
			.chosen(teams)
			.filter(|track| !track.done)
			.filter_map(|track| track.kickoff)
			.filter(|kickoff| now < *kickoff)
			.min()
			.map(|kickoff| kickoff - margin);
		// Any game's end not yet read past, so the record keeps it (C888).
		let next_end = self.games.values().filter_map(Track::end_read).filter(|end| read_at < *end).min();
		let refresh = read_at + span(cadence.refresh);
		let until = [next_kickoff, next_end].into_iter().flatten().fold(refresh, DateTime::min);
		Watch::Asleep { until: until.max(at) }
	}

	/// Learn the week from a scoreboard. `done` names the games already kept
	/// final. A game no longer listed is dropped unless its summary is still
	/// fetched ([`Track::fetched`]): a game no team chose and not completed
	/// is never fetched, so never `done`, and would otherwise be kept, and
	/// fetched all at once if every game were chosen later.
	fn learn(&mut self, board: &Scoreboard, done: &[String], now: DateTime<Utc>, teams: &Teams) {
		for game in &board.games {
			let track = self.games.entry(game.id.clone()).or_insert_with(|| Track {
				kickoff: None,
				teams: [None, None],
				state: None,
				completed: false,
				done: done.contains(&game.id),
				short_final: false,
				answered: Answered::default(),
				target: Target::now(now),
			});
			track.kickoff = game.kickoff.or(track.kickoff);
			track.teams = [game.home.team.clone(), game.away.team.clone()];
			track.completed = game.status.is_final();
			// `pre` again after `post` is a postponed game rescheduled under
			// the same event id: follow it again from its new kickoff.
			track.state = if game.status.state == Some(GameState::Pre) && !track.done {
				game.status.state
			} else {
				later(track.state, game.status.state)
			};
		}
		self.games.retain(|id, track| board.games.iter().any(|game| &game.id == id) || track.fetched(now, teams));
	}

	fn due(&self, now: DateTime<Utc>, teams: &Teams) -> Vec<String> {
		self
			.games
			.iter()
			.filter(|(_, track)| track.fetched(now, teams) && track.target.next_at <= now)
			.map(|(id, _)| id.clone())
			.collect()
	}
}

/// What a pass did, by counts and kinds only.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Pass {
	/// The kind of each fetch: what the response read as
	/// (`game_feed_repo::Read::kind`), or why there was none.
	pub fetched: Vec<&'static str>,
	/// Play-log rows added.
	pub added: usize,
}

/// The clock, as an ISO-8601 UTC string `fetched_at` is kept in.
fn stamp(at: DateTime<Utc>) -> String {
	at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Fetch, keep and read whatever is due at `clock()`, for the games `teams`
/// choose.
///
/// # Errors
/// A storage failure, which ends the pass. What was kept before it stays
/// kept; the target it failed on is fetched again next pass.
pub async fn run_once<F: Fetch>(
	db: &SqlitePool,
	fetch: &F,
	schedule: &mut Schedule,
	cadence: Cadence,
	teams: &Teams,
	clock: &(dyn Fn() -> DateTime<Utc> + Sync),
) -> Result<Pass, sqlx::Error> {
	let mut pass = Pass::default();
	let now = clock();
	if schedule.watch(now, teams, cadence).due_at() <= now {
		let url = nfl_feed::scoreboard_url();
		let read = fetch_and_keep(db, fetch, Fetched::Scoreboard, &url, clock, &mut pass).await;
		if read.is_err() {
			// A storage failure ends the pass; the target still waits, so
			// a failing store is not asked again every wake.
			schedule.scoreboard.failed(now, cadence.scoreboard, cadence.backoff_cap);
		}
		let read = read?;
		schedule.board_unreadable = still_unreadable(schedule.board_unreadable, read.as_ref());
		match read {
			Some(Read::Scoreboard(board)) => {
				let mut done = Vec::new();
				let mut conn = db.acquire().await?;
				for game in board.games.iter().filter(|game| !schedule.games.contains_key(&game.id)) {
					if game_feed_repo::holds_final(&mut conn, &game.id).await? {
						done.push(game.id.clone());
					}
				}
				schedule.learn(&board, &done, now, teams);
				schedule.scoreboard.succeeded(now, cadence.scoreboard);
				schedule.read_at = Some(now);
			}
			_ => schedule.scoreboard.failed(now, cadence.scoreboard, cadence.backoff_cap),
		}
	}
	for game in schedule.due(now, teams) {
		let url = nfl_feed::summary_url(&game);
		let read = fetch_and_keep(db, fetch, Fetched::Summary(&game), &url, clock, &mut pass).await;
		let Some(track) = schedule.games.get_mut(&game) else { continue };
		if read.is_err() {
			track.target.failed(now, cadence.live, cadence.backoff_cap);
		}
		let read = read?;
		track.answered.unreadable = still_unreadable(track.answered.unreadable, read.as_ref());
		match read {
			Some(Read::Summary(summary)) => {
				track.state = later(track.state, summary.status.state);
				// Live by either page's word: a summary whose header moved
				// says no state, and has no play to show for it.
				track.answered.no_plays = track.state == Some(GameState::In) && summary.plays.is_empty();
				// The summary's own word, not the scoreboard's: the
				// scoreboard can say `post` before the summary has the
				// last plays.
				track.done = game_feed_repo::whole_final(&game_feed_repo::Standing::from(&*summary));
				// A final short of its plays (#1350) is read again, backing
				// off from the live cadence, never taken as the game's end.
				track.short_final = summary.status.is_final() && !track.done;
				if track.short_final {
					track.target.failed(now, cadence.live, cadence.backoff_cap);
				} else {
					track.target.succeeded(now, cadence.live);
				}
			}
			_ => track.target.failed(now, cadence.live, cadence.backoff_cap),
		}
	}
	seasons(db, fetch, schedule, cadence, teams, clock, &mut pass).await?;
	Ok(pass)
}

/// Fetch, keep and read at most one chosen team's season that is due at
/// `clock()`.
///
/// A team first seen this run is due a [`Cadence::refresh`] after the newest
/// season home kept of it, or at once when it kept none that reads. A good
/// read is next due a refresh later. Anything else backs off from the
/// scoreboard's cadence, doubling to at most a refresh: a season is wanted
/// about daily, and a team ESPN refuses (a name it does not know) then costs
/// a refusal a day, not one every [`Cadence::backoff_cap`].
///
/// It never holds up a game: from [`Cadence::margin`] before a chosen
/// kickoff, and while the game is followed, to at most [`POST_GRACE`] after
/// it, no season is fetched; and at most one is fetched a pass, so a start
/// or a new choice of many teams spreads them over as many wakes. Only the teams named are
/// fetched, so a setting that names none fetches no season.
async fn seasons<F: Fetch>(
	db: &SqlitePool,
	fetch: &F,
	schedule: &mut Schedule,
	cadence: Cadence,
	teams: &Teams,
	clock: &(dyn Fn() -> DateTime<Utc> + Sync),
	pass: &mut Pass,
) -> Result<(), sqlx::Error> {
	let now = clock();
	schedule.seasons.retain(|team, _| teams.iter().any(|named| named == team));
	schedule.seasons_unreadable.retain(|team| schedule.seasons.contains_key(team));
	for team in teams.iter() {
		if schedule.seasons.contains_key(team) {
			continue;
		}
		let mut conn = db.acquire().await?;
		let kept = game_feed_repo::schedule(&mut conn, team, &stamp(now)).await?;
		let next_at = match kept.map(|kept| DateTime::parse_from_rfc3339(&kept.fetched_at)) {
			Some(Ok(fetched)) => fetched.with_timezone(&Utc) + span(cadence.refresh),
			None => now,
			// `fetched_at` is `stamp`'s, so this is a store that no longer
			// holds what it wrote: said and counted, and the season due now,
			// since nothing says when it was fetched.
			Some(Err(err)) => {
				crate::metrics::instruments::record_error("game_feed", "fetched_at");
				tracing::error!(error = %err, "game feed: a kept season's fetched_at does not read");
				now
			}
		};
		schedule.seasons.insert(team.to_owned(), Target { next_at, failures: 0 });
	}
	if schedule.holds_seasons(now, teams, span(cadence.margin)) {
		return Ok(());
	}
	let Some(team) = schedule
		.seasons
		.iter()
		.filter(|(_, target)| target.due(now))
		.min_by_key(|(_, target)| target.next_at)
		.map(|(team, _)| team.clone())
	else {
		return Ok(());
	};
	let url = nfl_feed::schedule_url(&team);
	let read = fetch_and_keep(db, fetch, Fetched::Schedule(&team), &url, clock, pass).await;
	// A storage failure backs the season off too, so a failing store is not
	// asked again every wake, and then ends the pass.
	if let Some(target) = schedule.seasons.get_mut(&team) {
		if matches!(read, Ok(Some(Read::Schedule(_)))) {
			target.succeeded(now, cadence.refresh);
		} else {
			target.failed(now, cadence.scoreboard, cadence.refresh);
		}
	}
	if still_unreadable(schedule.seasons_unreadable.contains(&team), read?.as_ref()) {
		schedule.seasons_unreadable.insert(team);
	} else {
		schedule.seasons_unreadable.remove(&team);
	}
	Ok(())
}

/// Whether a target's newest `200` did not read (#1185), after `read`: a
/// refusal, or no answer, leaves it as it `was`. `not_asked` did read: it is
/// a season with no game, as a team may have for months a year, which nothing
/// on home could clear. It is also a season naming another team or none, so a
/// change of only those fields is seen on the dashboard alone.
const fn still_unreadable(was: bool, read: Option<&Read>) -> bool {
	match read {
		Some(Read::Unreadable(FeedError::NotJson(_) | FeedError::NotAnObject)) => true,
		None | Some(Read::Status(_)) => was,
		Some(Read::Unreadable(FeedError::NotAsked) | Read::Scoreboard(_) | Read::Summary(_) | Read::Schedule(_)) => false,
	}
}

/// One fetch: kept, if anything answered, and read. `None` when nothing
/// answered.
async fn fetch_and_keep<F: Fetch>(
	db: &SqlitePool,
	fetch: &F,
	fetched: Fetched<'_>,
	url: &str,
	clock: &(dyn Fn() -> DateTime<Utc> + Sync),
	pass: &mut Pass,
) -> Result<Option<Read>, sqlx::Error> {
	let answer = match fetch.get(url).await {
		Ok(answer) => answer,
		Err(NoAnswer(kind)) => {
			pass.fetched.push(kind);
			return Ok(None);
		}
	};
	let fetched_at = stamp(clock());
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let kept = game_feed_repo::keep(
		&mut tx,
		&Response {
			fetched,
			url,
			fetched_at: &fetched_at,
			status: answer.status,
			body: &answer.body,
		},
	)
	.await?;
	tx.commit().await?;
	pass.fetched.push(kept.read.kind());
	pass.added += kept.added;
	Ok(Some(kept.read))
}

#[cfg(test)]
mod tests {
	use super::*;
	use sqlx::sqlite::SqlitePoolOptions;
	use std::sync::Mutex;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

	const BOARD: &[u8] = include_bytes!("../../../../../crates/nfl_feed/testdata/scoreboard-2026-week8.json");
	const FINAL: &[u8] = include_bytes!("../../../../../crates/nfl_feed/testdata/summary-401873010-final.json");
	const PRE: &[u8] = include_bytes!("../../../../../crates/nfl_feed/testdata/summary-401873023-pre.json");

	/// The week-8 game the tests follow, and its kickoff.
	const GAME: &str = "401873023";
	const KICKOFF: &str = "2026-10-30T00:15:00Z";

	const CADENCE: Cadence = Cadence {
		scoreboard: Duration::from_secs(600),
		live: Duration::from_secs(15),
		backoff_cap: Duration::from_secs(900),
		margin: Duration::from_secs(3600),
		refresh: Duration::from_secs(86_400),
	};

	/// Canned answers by URL, each used once, in order; the URLs asked are
	/// recorded.
	#[derive(Default)]
	struct Canned {
		answers: Mutex<Vec<(String, Result<Answer, NoAnswer>)>>,
		asked: Mutex<Vec<String>>,
	}

	impl Canned {
		fn answer(&self, url: &str, status: u16, body: &[u8]) {
			self.answers.lock().unwrap().push((url.to_owned(), Ok(Answer { status, body: body.to_vec() })));
		}

		fn fail(&self, url: &str, kind: &'static str) {
			self.answers.lock().unwrap().push((url.to_owned(), Err(NoAnswer(kind))));
		}

		fn asked(&self) -> Vec<String> {
			std::mem::take(&mut *self.asked.lock().unwrap())
		}
	}

	impl Fetch for Canned {
		async fn get(&self, url: &str) -> Result<Answer, NoAnswer> {
			self.asked.lock().unwrap().push(url.to_owned());
			let mut answers = self.answers.lock().unwrap();
			let at = answers.iter().position(|(canned, _)| canned == url).unwrap_or_else(|| panic!("nothing canned for {url}"));
			answers.remove(at).1
		}
	}

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	/// An answer of `status` whose body is `body`, its length known.
	fn answer(status: u16, body: Vec<u8>) -> reqwest::Response {
		reqwest::Response::from(axum::http::Response::builder().status(status).body(body).unwrap())
	}

	/// A body that never ends and has no length: 64 KiB chunks, each counted
	/// in `pulled` as it is read.
	struct Unending {
		pulled: std::sync::Arc<std::sync::atomic::AtomicUsize>,
		/// A length it declares, though it never ends.
		declared: Option<u64>,
	}

	impl http_body::Body for Unending {
		type Data = axum::body::Bytes;
		type Error = std::convert::Infallible;

		fn poll_frame(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
			self.pulled.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
			std::task::Poll::Ready(Some(Ok(http_body::Frame::data(axum::body::Bytes::from(vec![b' '; 0x10000])))))
		}

		fn size_hint(&self) -> http_body::SizeHint {
			self.declared.map_or_else(http_body::SizeHint::default, http_body::SizeHint::with_exact)
		}
	}

	fn unending(status: u16, pulled: &std::sync::Arc<std::sync::atomic::AtomicUsize>, declared: Option<u64>) -> reqwest::Response {
		let body = reqwest::Body::wrap(Unending {
			pulled: std::sync::Arc::clone(pulled),
			declared,
		});
		reqwest::Response::from(axum::http::Response::builder().status(status).body(body).unwrap())
	}

	const MIB: usize = 1_048_576;

	#[tokio::test]
	async fn an_answer_within_the_cap_is_read_whole() {
		let read = read_body(answer(200, b"hello".to_vec()), 5, true).await;
		assert_eq!(read.map(|a| a.body), Ok(b"hello".to_vec()));
	}

	#[tokio::test]
	async fn a_declared_length_over_the_cap_is_refused_before_its_body() {
		let pulled = std::sync::Arc::default();
		let read = read_body(unending(200, &pulled, Some(u64::try_from(MIB).unwrap() + 1)), MIB, true).await;
		assert_eq!(read.map(|a| a.status), Err(NoAnswer("too_big")));
		assert_eq!(pulled.load(std::sync::atomic::Ordering::SeqCst), 0, "none of its body is read");
	}

	/// An answer with no length that never ends: the read stops at the chunk
	/// that passes the cap, 1 MiB and one chunk in.
	#[tokio::test]
	async fn an_unending_answer_is_refused_once_it_passes_the_cap() {
		let pulled = std::sync::Arc::default();
		let read = tokio::time::timeout(Duration::from_secs(10), read_body(unending(200, &pulled, None), MIB, true)).await;
		assert_eq!(read.map(|r| r.map(|a| a.status)), Ok(Err(NoAnswer("too_big"))));
		assert_eq!(pulled.load(std::sync::atomic::Ordering::SeqCst), MIB / 0x10000 + 1);
	}

	/// Another status is a refusal whatever its size, and its body is not read.
	#[tokio::test]
	async fn a_refusal_over_the_cap_is_still_a_refusal() {
		let declared = read_body(answer(503, vec![b' '; MIB + 1]), MIB, true).await;
		assert_eq!(declared.map(|a| (a.status, a.body.len())), Ok((503, 0)));
		let pulled = std::sync::Arc::default();
		let unread = read_body(unending(404, &pulled, None), MIB, true).await;
		assert_eq!(unread.map(|a| (a.status, a.body.len())), Ok((404, 0)));
		assert_eq!(pulled.load(std::sync::atomic::Ordering::SeqCst), 0, "its body is never read");
		let refused = Canned::default();
		refused.answers.lock().unwrap().push((
			String::from("x"),
			Ok(Answer {
				status: 503,
				body: vec![b' '; MIB + 1],
			}),
		));
		assert_eq!(fetch_capped(&refused, "x", MIB).await, Err("refused"));
	}

	fn at(text: &str) -> DateTime<Utc> {
		DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
	}

	fn kickoff_plus(seconds: i64) -> DateTime<Utc> {
		at(KICKOFF) + Span::seconds(seconds)
	}

	/// The real final summary, relabelled as `GAME`'s, so one game can be
	/// followed from before kickoff to the end.
	fn final_of_game() -> Vec<u8> {
		std::str::from_utf8(FINAL).unwrap().replace("401873010", GAME).into_bytes()
	}

	/// The final summary with its status set back to live and the last
	/// `drop` plays not yet made.
	fn live_of_game(drop: usize) -> Vec<u8> {
		let mut page: serde_json::Value = serde_json::from_slice(&final_of_game()).unwrap();
		page["header"]["competitions"][0]["status"]["type"]["state"] = serde_json::json!("in");
		page["header"]["competitions"][0]["status"]["type"]["completed"] = serde_json::json!(false);
		for _ in 0..drop {
			let drives = page["drives"]["previous"].as_array_mut().unwrap();
			let plays = drives.last_mut().unwrap()["plays"].as_array_mut().unwrap();
			plays.pop();
			if plays.is_empty() {
				drives.pop();
			}
		}
		page.to_string().into_bytes()
	}

	async fn pass_at(db: &SqlitePool, fetch: &Canned, schedule: &mut Schedule, now: DateTime<Utc>) -> Pass {
		run_once(db, fetch, schedule, CADENCE, &Teams::default(), &move || now).await.unwrap()
	}

	#[tokio::test]
	async fn a_game_is_followed_from_kickoff_to_its_final_fetch_and_then_left() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let game_url = nfl_feed::summary_url(GAME);

		// An hour before kickoff: the scoreboard, and no summary.
		let mut schedule = Schedule::new(kickoff_plus(-3600));
		fetch.answer(&board_url, 200, BOARD);
		let pass = pass_at(&db, &fetch, &mut schedule, kickoff_plus(-3600)).await;
		assert_eq!(pass.fetched, ["scoreboard"]);
		assert_eq!(fetch.asked(), std::slice::from_ref(&board_url));
		assert_eq!(schedule.followed(kickoff_plus(-3600), &Teams::default()), 0);
		// Nothing is due until the scoreboard's cadence comes round.
		assert_eq!(pass_at(&db, &fetch, &mut schedule, kickoff_plus(-3599)).await, Pass::default());

		// At kickoff the scoreboard still says `pre`, but the game is past
		// its kickoff: its summary is fetched, at the live cadence.
		fetch.answer(&board_url, 200, BOARD);
		fetch.answer(&game_url, 200, PRE);
		let pass = pass_at(&db, &fetch, &mut schedule, kickoff_plus(1)).await;
		assert_eq!(pass.fetched, ["scoreboard", "summary"]);
		assert_eq!(pass_at(&db, &fetch, &mut schedule, kickoff_plus(10)).await, Pass::default(), "not before 15 s");

		fetch.answer(&game_url, 200, &live_of_game(30));
		let pass = pass_at(&db, &fetch, &mut schedule, kickoff_plus(16)).await;
		assert_eq!((pass.fetched.as_slice(), pass.added), (&["summary"][..], 150));
		fetch.answer(&game_url, 200, &live_of_game(10));
		assert_eq!(pass_at(&db, &fetch, &mut schedule, kickoff_plus(31)).await.added, 20);

		// Final: one last fetch, then nothing more for this game.
		fetch.answer(&game_url, 200, &final_of_game());
		assert_eq!(pass_at(&db, &fetch, &mut schedule, kickoff_plus(46)).await.added, 10);
		assert_eq!(schedule.followed(kickoff_plus(61), &Teams::default()), 0);
		assert_eq!(pass_at(&db, &fetch, &mut schedule, kickoff_plus(61)).await, Pass::default());
		assert!(fetch.asked().iter().all(|url| url == &board_url || url == &game_url));

		// The log the worker kept replays from its responses.
		let mut conn = db.acquire().await.unwrap();
		let stored = game_feed_repo::log(&mut conn).await.unwrap();
		assert_eq!(stored.len(), 180);
		assert_eq!(game_feed_repo::replay(&mut conn).await.unwrap(), stored);
	}

	#[tokio::test]
	async fn a_restart_does_not_fetch_a_game_it_already_holds_final() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let mut page: serde_json::Value = serde_json::from_slice(BOARD).unwrap();
		page["events"][0]["status"]["type"]["state"] = serde_json::json!("post");
		page["events"][0]["status"]["type"]["completed"] = serde_json::json!(true);
		let final_board = page.to_string();

		let mut first = Schedule::new(kickoff_plus(0));
		fetch.answer(&board_url, 200, final_board.as_bytes());
		fetch.answer(&nfl_feed::summary_url(GAME), 200, &final_of_game());
		assert_eq!(pass_at(&db, &fetch, &mut first, kickoff_plus(0)).await.fetched, ["scoreboard", "summary"]);

		let mut restarted = Schedule::new(kickoff_plus(60));
		fetch.answer(&board_url, 200, final_board.as_bytes());
		assert_eq!(pass_at(&db, &fetch, &mut restarted, kickoff_plus(60)).await.fetched, ["scoreboard"]);
	}

	#[tokio::test]
	async fn a_refusal_or_no_answer_backs_off_to_the_cap_and_a_good_answer_resets_it() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let start = kickoff_plus(-86_400);
		let mut schedule = Schedule::new(start);

		fetch.answer(&board_url, 429, b"Too Many Requests");
		assert_eq!(pass_at(&db, &fetch, &mut schedule, start).await.fetched, ["rate_limited"]);
		// 600 s doubled once is past the 900 s cap.
		assert_eq!(schedule.scoreboard.next_at, start + Span::seconds(900));
		fetch.fail(&board_url, "timeout");
		assert_eq!(pass_at(&db, &fetch, &mut schedule, start + Span::seconds(900)).await.fetched, ["timeout"]);
		assert_eq!(schedule.scoreboard.next_at, start + Span::seconds(1800));
		fetch.answer(&board_url, 200, b"<html>maintenance</html>");
		assert_eq!(pass_at(&db, &fetch, &mut schedule, start + Span::seconds(1800)).await.fetched, ["not_json"]);
		assert_eq!(schedule.scoreboard.failures, 3);
		fetch.answer(&board_url, 200, BOARD);
		pass_at(&db, &fetch, &mut schedule, start + Span::seconds(2700)).await;
		assert_eq!((schedule.scoreboard.failures, schedule.scoreboard.next_at), (0, start + Span::seconds(3300)));

		// A live summary backs off from the live cadence: 30 s, then 60 s.
		let mut target = Target::now(start);
		target.failed(start, CADENCE.live, CADENCE.backoff_cap);
		assert_eq!(target.next_at, start + Span::seconds(30));
		target.failed(start, CADENCE.live, CADENCE.backoff_cap);
		assert_eq!(target.next_at, start + Span::seconds(60));

		// Every answer was kept, the refusals included; the timeout had none.
		let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_response").fetch_one(&db).await.unwrap();
		assert_eq!(kept, 3);
	}

	#[tokio::test]
	async fn a_game_is_left_only_once_its_own_summary_is_final() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let game_url = nfl_feed::summary_url(GAME);
		let mut page: serde_json::Value = serde_json::from_slice(BOARD).unwrap();
		page["events"][0]["status"]["type"]["state"] = serde_json::json!("post");
		page["events"][0]["status"]["type"]["completed"] = serde_json::json!(true);
		let final_board = page.to_string();

		// The scoreboard says final while the summary is still live: the
		// game is fetched again, and left only once its summary is final.
		let mut schedule = Schedule::new(kickoff_plus(10_000));
		fetch.answer(&board_url, 200, final_board.as_bytes());
		fetch.answer(&game_url, 200, &live_of_game(10));
		pass_at(&db, &fetch, &mut schedule, kickoff_plus(10_000)).await;
		assert_eq!(schedule.followed(kickoff_plus(10_015), &Teams::default()), 1);
		let mut conn = db.acquire().await.unwrap();
		assert!(!game_feed_repo::holds_final(&mut conn, GAME).await.unwrap(), "a live summary is not final");
		drop(conn);
		fetch.answer(&game_url, 200, &final_of_game());
		assert_eq!(pass_at(&db, &fetch, &mut schedule, kickoff_plus(10_015)).await.added, 10);
		assert_eq!(schedule.followed(kickoff_plus(10_030), &Teams::default()), 0);
	}

	/// #1350: a final summary short of its plays (ESPN's body missing its
	/// drives) is not the game's end: the game is read again, backing off,
	/// held open meanwhile, and left once a whole final is kept.
	#[tokio::test]
	async fn a_final_short_of_its_plays_is_read_again_until_whole() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let game_url = nfl_feed::summary_url(GAME);
		let mut page: serde_json::Value = serde_json::from_slice(BOARD).unwrap();
		page["events"][0]["status"]["type"]["state"] = serde_json::json!("post");
		page["events"][0]["status"]["type"]["completed"] = serde_json::json!(true);
		let final_board = page.to_string();
		let mut short: serde_json::Value = serde_json::from_slice(&final_of_game()).unwrap();
		short["drives"] = serde_json::json!({});

		let mut schedule = Schedule::new(kickoff_plus(10_000));
		fetch.answer(&board_url, 200, final_board.as_bytes());
		fetch.answer(&game_url, 200, short.to_string().as_bytes());
		pass_at(&db, &fetch, &mut schedule, kickoff_plus(10_000)).await;
		assert_eq!(schedule.short_finals(), 1);
		assert_eq!(schedule.followed(kickoff_plus(10_015), &Teams::default()), 1, "still followed");
		assert!(
			!schedule.due(kickoff_plus(10_015), &Teams::default()).contains(&GAME.to_owned()),
			"backing off, not at the live cadence"
		);
		let mut conn = db.acquire().await.unwrap();
		assert!(!game_feed_repo::holds_final(&mut conn, GAME).await.unwrap(), "a short final is no final");
		drop(conn);

		// Read again once its backoff has passed, and left once whole.
		fetch.answer(&board_url, 200, final_board.as_bytes());
		fetch.answer(&game_url, 200, &final_of_game());
		assert!(pass_at(&db, &fetch, &mut schedule, kickoff_plus(10_000 + 900)).await.added > 0);
		assert_eq!(schedule.short_finals(), 0);
		assert_eq!(schedule.followed(kickoff_plus(10_000 + 915), &Teams::default()), 0);
		let mut conn = db.acquire().await.unwrap();
		assert!(game_feed_repo::holds_final(&mut conn, GAME).await.unwrap());
	}

	/// #1185: a season that does not read is held until one does. One that
	/// holds no game does read, as every team's is out of season, and a team
	/// no longer chosen owes none.
	#[tokio::test]
	async fn a_season_that_does_not_read_is_held_and_an_empty_one_is_not() {
		let db = pool().await;
		let fetch = Canned::default();
		let (board_url, season_url) = (nfl_feed::scoreboard_url(), nfl_feed::schedule_url("SF"));
		let (mut now, sf) = (at(TUESDAY), teams(&["SF"]));
		let mut schedule = Schedule::new(now);
		let empty = br#"{"team":{"abbreviation":"SF"},"events":[]}"#;
		for (body, kind, held) in [(&b"<html>"[..], "not_json", 1), (&empty[..], "not_asked", 0), (&b"[]"[..], "not_an_object", 1)] {
			fetch.answer(&board_url, 200, &board(&[]));
			fetch.answer(&season_url, 200, body);
			assert!(season_for(&db, &fetch, &mut schedule, now, &sf).await.fetched.contains(&kind), "{kind}");
			assert_eq!(schedule.unreadable(now, &sf), held, "{kind}");
			// Past any backoff.
			now += Span::days(2);
		}
		fetch.answer(&board_url, 200, &board(&[]));
		fetch.answer(&nfl_feed::schedule_url("KC"), 200, empty);
		season_for(&db, &fetch, &mut schedule, now, &teams(&["KC"])).await;
		assert_eq!(schedule.unreadable(now, &teams(&["KC"])), 0, "SF is no longer chosen");
	}

	/// #1185: a `200` the feed can't read is a level, held while it is asked
	/// again and through a refusal, and gone once one reads; so is a live
	/// game whose summary holds no play.
	#[tokio::test]
	async fn an_answer_that_does_not_read_and_a_live_game_with_no_plays_are_held() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let game_url = nfl_feed::summary_url(GAME);
		let mut page: serde_json::Value = serde_json::from_slice(BOARD).unwrap();
		page["events"][0]["status"]["type"]["state"] = serde_json::json!("in");
		let mut live: serde_json::Value = serde_json::from_slice(FINAL).unwrap();
		live["header"]["competitions"][0]["status"]["type"]["state"] = serde_json::json!("in");
		live["header"]["competitions"][0]["status"]["type"]["completed"] = serde_json::json!(false);
		let mut bare = live.clone();
		bare["drives"] = serde_json::json!({});

		let mut schedule = Schedule::new(kickoff_plus(60));
		// Far enough apart that every backoff has passed.
		let mut now = kickoff_plus(60);
		// The scoreboard first, with nothing yet known to fetch.
		fetch.answer(&board_url, 200, b"<html>");
		pass_at(&db, &fetch, &mut schedule, now).await;
		assert_eq!(schedule.unreadable(now, &Teams::default()), 1, "the scoreboard");
		now += Span::seconds(1000);
		fetch.answer(&board_url, 500, b"busy");
		pass_at(&db, &fetch, &mut schedule, now).await;
		assert_eq!(schedule.unreadable(now, &Teams::default()), 1, "a refusal says nothing of the shape");

		for (body, unreadable, no_plays) in [
			(b"[]".to_vec(), 1, 0),
			(bare.to_string().into_bytes(), 0, 1),
			(live.to_string().into_bytes(), 0, 0),
			// A page that lost its header too: the scoreboard says it is live.
			(b"{}".to_vec(), 0, 1),
		] {
			now += Span::seconds(1000);
			fetch.answer(&board_url, 200, page.to_string().as_bytes());
			fetch.answer(&game_url, 200, &body);
			pass_at(&db, &fetch, &mut schedule, now).await;
			let seen = (schedule.unreadable(now, &Teams::default()), schedule.without_plays(now, &Teams::default()));
			assert_eq!(seen, (unreadable, no_plays), "{} bytes", body.len());
		}
	}

	#[tokio::test]
	async fn a_postponed_game_is_not_final_and_is_followed_again_once_rescheduled() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let game_url = nfl_feed::summary_url(GAME);
		let board_with = |state: &str, date: &str| {
			let mut page: serde_json::Value = serde_json::from_slice(BOARD).unwrap();
			page["events"][0]["status"]["type"]["state"] = serde_json::json!(state);
			page["events"][0]["status"]["type"]["completed"] = serde_json::json!(false);
			page["events"][0]["date"] = serde_json::json!(date);
			page.to_string()
		};
		let mut postponed: serde_json::Value = serde_json::from_slice(PRE).unwrap();
		postponed["header"]["competitions"][0]["status"]["type"]["state"] = serde_json::json!("post");

		let mut schedule = Schedule::new(kickoff_plus(60));
		fetch.answer(&board_url, 200, board_with("post", "2026-10-30T00:15Z").as_bytes());
		fetch.answer(&game_url, 200, postponed.to_string().as_bytes());
		pass_at(&db, &fetch, &mut schedule, kickoff_plus(60)).await;
		let mut conn = db.acquire().await.unwrap();
		assert!(!game_feed_repo::holds_final(&mut conn, GAME).await.unwrap(), "postponed is not final");
		drop(conn);

		// Two days on, the scoreboard has it again, before a new kickoff.
		let later_kickoff = at(KICKOFF) + Span::days(2);
		fetch.answer(&board_url, 200, board_with("pre", "2026-11-01T00:15Z").as_bytes());
		pass_at(&db, &fetch, &mut schedule, later_kickoff - Span::hours(1)).await;
		assert_eq!(schedule.followed(later_kickoff - Span::hours(1), &Teams::default()), 0, "not before its new kickoff");
		assert_eq!(schedule.followed(later_kickoff + Span::seconds(1), &Teams::default()), 1);
	}

	#[tokio::test]
	async fn a_completed_game_first_seen_long_after_is_still_fetched() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let mut page: serde_json::Value = serde_json::from_slice(BOARD).unwrap();
		page["events"][0]["status"]["type"]["state"] = serde_json::json!("post");
		page["events"][0]["status"]["type"]["completed"] = serde_json::json!(true);
		let a_day_on = at(KICKOFF) + Span::days(1);
		let mut schedule = Schedule::new(a_day_on);
		fetch.answer(&board_url, 200, page.to_string().as_bytes());
		fetch.answer(&nfl_feed::summary_url(GAME), 200, &final_of_game());
		assert_eq!(pass_at(&db, &fetch, &mut schedule, a_day_on).await.fetched, ["scoreboard", "summary"]);
		assert_eq!(schedule.followed(a_day_on + Span::seconds(15), &Teams::default()), 0);
	}

	/// A scoreboard of the games given, each `(id, kickoff, state, home,
	/// away)`, none completed.
	fn board(games: &[(&str, &str, &str, &str, &str)]) -> Vec<u8> {
		let events: Vec<serde_json::Value> = games
			.iter()
			.map(|(id, date, state, home, away)| {
				serde_json::json!({
					"id": id,
					"date": date,
					"status": { "type": { "state": state, "completed": false } },
					"competitions": [{ "competitors": [
						{ "homeAway": "home", "team": { "abbreviation": home } },
						{ "homeAway": "away", "team": { "abbreviation": away } },
					] }],
				})
			})
			.collect();
		serde_json::json!({ "events": events }).to_string().into_bytes()
	}

	fn teams(named: &[&str]) -> Teams {
		Teams::try_from(named.iter().map(|team| (*team).to_owned()).collect::<Vec<_>>()).unwrap()
	}

	/// A pass for the games `chosen` names. Their seasons are the season
	/// tests' ([`season_for`]): each is held as fetched, a year off.
	async fn pass_for(db: &SqlitePool, fetch: &Canned, schedule: &mut Schedule, now: DateTime<Utc>, chosen: &Teams) -> Pass {
		for team in chosen.iter() {
			schedule.seasons.entry(team.to_owned()).or_insert(Target {
				next_at: now + Span::days(365),
				failures: 0,
			});
		}
		season_for(db, fetch, schedule, now, chosen).await
	}

	/// A pass for `chosen`, their seasons included.
	async fn season_for(db: &SqlitePool, fetch: &Canned, schedule: &mut Schedule, now: DateTime<Utc>, chosen: &Teams) -> Pass {
		run_once(db, fetch, schedule, CADENCE, chosen, &move || now).await.unwrap()
	}

	const SF_SEASON: &[u8] = include_bytes!("../../../../../crates/nfl_feed/testdata/schedule-sf-2026.json");

	#[tokio::test]
	async fn a_chosen_teams_season_is_fetched_once_a_day_and_none_while_every_game_is() {
		let db = pool().await;
		let fetch = Canned::default();
		let (board_url, season_url) = (nfl_feed::scoreboard_url(), nfl_feed::schedule_url("SF"));
		let start = at(TUESDAY);
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &board(&[]));
		assert_eq!(
			season_for(&db, &fetch, &mut schedule, start, &Teams::default()).await.fetched,
			["scoreboard"],
			"no team, no season"
		);

		let sf = teams(&["SF"]);
		fetch.answer(&season_url, 200, SF_SEASON);
		assert_eq!(season_for(&db, &fetch, &mut schedule, start, &sf).await.fetched, ["schedule"]);
		assert_eq!(fetch.asked(), [board_url.clone(), season_url.clone()]);
		let mut conn = db.acquire().await.unwrap();
		let kept = game_feed_repo::schedule(&mut conn, "SF", &stamp(start)).await.unwrap().unwrap();
		assert_eq!((kept.fetched_at.as_str(), kept.schedule.games.len()), ("2026-11-03T15:00:00.000Z", 17));
		drop(conn);

		let later = start + Span::hours(23);
		assert_eq!(season_for(&db, &fetch, &mut schedule, later, &sf).await, Pass::default(), "once a day");
		let day = start + Span::days(1);
		fetch.answer(&board_url, 200, &board(&[]));
		fetch.answer(&season_url, 200, SF_SEASON);
		assert_eq!(season_for(&db, &fetch, &mut schedule, day, &sf).await.fetched, ["scoreboard", "schedule"]);
	}

	#[tokio::test]
	async fn a_restart_counts_the_day_from_the_season_home_kept() {
		let db = pool().await;
		let fetch = Canned::default();
		let (board_url, season_url) = (nfl_feed::scoreboard_url(), nfl_feed::schedule_url("SF"));
		let (start, sf) = (at(TUESDAY), teams(&["SF"]));
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &board(&[]));
		fetch.answer(&season_url, 200, SF_SEASON);
		season_for(&db, &fetch, &mut schedule, start, &sf).await;

		let restart = start + Span::hours(2);
		let mut schedule = Schedule::new(restart);
		fetch.answer(&board_url, 200, &board(&[]));
		assert_eq!(
			season_for(&db, &fetch, &mut schedule, restart, &sf).await.fetched,
			["scoreboard"],
			"the scoreboard at once, the season not"
		);
		fetch.answer(&season_url, 200, SF_SEASON);
		assert_eq!(season_for(&db, &fetch, &mut schedule, start + Span::days(1), &sf).await.fetched, ["schedule"]);
	}

	#[tokio::test]
	async fn a_refused_season_backs_off_and_a_team_no_longer_chosen_is_let_go() {
		let db = pool().await;
		let fetch = Canned::default();
		let (board_url, season_url) = (nfl_feed::scoreboard_url(), nfl_feed::schedule_url("SF"));
		let (start, sf) = (at(TUESDAY), teams(&["SF"]));
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &board(&[]));
		fetch.answer(&season_url, 429, b"Too Many Requests");
		assert_eq!(season_for(&db, &fetch, &mut schedule, start, &sf).await.fetched, ["scoreboard", "rate_limited"]);
		// Backed off from the scoreboard's cadence, doubled: 1,200 s.
		let early = start + Span::seconds(1_199);
		assert_eq!(season_for(&db, &fetch, &mut schedule, early, &sf).await, Pass::default());
		// A 200 that is not SF's season is no season: kept, never served, and
		// backed off, now doubled to 2,400 s.
		let retry = start + Span::seconds(1_200);
		fetch.answer(&season_url, 200, b"{}");
		assert_eq!(season_for(&db, &fetch, &mut schedule, retry, &sf).await.fetched, ["not_asked"]);
		let mut conn = db.acquire().await.unwrap();
		let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM game_feed_response WHERE kind = 'schedule'")
			.fetch_one(&mut *conn)
			.await
			.unwrap();
		assert_eq!(kept, 2, "the refusal and the stray answer are both kept");
		assert_eq!(game_feed_repo::schedule(&mut conn, "SF", &stamp(retry)).await.unwrap(), None, "never served");
		drop(conn);
		let again = retry + Span::seconds(2_400);
		assert_eq!(season_for(&db, &fetch, &mut schedule, again - Span::seconds(1), &sf).await, Pass::default());
		fetch.answer(&season_url, 200, SF_SEASON);
		assert_eq!(season_for(&db, &fetch, &mut schedule, again, &sf).await.fetched, ["schedule"]);
		assert_eq!(schedule.seasons.get("SF").map(|target| (target.next_at, target.failures)), Some((again + Span::days(1), 0)));

		assert_eq!(season_for(&db, &fetch, &mut schedule, again, &Teams::default()).await, Pass::default());
		assert!(schedule.seasons.is_empty(), "every game names no team");
		// Chosen again the same day: the season kept then stands.
		assert_eq!(season_for(&db, &fetch, &mut schedule, again + Span::hours(1), &sf).await, Pass::default());
		assert_eq!(schedule.seasons.get("SF").map(|target| target.next_at), Some(again + Span::days(1)));
	}

	#[tokio::test]
	async fn a_refusal_a_day_is_the_most_a_team_espn_does_not_know_costs() {
		let db = pool().await;
		let fetch = Canned::default();
		let (board_url, season_url) = (nfl_feed::scoreboard_url(), nfl_feed::schedule_url("SFO"));
		let sfo = teams(&["SFO"]);
		let mut now = at(TUESDAY);
		let mut schedule = Schedule::new(now);
		let mut gaps = Vec::new();
		for _ in 0..10 {
			if schedule.watch(now, &sfo, CADENCE).due_at() <= now {
				fetch.answer(&board_url, 200, &board(&[]));
			}
			fetch.answer(&season_url, 400, br#"{"code":400}"#);
			assert!(season_for(&db, &fetch, &mut schedule, now, &sfo).await.fetched.ends_with(&["status"]));
			let next = schedule.seasons["SFO"].next_at;
			gaps.push((next - now).num_seconds());
			now = next;
		}
		assert_eq!(gaps, [1_200, 2_400, 4_800, 9_600, 19_200, 38_400, 76_800, 86_400, 86_400, 86_400]);
	}

	#[tokio::test]
	async fn seasons_wait_out_a_near_game_and_come_one_a_pass() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let kickoff = at(TUESDAY) + Span::hours(5);
		let chosen = teams(&["LAR", "SF"]);
		let lar_season = {
			let mut page: serde_json::Value = serde_json::from_slice(SF_SEASON).unwrap();
			page["team"]["abbreviation"] = serde_json::json!("LAR");
			page.to_string().into_bytes()
		};
		// Half an hour before SF's kickoff: the scoreboard, no season.
		let before = kickoff - Span::minutes(30);
		let mut schedule = Schedule::new(before);
		fetch.answer(&board_url, 200, &board(&[(GAME, &stamp(kickoff), "pre", "SF", "SEA")]));
		assert_eq!(
			season_for(&db, &fetch, &mut schedule, before, &chosen).await.fetched,
			["scoreboard"],
			"no season an hour before a chosen kickoff"
		);
		fetch.answer(&board_url, 200, &board(&[(GAME, &stamp(kickoff), "pre", "SF", "SEA")]));
		fetch.answer(&nfl_feed::summary_url(GAME), 200, PRE);
		assert_eq!(
			season_for(&db, &fetch, &mut schedule, kickoff, &chosen).await.fetched,
			["scoreboard", "summary"],
			"nor while it is followed"
		);
		// The game reads final: the seasons come, one a pass. Both are due
		// since the same start; the tie goes to the first in the setting's
		// order, which is sorted.
		let over = kickoff + Span::seconds(15);
		fetch.answer(&nfl_feed::summary_url(GAME), 200, &final_of_game());
		fetch.answer(&nfl_feed::schedule_url("LAR"), 200, &lar_season);
		assert_eq!(season_for(&db, &fetch, &mut schedule, over, &chosen).await.fetched, ["summary", "schedule"]);
		fetch.answer(&nfl_feed::schedule_url("SF"), 200, SF_SEASON);
		assert_eq!(season_for(&db, &fetch, &mut schedule, over + Span::seconds(5), &chosen).await.fetched, ["schedule"]);
		assert_eq!(season_for(&db, &fetch, &mut schedule, over + Span::seconds(10), &chosen).await, Pass::default());
		assert_eq!(fetch.asked()[4..], [nfl_feed::schedule_url("LAR"), nfl_feed::schedule_url("SF")]);
	}

	/// A chosen game still live eight hours after its kickoff (its summary
	/// never reads final, #534) is still fetched, but no longer holds the
	/// seasons up.
	#[tokio::test]
	async fn a_game_stuck_past_its_grace_does_not_hold_the_seasons_for_good() {
		let db = pool().await;
		let fetch = Canned::default();
		let now = at(TUESDAY);
		let sf = teams(&["SF"]);
		// A second before its grace ends, the live game holds the season.
		let held = now - Span::seconds(1);
		let mut schedule = Schedule::new(held);
		fetch.answer(&nfl_feed::scoreboard_url(), 200, &board(&[(GAME, &stamp(now - POST_GRACE), "in", "SF", "SEA")]));
		fetch.answer(&nfl_feed::summary_url(GAME), 200, &live_of_game(5));
		assert_eq!(season_for(&db, &fetch, &mut schedule, held, &sf).await.fetched, ["scoreboard", "summary"]);
		// At its grace, it no longer does, though it is still followed.
		fetch.answer(&nfl_feed::schedule_url("SF"), 200, SF_SEASON);
		assert_eq!(season_for(&db, &fetch, &mut schedule, now, &sf).await.fetched, ["schedule"]);
		assert_eq!(schedule.followed(now, &sf), 1, "the game is still followed");
	}

	/// A start on a Tuesday with no game in the week.
	const TUESDAY: &str = "2026-11-03T15:00:00Z";

	#[tokio::test]
	async fn a_week_with_no_game_reads_the_scoreboard_once_a_day_and_nothing_else() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let start = at(TUESDAY);
		for _ in 0..8 {
			fetch.answer(&board_url, 200, &board(&[]));
		}
		let mut schedule = Schedule::new(start);
		let mut asked = 0;
		// A wake every 5 minutes for a week: one read a day.
		let mut now = start;
		while now < start + Span::days(7) {
			let pass = pass_at(&db, &fetch, &mut schedule, now).await;
			asked += pass.fetched.len();
			if !pass.fetched.is_empty() {
				assert_eq!(pass.fetched, ["scoreboard"]);
				assert_eq!(schedule.watch(now, &Teams::default(), CADENCE), Watch::Asleep { until: now + Span::days(1) });
			}
			now += Span::minutes(5);
		}
		assert_eq!(asked, 7);
		assert!(fetch.asked().iter().all(|url| url == &board_url));
	}

	#[tokio::test]
	async fn a_game_tomorrow_wakes_the_scoreboard_an_hour_before_its_kickoff() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let start = at(TUESDAY);
		let kickoff = start + Span::hours(20);
		let week = board(&[(GAME, &stamp(kickoff), "pre", "SF", "SEA")]);
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &week);
		pass_at(&db, &fetch, &mut schedule, start).await;
		let asleep = Watch::Asleep { until: kickoff - Span::hours(1) };
		assert_eq!(schedule.watch(start, &Teams::default(), CADENCE), asleep);
		assert_eq!(asleep.due_at(), kickoff - Span::hours(1));
		assert_eq!(pass_at(&db, &fetch, &mut schedule, kickoff - Span::hours(2)).await, Pass::default());

		// Awake from an hour before: the scoreboard at its cadence, then the
		// summary from kickoff.
		fetch.answer(&board_url, 200, &week);
		assert_eq!(pass_at(&db, &fetch, &mut schedule, kickoff - Span::hours(1)).await.fetched, ["scoreboard"]);
		let next = kickoff - Span::hours(1) + Span::minutes(10);
		assert_eq!(schedule.watch(next, &Teams::default(), CADENCE), Watch::Awake { at: next });
		fetch.answer(&board_url, 200, &week);
		fetch.answer(&nfl_feed::summary_url(GAME), 200, PRE);
		assert_eq!(pass_at(&db, &fetch, &mut schedule, kickoff).await.fetched, ["scoreboard", "summary"]);
	}

	#[tokio::test]
	async fn a_flexed_kickoff_is_learnt_at_the_read_before_the_old_one_or_the_daily_read() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let start = at(TUESDAY);

		// Flexed later: read an hour before the old kickoff, which says the
		// new one, so nothing is fetched at the old kickoff.
		let old = start + Span::hours(10);
		let new = old + Span::hours(7);
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &board(&[(GAME, &stamp(old), "pre", "SF", "SEA")]));
		pass_at(&db, &fetch, &mut schedule, start).await;
		fetch.answer(&board_url, 200, &board(&[(GAME, &stamp(new), "pre", "SF", "SEA")]));
		assert_eq!(pass_at(&db, &fetch, &mut schedule, old - Span::hours(1)).await.fetched, ["scoreboard"]);
		assert_eq!(schedule.watch(old, &Teams::default(), CADENCE), Watch::Asleep { until: new - Span::hours(1) });
		assert_eq!(pass_at(&db, &fetch, &mut schedule, old).await, Pass::default());

		// Moved sooner: five days out at first, then the daily read says
		// tomorrow.
		let far = start + Span::days(5);
		let sooner = start + Span::days(1) + Span::hours(10);
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &board(&[(GAME, &stamp(far), "pre", "SF", "SEA")]));
		pass_at(&db, &fetch, &mut schedule, start).await;
		assert_eq!(schedule.watch(start, &Teams::default(), CADENCE), Watch::Asleep { until: start + Span::days(1) });
		fetch.answer(&board_url, 200, &board(&[(GAME, &stamp(sooner), "pre", "SF", "SEA")]));
		pass_at(&db, &fetch, &mut schedule, start + Span::days(1)).await;
		let read = start + Span::days(1);
		assert_eq!(schedule.watch(read, &Teams::default(), CADENCE), Watch::Asleep { until: sooner - Span::hours(1) });
	}

	#[tokio::test]
	async fn a_postponed_game_sleeps_the_scoreboard_until_the_daily_read_learns_its_new_kickoff() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let kickoff = at(TUESDAY) + Span::days(4);
		let stuck = board(&[(GAME, &stamp(kickoff), "pre", "SF", "SEA")]);

		// Still `pre` past its grace: no summary, and the scoreboard asleep
		// until the day after its last read.
		let past = kickoff + PRE_GRACE;
		let mut schedule = Schedule::new(past);
		fetch.answer(&board_url, 200, &stuck);
		assert_eq!(pass_at(&db, &fetch, &mut schedule, past).await.fetched, ["scoreboard"]);
		assert_eq!(schedule.watch(past, &Teams::default(), CADENCE), Watch::Asleep { until: past + Span::days(1) });

		// The daily read has it rescheduled two days on.
		let again = kickoff + Span::days(2);
		fetch.answer(&board_url, 200, &board(&[(GAME, &stamp(again), "pre", "SF", "SEA")]));
		pass_at(&db, &fetch, &mut schedule, past + Span::days(1)).await;
		let read = past + Span::days(1);
		assert_eq!(schedule.watch(read, &Teams::default(), CADENCE), Watch::Asleep { until: again - Span::hours(1) });
	}

	#[tokio::test]
	async fn only_a_chosen_teams_games_are_fetched_or_wake_the_scoreboard() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let start = at(TUESDAY);
		let kickoff = start + Span::hours(5);
		let week = board(&[
			(GAME, &stamp(kickoff), "pre", "SF", "SEA"),
			("401873099", &stamp(kickoff - Span::hours(3)), "pre", "GB", "CAR"),
		]);
		let (sf, dallas) = (teams(&["SF"]), teams(&["DAL"]));

		// A team with no game this week: no kickoff wakes it, though two
		// games kick off today; only the first game's end read does, to see
		// it over for the record.
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &week);
		pass_for(&db, &fetch, &mut schedule, start, &dallas).await;
		assert_eq!(
			schedule.watch(start, &dallas, CADENCE),
			Watch::Asleep {
				until: kickoff - Span::hours(3) + PRE_GRACE
			}
		);
		// Every game, or SF: the earlier GB game, or SF's, wakes it.
		assert_eq!(schedule.watch(start, &Teams::default(), CADENCE), Watch::Asleep { until: kickoff - Span::hours(4) });
		assert_eq!(schedule.watch(start, &sf, CADENCE), Watch::Asleep { until: kickoff - Span::hours(1) });

		// Choosing SF takes effect at the next pass, and at SF's kickoff only
		// SF's summary is fetched, the GB game live or not, until the
		// scoreboard calls it completed.
		fetch.answer(&board_url, 200, &week);
		fetch.answer(&nfl_feed::summary_url(GAME), 200, PRE);
		assert_eq!(pass_for(&db, &fetch, &mut schedule, kickoff, &sf).await.fetched, ["scoreboard", "summary"]);
		assert_eq!(fetch.asked(), [board_url.clone(), board_url.clone(), nfl_feed::summary_url(GAME)]);
		assert_eq!(schedule.followed(kickoff, &sf), 1);
		assert_eq!(schedule.followed(kickoff, &Teams::default()), 2);
		assert_eq!(schedule.followed(kickoff, &dallas), 0);
	}

	#[tokio::test]
	async fn a_failing_read_backs_off_as_before_while_asleep() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let start = at(TUESDAY);
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &board(&[]));
		pass_at(&db, &fetch, &mut schedule, start).await;
		let day = start + Span::days(1);
		fetch.answer(&board_url, 429, b"Too Many Requests");
		pass_at(&db, &fetch, &mut schedule, day).await;
		assert_eq!(schedule.watch(day, &Teams::default(), CADENCE), Watch::BackingOff { at: day + Span::seconds(900) });
		fetch.answer(&board_url, 200, &board(&[]));
		pass_at(&db, &fetch, &mut schedule, day + Span::seconds(900)).await;
		let read = day + Span::seconds(900);
		assert_eq!(schedule.watch(read, &Teams::default(), CADENCE), Watch::Asleep { until: read + Span::days(1) });
	}

	#[test]
	fn a_game_called_off_before_its_kickoff_does_not_keep_the_feed_awake() {
		let track = Track {
			kickoff: Some(at(KICKOFF)),
			teams: [None, None],
			state: Some(GameState::Post),
			completed: false,
			done: false,
			short_final: false,
			answered: Answered::default(),
			target: Target::now(at(KICKOFF)),
		};
		let days_ahead = at(KICKOFF) - Span::days(3);
		assert!(!track.followed(days_ahead));
		assert!(!track.near(days_ahead, Span::hours(1)));
	}

	/// A completed scoreboard with one GB game over three hours ago.
	fn gb_over(start: DateTime<Utc>) -> Vec<u8> {
		let mut over: serde_json::Value = serde_json::from_slice(&board(&[(GAME, &stamp(start - Span::hours(3)), "post", "GB", "CAR")])).unwrap();
		over["events"][0]["status"]["type"]["completed"] = serde_json::json!(true);
		over.to_string().into_bytes()
	}

	#[tokio::test]
	async fn a_completed_game_no_team_chose_is_fetched_until_its_summary_is_final() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let start = at(TUESDAY);
		let sf = teams(&["SF"]);
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &gb_over(start));
		fetch.answer(&nfl_feed::summary_url(GAME), 200, &final_of_game());
		assert_eq!(pass_for(&db, &fetch, &mut schedule, start, &sf).await.fetched, ["scoreboard", "summary"]);
		assert_eq!(pass_for(&db, &fetch, &mut schedule, start + Span::seconds(15), &sf).await, Pass::default(), "once");
		// It neither wakes the scoreboard nor counts as followed.
		assert_eq!(schedule.watch(start, &sf, CADENCE), Watch::Asleep { until: start + Span::days(1) });
		assert_eq!(schedule.followed(start, &sf), 0);
	}

	#[tokio::test]
	async fn the_scoreboard_reads_at_an_unchosen_games_end_so_its_final_summary_is_kept() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let start = at(TUESDAY);
		let kickoff = start + Span::hours(5);
		let with = |state: &str, completed: bool| {
			let mut page: serde_json::Value = serde_json::from_slice(&board(&[(GAME, &stamp(kickoff), state, "GB", "CAR")])).unwrap();
			page["events"][0]["status"]["type"]["completed"] = serde_json::json!(completed);
			page.to_string().into_bytes()
		};
		let sf = teams(&["SF"]);
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &with("pre", false));
		pass_for(&db, &fetch, &mut schedule, start, &sf).await;
		// Not its kickoff (no team chose it), but its end, well before the
		// daily read.
		let end = kickoff + PRE_GRACE;
		assert_eq!(schedule.watch(start, &sf, CADENCE), Watch::Asleep { until: end });

		// Still live at its end read: awake until it reads over, then its
		// final summary.
		fetch.answer(&board_url, 200, &with("in", false));
		assert_eq!(pass_for(&db, &fetch, &mut schedule, end, &sf).await.fetched, ["scoreboard"]);
		let next = end + Span::minutes(10);
		assert_eq!(schedule.watch(next, &sf, CADENCE), Watch::Awake { at: next });
		fetch.answer(&board_url, 200, &with("post", true));
		fetch.answer(&nfl_feed::summary_url(GAME), 200, &final_of_game());
		assert_eq!(pass_for(&db, &fetch, &mut schedule, next, &sf).await.fetched, ["scoreboard", "summary"]);
		let mut conn = db.acquire().await.unwrap();
		assert!(game_feed_repo::holds_final(&mut conn, GAME).await.unwrap(), "its end is kept");
		drop(conn);
		assert_eq!(schedule.watch(next, &sf, CADENCE), Watch::Asleep { until: next + Span::days(1) });
		// The scoreboard moves to the next week: nothing more of it.
		fetch.answer(&board_url, 200, &board(&[]));
		assert_eq!(pass_for(&db, &fetch, &mut schedule, next + Span::days(1), &sf).await.fetched, ["scoreboard"]);
		assert!(schedule.games.is_empty());
	}

	#[test]
	fn a_game_live_past_its_end_read_keeps_the_scoreboard_awake_only_to_the_post_grace() {
		let track = Track {
			kickoff: Some(at(KICKOFF)),
			teams: [None, None],
			state: Some(GameState::In),
			completed: false,
			done: false,
			short_final: false,
			answered: Answered::default(),
			target: Target::now(at(KICKOFF)),
		};
		assert!(!track.overrunning(at(KICKOFF) + PRE_GRACE - Span::seconds(1)));
		assert!(track.overrunning(at(KICKOFF) + PRE_GRACE));
		assert!(!track.overrunning(at(KICKOFF) + POST_GRACE));
		let over = Track {
			completed: true,
			state: Some(GameState::Post),
			..track
		};
		assert_eq!(over.end_read(), None, "seen over: no end read");
	}

	#[tokio::test]
	async fn a_live_game_no_team_chose_is_not_fetched_and_dropped_once_it_leaves_the_scoreboard() {
		let db = pool().await;
		let fetch = Canned::default();
		let board_url = nfl_feed::scoreboard_url();
		let start = at(TUESDAY);
		let sf = teams(&["SF"]);
		let mut schedule = Schedule::new(start);
		fetch.answer(&board_url, 200, &board(&[(GAME, &stamp(start - Span::hours(1)), "in", "GB", "CAR")]));
		assert_eq!(pass_for(&db, &fetch, &mut schedule, start, &sf).await.fetched, ["scoreboard"]);
		assert_eq!(schedule.followed(start, &Teams::default()), 1, "held while listed");
		fetch.answer(&board_url, 200, &board(&[]));
		pass_for(&db, &fetch, &mut schedule, start + Span::days(1), &sf).await;
		assert!(schedule.games.is_empty(), "never fetched, so never done: dropped once unlisted");
	}

	#[test]
	fn a_postponed_game_is_left_after_the_post_grace() {
		let track = Track {
			kickoff: Some(at(KICKOFF)),
			state: Some(GameState::Post),
			completed: false,
			done: false,
			short_final: false,
			answered: Answered::default(),
			teams: [None, None],
			target: Target::now(at(KICKOFF)),
		};
		assert!(track.followed(kickoff_plus(60)));
		assert!(!track.followed(at(KICKOFF) + POST_GRACE));
	}

	#[test]
	fn a_game_long_past_kickoff_still_called_pre_waits_for_the_scoreboard() {
		let track = Track {
			kickoff: Some(at(KICKOFF)),
			state: Some(GameState::Pre),
			completed: false,
			done: false,
			short_final: false,
			answered: Answered::default(),
			teams: [None, None],
			target: Target::now(at(KICKOFF)),
		};
		assert!(!track.followed(kickoff_plus(-1)));
		assert!(track.followed(kickoff_plus(0)));
		assert!(!track.followed(at(KICKOFF) + PRE_GRACE));
		assert_eq!(later(Some(GameState::In), Some(GameState::Pre)), Some(GameState::In));
	}
}
