//! What home is rendering, what waits, what failed, what finished, and what
//! is coming: one read for the phone's Studio › Renders (SFEED13,
//! paulgsc/some-ui#2761).
//!
//! Everything here is state the render worker and the lane already keep on
//! the drive they share with this server (`infra/render/render-calls.sh`,
//! `docs/home-compute.md`, "What the render worker does"):
//!
//! - `renders/call-worker/job.state`: the job in progress, whichever feed's
//!   it is: its feed and episode, `waiting` / `rendering` / `paused`, since
//!   when, how often it gave way, and `ran`, the seconds it has rendered
//!   before its current state;
//! - `renders/call-worker/lane`: the lane's decision (`call_weeks::lane`),
//!   for why a job waits or is paused, and whether it is stuck;
//! - each feed's `took`: how long its last render rendered, pauses and waits
//!   left out, the rough bar's measure;
//! - each feed's renders folder (a video is an episode done) and status
//!   folder (`<key>.failed.log`, an episode that couldn't finish).
//!
//! **The estimate is an estimate.** Like an installer's bar: the share of the
//! last render's time this one has rendered, never past [`MOST_SHOWN`] until
//! it is done, with the time left at that pace. With no render measured
//! yet there is none, and the phone shows a bar that moves without a share.
//!
//! **What's coming** is each feed's cadence, not a schedule anyone keeps:
//! the call's next week (the Friday after the newest one home holds ended,
//! when the weekly routine writes it), for a call that took a week in the
//! last [`ACTIVE_DAYS`] days, by home's clock ([`HOME_ZONE`]). The
//! Rust Rounds essay's is the Monday after a week's `due`, when the Monday
//! routine (RR18) writes the essay of the round that closed, for the oldest
//! of the newest [`ROUND_WEEKS_READ`] weeks home holds whose essay it has
//! not taken:
//! promised from the round, so the first is listed before any essay came
//! (C387, paulgsc/server#890). The interview essay's is the same Monday for
//! a week of mock interview: its Monday routine runs then and writes the
//! essay of each week that ended (paulgsc/some-ui#2931). A cards essay comes
//! when a session writes one: no day.
//!
//! **An episode owed stays until it comes** (paulgsc/some-ui#3478, widening
//! EV3): an essay or the call's week whose day has passed is `overdue` on
//! its own day, never moved on to the next or dropped, which read as a quiet
//! week. Each says what it waits on where home can know (`waitsOn`,
//! [`WaitsOn`]): for an essay, from its Monday, the essay refused or waiting
//! on a take, a week not final, a take home couldn't hear or hasn't heard
//! (`rust_essays::waits_on`), or once overdue, nothing written; for the
//! call, its week not come. The same read ([`overdue`]) sets the
//! gauges the `RustEssayOverdue`, `InterviewEssayOverdue` and
//! `CallWeekOverdue` alerts read, so it is said while nobody looks.
//!
//! **Playoff Delta** (`feeds::playoff_delta`) shows only the episodes its
//! retired show rendered, each done or let go: nothing of it waits or is
//! coming.
//!
//! **A clip's walk** (paulgsc/some-ui#2670's clips) is on the board too, as
//! the `clip-walk` shelf: no feed (no video, no link, nothing let go), each
//! walk `file_host` gave the worker (`clips::WALKS_FOLDER`) waiting until its
//! `walk.json` is made, or failed with its log, as any episode.
//!
//! **A cards essay** (CARDS7, #854) is on the board too, as the
//! `cards-essay` shelf, keyed by its key (`<slug>-<YYYY-MM-DD>`): no feed
//! (its link is `feeds::videos`'s, paulgsc/some-ui#2999; nothing let go yet), each essay home holds and has not
//! withdrawn for a deleted take (`cards_essays`, paulgsc/server#1055)
//! waiting until its `cards.mp4` is made, failed with its log, as any
//! episode, or done, and a done one played from
//! `GET /cards-essays/:key/video` (`routes::cards_essays`).
//!
//! **A template's preview** (SFEED12, `previews`) is on the board too, as
//! the `preview` shelf, keyed by its id, `<template>-<UTC stamp>`: no feed,
//! each request `file_host` wrote for the worker (`previews::REQUESTS_FOLDER`)
//! waiting until its video is made, failed with its log, as any episode, or
//! failed once it ran past its day (`previews`' deadline, its request
//! renamed `<id>.overdue`), and done only while `file_host` keeps it: a
//! day after it was made it is off the board, as it is off the drive.
//! Each preview row also names its template (the phone links its page), a
//! done one when home lets it go (`expiresAt`), and a failed one why, as
//! `previews`' short class (`reason`): fields only a preview's row carries, so
//! every other row reads as it did.
//!
//! **Why the policy refused one** (#929): any shelf's failed row whose
//! attempt the render policy refused carries `reason` `too-long`, with the
//! `minutes` it would run and its job's `capMinutes`, or `too-large`, with
//! its `mb` and the `capMb`, or `overflow` (#975), with the `scenes` that
//! don't fit the frame (at most twelve, by id) and how many did not
//! (`sceneCount`): read from the worker's `<key>.refused`
//! (`infra/render/render-calls.sh`, `refusal`), a closed shape of the
//! recorder's numbers and scene ids, never its words. Any other failure carries none of
//! them, as before. An overflow's scenes are said by name too (`sceneNames`,
//! parallel to `scenes`): the recorder's own names, which the worker keeps
//! beside the ids (`name.<id>=`, some-ui#3455), or for a cards essay its cut
//! list's (`cards_essays::names`); none unless every one is named. A cards
//! essay home refused for its takes names each where its card plays it
//! (`itemNames`, parallel to `items`).
//!
//! **A done row's size** (`bytes`): a finished video's length on the drive,
//! for every shelf whose finished file is a video (not a clip's walk, whose
//! is `walk.json`), and only when that shelf's download would serve the file
//! (`Shelf::follows_links`): a feed's (`feeds::videos`) follows a link to a
//! plain file, a preview's and a cards essay's serve a plain file only. The
//! phone fetches a home video in ranged parts and its home link carries no
//! headers, so this is the total it counts against, and how it tells a whole
//! cached copy from a part.
//!
//! **A done row's length** (`durationMs`, milliseconds): wherever `bytes` is said, the
//! video's length as its mp4's movie header says it (`feeds::mp4`), so the
//! phone shows each video's length beside its size; none for a file that
//! says none.
//!
//! **How far a render is** (C138): the worker keeps the recorder's own
//! count in `renders/call-worker/job.progress` as it goes (its station,
//! `recording` or `assembling`, the scenes recorded, how many there are once
//! the recorder says, and since when), and `now.progress` carries it while
//! the job renders or is paused, when it is that job's (by its id). A count
//! and a station: never a scene's name or a line of the recorder's.
//!
//! **Whether the worker is still there** (#739): while a job renders or is
//! paused, the worker's own loop stamps `renders/call-worker/job.alive` (the
//! job's id and the time) at most every 10 s. A stamp of this job's older
//! than [`ALIVE_STALE`] reads as `heldBy: silent`, so a worker killed
//! mid-render stops reading as rendering within a minute.
//!
//! **Cost:** the two feeds' held episodes (one read each, the tables grow by
//! an episode a week), a `stat` per episode, the newest
//! [`ROUND_WEEKS_READ`] weeks of each essay (one bounded read) and, for each
//! that closed with its essay owed, a few indexed reads per take its send
//! names, and a handful of small files, once per request, and once per pass
//! of the essays' and the call's workers for their alerts. Nothing here adds a clock or a poll: the phone
//! asks, and those workers' passes already run.
//! It names no person and carries no words of an episode: a failed attempt is
//! a code (who stopped it, and the recorder's exit), its log stays on home.

use super::Feed;
use crate::call_weeks::render::Held;
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc, Weekday};
use chrono_tz::Tz;
use serde::Serialize;
use sqlx::SqlitePool;
use std::collections::{BTreeMap, BTreeSet};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// Home's clock, for the day a feed's next episode is expected: the owner's
/// zone, as `config::DEFAULT_ROUTINE_SCHEDULE` names it.
pub const HOME_ZONE: Tz = chrono_tz::America::Los_Angeles;

/// A feed that took no episode for this long is not expecting one.
pub const ACTIVE_DAYS: i64 = 21;

/// How many of the newest weeks of Rust Rounds, and of mock interview, the
/// board reads for each essay's day.
///
/// The routine puts each next week on the Monday it writes the essay of the
/// week that closed, so the essay of a week stays in this read for three
/// Mondays after its own: an essay owed and overdue is on the board, and its
/// alert fires, for those three weeks (paulgsc/some-ui#3478). It was two,
/// the week that closed and the one after it, which dropped an essay still
/// owed from the board a week after its Monday, without a word. The bound
/// keeps the read one bounded read, as every pass's.
pub const ROUND_WEEKS_READ: i64 = 4;

/// The most of the bar shown before a render is done: an estimate never
/// says it has finished.
pub const MOST_SHOWN: f64 = 0.95;

/// How many finished renders are shown, newest first.
pub const DONE_SHOWN: usize = 5;

/// How much of a failed attempt's log is read, from its end.
const TAIL_BYTES: u64 = 16 * 1024;

/// A worker sign of life (`job.alive`) older than this is a worker gone: the
/// worker stamps it every `ALIVE_EVERY` (10 s) while it renders or is
/// paused (`render-calls.sh`, #739), so six stamps missed.
pub const ALIVE_STALE: i64 = 60;

/// The job in progress, as the worker writes it to `job.state`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
	/// The worker's id for it, when `job.state` names one.
	pub id: Option<String>,
	/// How far the recorder is, from `job.progress`, when it is this job's.
	pub progress: Option<Progress>,
	/// Unix seconds of the worker's last sign of life, from `job.alive`,
	/// when it is this job's. `None` when it has stamped none.
	pub alive: Option<i64>,
	/// `call`, a feed's, or a kind a later worker adds (a preview).
	pub kind: String,
	pub key: String,
	/// Unix seconds when the job began.
	pub since: i64,
	pub state: Phase,
	/// Unix seconds when it reached its state.
	pub state_since: i64,
	/// How often it gave way.
	pub yields: u32,
	/// Seconds it rendered before `state_since`.
	pub ran: u64,
}

/// Where a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
	/// Waiting for room on home: before its first run, or after it gave way.
	Waiting,
	Rendering,
	/// Frozen while home's interactive work runs.
	Paused,
	/// Rendered; its video is being moved into place.
	Finishing,
}

impl Job {
	/// The job `job.state`'s text names, or `None` when it names none whole.
	#[must_use]
	pub fn parse(text: &str) -> Option<Self> {
		let fields: BTreeMap<&str, &str> = text.lines().filter_map(|line| line.split_once('=')).collect();
		let field = |name: &str| fields.get(name).copied();
		let state = match field("state")? {
			"waiting" => Phase::Waiting,
			"rendering" => Phase::Rendering,
			"paused" => Phase::Paused,
			"done" => Phase::Finishing,
			_ => return None,
		};
		let kind = field("kind")?;
		let key = field("key")?;
		let plain = |name: &str| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
		if !plain(kind) || !plain(key) {
			return None;
		}
		Some(Self {
			id: field("id").filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).map(str::to_owned),
			progress: None,
			alive: None,
			kind: kind.to_owned(),
			key: key.to_owned(),
			since: field("since")?.parse().ok()?,
			state,
			state_since: field("state_since")?.parse().ok()?,
			yields: field("yields")?.parse().ok()?,
			ran: field("ran").map_or(Some(0), |ran| ran.parse().ok())?,
		})
	}

	/// Seconds it has rendered by `now`.
	#[must_use]
	pub fn ran_by(&self, now: i64) -> u64 {
		let running = if self.state == Phase::Rendering {
			u64::try_from(now.saturating_sub(self.state_since)).unwrap_or(0)
		} else {
			0
		};
		self.ran.saturating_add(running)
	}
}

/// How far the recorder is, as the worker keeps it in `job.progress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
	pub station: Station,
	/// The scenes it has recorded this run, once it has recorded one.
	pub scene: Option<u32>,
	/// How many there are, once the recorder says.
	pub scenes: Option<u32>,
	/// Unix seconds when it reached its station.
	pub since: i64,
}

/// Where in a render the recorder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Station {
	/// Recording its scenes, one by one.
	Recording,
	/// Putting the video together from them.
	Assembling,
}

impl Progress {
	/// The progress `job.progress`'s text says, with the id of the job it is
	/// of, or `None` when it says none whole.
	#[must_use]
	pub fn parse(text: &str) -> Option<(String, Self)> {
		let fields: BTreeMap<&str, &str> = text.lines().filter_map(|line| line.split_once('=')).collect();
		let station = match *fields.get("station")? {
			"recording" => Station::Recording,
			"assembling" => Station::Assembling,
			_ => return None,
		};
		// A count of none is no count: the phone reads each as above zero
		// or null.
		let count = |name: &str| -> Option<Option<u32>> {
			match *fields.get(name)? {
				"" => Some(None),
				count => Some(Some(count.parse::<u32>().ok()?).filter(|count| *count > 0)),
			}
		};
		let (scene, scenes) = (count("scene")?, count("scenes")?);
		Some((
			(*fields.get("id")?).to_owned(),
			Self {
				station,
				scene,
				scenes,
				since: fields.get("since")?.parse().ok()?,
			},
		))
	}
}

/// The worker's sign of life `job.alive`'s text says: the id of the job it
/// is of, and when, or `None` when it says neither whole.
#[must_use]
pub fn parse_alive(text: &str) -> Option<(String, i64)> {
	let fields: BTreeMap<&str, &str> = text.lines().filter_map(|line| line.split_once('=')).collect();
	Some(((*fields.get("id")?).to_owned(), fields.get("at")?.parse().ok()?))
}

/// The lane's decision, as `call_weeks::lane` writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
	pub verb: String,
	pub why: String,
	pub stuck: bool,
	pub at: i64,
}

impl Lane {
	/// The decision `lane`'s text says, or `None` when it says none whole.
	#[must_use]
	pub fn parse(text: &str) -> Option<Self> {
		let fields: BTreeMap<&str, &str> = text.lines().filter_map(|line| line.split_once('=')).collect();
		Some(Self {
			verb: (*fields.get("verb")?).to_owned(),
			why: (*fields.get("why")?).to_owned(),
			stuck: *fields.get("stuck")? == "true",
			at: fields.get("at")?.parse().ok()?,
		})
	}
}

/// What the board shows a row of: a feed's episodes, or a clip's walks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf {
	Feed(Feed),
	/// A clip's walk (`clips`): keyed `<clip>-<side>`, done once its
	/// `walk.json` is made.
	ClipWalk,
	/// A template's preview (`previews`): keyed by its id,
	/// `<template>-<UTC stamp>`, done once its video is made, while it lives.
	Preview,
	/// A cards essay (`cards_essays`): keyed `<slug>-<YYYY-MM-DD>`, done once
	/// its video is made.
	CardsEssay,
}

impl Shelf {
	/// The worker's name for it, `job.state`'s `kind`.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Feed(feed) => feed.as_str(),
			Self::ClipWalk => "clip-walk",
			Self::Preview => "preview",
			Self::CardsEssay => "cards-essay",
		}
	}

	#[must_use]
	pub fn parse(kind: &str) -> Option<Self> {
		match kind {
			"clip-walk" => Some(Self::ClipWalk),
			"preview" => Some(Self::Preview),
			"cards-essay" => Some(Self::CardsEssay),
			_ => Feed::parse(kind).map(Self::Feed),
		}
	}

	/// Whether its finished file is a video, whose size a done row carries
	/// (`bytes`): every shelf's but a clip's walk, whose is `walk.json`.
	#[must_use]
	pub const fn is_video(self) -> bool {
		!matches!(self, Self::ClipWalk)
	}

	/// Whether its download follows a link to its video
	/// (`feeds::videos::video_file`, a feed's), or serves a plain file only
	/// (`handlers::previews`, `handlers::cards_essays`): what a done row's
	/// size is read by, so `bytes` is said for what the download serves.
	#[must_use]
	pub const fn follows_links(self) -> bool {
		matches!(self, Self::Feed(_))
	}

	/// The file a finished episode is known by.
	#[must_use]
	pub const fn video(self) -> &'static str {
		match self {
			Self::Feed(feed) => feed.video(),
			Self::ClipWalk => crate::clips::WALK_FILE,
			Self::Preview => crate::previews::VIDEO,
			Self::CardsEssay => crate::cards_essays::VIDEO,
		}
	}
}

/// What one feed's folders say of its episodes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeedSeen {
	/// Each episode held and not let go, with when home took it (Unix
	/// seconds), oldest first.
	pub held: Vec<(String, i64)>,
	/// Of those, each with its video, and when it was made.
	pub videos: BTreeMap<String, i64>,
	/// Of those, the size in bytes of each finished file that is a video
	/// ([`Shelf::is_video`]) and that its shelf's download would serve
	/// ([`Shelf::follows_links`]): a plain file, or for a feed's a link to one.
	pub sizes: BTreeMap<String, u64>,
	/// Of those, each one's length in milliseconds, where its mp4 says one
	/// (`feeds::mp4`).
	pub lengths: BTreeMap<String, u64>,
	/// Of those with none, each whose last attempt failed: when, and how.
	pub failed: BTreeMap<String, (i64, Failure)>,
	/// Each episode the owner let go.
	pub let_go: BTreeSet<String>,
	/// Of the failed, why, as a short class: a preview's (`previews`'
	/// classes, and `overdue`), and any one the policy refused (`Over`):
	/// never its log.
	pub reasons: BTreeMap<String, &'static str>,
	/// Of the failed, each the render policy refused, and by how much.
	pub overs: BTreeMap<String, Over>,
	/// Of the failed, each home refused, with the items that block it.
	pub blocking: BTreeMap<String, Blocking>,
	/// Of the failed that overflowed, each one's scenes by name, where its
	/// shelf can name them (a cards essay's).
	pub scene_names: BTreeMap<String, Vec<String>>,
	/// Of the failed, each that is over whatever `job.state` says: a preview
	/// past its day, which the worker lets go.
	pub ended: BTreeSet<String>,
	/// When home took its newest episode, let go or not.
	pub newest_taken: Option<i64>,
	/// The seconds its last render rendered.
	pub took: Option<u64>,
	/// The newest `from` home holds, let go or not, the call's only: its
	/// weeks are days.
	pub newest_week: Option<NaiveDate>,
	/// That week's last day (`call_week`'s `to`, at its newest revision), the
	/// call's only: a week the routine made longer to catch up ends later.
	pub newest_week_to: Option<NaiveDate>,
	/// Each episode that is a part of a call's week of more than one
	/// (paulgsc/some-ui#2918), by key: which part, of how many.
	pub parts: BTreeMap<String, (u32, u32)>,
	/// The Rust and interview essays' only: each of the newest weeks of Rust
	/// Rounds, or of mock interview, the subject holds ([`ROUND_WEEKS_READ`]),
	/// by id, with the Monday its essay is written, the day after its `due` at
	/// home (paulgsc/server#890).
	pub rounds: Vec<(String, NaiveDate)>,
	/// Of those whose essay is owed, what each waits on, where home can know
	/// (`rust_essays::waits_on`, paulgsc/some-ui#3478).
	pub waits: BTreeMap<String, WaitsOn>,
}

/// One shelf as the board reads it: what its folders say of its episodes,
/// and where those folders are.
#[derive(Debug, Clone)]
pub struct ShelfSeen {
	pub seen: FeedSeen,
	/// Its renders folder: `<renders>/<key>/` is a finished episode's.
	pub renders: PathBuf,
	/// Its status folder: `<key>.failed.log`, `<key>.refused`.
	pub status: PathBuf,
}

/// What `shelf`'s folders say of its episodes, as [`read`] reads every
/// shelf, or `None` for a shelf `folders` has no folders for. One shelf's
/// cost of the board's read.
///
/// # Errors
/// A storage failure reading what home holds.
pub async fn seen_of(db: &SqlitePool, folders: &Folders, subject: &str, shelf: Shelf, now: i64) -> Result<Option<ShelfSeen>, sqlx::Error> {
	let found = match shelf {
		Shelf::Feed(feed) => {
			let Some((_, renders, status)) = folders.feeds.iter().find(|(held, _, _)| *held == feed) else {
				return Ok(None);
			};
			let (held, let_go) = match feed {
				Feed::Call => crate::call_weeks::render::held(db, renders).await?,
				Feed::PlayoffDelta => super::playoff_delta::rendered(db, renders).await?,
				Feed::RustEssay => crate::rust_essays::held(db, crate::rust_essays::Kind::RustRounds, subject, Feed::RustEssay.input()).await?,
				Feed::InterviewEssay => crate::rust_essays::held(db, crate::rust_essays::Kind::Interview, subject, Feed::InterviewEssay.input()).await?,
				Feed::Report => crate::report_weeks::held(db, subject).await?,
				// On its own shelf (`Shelf::CardsEssay`), never in `feeds`.
				Feed::CardsEssay => return Ok(None),
			};
			let mut seen = seen(shelf, &held, &let_go, renders, status).await;
			if feed == Feed::Call {
				let weeks = call_week_repo::held(&mut *db.acquire().await?).await?;
				seen.newest_week_to = weeks.first().and_then(|week| NaiveDate::parse_from_str(&week.to, "%Y-%m-%d").ok());
			}
			let kind = match feed {
				Feed::RustEssay => Some((Weeks::RustRounds, crate::rust_essays::Kind::RustRounds)),
				Feed::InterviewEssay => Some((Weeks::Interview, crate::rust_essays::Kind::Interview)),
				_ => None,
			};
			if let Some((weeks, kind)) = kind {
				seen.rounds = rounds_of(db, subject, weeks).await?;
				// Only a week that closed: an open week's send is a draft, and
				// its takes are still being said.
				let today = home_day(now);
				let closed: Vec<String> = owed(&seen)
					.into_iter()
					.filter(|week| seen.rounds.iter().any(|(held, monday)| held == week && *monday <= today))
					.collect();
				for week in closed {
					if let Some(waits) = crate::rust_essays::waits_on(db, kind, subject, status, &week).await? {
						seen.waits.insert(week, waits);
					}
				}
			}
			(seen, renders, status)
		}
		Shelf::ClipWalk => {
			let Some((given, renders, status)) = &folders.clip_walks else { return Ok(None) };
			(seen(shelf, &walks_given(given).await, &[], renders, status).await, renders, status)
		}
		Shelf::Preview => {
			let Some((requests, renders, status)) = &folders.previews else { return Ok(None) };
			let (asked, overdue) = previews_asked(requests).await;
			let mut seen = seen(shelf, &asked, &[], renders, status).await;
			previews_lived(&mut seen, &overdue, now);
			(seen, renders, status)
		}
		Shelf::CardsEssay => {
			let Some((renders, status)) = &folders.cards_essays else { return Ok(None) };
			let held = crate::cards_essays::held(db, cards_essay_repo::Reader::Account(subject)).await?;
			let mut seen = seen(shelf, &held, &[], renders, status).await;
			name_failures(db, &mut seen).await?;
			(seen, renders, status)
		}
	};
	let (seen, renders, status) = found;
	Ok(Some(ShelfSeen {
		seen,
		renders: renders.clone(),
		status: status.clone(),
	}))
}

/// Whether the episode `feed` is owed has passed its day without coming.
///
/// As the board's `coming` row says it (`overdue`), for the alerts that say so
/// while nobody is looking at the board (paulgsc/some-ui#3478): an essay's,
/// for `subject`, and the call's week, which is no subject's (its read takes
/// none, so any `subject` reads the same). Playoff Delta is never owed: its
/// show is retired. One shelf's read of the board ([`seen_of`]), once per
/// pass of the worker that asks.
///
/// # Errors
/// A storage failure reading what home holds.
pub async fn overdue(db: &SqlitePool, folders: &Folders, subject: &str, feed: Feed, now: i64) -> Result<bool, sqlx::Error> {
	let Some(shelf) = seen_of(db, folders, subject, Shelf::Feed(feed), now).await? else {
		return Ok(false);
	};
	Ok(coming(feed, &shelf.seen, now, home_day(now)).is_some_and(|coming| coming.overdue))
}

/// The read, as the phone gets it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Board {
	/// What home is rendering, or waiting for room to render, if anything.
	pub now: Option<Now>,
	/// Episodes in line after it, oldest first.
	pub waiting: Vec<Episode>,
	/// Episodes whose last attempt couldn't finish, newest first.
	pub failed: Vec<Failed>,
	/// The last few finished, newest first.
	pub done: Vec<Episode>,
	/// Each feed's next expected episode.
	pub coming: Vec<Coming>,
}

/// The job in progress.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Now {
	pub feed: String,
	pub key: String,
	/// A preview's template, its page on the phone.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub template: Option<String>,
	/// A part of a call's week of more than one: which, and of how many.
	#[serde(flatten, skip_serializing_if = "Option::is_none")]
	pub part: Option<PartOf>,
	pub state: Phase,
	/// Unix seconds when the job began.
	pub since: i64,
	/// Unix seconds when it reached its state.
	pub state_since: i64,
	/// How often it gave way and picked up again.
	pub gave_way: u32,
	/// Why it isn't rendering, by the lane's decision; `None` while it
	/// renders under a fresh `run`, or finishes.
	pub held_by: Option<HeldBy>,
	/// The lane has stopped it so often for memory that it may never fit, by
	/// a fresh decision.
	pub stuck: bool,
	pub estimate: Option<Estimate>,
	/// How far the recorder is, while it renders or is paused: `null` while
	/// it waits or finishes, or when the recorder has said nothing.
	pub progress: Option<Progress>,
}

/// Why a job isn't rendering: the lane's reason, or `silent`.
///
/// `silent` is the lane that stopped deciding (its decision missing or
/// stale), or the worker that went quiet (its sign of life, `job.alive`,
/// older than [`ALIVE_STALE`], #739).
///
/// The worker's own loop stamps that sign while a job renders or is paused,
/// so a worker killed mid-render reads as `silent` within [`ALIVE_STALE`].
/// A recorder that hangs while the worker lives still reads as rendering,
/// its bar resting at [`MOST_SHOWN`], until `CallRenderOverdue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HeldBy {
	/// Interactive work goes first.
	Busy,
	/// Not enough free memory for it.
	Memory,
	/// Memory pressure past its limit.
	Pressure,
	/// Room came back, and is being held a while first.
	Settling,
	/// A signal couldn't be read.
	Unknown,
	/// Nothing holds it: it is about to start.
	Clear,
	/// The lane isn't deciding, or the worker has gone quiet mid-render.
	Silent,
}

impl HeldBy {
	fn of(why: &str) -> Self {
		match why {
			"busy" => Self::Busy,
			"memory" => Self::Memory,
			"pressure" => Self::Pressure,
			"settling" => Self::Settling,
			"clear" => Self::Clear,
			_ => Self::Unknown,
		}
	}
}

/// A rough share of the render done, and the time left at its pace.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Estimate {
	/// 0 to [`MOST_SHOWN`].
	pub share: f64,
	/// `None` once the last render's time has passed: nearly done.
	pub seconds_left: Option<u64>,
}

/// An episode, and when (Unix seconds): taken, for one waiting; made, for
/// one done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Episode {
	pub feed: String,
	pub key: String,
	pub at: i64,
	/// A preview's template, its page on the phone.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub template: Option<String>,
	/// A part of a call's week of more than one: which, and of how many.
	#[serde(flatten, skip_serializing_if = "Option::is_none")]
	pub part: Option<PartOf>,
	/// A done preview's: when home lets it go (Unix seconds), a day after it
	/// was made.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub expires_at: Option<i64>,
	/// A done row's video size in bytes, its shelf's finished file being a
	/// video: the total the phone's ranged fetch counts against.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub bytes: Option<u64>,
	/// A done row's video length in milliseconds, as the mp4's own header
	/// says it (`feeds::mp4`, server#906), wherever `bytes` is said and the
	/// file says one.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub duration_ms: Option<u64>,
}

/// Which part of a call's week an episode is, of how many.
///
/// `"part": 2, "of": 3` on its row (paulgsc/some-ui#2918), which the phone
/// shows as "2026-11-06 · part 2 of 3", beside the recorder's scene count
/// within the part. A week of one video's row carries neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PartOf {
	pub part: u32,
	pub of: u32,
}

/// An episode whose last attempt couldn't finish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failed {
	pub feed: String,
	pub key: String,
	pub at: i64,
	#[serde(flatten)]
	pub failure: Failure,
	/// A preview's template, its page on the phone.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub template: Option<String>,
	/// A part of a call's week of more than one: which, and of how many.
	#[serde(flatten, skip_serializing_if = "Option::is_none")]
	pub part: Option<PartOf>,
	/// Why it failed, as a short class, never its log: a preview's
	/// (`previews`: `no-sample`, `too-long`, `too-large`, `render`,
	/// `overdue`), any shelf's the render policy refused (`too-long`,
	/// `too-large`, `overflow`, with [`Over`]), and a cards essay home
	/// refused for what it names (`take-missing`, `take-unheard`,
	/// paulgsc/server#1052; `snip-missing`, `snip-gone`, `clip-missing`,
	/// `page-missing`, `page-gone`, `walk-missing`, `walk-gone`, `essay_media`).
	#[serde(skip_serializing_if = "Option::is_none")]
	pub reason: Option<&'static str>,
	/// By how much the render policy refused it (#929).
	#[serde(flatten, skip_serializing_if = "Option::is_none")]
	pub over: Option<Over>,
	/// What still stops a cards essay home refused (`reason` `take-missing`,
	/// `take-unheard`, `snip-missing`, `snip-gone`, `clip-missing`,
	/// `page-missing`, `page-gone`, `walk-missing`, `walk-gone`): the
	/// items it names, by id, so Run again (`renders_again`) says what blocks
	/// it.
	#[serde(flatten, skip_serializing_if = "Option::is_none")]
	pub blocking: Option<Blocking>,
	/// An overflow's `scenes`, each by name, parallel to `scenes`: the
	/// recorder's own names (`name.<id>=` in its `.refused`), or for a cards
	/// essay without them its cut list's (`cards_essays::names`); absent
	/// where home can't name every one.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub scene_names: Option<Vec<String>>,
}

/// The most items a home refusal names: as many as an overflow's scenes.
pub const MOST_ITEMS: usize = MOST_SCENES;

/// The items a home refusal names (`cards_essays::pass`'s `.refused`).
///
/// Up to the first [`MOST_ITEMS`] of an item's shape, by id, of `itemCount`.
/// Ids only, never what they hold: a take's note id, a snip's id, a clip
/// frame's `<clip>/<side>/<file>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Blocking {
	pub items: Vec<String>,
	pub item_count: u32,
	/// Each item by the name the essay gives where it plays it
	/// (`cards_essays::names`), parallel to `items`; absent when the essay
	/// can't name every one.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub item_names: Option<Vec<String>>,
}

/// The longest item id a home refusal names: a page's, a run of up to 20
/// digits, a space and a file of up to 113 (`essay_media::pages`).
pub const MOST_ITEM_BYTES: usize = 134;

/// An item's id as a home refusal names one: 1 to [`MOST_ITEM_BYTES`] printable ASCII
/// characters, spaces inside but not at either end, and no comma (the
/// list's own). A snip's id is its commit, a space and its place
/// (`<commit> web:/settings:phone:…`), a clip frame's `<clip>/<side>/<file>`,
/// a page's its run, a space and its file (`<run> <slug>-<hash12>.png`), a
/// walk's its run, a space and its app (`<run> <slug>`, at most 85 bytes).
#[must_use]
pub(crate) fn item_id(text: &str) -> bool {
	!text.is_empty() && text.len() <= MOST_ITEM_BYTES && text.trim() == text && text.bytes().all(|b| (b.is_ascii_graphic() || b == b' ') && b != b',')
}

impl Blocking {
	/// The first `items` of `count` a refusal names, as a `.refused` would
	/// say them, or `None` for none or any not of an item's shape.
	#[must_use]
	pub fn of(items: Vec<String>, count: usize) -> Option<Self> {
		let item_count = u32::try_from(count).ok()?;
		(!items.is_empty() && items.iter().all(|item| item_id(item)) && items.len() <= count.min(MOST_ITEMS)).then_some(Self {
			items,
			item_count,
			item_names: None,
		})
	}

	/// What a home refusal's `.refused` names, or `None` when it names none
	/// whole (one written before it named any).
	fn parse(text: &str) -> Option<Self> {
		let field = |name: &str| text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
		let items: Vec<String> = field("items")?.split(',').filter(|item| !item.is_empty()).map(String::from).collect();
		let item_count = whole(field("count")?)?;
		(!items.is_empty() && items.iter().all(|item| item_id(item)) && usize::try_from(item_count).is_ok_and(|count| items.len() <= count.min(MOST_ITEMS))).then_some(Self {
			items,
			item_count,
			item_names: None,
		})
	}
}

/// What the render policy refused an episode for, as the worker's
/// `<key>.refused` says it (`infra/render/render-calls.sh`, `refusal`): the
/// recorder's numbers and scene ids, never its words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Over {
	/// It would run `minutes`, past its job's `capMinutes`; both in tenths
	/// of a minute here, as the recorder says them, and minutes on the wire.
	#[serde(rename_all = "camelCase")]
	Long {
		#[serde(serialize_with = "tenths")]
		minutes: u32,
		#[serde(serialize_with = "tenths")]
		cap_minutes: u32,
	},
	/// It was `mb` MB, past the policy's `capMb`.
	#[serde(rename_all = "camelCase")]
	Large { mb: u32, cap_mb: u32 },
	/// Its `scenes` don't fit the frame, so the video would cut them off
	/// (#975): at most [`MOST_SCENES`] of them by id, of `sceneCount`.
	#[serde(rename_all = "camelCase")]
	Overflow { scenes: Vec<String>, scene_count: u32 },
}

/// The refusal file's longest: four lines (twelve scene ids of 64 bytes, or
/// item ids of [`MOST_ITEM_BYTES`], and their commas, and a SHA-256), then
/// an overflow's twelve `name.<id>=` lines of the worker's 480 characters
/// at most (some 25 KB in four-byte characters, mostly far less).
const REFUSED_CEILING: u64 = 32 * 1024;

/// The most scenes an overflow names (the worker's `REFUSED_SCENES`).
const MOST_SCENES: usize = 12;

/// A scene's id as the worker keeps one (its `SCENE_ID`): a letter or digit,
/// then up to 63 letters, digits, `.`, `_` or `-`.
fn scene_id(text: &str) -> bool {
	let mut bytes = text.bytes();
	bytes.next().is_some_and(|b| b.is_ascii_alphanumeric()) && text.len() <= 64 && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

impl Over {
	/// Its short class, the `reason` it is sent with.
	#[must_use]
	pub const fn reason(&self) -> &'static str {
		match self {
			Self::Long { .. } => "too-long",
			Self::Large { .. } => "too-large",
			Self::Overflow { .. } => "overflow",
		}
	}

	/// What a `.refused` says, or `None` for anything not of its shape.
	#[must_use]
	pub fn parse(text: &str) -> Option<Self> {
		let field = |name: &str| text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('='));
		match field("reason")? {
			"too-long" => Some(Self::Long {
				minutes: tenths_of(field("minutes")?)?,
				cap_minutes: tenths_of(field("cap")?)?,
			}),
			"too-large" => Some(Self::Large {
				mb: whole(field("mb")?)?,
				cap_mb: whole(field("cap")?)?,
			}),
			"overflow" => {
				let scenes: Vec<String> = field("scenes")?.split(',').map(String::from).collect();
				let scene_count = whole(field("count")?)?;
				// The worker names the first `min(count, MOST_SCENES)`.
				(scenes.iter().all(|id| scene_id(id)) && usize::try_from(scene_count).is_ok_and(|count| count.min(MOST_SCENES) == scenes.len()))
					.then_some(Self::Overflow { scenes, scene_count })
			}
			_ => None,
		}
	}
}

/// A whole number of at most six digits.
fn whole(text: &str) -> Option<u32> {
	(!text.is_empty() && text.len() <= 6 && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
}

/// `<whole>` or `<whole>.<digit>`, in tenths.
fn tenths_of(text: &str) -> Option<u32> {
	let (whole_part, tenth) = text.split_once('.').unwrap_or((text, "0"));
	if tenth.len() != 1 {
		return None;
	}
	whole(whole_part)?.checked_mul(10)?.checked_add(whole(tenth)?)
}

/// Tenths, as a number of minutes on the wire.
#[allow(clippy::trivially_copy_pass_by_ref)] // serde's `serialize_with` passes a reference
fn tenths<S: serde::Serializer>(tenths: &u32, serializer: S) -> Result<S::Ok, S::Error> {
	serializer.serialize_f64(f64::from(*tenths) / 10.0)
}

/// How an attempt failed, as its log ends: never its words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
	pub by: FailedBy,
	/// The recorder's exit status, when it exited.
	pub exit: Option<i32>,
}

/// What stopped an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FailedBy {
	/// The recorder refused or failed (its log says why, on home).
	Recorder,
	/// Home couldn't make or move the episode's files.
	Home,
}

/// A feed's next expected episode, on its day by home's clock.
///
/// An episode home is owed stays here past its day, as `overdue`, until it
/// comes (paulgsc/some-ui#3478): never dropped or moved on to a later day
/// without a word, which read as a quiet week. `key` and `waitsOn` are
/// said only where known, so a row of a feed that has neither reads as it
/// did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coming {
	pub feed: String,
	/// `YYYY-MM-DD`: the day it was expected, kept once it has passed.
	pub on: String,
	/// The episode it is, where the feed's day names one: an essay's week.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub key: Option<String>,
	/// Its day has passed, by home's clock, and it has not come.
	pub overdue: bool,
	/// What it waits on, where home can know ([`WaitsOn`]).
	#[serde(skip_serializing_if = "Option::is_none")]
	pub waits_on: Option<WaitsOn>,
}

/// What an episode home is owed waits on, as home can know it: a short class
/// the phone says in the owner's words (paulgsc/some-ui#3478). Never a
/// take's or an essay's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WaitsOn {
	/// The essay came, and home refused it before rendering: its
	/// `<week>.refused.log` says why (the `*EssayRefused` alerts).
	EssayRefused,
	/// The essay came, and waits for a take it plays to reach home.
	EssayWaiting,
	/// The week's send is still a draft home has not made final, so the
	/// routine has no final record to write from.
	NotFinal,
	/// Home couldn't hear a take the week names, and it waits on the owner
	/// under Needs your attention: the routine writes no essay until it can
	/// read a transcript of it.
	TakeUnheard,
	/// A take the week names has no words the routine can read yet: home
	/// is still hearing it, or has not filed what it heard. The routine waits.
	TakeHearing,
	/// Its day passed and nothing home holds says why: the routine wrote
	/// nothing (it did not run, or it failed).
	NotWritten,
	/// The call's week hasn't reached home: the weekly routine wrote none to
	/// `paulgsc/testing`, or home has not read it.
	WeekMissing,
}

/// The estimate for `job`, given its feed's last render's time.
#[must_use]
pub fn estimate(job: &Job, took: Option<u64>, now: i64) -> Option<Estimate> {
	let took = took.filter(|took| *took > 0)?;
	let ran = job.ran_by(now);
	#[allow(clippy::cast_precision_loss)] // seconds, far under 2^52
	let share = (ran as f64 / took as f64).min(MOST_SHOWN);
	Some(Estimate {
		share,
		seconds_left: took.checked_sub(ran).filter(|left| *left > 0),
	})
}

/// The lane's decision, while it is fresh: one the worker would obey.
fn fresh(lane: Option<&Lane>, now: i64) -> Option<&Lane> {
	let stale = i64::try_from(crate::call_weeks::lane::STALE_AFTER.as_secs()).unwrap_or(i64::MAX);
	lane.filter(|lane| now.saturating_sub(lane.at).abs() <= stale)
}

/// Why `job` isn't rendering, by the lane's decision. A job that says it
/// renders under no fresh `run` is not rendering: the worker stopped with it.
/// Nor is one rendering or paused whose worker's sign of life has gone stale
/// (#739): the worker is gone, whatever the lane decides. One with no sign
/// at all is judged by the lane alone (a worker from before #739).
fn held_by(job: &Job, lane: Option<&Lane>, now: i64) -> Option<HeldBy> {
	let gone = matches!(job.state, Phase::Rendering | Phase::Paused) && job.alive.is_some_and(|at| now.saturating_sub(at).unsigned_abs() > ALIVE_STALE.unsigned_abs());
	if gone {
		return Some(HeldBy::Silent);
	}
	match (job.state, fresh(lane, now)) {
		(Phase::Finishing, _) => None,
		(Phase::Rendering, Some(lane)) if lane.verb == "run" => None,
		(_, Some(lane)) => Some(HeldBy::of(&lane.why)),
		(_, None) => Some(HeldBy::Silent),
	}
}

/// `now`'s day by home's clock ([`HOME_ZONE`]).
fn home_day(now: i64) -> NaiveDate {
	DateTime::<Utc>::from_timestamp(now, 0).map_or(NaiveDate::MIN, |at| at.with_timezone(&HOME_ZONE).date_naive())
}

/// The first day `weekday` on or after `day`.
fn on_or_after(day: NaiveDate, weekday: Weekday) -> NaiveDate {
	let ahead = (7 + i64::from(weekday.num_days_from_monday()) - i64::from(day.weekday().num_days_from_monday())) % 7;
	day + Duration::days(ahead)
}

/// `feed`'s next expected episode, if it is expecting one: its day, and
/// once that day has passed with nothing come, overdue and what it waits on.
fn coming(feed: Feed, seen: &FeedSeen, now: i64, today: NaiveDate) -> Option<Coming> {
	let expected = |on: NaiveDate, key: Option<&String>, waits_on: Option<WaitsOn>| Coming {
		feed: feed.as_str().to_owned(),
		on: on.format("%Y-%m-%d").to_string(),
		key: key.cloned(),
		overdue: on < today,
		waits_on,
	};
	match feed {
		// The Rust Rounds Monday routine (RR18) writes the essay of the round
		// that closed on Sunday: the Monday after a week's `due`, for each
		// week home holds whose essay it has not taken yet. Promised from the
		// round being open, before the first essay ever comes (C387): no
		// `ACTIVE_DAYS`, since the round, not the feed's last episode, is what
		// says one is owed. The interview week's Monday routine does the same
		// for a week of mock interview. The oldest owed is the row: the
		// routine writes oldest first. Past its Monday it stays, overdue
		// (paulgsc/some-ui#3478), saying what it waits on, or that nothing
		// was written.
		Feed::RustEssay | Feed::InterviewEssay => {
			let owed = owed(seen);
			let (week, monday) = seen.rounds.iter().filter(|(week, _)| owed.contains(week)).min_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)))?;
			let waits_on = seen.waits.get(week).copied().or_else(|| (*monday < today).then_some(WaitsOn::NotWritten));
			Some(expected(*monday, Some(week), waits_on))
		}
		// A cards essay comes when a session writes one: none is promised.
		// Nor is a report's: a week with no engagement record makes none
		// (`report_weeks`), so its day is not known before. Nor is Playoff
		// Delta's: the owner retired its legacy show on 2026-12-05
		// (paulgsc/some-ui#3598), so no fill comes.
		Feed::CardsEssay | Feed::Report | Feed::PlayoffDelta => None,
		// The call's week is owed by the weekly routine: past its Friday it
		// stays, overdue, as its week not come.
		Feed::Call => {
			let on = cadence(seen, now)?;
			Some(expected(on, None, (on < today).then_some(WaitsOn::WeekMissing)))
		}
	}
}

/// The call's next day, for a call that took a week in the last
/// [`ACTIVE_DAYS`].
///
/// The weekly routine writes a week on the day after it ends
/// (paulgsc/some-ui's `CALL-ROUTINE.md`): the week from Friday F to Thursday
/// T on T + 1, a Friday. So the next, a week long, comes on T + 8, whenever
/// the newest was taken, and after a week the routine made longer to catch up
/// a missed run, from its own last day. Kept once it has passed: the board's
/// `overdue` (paulgsc/some-ui#3478). With no last day read, a week is seven
/// days.
fn cadence(seen: &FeedSeen, now: i64) -> Option<NaiveDate> {
	let newest_taken = seen.newest_taken?;
	if now.saturating_sub(newest_taken) > ACTIVE_DAYS * 86_400 {
		return None;
	}
	let to = seen.newest_week_to.or_else(|| seen.newest_week.map(|from| from + Duration::days(6)))?;
	Some(to + Duration::days(8))
}

/// The Monday a week of Rust Rounds' essay is written: the day after its
/// `due` (Sunday 23:59, the owner's time), at home. `None` for a week with no
/// window, which has no record and so no essay.
fn essay_monday(window: &rust_round_repo::week::Window) -> Option<NaiveDate> {
	let due = DateTime::parse_from_rfc3339(&window.due).ok()?.with_timezone(&HOME_ZONE).date_naive();
	Some(on_or_after(due.succ_opt()?, Weekday::Mon))
}

/// The weeks of `seen.rounds` whose essay is owed: neither given to the
/// worker nor let go.
fn owed(seen: &FeedSeen) -> Vec<String> {
	seen
		.rounds
		.iter()
		.filter(|(week, _)| !seen.let_go.contains(week) && !seen.held.iter().any(|(key, _)| key == week))
		.map(|(week, _)| week.clone())
		.collect()
}

/// Which weeks an essay is written from.
#[derive(Debug, Clone, Copy)]
enum Weeks {
	/// Rust Rounds' (`rust-week-<id>.json`).
	RustRounds,
	/// Mock interview's (`interview-week-<id>.json`, paulgsc/some-ui#2931).
	Interview,
}

/// [`essay_monday`] for each of the newest [`ROUND_WEEKS_READ`] weeks of
/// `weeks` that `subject` holds and that reads as the week its name says.
async fn rounds_of(db: &SqlitePool, subject: &str, weeks: Weeks) -> Result<Vec<(String, NaiveDate)>, sqlx::Error> {
	let mut conn = db.acquire().await?;
	let held = match weeks {
		Weeks::RustRounds => mailbox_repo::newest_rust_weeks(&mut conn, subject, ROUND_WEEKS_READ).await,
		Weeks::Interview => mailbox_repo::interview_weeks(&mut conn, subject, ROUND_WEEKS_READ).await,
	}
	.map_err(crate::rust_essays::storage)?;
	let current: Vec<(String, Option<rust_round_repo::week::Window>)> = match weeks {
		Weeks::RustRounds => crate::handlers::rust_rounds::current_weeks(held)
			.into_iter()
			.map(|(held, week)| (held.id, week.window))
			.collect(),
		// The mailbox takes no revision of a week of mock interview.
		Weeks::Interview => mailbox_repo::current_revisions(
			held,
			|held| match rust_round_repo::interview::read(&held.body) {
				Ok(week) => (week.id == held.id).then_some(week.window),
				// Counted once, when it was kept (#1178): no week.
				Err(_) => None,
			},
			|_, _| false,
		)
		.into_iter()
		.map(|(held, window)| (held.id, window))
		.collect(),
	};
	Ok(current.into_iter().filter_map(|(id, window)| Some((id, essay_monday(window.as_ref()?)?))).collect())
}

/// Which part of a call's week `key` is, when its week is more than one.
fn part_in(seen: &FeedSeen, key: &str) -> Option<PartOf> {
	seen.parts.get(key).map(|&(part, of)| PartOf { part, of })
}

/// A preview's template, by its key; `None` for any other shelf's row.
fn template_of(shelf: Option<Shelf>, key: &str) -> Option<String> {
	(shelf == Some(Shelf::Preview)).then(|| crate::previews::template_of(key)).flatten().map(str::to_owned)
}

/// How long `file_host` keeps a made preview, in seconds.
fn preview_life() -> i64 {
	i64::try_from(crate::previews::LIFETIME.as_secs()).unwrap_or(i64::MAX)
}

/// The board, from what the feeds' folders said: pure, so every rule is
/// tested.
#[must_use]
pub fn board(feeds: &[(Feed, FeedSeen)], job: Option<&Job>, lane: Option<&Lane>, now: i64) -> Board {
	let shelves: Vec<(Shelf, &FeedSeen)> = feeds.iter().map(|(feed, seen)| (Shelf::Feed(*feed), seen)).collect();
	board_of(&shelves, job, lane, now)
}

/// [`board`], over every shelf: the feeds' and the clips' walks.
#[must_use]
pub fn board_of(feeds: &[(Shelf, &FeedSeen)], job: Option<&Job>, lane: Option<&Lane>, now: i64) -> Board {
	let today = home_day(now);
	// A job.state the worker left behind for an episode let go or already
	// rendered is over.
	let job = job.filter(|job| {
		Shelf::parse(&job.kind)
			.and_then(|feed| feeds.iter().find(|(f, _)| *f == feed))
			.is_none_or(|(_, seen)| !seen.let_go.contains(&job.key) && !seen.videos.contains_key(&job.key) && !seen.ended.contains(&job.key))
	});
	let now_view = job.map(|job| Now {
		feed: job.kind.clone(),
		key: job.key.clone(),
		template: template_of(Shelf::parse(&job.kind), &job.key),
		part: Shelf::parse(&job.kind)
			.and_then(|feed| feeds.iter().find(|(f, _)| *f == feed))
			.and_then(|(_, seen)| part_in(seen, &job.key)),
		state: job.state,
		since: job.since,
		state_since: job.state_since,
		gave_way: job.yields,
		held_by: held_by(job, lane, now),
		stuck: fresh(lane, now).is_some_and(|lane| lane.stuck),
		estimate: estimate(
			job,
			Shelf::parse(&job.kind)
				.and_then(|feed| feeds.iter().find(|(f, _)| *f == feed))
				.and_then(|(_, seen)| seen.took),
			now,
		),
		progress: job.progress.filter(|_| matches!(job.state, Phase::Rendering | Phase::Paused)),
	});
	let mut waiting = Vec::new();
	let mut failed = Vec::new();
	let mut done = Vec::new();
	let mut expected = Vec::new();
	for (feed, seen) in feeds {
		let name = feed.as_str();
		for (key, taken) in &seen.held {
			let current = job.is_some_and(|job| job.kind == name && job.key == *key);
			if let Some(made) = seen.videos.get(key) {
				let template = template_of(Some(*feed), key);
				done.push(Episode {
					feed: name.to_owned(),
					key: key.clone(),
					at: *made,
					part: part_in(seen, key),
					expires_at: template.is_some().then(|| made.saturating_add(preview_life())),
					template,
					bytes: seen.sizes.get(key).copied(),
					duration_ms: seen.lengths.get(key).copied(),
				});
			} else if let Some((at, failure)) = seen.failed.get(key).filter(|_| !current) {
				failed.push(Failed {
					feed: name.to_owned(),
					key: key.clone(),
					at: *at,
					part: part_in(seen, key),
					failure: *failure,
					template: template_of(Some(*feed), key),
					reason: seen.reasons.get(key).copied(),
					over: seen.overs.get(key).cloned(),
					blocking: seen.blocking.get(key).cloned(),
					scene_names: seen.scene_names.get(key).cloned(),
				});
			} else if !current {
				waiting.push(Episode {
					feed: name.to_owned(),
					key: key.clone(),
					at: *taken,
					part: part_in(seen, key),
					template: template_of(Some(*feed), key),
					expires_at: None,
					bytes: None,
					duration_ms: None,
				});
			}
		}
		let Shelf::Feed(feed) = *feed else { continue };
		if let Some(coming) = coming(feed, seen, now, today) {
			expected.push(coming);
		}
	}
	// The worker's own order: the call's first, each feed's by key (its
	// folder listing's order).
	waiting.sort_by(|a, b| (a.feed != Feed::Call.as_str(), &a.key).cmp(&(b.feed != Feed::Call.as_str(), &b.key)));
	failed.sort_by_key(|failed| std::cmp::Reverse(failed.at));
	done.sort_by_key(|episode| std::cmp::Reverse(episode.at));
	done.truncate(DONE_SHOWN);
	expected.sort_by(|a, b| a.on.cmp(&b.on));
	Board {
		now: now_view,
		waiting,
		failed,
		done,
		coming: expected,
	}
}

/// Where the read looks: the real folders in the server, a temporary one in
/// tests.
#[derive(Debug, Clone)]
pub struct Folders {
	/// Each feed's renders and status folders.
	pub feeds: Vec<(Feed, PathBuf, PathBuf)>,
	/// The clips' walks: what `file_host` gave the worker, and its renders and
	/// status folders.
	pub clip_walks: Option<(PathBuf, PathBuf, PathBuf)>,
	/// The templates' previews: the requests `file_host` wrote for the
	/// worker, and its renders and status folders.
	pub previews: Option<(PathBuf, PathBuf, PathBuf)>,
	/// The cards essays: the worker's renders and status folders (what it
	/// was given is what `cards_essay` holds).
	pub cards_essays: Option<(PathBuf, PathBuf)>,
	/// The lane's folder: `job.state` and `lane`.
	pub lane: PathBuf,
}

impl Folders {
	/// Every shelf it has folders for, in the board's order: the feeds as
	/// listed, then the clips' walks, the previews and the cards essays.
	#[must_use]
	pub fn shelves(&self) -> Vec<Shelf> {
		let mut shelves: Vec<Shelf> = self
			.feeds
			.iter()
			.filter(|(feed, _, _)| *feed != Feed::CardsEssay)
			.map(|(feed, _, _)| Shelf::Feed(*feed))
			.collect();
		shelves.extend(self.clip_walks.as_ref().map(|_| Shelf::ClipWalk));
		shelves.extend(self.previews.as_ref().map(|_| Shelf::Preview));
		shelves.extend(self.cards_essays.as_ref().map(|_| Shelf::CardsEssay));
		shelves
	}

	/// `of`'s renders and status folders, when it has them.
	#[must_use]
	pub fn dirs(&self, of: Shelf) -> Option<(&Path, &Path)> {
		match of {
			Shelf::Feed(Feed::CardsEssay) => None,
			Shelf::Feed(feed) => self
				.feeds
				.iter()
				.find(|(held, _, _)| *held == feed)
				.map(|(_, renders, status)| (renders.as_path(), status.as_path())),
			Shelf::ClipWalk => self.clip_walks.as_ref().map(|(_, renders, status)| (renders.as_path(), status.as_path())),
			Shelf::Preview => self.previews.as_ref().map(|(_, renders, status)| (renders.as_path(), status.as_path())),
			Shelf::CardsEssay => self.cards_essays.as_ref().map(|(renders, status)| (renders.as_path(), status.as_path())),
		}
	}

	#[must_use]
	pub fn server() -> Self {
		Self {
			feeds: vec![
				(
					Feed::Call,
					PathBuf::from(crate::call_weeks::render::RENDERS_FOLDER),
					PathBuf::from(crate::call_weeks::render::STATUS_FOLDER),
				),
				(
					Feed::PlayoffDelta,
					PathBuf::from(super::playoff_delta::RENDERS_FOLDER),
					PathBuf::from(super::playoff_delta::STATUS_FOLDER),
				),
				(
					Feed::RustEssay,
					PathBuf::from(crate::rust_essays::RENDERS_FOLDER),
					PathBuf::from(crate::rust_essays::STATUS_FOLDER),
				),
				(
					Feed::InterviewEssay,
					PathBuf::from(crate::rust_essays::INTERVIEW_RENDERS_FOLDER),
					PathBuf::from(crate::rust_essays::INTERVIEW_STATUS_FOLDER),
				),
				(
					Feed::Report,
					PathBuf::from(crate::report_weeks::RENDERS_FOLDER),
					PathBuf::from(crate::report_weeks::STATUS_FOLDER),
				),
			],
			clip_walks: Some((
				PathBuf::from(crate::clips::WALKS_FOLDER),
				PathBuf::from(crate::clips::WALK_RENDERS_FOLDER),
				PathBuf::from(crate::clips::WALK_STATUS_FOLDER),
			)),
			previews: Some((
				PathBuf::from(crate::previews::REQUESTS_FOLDER),
				PathBuf::from(crate::previews::RENDERS_FOLDER),
				PathBuf::from(crate::previews::STATUS_FOLDER),
			)),
			cards_essays: Some((PathBuf::from(crate::cards_essays::RENDERS_FOLDER), PathBuf::from(crate::cards_essays::STATUS_FOLDER))),
			lane: PathBuf::from(crate::call_weeks::render::STATUS_FOLDER),
		}
	}
}

/// Reads the board.
///
/// # Errors
/// A storage failure reading the feeds' episodes. A file that cannot be read
/// counts as missing.
///
/// The call's and Playoff Delta's episodes are no one's; the essays are the
/// caller's own (`subject`), given to the worker in [`Feed::input`].
pub async fn read(db: &SqlitePool, folders: &Folders, subject: &str, now: i64) -> Result<Board, sqlx::Error> {
	let mut feeds = Vec::with_capacity(folders.feeds.len() + 3);
	for shelf in folders.shelves() {
		if let Some(seen) = seen_of(db, folders, subject, shelf, now).await? {
			feeds.push((shelf, seen.seen));
		}
	}
	let mut job = job_of(folders).await;
	// Another account's own cards essay is no one else's to hear of
	// (paulgsc/some-ui#4472), nor its thumbnail.
	if let Some(key) = job.as_ref().and_then(cards_essay_key) {
		let mut conn = db.acquire().await?;
		if !cards_essay_repo::holds(&mut conn, cards_essay_repo::Reader::Account(subject), key).await? {
			job = None;
		}
	}
	if let Some(job) = job.as_mut() {
		// A run's progress is its job's only: one left by another job is not.
		let progress = small(&folders.lane.join("job.progress")).await.as_deref().and_then(Progress::parse);
		job.progress = progress.filter(|(id, _)| job.id.as_deref() == Some(id.as_str())).map(|(_, progress)| progress);
		// So is its sign of life.
		let alive = small(&folders.lane.join("job.alive")).await.as_deref().and_then(parse_alive);
		job.alive = alive.filter(|(id, _)| job.id.as_deref() == Some(id.as_str())).map(|(_, at)| at);
	}
	let lane = small(&folders.lane.join(crate::call_weeks::lane::DECISION)).await.as_deref().and_then(Lane::parse);
	let shelves: Vec<(Shelf, &FeedSeen)> = feeds.iter().map(|(shelf, seen)| (*shelf, seen)).collect();
	Ok(board_of(&shelves, job.as_ref(), lane.as_ref(), now))
}

/// Names a cards essay's failures by its own cut list
/// (`cards_essays::names`): an overflow's scenes, a home refusal's takes.
/// One indexed read of a failed essay's body, only for one that names some.
async fn name_failures(db: &SqlitePool, seen: &mut FeedSeen) -> Result<(), sqlx::Error> {
	let keys: Vec<String> = seen
		.failed
		.keys()
		// Only what a name is given for: an overflow, or a take refusal.
		.filter(|key| {
			(matches!(seen.overs.get(*key), Some(Over::Overflow { .. })) && !seen.scene_names.contains_key(*key))
				|| (seen.blocking.contains_key(*key) && seen.reasons.get(*key).is_some_and(|reason| reason.starts_with("take-")))
		})
		.cloned()
		.collect();
	for key in keys {
		let body = {
			let mut conn = db.acquire().await?;
			cards_essay_repo::body(&mut conn, cards_essay_repo::Reader::Home, &key).await?
		};
		let Some(essay) = body.and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok()) else {
			continue;
		};
		if let Some(Over::Overflow { scenes, .. }) = seen.overs.get(&key).filter(|_| !seen.scene_names.contains_key(&key)) {
			if let Some(names) = crate::cards_essays::names::scene_names(&essay, scenes) {
				seen.scene_names.insert(key.clone(), names);
			}
		}
		let takes = seen.reasons.get(&key).is_some_and(|reason| reason.starts_with("take-"));
		if let Some(blocking) = seen.blocking.get_mut(&key).filter(|_| takes) {
			blocking.item_names = crate::cards_essays::names::take_names(&essay, &blocking.items);
		}
	}
	Ok(())
}

/// The cards essay `job` is of, when it is one's, or one's thumbnail's.
fn cards_essay_key(job: &Job) -> Option<&str> {
	if job.kind == Shelf::CardsEssay.as_str() {
		return Some(&job.key);
	}
	job.key.strip_prefix(crate::cards_essays::pass::THUMBNAIL_JOB)
}

/// The job the lane holds, as `job.state` names it, if any: its kind and
/// key, where it is and since when (no progress or sign of life).
pub async fn job_of(folders: &Folders) -> Option<Job> {
	small(&folders.lane.join("job.state")).await.as_deref().and_then(Job::parse)
}

/// Each walk `file_host` gave the worker, by its folder's name, taken when
/// the folder was made (its time on the drive). A name that isn't a walk's
/// key is never read, as the worker reads none.
async fn walks_given(given: &Path) -> Vec<Held> {
	let mut held = Vec::new();
	let Ok(mut entries) = tokio::fs::read_dir(given).await else {
		return held;
	};
	while let Ok(Some(entry)) = entries.next_entry().await {
		let Ok(key) = entry.file_name().into_string() else { continue };
		let clip = key.strip_suffix("-before").or_else(|| key.strip_suffix("-after"));
		let plain = |clip: &str| {
			!clip.is_empty()
				&& clip
					.split('-')
					.all(|run| !run.is_empty() && run.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
		};
		if !clip.is_some_and(plain) {
			continue;
		}
		let Some(at) = modified(&entry.path()).await.and_then(|at| DateTime::<Utc>::from_timestamp(at, 0)) else {
			continue;
		};
		held.push(Held { key, taken_at: at.to_rfc3339() });
	}
	held
}

/// Each preview asked for, by its request's name (`<id>.json`, or
/// `<id>.overdue` once past its deadline), taken when it was asked (its id's
/// stamp); and of those, each overdue, with when it was found so (the
/// marker's time on the drive). A name that isn't a preview's id is never
/// read, as the worker reads none.
async fn previews_asked(requests: &Path) -> (Vec<Held>, BTreeMap<String, i64>) {
	let (mut asked, mut overdue) = (Vec::new(), BTreeMap::new());
	let Ok(mut entries) = tokio::fs::read_dir(requests).await else {
		return (asked, overdue);
	};
	while let Ok(Some(entry)) = entries.next_entry().await {
		let Ok(name) = entry.file_name().into_string() else { continue };
		let (id, late) = match (name.strip_suffix(".json"), name.strip_suffix(".overdue")) {
			(Some(id), _) => (id, false),
			(_, Some(id)) => (id, true),
			_ => continue,
		};
		let Some(at) = crate::previews::asked_at(id)
			.and_then(|at| i64::try_from(at).ok())
			.and_then(|at| DateTime::<Utc>::from_timestamp(at, 0))
		else {
			continue;
		};
		if late {
			overdue.insert(id.to_owned(), modified(&entry.path()).await.unwrap_or_else(|| at.timestamp()));
		}
		if !asked.iter().any(|held: &Held| held.key == id) {
			asked.push(Held {
				key: id.to_owned(),
				taken_at: at.to_rfc3339(),
			});
		}
	}
	(asked, overdue)
}

/// The previews as `previews` keeps them: one past its deadline failed,
/// home's, whatever the worker last wrote, even a video that landed after it
/// (`previews::read` reads the marker first); one made is done only for its
/// day (`previews::LIFETIME`), off the board after it as the prune takes it
/// off the drive.
fn previews_lived(seen: &mut FeedSeen, overdue: &BTreeMap<String, i64>, now: i64) {
	for (key, at) in overdue {
		if !seen.held.iter().any(|(held, _)| held == key) {
			continue;
		}
		seen.videos.remove(key);
		seen.sizes.remove(key);
		seen.lengths.remove(key);
		seen.failed.insert(key.clone(), (*at, Failure { by: FailedBy::Home, exit: None }));
		seen.reasons.insert(key.clone(), "overdue");
		// Its day is what ended it: a refusal's numbers beside `overdue`
		// would say another reason.
		seen.overs.remove(key);
		seen.ended.insert(key.clone());
	}
	let life = preview_life();
	let expired: Vec<String> = seen
		.videos
		.iter()
		.filter(|(_, made)| made.saturating_add(life) <= now)
		.map(|(key, _)| key.clone())
		.collect();
	for key in expired {
		seen.videos.remove(&key);
		seen.sizes.remove(&key);
		seen.lengths.remove(&key);
		seen.held.retain(|(held, _)| *held != key);
	}
}

/// A small file's text, or `None`.
async fn small(path: &Path) -> Option<String> {
	tokio::fs::read_to_string(path).await.ok()
}

async fn seen(feed: Shelf, held: &[Held], let_go: &[String], renders: &Path, status: &Path) -> FeedSeen {
	let mut seen = FeedSeen {
		took: small(&status.join("took")).await.and_then(|took| took.trim().parse().ok()),
		..FeedSeen::default()
	};
	for episode in held {
		let taken = DateTime::parse_from_rfc3339(&episode.taken_at).map_or(0, |at| at.timestamp());
		// The feed's cadence counts every episode it took, let go or not.
		seen.newest_taken = seen.newest_taken.max(Some(taken));
		if feed == Shelf::Feed(Feed::Call) {
			if let Some((week, part)) = call_week_repo::video::split_key(&episode.key) {
				if let Ok(day) = NaiveDate::parse_from_str(week, "%Y-%m-%d") {
					seen.newest_week = seen.newest_week.max(Some(day));
				}
				let of = crate::call_weeks::render::parts(renders, week).await;
				if of > 1 {
					seen.parts.insert(episode.key.clone(), (part, of));
				}
			}
		}
		if let_go.contains(&episode.key) {
			seen.let_go.insert(episode.key.clone());
			continue;
		}
		seen.held.push((episode.key.clone(), taken));
		if let Some((made, size)) = made_and_size(&renders.join(&episode.key).join(feed.video()), feed.follows_links()).await {
			seen.videos.insert(episode.key.clone(), made);
			if let Some(size) = size.filter(|_| feed.is_video()) {
				seen.sizes.insert(episode.key.clone(), size);
				if let Some(millis) = super::mp4::millis(&renders.join(&episode.key).join(feed.video())).await {
					seen.lengths.insert(episode.key.clone(), millis);
				}
			}
			continue;
		}
		let mut name = episode.key.clone();
		name.push_str(".failed.log");
		let log = status.join(name);
		if let Some(at) = modified(&log).await {
			let text = tail(&log).await;
			if feed == Shelf::Preview {
				seen
					.reasons
					.insert(episode.key.clone(), crate::previews::failure_class(text.as_deref().unwrap_or_default()));
			}
			let mut refused = episode.key.clone();
			refused.push_str(".refused");
			match read_refused(&status.join(refused)).await {
				Some(Refused::Over(over, names)) => {
					seen.reasons.insert(episode.key.clone(), over.reason());
					seen.overs.insert(episode.key.clone(), over);
					if let Some(names) = names {
						seen.scene_names.insert(episode.key.clone(), names);
					}
				}
				Some(Refused::Home(reason, blocking)) => {
					seen.reasons.insert(episode.key.clone(), reason);
					if let Some(blocking) = blocking {
						seen.blocking.insert(episode.key.clone(), blocking);
					}
				}
				None => {}
			}
			let failure = text.as_deref().map_or(
				Failure {
					by: FailedBy::Recorder,
					exit: None,
				},
				failure_in,
			);
			seen.failed.insert(episode.key.clone(), (at, failure));
		}
	}
	seen.held.sort_by_key(|(_, taken)| *taken);
	seen
}

/// When `path` was last written, Unix seconds, if it is there.
async fn modified(path: &Path) -> Option<i64> {
	let at = tokio::fs::metadata(path).await.ok()?.modified().ok()?;
	let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
	i64::try_from(since.as_secs()).ok()
}

/// When a finished file was last written, Unix seconds, if it is there, and
/// its length in bytes if its shelf's download would serve it: a plain file,
/// reached through a link where the download follows one (`follows`). One
/// `stat` for the file the worker moves into place; a second only for
/// anything else, whose date is read as before and whose size is none.
async fn made_and_size(path: &Path, follows: bool) -> Option<(i64, Option<u64>)> {
	let meta = if follows {
		tokio::fs::metadata(path).await
	} else {
		tokio::fs::symlink_metadata(path).await
	};
	if let Ok(meta) = meta {
		if meta.file_type().is_file() {
			let since = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
			return Some((i64::try_from(since.as_secs()).ok()?, Some(meta.len())));
		}
	}
	modified(path).await.map(|at| (at, None))
}

/// What a `.refused` says: the render policy's refusal, or one home made
/// before the render.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refused {
	/// The render policy's refusal, and for an overflow its scenes by the
	/// recorder's names, when it named every one.
	Over(Over, Option<Vec<String>>),
	/// A cards essay home refused to give the worker (WALK7,
	/// paulgsc/server#1052, `cards_essays::pass`, `essay_media`):
	/// `take-missing`, a take a spoken card names that home doesn't hold,
	/// `take-unheard`, one home couldn't make out or heard nothing in, or
	/// `snip-missing` / `clip-missing`, a snip or clip frame a scene shows
	/// that home doesn't hold, or `snip-gone`, a snip whose bundle GitHub no
	/// longer has (`docs/snips.md`, C875), or `page-missing` / `page-gone`,
	/// the same of a public page (C1441), or `walk-missing` / `walk-gone`, the
	/// same of a walk (C1471). Its class, and the items it names
	/// when it names them whole.
	Home(&'static str, Option<Blocking>),
}

/// The home refusal `text` says, as [`Refused::Home`] has it, if any.
fn home_refusal(text: &str) -> Option<&'static str> {
	match text.lines().find_map(|line| line.strip_prefix("reason="))? {
		"take-missing" => Some("take-missing"),
		"take-unheard" => Some("take-unheard"),
		"snip-missing" => Some("snip-missing"),
		"clip-missing" => Some("clip-missing"),
		"snip-gone" => Some("snip-gone"),
		"page-missing" => Some("page-missing"),
		"page-gone" => Some("page-gone"),
		"walk-missing" => Some("walk-missing"),
		"walk-gone" => Some("walk-gone"),
		_ => None,
	}
}

/// The `.refused` beside a failed log, the worker's or home's, read whole up
/// to its ceiling, or `None`.
async fn read_refused(path: &Path) -> Option<Refused> {
	let file = tokio::fs::File::open(path).await.ok()?;
	let mut bytes = Vec::new();
	file.take(REFUSED_CEILING + 1).read_to_end(&mut bytes).await.ok()?;
	if bytes.len() as u64 > REFUSED_CEILING {
		return None;
	}
	// Lossily: the ids and numbers are ASCII, and a recorder's name that is
	// no UTF-8 is a name refused below, never the whole refusal lost.
	let text = String::from_utf8_lossy(&bytes);
	let text = text.as_ref();
	Over::parse(text)
		.map(|over| {
			let names = match &over {
				Over::Overflow { scenes, .. } => recorder_names(text, scenes),
				_ => None,
			};
			Refused::Over(over, names)
		})
		.or_else(|| home_refusal(text).map(|reason| Refused::Home(reason, Blocking::parse(text))))
}

/// The most characters of a scene's name the board takes (the recorder's
/// own cap is 120).
const SCENE_NAME_MOST: usize = 160;

/// A character a name never holds: a control, one that stands for bytes
/// that were no UTF-8, one that breaks its line (U+2028, U+2029), or one
/// that reorders or hides text (bidi overrides, zero-width marks), so a name
/// reads as it is, on one line. The zero-width joiner and
/// non-joiner are text (an emoji's, Persian's), and stay.
pub(crate) fn unshown(c: char) -> bool {
	c.is_control()
		|| matches!(c, '\u{FFFD}' | '\u{FEFF}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2060}' | '\u{00AD}' | '\u{061C}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Each of `scenes` by the recorder's name for it, as the worker keeps them
/// in a `.refused` (`name.<id>=<name>`, some-ui#3455), in order; `None` unless
/// every one is named, one line of at most [`SCENE_NAME_MOST`] characters
/// with no character it never holds ([`unshown`]).
fn recorder_names(text: &str, scenes: &[String]) -> Option<Vec<String>> {
	scenes
		.iter()
		.map(|id| {
			let name = text.lines().find_map(|line| line.strip_prefix("name.")?.strip_prefix(id.as_str())?.strip_prefix('='))?;
			let name = name.trim();
			(!name.is_empty() && name.chars().count() <= SCENE_NAME_MOST && !name.chars().any(unshown)).then(|| name.to_owned())
		})
		.collect()
}

/// The end of a failed attempt's log.
async fn tail(log: &Path) -> Option<String> {
	let mut file = tokio::fs::File::open(log).await.ok()?;
	let len = file.metadata().await.ok()?.len();
	file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES))).await.ok()?;
	let mut bytes = Vec::new();
	file.read_to_end(&mut bytes).await.ok()?;
	Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// How a failed attempt's log says it ended, by the worker's own lines
/// (`infra/render/render-calls.sh`): the recorder's exit, or home's files.
#[must_use]
pub fn failure_in(text: &str) -> Failure {
	let home = |line: &str| line.contains(" could not be made") || line.contains(" could not be written") || line.contains(" could not be moved");
	for line in text.lines().rev().map(str::trim) {
		if let Some(code) = line.strip_prefix("the recorder exited ") {
			if let Ok(exit) = code.parse() {
				return Failure {
					by: FailedBy::Recorder,
					exit: Some(exit),
				};
			}
		}
		if home(line) {
			return Failure { by: FailedBy::Home, exit: None };
		}
	}
	// Every way the worker ends a failed log is one of the above; a log cut
	// short or unreadable is put on the recorder, the likelier.
	Failure {
		by: FailedBy::Recorder,
		exit: None,
	}
}

#[cfg(test)]
mod tests;
