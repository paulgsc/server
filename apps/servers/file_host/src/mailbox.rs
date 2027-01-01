//! The Jobs mailbox, read from home.
//!
//! The owner's cloud routine writes each day's job digest at 07:52 Pacific.
//! The phone takes it from home (`GET /api/v1/jobs/digests`), and home is
//! LAN-only, so the routine cannot hand it over directly. The two meet at a
//! mailbox, a Cloudflare Worker over a D1 database (paulgsc/some-ui
//! `apps/mailbox`): the routine puts the digest in its `brief` folder, and
//! this module reads `brief` and keeps a copy of each file in
//! `mailbox_item` (`mailbox_repo`), which the route serves. The reflections
//! routine's word sets and dramas arrive the same way, in `scene` and
//! `drama`, with a record of each of its runs in `run`, and
//! `GET /api/v1/routine/files` serves them. `LeetType`'s session files arrive
//! in `leetype`, and `GET /api/v1/leetype/session-files` serves them. A week
//! of Rust Rounds rides `brief` as `rust-week-<id>.json`, and a revision of
//! it as `rust-week-<id>-r<N>.json` (RR34), its Rust programs queued for the
//! recorder as it is kept, and `GET /api/v1/rust-weeks` serves each week's
//! newest revision that reads.
//!
//! **When a pass runs** (MBP2, paulgsc/server#500). This repo leans against
//! cron-shaped design (`nudge::waker`'s header): a timer should pick up work
//! that something already decided, not go looking for it. The mailbox cannot
//! call in, because home makes only outbound connections, so home opens one
//! and holds it: the mailbox's bell ([`bell`]), which rings when the routine
//! puts to a folder home reads. A pass runs on a ring, after a (re)connect
//! (to catch up on what was put while home wasn't listening, no sooner than
//! 15 minutes after the last pass, so a flapping bell costs nothing), as soon as home
//! files something for the mailbox itself ([`Outbox`]), and on the backstop
//! timer, which follows the bell: every `mailbox::INTERVAL` (an hour) while
//! the bell is held, since every put rings it, and every [`UNHELD`] (15
//! minutes, the old poll) while it isn't, or after a pass that failed, so a
//! file still reaches home within MI4's 20 minutes whenever the bell can't
//! carry it (C64). A ring for what the mail check read waits for a shared
//! pass, 15 minutes from the first of it however many follow, so a pass never
//! stands for one reply ([`bell::Cause::Mail`]): MI4's longest wait with the
//! bell held, those 15 minutes and the pass, while passes succeed. One loop runs every
//! pass, so two never overlap, and causes raised during a pass fold into at
//! most one more. A pass is idempotent (cursor plus SHA-256), so an extra one
//! costs a few listings and nothing else.
//!
//! What this module promises, as docs/identity.md invariant 19 states:
//!
//! - It reads only the folders in [`pass::READS`] (`brief`, `scene`, `drama`,
//!   `run`, `leetype`, `picked` and `outcome`), for one subject, the owner's
//!   account unless `MAILBOX_SUBJECT` names another ([`pass_subject`]), and
//!   writes only `mailbox_item`, through [`pass::run_once`], and, for an
//!   answer to a pickup, the take's `picked-up` move
//!   (`voice_repo::conveyor::pick_up`), and, for a pickup no run answered
//!   before it left the mailbox, the take's move back to `cooking`
//!   (`voice_repo::conveyor::put_back`), and, for an application, an outcome,
//!   a reply waiting on the owner, a step settled, a booking or news that an
//!   application goes on the Jobs routine read in mail, the Jobs record's
//!   `applied`, `outcome`, `mail-waiting`, `step-settled`, `step-booking` or
//!   `going-on` event with
//!   `"source": "mail"` (`jobs_repo::put_event` as `Writer::Mail`,
//!   invariant 16).
//! - It puts only what is filed for the mailbox: the phone's decisions,
//!   scouts and opened lessons, each transcript home heard in a voice note
//!   (`transcript`), text only, and each finished `LeetType` session's log
//!   (`leetype-log`), with no soundbite, and each Studio take ready for
//!   pickup (`pickup`), its labels and what home heard, never its comment or
//!   audio, all of which it files itself, each capture's list of snips
//!   (`snips`), its manifest's records and never a picture (`crate::snips`,
//!   C2540), and
//!   the Jobs routine's index (`index`), its bookkeeping computed from those
//!   same tables ([`index`]): a view, not a record, which home keeps no copy
//!   of and never archives. The weekly call's index is the same kind of view,
//!   of `call_week` ([`index::call`]), the weeks [`crate::call_weeks`] keeps,
//!   and so is the phones' ([`index::phones`]): each paired phone's build and
//!   counts of recordings.
//! - It keeps only bytes that match their listing's SHA-256 and parse as
//!   JSON, and holds `auth::DeletionLock` across each write, which checks the
//!   subject's account in the same statement (invariant 9). The lock is
//!   never held across a request to the mailbox.
//! - The token is a `mailbox_kit::Token`, which never prints, and errors are
//!   logged by kind: no token, URL or body reaches a log line.
//!
//! **Archiving** (docs/identity.md invariant 21). The mailbox is where the
//! routine and home meet, not the record, so with `MAILBOX_ARCHIVE_TOKEN` a
//! pass also moves each file live there for 30 days (the owner's words) or
//! `MAILBOX_ARCHIVE_DAYS` (the rest; a few folders never go,
//! [`pass::ARCHIVES`]) into `mailbox_archive`, then has the mailbox drop its bytes, and puts an
//! archived file back when the routine asks (`pass`'s module doc).
//!
//! **Expected runs** (`routine_watch`). After each pass, home says when each
//! routine in `ROUTINE_SCHEDULE` was last due and when its newest run started,
//! so an alert can tell a run that never came from a quiet morning.
//!
//! **How the mail checks went** (`mail_watch`). With it, home says what became
//! of the Jobs mail check's newest run and how far it got, from the records it
//! leaves, so one that died, stopped or did part of it shows as that.
//!
//! **What waits for an answer** (`unanswered`). With it, home says since when
//! the oldest thing the owner sent a routine has waited, so an alert can tell a
//! run that left something from one with nothing to do.
//!
//! **The arrival notice** (`jobs_notice`). With `FCM_SERVICE_ACCOUNT_FILE`,
//! each pass is followed by one of [`crate::jobs_notice::run_once`], which
//! tells the phones that asked when a morning run's record has arrived, and
//! when the pass took in a reply that waits on the owner.

pub mod bell;
pub mod index;
pub mod pass;

use crate::auth::owner::{configured_or_owner, Owner};
use crate::auth::DeletionLock;
use crate::{AppState, Config};
use axum::extract::FromRef;
use mailbox_kit::{Mailbox, ReqwestTransport, Token};
use mailbox_repo::Routine;
use sqlx::SqlitePool;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, info, warn};

/// The shortest interval a pass may run at.
pub const MIN_INTERVAL: Duration = Duration::from_secs(60);

/// The backstop while the bell is held: an hour.
///
/// Every put rings the bell, so this is only a safety net. A source constant
/// (#617). The owner chose an hour once the bell landed (2026-11-10, #500):
/// idle is then 24 passes a day plus one per reconnect, inside MI6.
pub const INTERVAL: Duration = Duration::from_secs(3600);

/// The backstop while the bell isn't held, and after a pass that failed.
///
/// 15 minutes, the poll as it was before the bell: with no connection, a
/// 404, a backoff or a dead bell, a file still reaches home within MI4's 20
/// minutes and MI3's stale check keeps its 1,080 s (C64). After a failure it
/// keeps `MailboxPollerFailing`'s 45 minutes at three failed passes in a row,
/// and `JobsNoticeFailing`'s and `SnipsPickupFailing`'s (#1229).
/// A bell down all day is 96 passes, 27 requests each: MI6's 2,592.
pub const UNHELD: Duration = Duration::from_secs(900);

/// How long a `LeetType` session waits before a pass files its log.
///
/// Its newest event must have been home 15 minutes, so a send still in flight is never filed
/// in part. It was the poll interval, and stays what that was.
pub const SETTLE: Duration = Duration::from_secs(900);

/// How often the idle pass loop says it is alive
/// (`mailbox_poll_alive_timestamp_seconds`), so a dead or hung loop is heard
/// in minutes, not after an hour-long interval (MI3).
pub const HEARTBEAT: Duration = Duration::from_secs(60);

/// How long the loop may go without saying it is alive before
/// `MailboxPollerStale` tells (`infra/prometheus/rules/home.yml`): a
/// heartbeat, the Snips pickup's deadline, and a minute. The pickup stamps as
/// it starts. It was 240 s, shorter than the pickup's own deadline, so a slow
/// GitHub read as a dead poller (the owner, 2026-12-22, on
/// paulgsc/server#1234).
///
/// It is the pickup's bound alone: the mailbox's phases and the Jobs notice
/// before it are held per request, not as a whole (paulgsc/server#524), so
/// enough slow requests in one pass can still outlast it.
const STALE_AFTER: Duration = Duration::from_secs(420);

const _: () = assert!(HEARTBEAT.as_secs() + crate::snips::PASS_DEADLINE.as_secs() + 60 <= STALE_AFTER.as_secs());

/// How often the idle pass loop stamps the routine watch.
///
/// [`crate::routine_watch::stamp`] runs between passes. Each pass stamps it too,
/// but passes are hourly when nothing rings, and RR2 promises a missing
/// run is told 30 minutes after it was due: the due time must move by then.
pub const WATCH: Duration = Duration::from_secs(300);

const _: () = assert!(INTERVAL.as_secs() >= MIN_INTERVAL.as_secs());
const _: () = assert!(UNHELD.as_secs() >= MIN_INTERVAL.as_secs() && UNHELD.as_secs() <= INTERVAL.as_secs());

/// The fewest days `MAILBOX_ARCHIVE_DAYS` may set: the mailbox's own floor
/// (`ARCHIVE_MIN_AGE_DAYS` in paulgsc/some-ui `apps/mailbox/src/core.ts`),
/// below which it refuses every archive.
pub const MIN_ARCHIVE_DAYS: u64 = 30;

/// The most days `MAILBOX_ARCHIVE_DAYS` may set: a hundred years, so the age
/// a pass counts back to is always a date it can name.
pub const MAX_ARCHIVE_DAYS: u64 = 36_500;

/// How long one request to the mailbox may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Everything the poller needs, or `None` when the deployment has not turned
/// the mailbox on.
#[derive(Clone)]
pub struct MailboxContext {
	pub mailbox: Arc<Mailbox<ReqwestTransport>>,
	/// `MAILBOX_SUBJECT`: the subject whose copy the files are kept as, when
	/// the deployment set one. `None` means the owner's account, read at each
	/// pass ([`pass_subject`]).
	pub subject: Option<String>,
	pub interval: Duration,
	/// Account deletion's lock, shared with `AppState::auth`.
	pub deletion: DeletionLock,
	/// The mailbox through the archive token, or `None` when the deployment
	/// archives nothing.
	pub archive: Option<Arc<Mailbox<ReqwestTransport>>>,
	/// Days a file stays live in the mailbox before home archives it.
	pub archive_days: u64,
	/// FCM, as the service account `FCM_SERVICE_ACCOUNT_FILE` names, or
	/// `None` when the deployment tells no phone anything.
	pub notice: Option<Arc<fcm_kit::Sender<fcm_kit::ReqwestTransport>>>,
	/// When each routine is due (`ROUTINE_SCHEDULE`), for
	/// [`crate::routine_watch::stamp`] after each pass.
	pub schedules: Vec<crate::routine_watch::Schedule>,
	/// What each routine's last index the mailbox answered was computed
	/// from, so a pass puts one only when that moves ([`index::LastIndexes`]).
	/// Memory only: home keeps no copy of an index.
	pub last_index: Arc<index::LastIndexes>,
	/// What wakes the pass loop besides its timer: the bell and [`Outbox`].
	pub wake: Arc<bell::Wake>,
	/// The mailbox's bell, through `MAILBOX_TOKEN`.
	pub bell: Arc<bell::Bell>,
	/// The snips, pages and walks pickup, through `SNIPS_GITHUB_TOKEN`, or `None`
	/// when the deployment picks up none (`crate::snips`).
	pub snips: Option<Arc<crate::snips::GitHub>>,
	/// The capture lists put in the mailbox's `snips` folder, settled, or
	/// waiting to be put again ([`Lists`], C2540). Memory only.
	pub snips_listed: Arc<tokio::sync::Mutex<Lists>>,
}

/// Wakes the mailbox's pass loop when home files something for the mailbox,
/// so it goes out in seconds rather than at the next timer pass. Does nothing
/// when the mailbox is off.
#[derive(Clone, Default)]
pub struct Outbox(Option<Arc<bell::Wake>>);

impl Outbox {
	/// An outbox that raises on `wake`, for a test's state.
	#[cfg(test)]
	pub(crate) const fn waking(wake: Arc<bell::Wake>) -> Self {
		Self(Some(wake))
	}

	/// Something was filed for the mailbox: run a pass soon.
	pub fn filed(&self) {
		if let Some(wake) = &self.0 {
			wake.raise(bell::Cause::Local);
		}
	}
}

impl FromRef<AppState> for Outbox {
	fn from_ref(state: &AppState) -> Self {
		Self(state.mailbox.as_ref().map(|context| Arc::clone(&context.wake)))
	}
}

impl MailboxContext {
	/// Whether home is told to expect runs of `routine` (`ROUTINE_SCHEDULE`).
	fn expects(&self, routine: Routine) -> bool {
		self.schedules.iter().any(|schedule| schedule.routine == routine)
	}

	/// Validate the mailbox's configuration once, at startup.
	///
	/// Off is fine and logged. On with anything missing or unusable is a hard
	/// error, as `NUDGE_ENABLED` without its keys is: the only symptom of a
	/// mailbox that never reads is a phone whose picks never arrive. The error
	/// names the variable, never its value.
	///
	/// # Errors
	/// `MAILBOX_ENABLED` with `MAILBOX_URL` or `MAILBOX_TOKEN` unset or
	/// empty, a URL that is not `https://` and a
	/// host, `mailbox::INTERVAL` below 60, or a `MAILBOX_ARCHIVE_TOKEN` that is
	/// `MAILBOX_TOKEN` again or comes with `MAILBOX_ARCHIVE_DAYS` below 30,
	/// an `FCM_SERVICE_ACCOUNT_FILE` that is not a service account's key, or a
	/// `ROUTINE_SCHEDULE` that does not parse.
	pub fn from_config(config: &Config, deletion: DeletionLock) -> anyhow::Result<Option<Self>> {
		if !config.mailbox_enabled {
			info!("the Jobs mailbox is not enabled; home will not read digests from it");
			if config.fcm_service_account_file.is_some() {
				info!("FCM_SERVICE_ACCOUNT_FILE is set, but with the mailbox off no run arrives to tell a phone of");
			}
			return Ok(None);
		}
		let set = |value: Option<&String>| value.map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
		let Some(url) = set(config.mailbox_url.as_ref()) else {
			anyhow::bail!("MAILBOX_ENABLED is set but MAILBOX_URL is not");
		};
		let Some(token) = set(config.mailbox_token.as_ref()) else {
			anyhow::bail!("MAILBOX_ENABLED is set but MAILBOX_TOKEN is not");
		};
		let subject = set(config.mailbox_subject.as_ref());
		if subject.is_none() {
			info!("MAILBOX_SUBJECT is unset; the mailbox's files are kept as the owner's account's, the only one");
		}
		let schedules = crate::routine_watch::parse_schedules(&config.routine_schedule).map_err(|why| anyhow::anyhow!("ROUTINE_SCHEDULE: {why}"))?;
		let interval = INTERVAL;
		let archive_token = set(config.mailbox_archive_token.as_ref());
		if archive_token.as_ref() == Some(&token) {
			anyhow::bail!("MAILBOX_ARCHIVE_TOKEN must not be MAILBOX_TOKEN");
		}
		if archive_token.is_some() && !(MIN_ARCHIVE_DAYS..=MAX_ARCHIVE_DAYS).contains(&config.mailbox_archive_days) {
			anyhow::bail!("MAILBOX_ARCHIVE_DAYS must be from 30 to 36500");
		}
		let client = outbound::client(outbound::Caller::Mailbox).timeout(REQUEST_TIMEOUT).build()?;
		let bell = bell::Bell::new(&url, Token::new(token.clone()), bell::Timings::new(UNHELD)).map_err(|why| anyhow::anyhow!("MAILBOX_URL: {why}"))?;
		let mailbox = Mailbox::new(&url, Token::new(token), ReqwestTransport::new(client.clone())).map_err(|why| anyhow::anyhow!("MAILBOX_URL: {why}"))?;
		let archive = archive_token
			.map(|token| Mailbox::new(&url, Token::new(token), ReqwestTransport::new(client.clone())).map(Arc::new))
			.transpose()
			.map_err(|why| anyhow::anyhow!("MAILBOX_URL: {why}"))?;
		if archive.is_none() {
			info!("MAILBOX_ARCHIVE_TOKEN is not set; home will archive nothing from the mailbox");
		}
		let notice = if let Some(path) = &config.fcm_service_account_file {
			let account = crate::jobs_notice::load(path)?;
			Some(Arc::new(fcm_kit::Sender::new(
				account,
				fcm_kit::ReqwestTransport::new(outbound::client(outbound::Caller::Notice).timeout(REQUEST_TIMEOUT).build()?),
			)))
		} else {
			info!("FCM_SERVICE_ACCOUNT_FILE is not set; home will tell no phone when a run arrives");
			None
		};
		let snips = crate::snips::GitHub::new(config.snips_github_token.as_deref())?.map(Arc::new);
		if snips.is_none() {
			info!("SNIPS_GITHUB_TOKEN is not set; home will pick up no snips, public pages or walks");
		}
		Ok(Some(Self {
			snips,
			snips_listed: Arc::default(),
			mailbox: Arc::new(mailbox),
			subject,
			interval,
			deletion,
			archive,
			archive_days: config.mailbox_archive_days,
			notice,
			schedules,
			last_index: Arc::default(),
			wake: Arc::default(),
			bell: Arc::new(bell),
		}))
	}
}

/// Whose copy a pass keeps.
///
/// `MAILBOX_SUBJECT` when set, else the owner's account (`auth::owner`), read
/// now so an account made after boot is found without a restart.
/// `Owner::NoAccount` and `Owner::Several` mean a pass has no subject and
/// keeps nothing (`no_account`).
///
/// # Errors
/// A storage failure, when the owner had to be read.
pub async fn pass_subject(db: &SqlitePool, configured: Option<&str>) -> Result<Owner, sqlx::Error> {
	configured_or_owner(db, configured).await
}

/// Start the poller if the deployment configured one, and say which on
/// `mailbox_poll_enabled` either way.
pub fn start(state: &AppState) {
	crate::metrics::mailbox::record_enabled(state.mailbox.is_some(), state.mailbox.as_ref().is_some_and(|context| context.archive.is_some()));
	if let Some(context) = state.mailbox.clone() {
		spawn(state, context);
	}
}

/// What a pass did and why it ran, by counts and kinds only: no file's name
/// or body, so no transcript's text, reaches the log.
pub(crate) fn log_pass(result: &Result<pass::Outcome, pass::PassError>, cause: bell::Cause) {
	match result {
		Ok(outcome) => {
			let busy = outcome.kept_to_say() > 0
				|| !outcome.refused.is_empty()
				|| outcome.filed > 0
				|| !outcome.handed.is_empty()
				|| !outcome.indexed.is_empty()
				|| !outcome.archived.is_empty()
				|| !outcome.restored.is_empty()
				|| outcome.more;
			if busy || outcome.no_account {
				info!(
					kept = outcome.kept_to_say(),
					refused = ?outcome.refused,
					filed = outcome.filed,
					handed = ?outcome.handed,
					indexed = ?outcome.indexed,
					archived = ?outcome.archived,
					restored = ?outcome.restored,
					no_account = outcome.no_account,
					more = outcome.more,
					cause = cause.name(),
					"Jobs mailbox pass"
				);
			}
		}
		Err(err) => {
			for (phase, failure) in &err.failures {
				error!(error = %failure, phase = phase.name(), class = failure.class(), cause = cause.name(), "Jobs mailbox pass failed");
			}
		}
	}
}

/// Spawn the pass loop and the bell, both cancelled through the shared
/// token. The first pass runs at once, so a restart catches up without
/// waiting an interval.
fn spawn(state: &AppState, context: MailboxContext) {
	let cancel = state.core.cancel_token.clone();
	let db = state.core.shared_db.clone();
	// The bell is not held yet: the backstop starts at the unheld pace.
	crate::metrics::mailbox::record_interval(UNHELD);

	tokio::spawn(bell::hold(Arc::clone(&context.bell), Arc::clone(&context.wake), cancel.clone()));
	tokio::spawn(async move {
		info!(interval_secs = context.interval.as_secs(), "Jobs mailbox poller started");
		let wake = Arc::clone(&context.wake);
		run_passes(&wake, context.interval, UNHELD, &cancel, |cause| tick(&db, &context, cause), || watch(&db, &context)).await;
		info!("Jobs mailbox poller cancelled");
	});
}

/// The one pass loop: a pass at once, then one per cause, until `cancel`.
///
/// Passes never overlap: this loop is the only caller of `pass`. Causes
/// raised while a pass runs fold into at most one more. The backstop timer
/// counts from the start of the last pass, whatever ran it, so a pass a ring
/// ran is not followed by the timer's a moment later: `held` after a pass
/// that settled (`pass` returns true: it succeeded, its Jobs notice and
/// Snips pickup did not fail, and it left no bounded phase with work owed)
/// while the bell is held, `unheld`
/// while it isn't or after a pass that failed. When the bell drops, the
/// timer moves to `unheld` at once, counted from the last pass, so a bell
/// that dropped 40 minutes after a pass is followed by one now.
///
/// A (re)connect's catch-up pass waits its turn the same way (C64): it is
/// due `unheld` after the last pass started, or at once if that is past. A
/// ring or a file filed runs a pass at once and carries the catch-up with
/// it. So no two passes but those a ring or a file asked for come closer
/// than `unheld`, and an idle day is at most 96 passes however often the
/// bell reconnects (MI6), while nothing put while the bell was down waits
/// longer than `unheld` and a pass (MI4).
///
/// What the mail check read ([`bell::Cause::Mail`]) waits too, `unheld` from
/// the first of it, and shares the timer's pass, or an earlier one: so a pass
/// never stands for one reply (the owner's C1896), and none waits longer than
/// MI4 allows while passes succeed. After one that fails it waits for the
/// next, as any file does.
/// `mailbox_poll_interval_seconds` says which applies while the loop waits.
/// While idle the loop stamps that it is alive every [`HEARTBEAT`], and runs
/// `watch` every [`WATCH`]; during a pass it does neither, but for the one
/// stamp as the Snips pickup starts ([`STALE_AFTER`]), so a hung pass reads
/// as stale, and `watch` never races a pass's own stamp.
async fn run_passes<F, Fut, W, WFut>(wake: &bell::Wake, held: Duration, unheld: Duration, cancel: &tokio_util::sync::CancellationToken, mut pass: F, mut watch: W)
where
	F: FnMut(bell::Cause) -> Fut,
	Fut: std::future::Future<Output = bool>,
	W: FnMut() -> WFut,
	WFut: std::future::Future<Output = ()>,
{
	// When the last pass started and whether it succeeded: `None` until the
	// first pass, which runs at once.
	let mut last: Option<(tokio::time::Instant, bool)> = None;
	// A (re)connect is owed a catch-up pass.
	let mut catch_up = false;
	// By when what the mail check read is owed a pass.
	let mut mail_by: Option<tokio::time::Instant> = None;
	let mut heartbeat = tokio::time::interval(HEARTBEAT);
	heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
	// The first pass stamps the watch; this one starts a period later.
	let mut watching = tokio::time::interval_at(tokio::time::Instant::now() + WATCH, WATCH);
	watching.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
	loop {
		let due = last.map(|(started, succeeded)| {
			let interval = if succeeded && wake.held() { held } else { unheld };
			crate::metrics::mailbox::record_current_interval(interval);
			let backstop = started + if catch_up { interval.min(unheld) } else { interval };
			mail_by.map_or(backstop, |mail_by| mail_by.min(backstop))
		});
		let backstop = async {
			if let Some(due) = due {
				tokio::time::sleep_until(due).await;
			}
		};
		let cause = tokio::select! {
			() = cancel.cancelled() => return,
			// The bell came or went: work out when the timer is due again.
			() = wake.held_changed() => continue,
			_ = heartbeat.tick() => {
				crate::metrics::mailbox::record_alive();
				continue;
			}
			_ = watching.tick() => {
				watch().await;
				continue;
			}
			// Whatever was raised before the timer fired rides its pass.
			() = backstop => {
				let fallback = if catch_up { bell::Cause::Connect } else { bell::Cause::Timer };
				wake.take_causes().first().filter(|cause| *cause != bell::Cause::Mail).unwrap_or(fallback)
			}
			causes = wake.wait_causes() => {
				if causes.can_wait() && last.is_some() {
					catch_up |= causes.has(bell::Cause::Connect);
					if causes.has(bell::Cause::Mail) {
						mail_by.get_or_insert_with(|| tokio::time::Instant::now() + unheld);
					}
					continue;
				}
				causes.first().filter(|cause| *cause != bell::Cause::Mail).unwrap_or(bell::Cause::Timer)
			}
		};
		catch_up = false;
		crate::metrics::mailbox::record_pass_cause(cause);
		let started = tokio::time::Instant::now();
		let succeeded = pass(cause).await;
		crate::metrics::mailbox::record_alive();
		// One that rang while the pass ran may have come as it began.
		mail_by = wake.mail_waits().then_some(started + unheld);
		last = Some((started, succeeded));
	}
}

/// Between passes: stamp the routine watch and what waits for an answer for
/// the pass's subject, so neither gauge waits for the hourly pass. Reads
/// home's own tables only; no request to the mailbox.
async fn watch(db: &SqlitePool, context: &MailboxContext) {
	match pass_subject(db, context.subject.as_deref()).await {
		Ok(Owner::Subject(subject)) => {
			crate::routine_watch::stamp(db, &subject, &context.schedules, chrono::Utc::now()).await;
			crate::unanswered::stamp(db, &subject).await;
			crate::mail_watch::stamp(db, &subject, context.expects(Routine::Mail), chrono::Utc::now()).await;
		}
		Ok(Owner::NoAccount | Owner::Several) => {
			crate::unanswered::nothing_waits();
			crate::mail_watch::nothing_known();
		}
		Err(err) => error!(error = %err, "could not read whose routines to watch"),
	}
}

/// What putting a pass's capture lists in the mailbox's `snips` folder did,
/// by count and kind: never a name or a body.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Listed {
	/// Lists the mailbox holds now, added or already there.
	pub put: usize,
	/// Lists the mailbox did not take and never will as they stand: by kind
	/// (`conflict`, another attempt's list held under the name, kept;
	/// `too_big`, over its 1 MiB cap; `refused`, its own check), settled.
	pub settled: Vec<&'static str>,
	/// Lists not put this time, by kind: asked again while their run is
	/// among the newest.
	pub failed: Vec<&'static str>,
}

/// What home remembers of the capture lists (C2540), in memory only: a
/// restart lists the newest runs again.
#[derive(Debug, Default)]
pub struct Lists {
	/// The runs, by mark, whose list is put, settled or in `unput`: the
	/// pickup fetches none of them for a list again.
	pub listed: BTreeSet<String>,
	/// Lists made but not put yet: put again each pass, never fetched
	/// again. An essay's stays until it is put; at most `snips::NEWEST` of
	/// the newest captures' stay, the oldest dropped first and unlisted.
	pub unput: Vec<crate::snips::List>,
	/// The runs, by mark, whose fetch for a list was begun and gave none,
	/// longest ago first: tried again behind every other run, and kept by
	/// `snips::run_pass` itself.
	pub tried: Vec<String>,
}

/// Puts each list held unput, then each of `lists`, in the mailbox's `snips`
/// folder (SNIPS2's fourth step, C2540), and marks each one's run listed in
/// `held`, so the pickup never fetches it again. A run with no list to give
/// is settled without a request, as one whose manifest names another run
/// (`run_mismatch`, said at warn). A list stays in `held.unput` until the
/// mailbox has answered its put, so a pass cut off by its deadline mid-put
/// loses none, and one whose put may yet go through stays to be put again.
/// `newest`, when the pass looked the newest runs up, is what `listed` and
/// the newest captures' held lists are pruned to
/// first; an essay's held list is never pruned, as the essays bound it. At
/// most `snips::NEWEST` of the newest captures' lists stay held once the
/// puts are answered: one dropped past that is no longer listed, so the
/// pickup may fetch it again.
pub(crate) async fn put_lists<T: mailbox_kit::MailboxTransport>(mailbox: &Mailbox<T>, lists: Vec<crate::snips::List>, newest: Option<&[String]>, held: &mut Lists) -> Listed {
	if let Some(newest) = newest {
		held.listed.retain(|run| newest.contains(run));
		held.unput.retain(|list| list.essay || newest.contains(&list.run));
	}
	let mut done = Listed::default();
	for list in lists {
		held.listed.insert(list.run.clone());
		if list.mismatched {
			done.settled.push("run_mismatch");
		} else if list.body.is_some() {
			held.unput.push(list);
		}
	}
	for list in held.unput.clone() {
		let Some(body) = list.body else {
			continue;
		};
		match mailbox.put(mailbox_kit::Folder::Snips, &list.name, body).await {
			Ok(mailbox_kit::Put::Added { .. } | mailbox_kit::Put::Unchanged { .. }) => done.put += 1,
			Ok(mailbox_kit::Put::Conflict) => done.settled.push("conflict"),
			Err(err @ (mailbox_kit::MailboxError::TooBig | mailbox_kit::MailboxError::Refused(_))) => done.settled.push(err.kind()),
			Err(err) => {
				done.failed.push(err.kind());
				continue;
			}
		}
		held.unput.retain(|kept| kept.run != list.run);
	}
	let mut over = held.unput.iter().filter(|list| !list.essay).count().saturating_sub(crate::snips::NEWEST);
	held.unput.retain(|list| {
		if over == 0 || list.essay {
			return true;
		}
		over -= 1;
		held.listed.remove(&list.run);
		false
	});
	done
}

/// The snips, pages and walks pickup's pass (`crate::snips`), after the mailbox's
/// own work, then each capture list it made put in the mailbox: counts, kinds
/// and each bundle's key, never a token, URL or record. True when the
/// pass failed (`snips_pickup_pass_failing`), so `tick` does not count the
/// pass as settled and the next one comes `UNHELD` later, not the held hour.
async fn pick_up_snips(db: &SqlitePool, capture: &crate::snips::GitHub, mailbox: &Mailbox<ReqwestTransport>, listed: &tokio::sync::Mutex<Lists>) -> bool {
	// The mailbox's own work is done, and what follows has its own deadline,
	// so the stale alert's clock starts again here (#1234).
	crate::metrics::mailbox::record_alive();
	let (essays, folders) = (std::path::Path::new(crate::cards_essays::ESSAYS_FOLDER), crate::snips::Folders::server());
	// The one pass loop is the only caller, so this never waits.
	let mut listed = listed.lock().await;
	let pass = async {
		let held = &mut *listed;
		let mut done = crate::snips::run_pass(db, capture, essays, &folders, &held.listed, &mut held.tried).await;
		let put = match &mut done {
			Ok(picked) => {
				let lists = std::mem::take(&mut picked.lists);
				put_lists(mailbox, lists, picked.newest.as_deref(), held).await
			}
			Err(_) => Listed::default(),
		};
		(done, put)
	};
	let Ok((done, put)) = tokio::time::timeout(crate::snips::PASS_DEADLINE, pass).await else {
		// What it left half-made goes next pass (`snips::run_once`). A pass
		// that could not finish left its retry level as it stood, so it is
		// failing (#1229).
		warn!("Snips pickup pass reached its deadline; asked again next pass");
		crate::metrics::mailbox::record_snips_pickup_pass(true);
		return true;
	};
	// A list the mailbox didn't take yet is work owed, as a failed fetch is:
	// the next pass comes `UNHELD` later, not the held hour (Codex on #1563).
	// So is a capture's bundle fetched for its list and not got: it is tried
	// again behind the others, and heard if it keeps failing.
	let failing = match &done {
		Ok(picked) => picked.list_failed.is_some() || !put.failed.is_empty(),
		Err(_) => true,
	};
	crate::metrics::mailbox::record_snips_pickup_pass(failing);
	if put != Listed::default() {
		// A list the mailbox will never take as it is, said (the mailbox's
		// README: "home says so"); another attempt's list kept is not news.
		let refused = put.settled.iter().any(|kind| *kind != "conflict");
		if put.failed.is_empty() && !refused {
			info!(put = put.put, settled = ?put.settled, "Snips lists put in the mailbox");
		} else {
			warn!(put = put.put, settled = ?put.settled, failed = ?put.failed, "Snips lists not all put in the mailbox; asked again next pass");
		}
	}
	log_pickup(&done);
	failing
}

/// The pickup's log line, when it did something or something went wrong:
/// counts, and each bundle by family and key (`snips::Picked::took`), so what
/// a pass fetched is read off the log, not worked out from the queue's order
/// (#1191). A pass its deadline cut short names none.
fn log_pickup(done: &Result<crate::snips::Picked, sqlx::Error>) {
	match done {
		Ok(picked) if picked.fetched == 0 && picked.gone == 0 && picked.dropped == 0 && picked.failures.is_empty() => {}
		Ok(picked) if picked.failures.is_empty() => info!(fetched = picked.fetched, gone = picked.gone, dropped = picked.dropped, took = ?picked.took, "Snips pickup pass"),
		Ok(picked) => warn!(
			fetched = picked.fetched,
			gone = picked.gone,
			dropped = picked.dropped,
			took = ?picked.took,
			list_failed = picked.list_failed,
			failures = ?picked.failures,
			"Snips pickup pass did not finish; asked again next pass"
		),
		Err(err) => error!(error = %err, "Snips pickup pass failed"),
	}
}

/// One pass of the poller: find whose copy to keep, run a pass for it, then
/// stamp the routine watch and tell the phones. True when it settled: no
/// phase failed, there was an account to keep the files for, and no phase
/// stopped at its budget with files left to move (`Outcome::more`), and
/// neither the Jobs notice's nor the Snips pickup's pass failed, so the held
/// bell's hour is the right wait for the next. A failed one is retried
/// `UNHELD` later, as a failed mailbox phase is, so `JobsNoticeFailing` and
/// `SnipsPickupFailing`'s 45 minutes are three passes, not one (#1229).
async fn tick(db: &SqlitePool, context: &MailboxContext, cause: bell::Cause) -> bool {
	crate::metrics::mailbox::record_pass_started();
	let started = tokio::time::Instant::now();
	// Before anything can end the pass: the ring is taken, and comes once.
	if cause == bell::Cause::Ring {
		context.last_index.spoken_walked.lock().await.rang();
	}
	let subject = match pass_subject(db, context.subject.as_deref()).await {
		Ok(Owner::Subject(subject)) => Some(subject),
		Ok(owner @ (Owner::NoAccount | Owner::Several)) => {
			// Said as a word, never an id, and as a warning only when the owner
			// has something to set: a box waiting for its first passkey is not
			// wrong, a box with several accounts and no `MAILBOX_SUBJECT` is.
			if owner == Owner::Several {
				warn!("the mailbox has no subject: several accounts and MAILBOX_SUBJECT is unset; set it to the owner's subject");
			}
			None
		}
		Err(err) => {
			let outcome = pass::Outcome::default();
			crate::metrics::mailbox::record_pass_duration(started.elapsed());
			crate::metrics::mailbox::record_pass(&outcome, &["storage"]);
			error!(error = %err, phase = "subject", class = "storage", "Jobs mailbox pass failed");
			return false;
		}
	};
	let result = match &subject {
		Some(subject) => {
			let archiving = context.archive.as_deref().map(|mailbox| pass::Archiving {
				mailbox,
				after_days: context.archive_days,
			});
			pass::run_once(
				db,
				&context.mailbox,
				archiving.as_ref(),
				subject,
				&context.deletion,
				SETTLE,
				&context.last_index,
				&pass::now,
			)
			.await
		}
		None => Ok(pass::Outcome {
			no_account: true,
			..pass::Outcome::default()
		}),
	};
	crate::metrics::mailbox::record_pass_duration(started.elapsed());
	match &result {
		Ok(outcome) => crate::metrics::mailbox::record_pass(outcome, &[]),
		Err(err) => crate::metrics::mailbox::record_pass(&err.outcome, &err.classes()),
	}
	log_pass(&result, cause);
	let settled = result.as_ref().is_ok_and(|outcome| !outcome.no_account && !outcome.more);
	let Some(subject) = subject else {
		// No account, so no phone and no record is owed a notice: nothing of
		// the Jobs notice is open (Codex on #1230). Account deletion took its
		// phones and records with it.
		crate::jobs_notice::nothing_open();
		crate::unanswered::nothing_waits();
		crate::mail_watch::nothing_known();
		if context.notice.is_some() {
			crate::metrics::mailbox::record_jobs_notice_pass(false);
		}
		// A snip names no person: picked up whether or not there is an account.
		let snips_failed = match context.snips.as_deref() {
			Some(capture) => pick_up_snips(db, capture, &context.mailbox, &context.snips_listed).await,
			None => false,
		};
		return settled && !snips_failed;
	};
	crate::routine_watch::stamp(db, &subject, &context.schedules, chrono::Utc::now()).await;
	crate::unanswered::after_pass(db, &subject, &result).await;
	crate::mail_watch::stamp(db, &subject, context.expects(Routine::Mail), chrono::Utc::now()).await;
	// A pass that kept a file may have kept the on-call routine's answer to
	// a Rust Rounds ask (`rust-answer-…` in `brief`), which takes the ask
	// out of the ring marker (paulgsc/server#1584). Any file kept, not only
	// an answer: one index read and one small write, after a pass that did
	// work anyway.
	let kept = match &result {
		Ok(outcome) => outcome.kept,
		Err(err) => err.outcome.kept,
	};
	if kept > 0 {
		crate::routine_ring::ring(db).await;
	}
	let mut notice_failed = false;
	if let Some(sender) = context.notice.as_deref() {
		let told = crate::jobs_notice::run_once(db, &context.deletion, &subject, sender, chrono::Utc::now()).await;
		notice_failed = told.is_err();
		crate::metrics::mailbox::record_jobs_notice_pass(notice_failed);
		match told {
			Ok(outcome) if outcome.busy() => info!(
				noticed = outcome.noticed,
				skipped = outcome.skipped,
				forgotten = outcome.forgotten,
				unsent = outcome.unsent,
				expired = outcome.expired,
				"Jobs arrival notice pass"
			),
			Ok(_) => {}
			Err(err) => error!(error = %err, "Jobs arrival notice pass failed"),
		}
	}
	// Last, after what a phone or the routine waits on.
	let snips_failed = match context.snips.as_deref() {
		Some(capture) => pick_up_snips(db, capture, &context.mailbox, &context.snips_listed).await,
		None => false,
	};
	settled && !notice_failed && !snips_failed
}

#[cfg(test)]
mod tests {
	use super::*;
	use mailbox_kit::{MailboxTransport, Method, Request, Response};
	use std::sync::Mutex;

	const BASE: &str = "https://mailbox.example";

	/// #1234: the alert waits what [`STALE_AFTER`] says, so a pickup inside
	/// its deadline is never told as a stale poller.
	#[test]
	fn the_stale_alert_waits_out_a_snips_pickup() {
		let rules = include_str!("../../../../infra/prometheus/rules/home.yml");
		let (_, limit) = rules.split_once("(time() - max(mailbox_poll_alive_timestamp_seconds)) > ").unwrap();
		let told: u64 = limit.lines().next().unwrap().split(" + ").map(|part| part.trim().parse::<u64>().unwrap()).sum();
		assert_eq!(told, STALE_AFTER.as_secs());
	}

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

	/// A mailbox that can't be reached, with `ROUTINE_SCHEDULE` as `schedule`.
	fn unreachable(schedule: &str) -> MailboxContext {
		use clap::Parser;
		let args = "file_host --database-url sqlite::memory: --auth-enabled false --allowed-origins https://app.example --app-base-url https://app.example/ \
			--nats-url nats://nats:4222 --redis-url redis://redis:6379 --mailbox-enabled true --mailbox-url https://127.0.0.1:1 --mailbox-token home-token \
			--routine-schedule";
		let config = Config::try_parse_from(args.split_whitespace().chain([schedule])).unwrap();
		MailboxContext::from_config(&config, DeletionLock::default()).unwrap().unwrap()
	}

	/// A ring is taken once, so it owes a walk of the notes said with Speak
	/// even when the pass ends before it knows whose they are.
	#[tokio::test]
	async fn a_ring_owes_a_walk_of_spoken_though_its_pass_fails_at_once() {
		let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		let context = unreachable("jobs 07:30 America/Los_Angeles");
		for (cause, owed) in [(bell::Cause::Timer, false), (bell::Cause::Ring, true)] {
			assert!(!tick(&pool, &context, cause).await, "no account table to read");
			assert_eq!(context.last_index.spoken_walked.lock().await.is_rung(), owed);
		}
	}

	/// How the mail checks went is said after a pass, one that failed too, and
	/// between passes; that none finished, only where a check is due; and
	/// nothing with no account.
	#[tokio::test]
	async fn how_the_mail_checks_went_is_said_each_pass_and_between() {
		use metrics_util::debugging::{DebugValue, DebuggingRecorder};
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let finished = || {
			snapshotter.snapshot().into_vec().into_iter().find_map(|(key, _, _, value)| match value {
				DebugValue::Gauge(value) if key.key().name() == "mail_run_finished_timestamp_seconds" => {
					let value = value.into_inner();
					Some((!value.is_nan()).then_some(value))
				}
				_ => None,
			})
		};
		let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		let (due, not_due) = (unreachable("mail 07:30 America/Los_Angeles"), unreachable("jobs 07:30 America/Los_Angeles"));
		for account in [false, true] {
			if account {
				sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES ('subject-me', 'subject-me')")
					.execute(&pool)
					.await
					.unwrap();
			}
			for (context, none_finished) in [(&due, Some(0.0)), (&not_due, None)] {
				let said = if account { none_finished } else { None };
				crate::mail_watch::stamp(&pool, "subject-other", !account, chrono::Utc::now()).await;
				watch(&pool, context).await;
				assert_eq!(finished(), Some(said), "between passes, account: {account}");
				crate::mail_watch::stamp(&pool, "subject-other", !account, chrono::Utc::now()).await;
				assert!(!tick(&pool, context, bell::Cause::Timer).await, "the mailbox can't be reached");
				assert_eq!(finished(), Some(said), "after a pass, account: {account}");
			}
		}
		// And from the owner's own records, as of now.
		let began = chrono::Utc::now() - chrono::Duration::hours(1);
		let body = String::from(r#"{"schema":"some-ui.routine-run/1","routine":"mail","startedAt":"AT","finishedAt":"AT","outcome":"done","why":null,"found":0,"reached":0,"classes":{"waits":0,"nothing-to-do":0},"unsettled":0,"unreadSince":null,"trash":{"planned":0,"held":0,"tried":0,"seen":0,"refused":0,"unknown":0}}"#)
			.replace("AT", &began.format("%Y-%m-%dT%H:%M:%SZ").to_string());
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES ('subject-me', 'run', ?1, 1, 's', 0, ?2, 'now')")
			.bind(began.format("run-mail-%Y%m%dT%H%M%SZ.json").to_string())
			.bind(body.into_bytes())
			.execute(&pool)
			.await
			.unwrap();
		#[allow(clippy::cast_precision_loss)]
		let began = began.timestamp() as f64;
		watch(&pool, &not_due).await;
		assert_eq!(finished(), Some(Some(began)), "between passes");
		crate::mail_watch::nothing_known();
		tick(&pool, &not_due, bell::Cause::Timer).await;
		assert_eq!(finished(), Some(Some(began)), "after a pass");
		// A read that fails leaves them as they were (a snapshot takes a gauge's
		// value with it, so it is set again first).
		watch(&pool, &not_due).await;
		sqlx::query("DROP TABLE mailbox_item").execute(&pool).await.unwrap();
		watch(&pool, &not_due).await;
		assert_eq!(finished(), Some(Some(began)));
	}

	/// Answers each put by its name's first word after `snips-`.
	#[derive(Default)]
	struct Answers(Mutex<Vec<String>>);

	impl MailboxTransport for &Answers {
		type Error = &'static str;

		async fn send(&self, request: Request) -> Result<Response, Self::Error> {
			assert_eq!(request.method, Method::Put);
			let path = request.url.strip_prefix(BASE).unwrap().to_owned();
			self.0.lock().unwrap().push(path.clone());
			let name = path.strip_prefix("/v1/snips/items/").unwrap();
			let answer = |status: u16, body: &str| {
				Ok(Response {
					status,
					body: body.as_bytes().to_vec(),
				})
			};
			match name.split('-').nth(1).unwrap() {
				"added" => answer(201, r#"{"change":"added","seq":1}"#),
				"same" => answer(200, r#"{"change":"unchanged","seq":1}"#),
				"other" => answer(409, "{}"),
				"big" => answer(413, "{}"),
				"bad" => answer(422, r#"{"error":"a snip list carries no picture"}"#),
				_ => Err("connection refused"),
			}
		}
	}

	/// #1191: the pickup's line names each bundle by family and key, on a
	/// pass that finished and on one that did not; an idle pass says nothing.
	#[test]
	fn the_pickups_log_line_names_each_bundle() {
		let took = |what: &str| vec![String::from(what)];
		let fetched = crate::snips::Picked {
			fetched: 1,
			took: took("fetched walks 45394592311"),
			..crate::snips::Picked::default()
		};
		let retried = crate::snips::Picked {
			failures: vec!["timeout"],
			took: took("retry pages 45394592312"),
			..crate::snips::Picked::default()
		};
		for (picked, line) in [
			(fetched, Some("took=[\"fetched walks 45394592311\"]")),
			(retried, Some("took=[\"retry pages 45394592312\"]")),
			(crate::snips::Picked::default(), None),
		] {
			let (captured, _guard) = crate::privacy::capture();
			log_pickup(&Ok(picked));
			let lines = captured.lines();
			assert_eq!(lines.iter().find(|line| line.starts_with("took=")).map(String::as_str), line, "{lines:#?}");
		}
	}

	fn list(run: &str, word: &str, body: bool) -> crate::snips::List {
		crate::snips::List {
			run: String::from(run),
			name: String::from("snips-") + word + "-1.json",
			body: body.then(|| b"{}".to_vec()),
			mismatched: false,
			essay: false,
		}
	}

	#[tokio::test]
	async fn each_list_is_put_and_its_run_kept_unless_the_put_may_yet_go_through() {
		let answers = Answers::default();
		let mailbox = Mailbox::new(BASE, Token::new(String::from("t")), &answers).unwrap();
		let mismatched = crate::snips::List {
			mismatched: true,
			..list("8.2", "added", false)
		};
		let lists = vec![
			list("1.1", "added", true),
			list("2.1", "same", true),
			list("3.1", "other", true),
			list("4.1", "big", true),
			list("5.1", "bad", true),
			list("6.1", "down", true),
			list("7.1", "gone", false),
			mismatched,
		];
		let newest: Vec<String> = (1..=8).map(|run| run.to_string() + ".1").chain([String::from("8.2")]).collect();
		let essay = crate::snips::List {
			essay: true,
			..list("90.1", "down", true)
		};
		let mut held = Lists {
			listed: BTreeSet::from([String::from("8.1"), String::from("9.1")]),
			unput: vec![list("9.1", "down", true), essay],
			tried: Vec::new(),
		};
		let done = put_lists(&mailbox, lists, Some(&newest), &mut held).await;
		assert_eq!(
			done,
			Listed {
				put: 2,
				settled: vec!["run_mismatch", "conflict", "too_big", "refused"],
				failed: vec!["transport", "transport"],
			}
		);
		let kept: Vec<&str> = held.listed.iter().map(String::as_str).collect();
		assert_eq!(
			kept,
			["1.1", "2.1", "3.1", "4.1", "5.1", "6.1", "7.1", "8.1", "8.2"],
			"pruned to the newest; the one that failed is held, not fetched again"
		);
		let unput: Vec<&str> = held.unput.iter().map(|list| list.run.as_str()).collect();
		assert_eq!(unput, ["90.1", "6.1"], "an essay's list is never pruned; a failed one is held to put again");
		assert_eq!(answers.0.lock().unwrap().len(), 7, "a run with no list, or one pruned, makes no request");

		// The next pass puts what it held, whatever else it made, and holds it
		// again while the mailbox can't take it.
		let done = put_lists(&mailbox, Vec::new(), None, &mut held).await;
		assert_eq!(done.failed, ["transport", "transport"]);
		assert_eq!(held.unput.len(), 2);
		let many: Vec<_> = (10..20).map(|run| list(&(run.to_string() + ".1"), "down", true)).collect();
		put_lists(&mailbox, many, None, &mut held).await;
		let unput: Vec<&str> = held.unput.iter().map(|list| list.run.as_str()).collect();
		assert_eq!(
			unput,
			["90.1", "15.1", "16.1", "17.1", "18.1", "19.1"],
			"at most the newest few of the captures' are held, the oldest go first"
		);
		assert!(
			!held.listed.contains("10.1") && !held.listed.contains("6.1") && held.listed.contains("15.1"),
			"one dropped may be fetched again"
		);
	}
}
