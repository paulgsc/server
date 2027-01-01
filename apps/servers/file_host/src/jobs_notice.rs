//! The Jobs notice (paulgsc/server#470, RUN4): one family, two triggers
//! ([`Trigger`]).
//!
//! Home tells each phone that asked, through Firebase Cloud Messaging, when a
//! morning run's record arrives, so the owner learns the run is in without
//! opening Jobs; and, to each phone that asked for it, when the mail pass
//! took in a reply that waits on the owner, so a reply in the Indeed app or
//! anywhere is not missed (the owner, 2026-12-12: "My job APK is not letting
//! me know about this. That's a gap."). Each kind is a phone's own ask
//! (`notice_repo::Kind`); the strikes and setting aside below are the
//! phone's, across both.
//!
//! **A reply that waits.** After the run records, [`run_once`] reads a week
//! of the Jobs record ([`REPLIES_READ_DAYS`], one range read of
//! `jobs_event_order` by `at`), and takes each event the mail pass wrote that
//! waits on the owner ([`waits_on_owner`]: an `outcome` of `reply`,
//! `screen`, `interview` or `offer`, or a `mail-waiting`), that no
//! `answered` or `outcome-withdrawn` names, and that `jobs_notice_sent` does
//! not name yet as a `reply`. Each is keyed by its event id, so it is told
//! once and never again. A `rejected`, `viewed` or `no-reply-30d` outcome is
//! never told. The window is [`WINDOW_HOURS`] from when home took the event
//! in (`written_at`), not from the mail's own time: the routine reads mail
//! once a morning. A phone is owed a reply only if it asked for replies
//! before home took it in, so turning it on sends no backlog: one taken in
//! before any phone asked is closed `skipped`. One a phone was owed and none
//! took before its window closed is `expired`, counted once as lost, as a
//! run record is. A phone set aside is sent to in the window like any other
//! (its daily probe), and whether it was owed is judged when the window
//! closes, as for a run record. All the replies a pass finds share one notice
//! ([`REPLY`]), which says no company, role or count, and it goes to every
//! phone that asks for replies, as a run record's does. Bounds: a reply whose
//! mail was sent more than [`REPLIES_READ_DAYS`] before home took it in is
//! never read, so never told; and one waiting when its last reply phone
//! withdraws, or is forgotten, is not read again, so neither told nor counted
//! lost. A reply that an event this build can't read names (after a rollback)
//! may have been answered by it, so it is held untold while its window is open
//! and then `expired`, counted as any other, though the owner may have
//! answered it.
//!
//! **When.** After each mailbox pass ([`crate::mailbox`]), [`run_once`]
//! looks at the jobs routine's run records home holds
//! (`mailbox_repo::runs`, the newest [`RUNS_READ`]) that started within
//! [`WINDOW_HOURS`] and that `jobs_notice_sent` does not name yet. It tells
//! each phone in `jobs_notice_device` once per record, oldest record first,
//! and records what it said. A record past the window that a phone was owed
//! and none was told of is recorded `expired` and counted once as lost
//! (#1176); one that a later run pushed out of the newest [`RUNS_READ`]
//! before its window closed is not looked at again, so not counted (the
//! bound). The record is the trigger, not the digest:
//! every run leaves one, a stopped run included, and it comes last (paulgsc/some-ui
//! `packages/job-desk/ROUTINE.md` §9). With no phone asking, it does nothing.
//!
//! **Closed, not lost.** A record past its window that no phone was owed
//! (each was set aside before it started, #1222) is closed `skipped`, as a
//! silent re-run is, so no phone coming back later is owed it; it counts in
//! no outcome, since it is neither told nor lost.
//!
//! **A re-run says nothing.** A record that added no picks, on a morning
//! another record within [`WINDOW_HOURS`] before it added them, is recorded
//! `skipped` and sent to nobody: the record that added the picks speaks, as
//! on the phone's card.
//!
//! **What it says is fixed text** ([`words`]): whether the picks are at home
//! or the run couldn't finish, or that a reply waits, never counts, titles,
//! companies or reasons, since FCM
//! carries the text through Google (docs/identity.md, "What is still
//! exposed"). The phone reads the detail from home.
//!
//! **Delivery.** A phone FCM no longer knows ([`SendOutcome::Unregistered`])
//! is forgotten. A record is recorded once any phone took it, or every phone
//! FCM still knows is gone; when none took it and one never got an answer,
//! FCM said to try later (a `429` or a `5xx`), or FCM refused it (a bad key,
//! a JWT home could not sign: fixed on home's side, #1206), nothing is
//! recorded and the next pass tries again within the window. While one
//! waits it is open (`jobs-notice`/`refused` or `unanswered`, a level each
//! pass sets afresh, docs/home-compute.md invariant 9), and one the window
//! outlives untold is a loss, stored `expired` and counted once (#1176). A token
//! never reaches a log line (docs/identity.md invariant 24): outcomes are
//! logged as counts.
//!
//! Each write holds account deletion's lock, and each repo write checks the
//! account in the statement (invariant 9). The lock is never held across a
//! request to FCM.

use crate::auth::DeletionLock;
use crate::failure::{Failure, Step};
use crate::strikes::Turn;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use fcm_kit::{DeviceToken, FcmTransport, Notice, SendOutcome, Sender, ServiceAccount};
use jobs_repo::{Event, Waiting};
use notice_repo::{Kind, Said};
use serde::{de::IgnoredAny, Deserialize};
use sqlx::SqlitePool;
use std::collections::HashSet;
use std::path::Path;

/// How long after a run starts, or after home took in a reply, home will
/// still tell a phone of it.
///
/// A record home first reads later than this (home was off all day) tells no
/// one: by then the owner has opened Jobs, or it is tomorrow's news. A record
/// a phone had asked to hear of that leaves the window untold, this way or
/// because every try was refused or unanswered, is a loss: stored `expired`
/// and counted once (`jobs-notice`/`untold`, #1176).
pub const WINDOW_HOURS: i64 = 12;

/// The run records one pass looks at: `GET /jobs/runs`' week.
pub const RUNS_READ: i64 = crate::handlers::jobs::RUNS_PER_ANSWER;

/// How far back, by the mail's own time, a pass reads the Jobs record for
/// replies that wait on the owner, and the answers to them: a week, as
/// [`RUNS_READ`] is.
pub const REPLIES_READ_DAYS: i64 = 7;

/// Replaces an earlier notice on the phone, so a morning shows one.
pub const TAG: &str = "jobs-run";

/// Replaces an earlier reply notice on the phone, so it shows one however
/// many replies wait.
pub const REPLY_TAG: &str = "jobs-reply";

/// What the app opens from the notice.
const DATA: &[(&str, &str)] = &[("open", "/jobs")];

/// The notice for picks at home.
pub const PICKS: Notice<'static> = Notice {
	title: "This morning’s picks are at home",
	body: "Open Jobs on the home Wi‑Fi to see them.",
	tag: TAG,
	data: DATA,
};

/// The notice for a run that put its picks in, but couldn't finish.
pub const PARTLY: Notice<'static> = Notice {
	title: "This morning’s run couldn’t finish",
	body: "Its picks are at home. Open Jobs on the home Wi‑Fi to see why.",
	tag: TAG,
	data: DATA,
};

/// The notice for a run that stopped before its picks.
pub const STOPPED: Notice<'static> = Notice {
	title: "This morning’s run couldn’t finish",
	body: "Open Jobs on the home Wi‑Fi to see why.",
	tag: TAG,
	data: DATA,
};

/// The notice for replies that wait on the owner, however many: Google
/// carries no more than that one waits.
pub const REPLY: Notice<'static> = Notice {
	title: "A reply waits on you",
	body: "Open Jobs on the home Wi‑Fi to answer it.",
	tag: REPLY_TAG,
	data: DATA,
};

/// What a run record tells: when it started, how it ended, whether it added
/// the picks. The rest of `JobsRunSchema` (paulgsc/some-ui
/// `packages/job-desk/src/run.ts`) is the phone's to read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
	started_at: String,
	outcome: String,
	added: Vec<IgnoredAny>,
}

/// What a pass did, as counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Outcome {
	/// Records and replies told to at least one phone, or whose every phone
	/// FCM no longer knows.
	pub noticed: usize,
	/// Re-runs recorded and told to nobody.
	pub skipped: usize,
	/// Phones FCM no longer knows, forgotten.
	pub forgotten: usize,
	/// Records and replies no phone took, left for the next pass.
	pub unsent: usize,
	/// Records and replies that left the window before any phone took them,
	/// stored as
	/// `expired` and counted once (`jobs-notice`/`untold`, #1176).
	pub expired: usize,
}

impl Outcome {
	/// Whether the pass did anything worth a log line.
	#[must_use]
	pub const fn busy(&self) -> bool {
		self.noticed + self.skipped + self.forgotten + self.unsent + self.expired > 0
	}
}

/// Read the service account `FCM_SERVICE_ACCOUNT_FILE` names.
///
/// # Errors
/// The file can't be read or is not a service account's key; the error names
/// the variable and why, never the file's contents.
pub fn load(path: &Path) -> anyhow::Result<ServiceAccount> {
	let text = std::fs::read_to_string(path).map_err(|_| anyhow::anyhow!("FCM_SERVICE_ACCOUNT_FILE: the file can't be read"))?;
	ServiceAccount::from_json(&text).map_err(|why| anyhow::anyhow!("FCM_SERVICE_ACCOUNT_FILE: {why}"))
}

/// What home tells of. Closed: a new kind of notice is a new arm here, not a
/// second module.
enum Trigger<'a> {
	/// A morning run's record, when it started, and every record read (in or
	/// past the window) that started before it, with whether it added picks.
	RunRecord {
		run: &'a Run,
		started: DateTime<Utc>,
		earlier: &'a [(DateTime<Utc>, bool)],
	},
	/// Replies the mail pass took in that wait on the owner: one notice for
	/// all a pass finds.
	OwedReply,
}

/// What home says of `trigger`: what it records, and the notice it sends
/// (none for a re-run).
fn words(trigger: &Trigger<'_>) -> (Said, Option<Notice<'static>>) {
	let Trigger::RunRecord { run, started, earlier } = trigger else {
		return (Said::Reply, Some(REPLY));
	};
	let started = *started;
	if !run.added.is_empty() {
		return if run.outcome == "done" {
			(Said::Picks, Some(PICKS))
		} else {
			(Said::Trouble, Some(PARTLY))
		};
	}
	let picked_before = earlier.iter().any(|(at, added)| *added && *at <= started && started - *at < Duration::hours(WINDOW_HOURS));
	if picked_before {
		(Said::Skipped, None)
	} else {
		(Said::Trouble, Some(STOPPED))
	}
}

/// Nothing of the notice is open: no phone asked, or there is no account
/// (invariant 9: the pass that looks sets the level, here to 0).
pub fn nothing_open() {
	crate::failure::open(Step::JobsNoticeRefused, 0);
	crate::failure::open(Step::JobsNoticeUnanswered, 0);
}

/// One pass: tell each phone of each run record not yet noticed, then of the
/// replies that wait on the owner.
///
/// # Errors
/// A storage failure, which ends the pass; what it recorded stays.
pub async fn run_once<T: FcmTransport>(db: &SqlitePool, deletion: &DeletionLock, subject: &str, sender: &Sender<T>, now: DateTime<Utc>) -> Result<Outcome, sqlx::Error> {
	let mut outcome = Outcome::default();
	let mut conn = db.acquire().await?;
	let devices = notice_repo::phones(&mut conn, subject).await?;
	if devices.is_empty() {
		// No phone asked: nothing is owed, so nothing is open.
		nothing_open();
		return Ok(outcome);
	}
	// With no phone asking for runs, their records are not read: none is
	// owed, as with no phone at all.
	let held = if devices.iter().any(|phone| phone.runs_since.is_some()) {
		mailbox_repo::runs(&mut conn, subject, mailbox_repo::Routine::Jobs, RUNS_READ)
			.await
			.map_err(|err| match err {
				mailbox_repo::MailboxError::Storage(err) => err,
				mailbox_repo::MailboxError::Rewritten => sqlx::Error::Protocol(String::from("a read cannot rewrite")),
			})?
	} else {
		Vec::new()
	};
	drop(conn);

	// A record that does not read as one is not this pass's to judge: the
	// phone's reader reports it.
	let mut runs: Vec<(String, DateTime<Utc>, Run)> = held
		.into_iter()
		.filter_map(|file| {
			let run: Run = serde_json::from_slice(&file.body).ok()?;
			let started = DateTime::parse_from_rfc3339(&run.started_at).ok()?.with_timezone(&Utc);
			Some((file.name, started, run))
		})
		.collect();
	runs.retain(|(_, started, _)| *started <= now);
	runs.sort_by_key(|(_, started, _)| *started);
	// Every record read, in or past the window, so a re-run's silence reads
	// the record that added its morning's picks wherever it falls.
	let added: Vec<(DateTime<Utc>, bool)> = runs.iter().map(|(_, started, run)| (*started, !run.added.is_empty())).collect();
	let in_window = |started: DateTime<Utc>| now - started < Duration::hours(WINDOW_HOURS);

	let stamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
	outcome.expired = expire(db, deletion, subject, &runs, now, &devices, &stamp).await?;
	let unix = u64::try_from(now.timestamp()).unwrap_or(0);
	let (mut refused_open, mut unanswered_open) = (0, 0);
	// Each phone's turn for the whole pass (#1180): a set-aside phone is
	// probed at most once, and a phone takes at most one strike, however many
	// records and replies wait.
	let mut phones: Vec<Here> = devices
		.iter()
		.cloned()
		.map(|phone| Here {
			turn: crate::strikes::turn(phone.set_aside_at.as_deref(), phone.last_probe_at.as_deref(), now),
			phone,
		})
		.collect();
	for (index, (name, started, run)) in runs.iter().enumerate() {
		if !in_window(*started) {
			continue;
		}
		let mut conn = db.acquire().await?;
		if notice_repo::was_noticed(&mut conn, subject, Kind::Run, name).await? {
			continue;
		}
		drop(conn);
		let (said, notice) = words(&Trigger::RunRecord {
			run,
			started: *started,
			earlier: &added[..index],
		});
		let Some(notice) = notice else {
			record(db, deletion, subject, Kind::Run, name, said, 0, &stamp).await?;
			outcome.skipped += 1;
			continue;
		};
		let told = tell(db, deletion, subject, sender, &mut phones, Kind::Run, &notice, unix, &stamp).await?;
		outcome.forgotten += told.forgotten;
		if told.sent_to == 0 {
			// Every phone is set aside and was probed within the day: nobody
			// was told, so it waits, and is no loss (the set-asides were the
			// count).
			continue;
		}
		let Told { took, unanswered, refused, .. } = told;
		if took == 0 && (unanswered || refused) {
			outcome.unsent += 1;
			// Open until a phone takes it or it leaves the window: a final
			// refusal (a key home must fix) apart from a try-later.
			if refused {
				refused_open += 1;
			} else {
				unanswered_open += 1;
			}
			continue;
		}
		record(db, deletion, subject, Kind::Run, name, said, took, &stamp).await?;
		outcome.noticed += 1;
		if phones.is_empty() {
			break;
		}
	}
	// Then the replies, with the same phones' turns: a phone is probed at
	// most once, and struck at most once, in the whole pass.
	if !phones.is_empty() && devices.iter().any(|phone| phone.replies_since.is_some()) {
		let replied = replies(db, deletion, subject, sender, &mut phones, &devices, now, unix, &stamp).await?;
		outcome.noticed += replied.noticed;
		outcome.forgotten += replied.forgotten;
		outcome.unsent += replied.unsent;
		outcome.expired += replied.expired;
		refused_open += replied.refused_open;
		unanswered_open += replied.unanswered_open;
	}
	// Records waiting on a phone, as this pass found them (invariant 9: a
	// level, never a recount). A pass that ended early (every phone gone)
	// tried no more, so what it did not try is not open.
	crate::failure::open(Step::JobsNoticeRefused, refused_open);
	crate::failure::open(Step::JobsNoticeUnanswered, unanswered_open);
	Ok(outcome)
}

/// A phone, and its turn in this pass.
struct Here {
	phone: notice_repo::Phone,
	turn: Turn,
}

impl Here {
	/// Whether the phone asked to be told of `kind`.
	const fn wants(&self, kind: Kind) -> bool {
		match kind {
			Kind::Run => self.phone.runs_since.is_some(),
			Kind::Reply => self.phone.replies_since.is_some(),
		}
	}
}

/// What the replies of one pass came to, as counts ([`Outcome`]'s), and how
/// many wait on a phone.
#[derive(Default)]
struct Replied {
	noticed: usize,
	forgotten: usize,
	unsent: usize,
	expired: usize,
	refused_open: usize,
	unanswered_open: usize,
}

/// Whether `event` is one the mail pass took in that waits on the owner: an
/// outcome from mail asking something of them, or a reply that matches no
/// application. A rejection, a view or thirty days of silence asks nothing.
const fn waits_on_owner(event: &Event) -> bool {
	matches!(
		event,
		Event::Outcome {
			event: jobs_repo::Outcome::Reply | jobs_repo::Outcome::Screen | jobs_repo::Outcome::Interview | jobs_repo::Outcome::Offer,
			source: Some(jobs_repo::Source::Mail),
			..
		} | Event::MailWaiting {
			event: Waiting::Reply | Waiting::Screen | Waiting::Interview | Waiting::Offer,
			..
		}
	)
}

/// The replies of one pass ([`run_once`]): each event that waits on the
/// owner, read from a week of the record, that no answer or withdrawal
/// names and that is not noticed yet, is closed `skipped` when no phone was
/// owed it, `expired` (counted once) when its window closed untold, and
/// otherwise told, all in one notice. Each is recorded `reply` once a phone
/// took that notice, or every phone FCM still knows is gone.
#[allow(clippy::too_many_arguments)] // the pass's state, handed down as `tell`'s is
async fn replies<T: FcmTransport>(
	db: &SqlitePool,
	deletion: &DeletionLock,
	subject: &str,
	sender: &Sender<T>,
	phones: &mut Vec<Here>,
	devices: &[notice_repo::Phone],
	now: DateTime<Utc>,
	unix: u64,
	stamp: &str,
) -> Result<Replied, sqlx::Error> {
	let mut replied = Replied::default();
	// A week, and a window more, so a reply read on its first pass is read
	// again until its window closes.
	let from = (now - Duration::days(REPLIES_READ_DAYS) - Duration::hours(WINDOW_HOURS)).to_rfc3339_opts(SecondsFormat::Millis, true);
	let mut conn = db.acquire().await?;
	let jobs_repo::Window { taken, unread } = jobs_repo::since(&mut conn, subject, &from).await?;
	drop(conn);
	// What the owner already answered, or took back, waits on them no more.
	let closed: HashSet<&str> = taken
		.iter()
		.filter_map(|taken| match &taken.event {
			Event::Answered { outcome_id, .. } | Event::OutcomeWithdrawn { outcome_id, .. } => Some(outcome_id.as_str()),
			_ => None,
		})
		.collect();
	let mut pending = Vec::new();
	for taken in taken.iter().filter(|taken| waits_on_owner(&taken.event) && !closed.contains(taken.id.as_str())) {
		let mut conn = db.acquire().await?;
		if notice_repo::was_noticed(&mut conn, subject, Kind::Reply, &taken.id).await? {
			continue;
		}
		drop(conn);
		// Home stamps `written_at` itself, so it reads; one that did not
		// would be told, now: missing a reply is the side not to err on.
		let at = DateTime::parse_from_rfc3339(&taken.written_at).map_or(now, |at| at.with_timezone(&Utc));
		// Taken in before any phone asked for replies: no backlog. Whether a
		// phone set aside was owed it is judged only once its window closes,
		// as a run record's is, so in the window it goes to every phone, and
		// a set-aside one gets its probe.
		let asked = devices.iter().any(|phone| asked_for_reply(phone, at));
		let closed_window = now - at >= Duration::hours(WINDOW_HOURS);
		// An event this build can't read (after a rollback) names it, and may
		// be the owner's answer: not told while its window is open, so a
		// build that reads the event may decide. Past it, it is lost as any
		// other untold is, and counted.
		if !closed_window && unread.iter().any(|unread| unread.names(&taken.id)) {
			continue;
		}
		if !asked || (closed_window && !devices.iter().any(|phone| owed(phone, Kind::Reply, at))) {
			record(db, deletion, subject, Kind::Reply, &taken.id, Said::Skipped, 0, stamp).await?;
		} else if closed_window {
			if record(db, deletion, subject, Kind::Reply, &taken.id, Said::Expired, 0, stamp).await? == notice_repo::Change::Added {
				Failure::alone(Step::JobsNoticeUntold, &"no phone took a Jobs reply notice before its window closed");
				replied.expired += 1;
			}
		} else {
			pending.push(taken.id.as_str());
		}
	}
	if pending.is_empty() {
		return Ok(replied);
	}
	let (said, notice) = words(&Trigger::OwedReply);
	let Some(notice) = notice else {
		return Ok(replied);
	};
	let told = tell(db, deletion, subject, sender, phones, Kind::Reply, &notice, unix, stamp).await?;
	replied.forgotten += told.forgotten;
	if told.sent_to == 0 {
		// Every phone that wants replies is set aside and was probed within
		// the day: they wait, and are no loss yet.
		return Ok(replied);
	}
	if told.took == 0 && (told.unanswered || told.refused) {
		replied.unsent += pending.len();
		if told.refused {
			replied.refused_open += pending.len();
		} else {
			replied.unanswered_open += pending.len();
		}
		return Ok(replied);
	}
	for id in pending {
		record(db, deletion, subject, Kind::Reply, id, said, told.took, stamp).await?;
		replied.noticed += 1;
	}
	Ok(replied)
}

/// What came of telling one record to the phones.
struct Told {
	took: i64,
	unanswered: bool,
	refused: bool,
	/// Phones sent to: 0 when every one is set aside and not due.
	sent_to: usize,
	forgotten: usize,
}

/// Tells `notice` to each phone that wants `kind` and whose turn it is, and
/// keeps what came of it:
/// a phone that took it is back to no strikes; a refusal that was the
/// phone's own (`strikes::fcm`, needing every phone's answer) strikes it,
/// once a pass; a phone FCM no longer knows is forgotten. A probe is spent
/// for the pass once made, and a phone struck is not struck again in it.
#[allow(clippy::too_many_arguments)] // one record's send, its pass's state handed down
async fn tell<T: FcmTransport>(
	db: &SqlitePool,
	deletion: &DeletionLock,
	subject: &str,
	sender: &Sender<T>,
	phones: &mut Vec<Here>,
	kind: Kind,
	notice: &Notice<'_>,
	unix: u64,
	stamp: &str,
) -> Result<Told, sqlx::Error> {
	let mut told = Told {
		took: 0,
		unanswered: false,
		refused: false,
		sent_to: 0,
		forgotten: 0,
	};
	let (mut taking, mut striking, mut gone) = (Vec::new(), Vec::new(), Vec::new());
	for here in phones.iter_mut() {
		if here.turn == Turn::Skip || !here.wants(kind) {
			continue;
		}
		let token = here.phone.token.clone();
		told.sent_to += 1;
		if here.turn == Turn::Probe {
			probed(db, deletion, subject, &token, stamp).await?;
			here.turn = Turn::Skip;
		}
		let answer = sender.send(&DeviceToken::new(token.clone()), notice, unix).await;
		if here.turn == Turn::Send {
			striking.push((token.clone(), answer.clone()));
		}
		match answer {
			SendOutcome::Delivered => {
				told.took += 1;
				taking.push(token);
			}
			SendOutcome::Unregistered => gone.push(token),
			// Throttling and FCM's own failures pass (FCM's error codes say to
			// retry them). Any other refusal (a key FCM won't take, a JWT home
			// could not sign, a token FCM calls invalid) is not a delivery
			// either: the record waits, and is tried again each pass until a
			// phone takes it or it leaves the window (#1206). A phone whose own
			// token FCM refuses for good is set aside after
			// `strikes::SET_ASIDE_AFTER` in a row (#1222).
			SendOutcome::Refused(status) if status == 429 || status >= 500 => {
				tracing::warn!(status, "FCM could not take a Jobs arrival notice now");
				told.unanswered = true;
			}
			SendOutcome::Refused(status) => {
				tracing::warn!(status, "FCM refused a Jobs arrival notice");
				told.refused = true;
			}
			SendOutcome::Mismatched => {
				tracing::warn!("FCM refused a Jobs arrival notice: the token is another sender's");
				told.refused = true;
			}
			// Google's token endpoint having a bad hour: try later, as FCM's own.
			SendOutcome::NoToken(status) if status == 429 || status >= 500 => {
				tracing::warn!(status, "Google's token endpoint could not answer for a Jobs arrival notice now");
				told.unanswered = true;
			}
			SendOutcome::NoToken(status) => {
				tracing::warn!(status, "home could not get an FCM access token for a Jobs arrival notice");
				told.refused = true;
			}
			SendOutcome::Transport(why) => {
				tracing::warn!(error = %why, "a Jobs arrival notice got no answer from FCM");
				told.unanswered = true;
			}
		}
	}
	for token in &taking {
		phone_took(db, deletion, subject, token).await?;
		// A probe that took it is back: the rest of this pass's records go
		// to it too. A phone already struck stays struck for the pass.
		for here in phones.iter_mut().filter(|here| here.phone.token == *token && here.turn == Turn::Skip) {
			here.turn = Turn::Send;
		}
	}
	for (token, answer) in &striking {
		if let Some(why) = crate::strikes::fcm(answer, told.took > 0) {
			let set_aside = strike(db, deletion, subject, token, why, stamp).await?;
			for here in phones.iter_mut().filter(|here| here.phone.token == *token) {
				// One strike a pass; set aside, it waits for tomorrow's probe.
				here.turn = if set_aside { Turn::Skip } else { Turn::Struck };
			}
		}
	}
	for token in &gone {
		forget(db, deletion, subject, token).await?;
		told.forgotten += 1;
	}
	phones.retain(|here| !gone.contains(&here.phone.token));
	Ok(told)
}

/// Stores each record of `runs` (sorted by start) that started before the
/// window at `at`, that a phone was owed and none was told of, as `expired`,
/// and counts it: a loss, the
/// window outlived every try. Stored so it is counted once, by the pass that
/// stores it (invariant 9: a condition that ends in a loss is an event at
/// the end). How many it stored.
async fn expire(
	db: &SqlitePool,
	deletion: &DeletionLock,
	subject: &str,
	runs: &[(String, DateTime<Utc>, Run)],
	at: DateTime<Utc>,
	phones: &[notice_repo::Phone],
	now: &str,
) -> Result<usize, sqlx::Error> {
	let added: Vec<(DateTime<Utc>, bool)> = runs.iter().map(|(_, started, run)| (*started, !run.added.is_empty())).collect();
	let mut expired = 0;
	for (index, (name, started, run)) in runs.iter().enumerate() {
		if at - *started < Duration::hours(WINDOW_HOURS) {
			continue;
		}
		let mut conn = db.acquire().await?;
		if notice_repo::was_noticed(&mut conn, subject, Kind::Run, name).await? {
			continue;
		}
		drop(conn);
		// Two kinds of record that leave the window untold are no loss, and
		// are closed as `skipped` so nothing later reopens them:
		// - one no phone was owed (each was set aside before it started, the
		//   set-asides being the count, #1222). Closed now, so a phone that
		//   comes back later is not owed it after the fact;
		// - a re-run that added nothing, on a morning another record's picks
		//   spoke for, silent by design (Codex on #1230), as it would have
		//   been recorded in time.
		let rerun = Trigger::RunRecord {
			run,
			started: *started,
			earlier: &added[..index],
		};
		if !phones.iter().any(|phone| owed(phone, Kind::Run, *started)) || words(&rerun).0 == Said::Skipped {
			record(db, deletion, subject, Kind::Run, name, Said::Skipped, 0, now).await?;
			continue;
		}
		if record(db, deletion, subject, Kind::Run, name, Said::Expired, 0, now).await? == notice_repo::Change::Added {
			Failure::alone(Step::JobsNoticeUntold, &"no phone took a Jobs arrival notice before its window closed");
			expired += 1;
		}
	}
	Ok(expired)
}

/// Whether `phone` was owed the notice of `kind` of a run record that
/// started, or a reply home took in, at `started`: it asks for that kind,
/// had asked before a record's window closed, or before home took a reply
/// in (no backlog), and was not already set aside then (#1222). A phone set
/// aside before it is not sent to, so its setting aside was the count; one set
/// aside later was owed it, whatever it is now. When it asked for a kind is
/// kept when a phone asks again, so asking again changes nothing owed by it;
/// `set_aside_at` is read as it is now, so the pass that closes a record the
/// phone was not owed has to run while the phone is still aside. Bound: a
/// phone that comes back (asks again, or a probe delivers in another pass)
/// between a record's window closing and the next pass makes that record
/// owed, and lost. A time that does not read is owed: counting a loss that
/// wasn't is the side to err on.
fn owed(phone: &notice_repo::Phone, kind: Kind, started: DateTime<Utc>) -> bool {
	let at = |text: &str| DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc));
	let asked_in_time = match kind {
		Kind::Run => phone
			.runs_since
			.as_deref()
			.is_some_and(|since| at(since).map_or(true, |asked| asked < started + Duration::hours(WINDOW_HOURS))),
		Kind::Reply => asked_for_reply(phone, started),
	};
	let aside_before = phone.set_aside_at.as_deref().is_some_and(|aside| at(aside).is_ok_and(|aside| aside <= started));
	asked_in_time && !aside_before
}

/// Whether `phone` asks for replies, and had asked by `taken`, when home took
/// a reply in: no backlog. A time that does not read has asked.
fn asked_for_reply(phone: &notice_repo::Phone, taken: DateTime<Utc>) -> bool {
	phone
		.replies_since
		.as_deref()
		.is_some_and(|since| DateTime::parse_from_rfc3339(since).map_or(true, |asked| asked.with_timezone(&Utc) <= taken))
}

/// One write, under the deletion hold, as `mailbox::pass`'s.
#[allow(clippy::too_many_arguments)] // one row's columns, and where it goes
async fn record(
	db: &SqlitePool,
	deletion: &DeletionLock,
	subject: &str,
	kind: Kind,
	name: &str,
	said: Said,
	devices: i64,
	now: &str,
) -> Result<notice_repo::Change, sqlx::Error> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let change = notice_repo::record_sent(&mut tx, subject, kind, name, said, devices, now).await?;
	tx.commit().await?;
	Ok(change)
}

/// As [`record`], for a phone that took a notice: its run of failures ends
/// and, set aside, it is back (#1180).
async fn phone_took(db: &SqlitePool, deletion: &DeletionLock, subject: &str, token: &str) -> Result<(), sqlx::Error> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	notice_repo::took(&mut tx, subject, token).await?;
	tx.commit().await
}

/// As [`record`], for a failure that was the phone's own (`why`, from
/// `strikes::fcm`): the one that reaches `strikes::SET_ASIDE_AFTER` sets it
/// aside, counted once (#1222).
async fn strike(db: &SqlitePool, deletion: &DeletionLock, subject: &str, token: &str, why: &'static str, now: &str) -> Result<bool, sqlx::Error> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let after = notice_repo::strike(&mut tx, subject, token, why, crate::strikes::SET_ASIDE_AFTER, now).await?;
	tx.commit().await?;
	let set_aside = after.is_some_and(|strikes| strikes >= crate::strikes::SET_ASIDE_AFTER);
	if set_aside {
		tracing::warn!(why, "a phone failed on its own too many times in a row; set aside");
		Failure::alone(Step::JobsNoticePhoneSetAside, &why);
	}
	Ok(set_aside)
}

/// As [`record`], for a set-aside phone included in a real send.
async fn probed(db: &SqlitePool, deletion: &DeletionLock, subject: &str, token: &str, now: &str) -> Result<(), sqlx::Error> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	notice_repo::probed(&mut tx, subject, token, now).await?;
	tx.commit().await
}

/// As [`record`], for a phone FCM no longer knows.
async fn forget(db: &SqlitePool, deletion: &DeletionLock, subject: &str, token: &str) -> Result<(), sqlx::Error> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	notice_repo::forget(&mut tx, subject, token).await?;
	tx.commit().await
}

#[cfg(test)]
mod tests {
	use super::{run_once, Outcome, PARTLY, PICKS, REPLY, STOPPED};
	use crate::auth::DeletionLock;
	use crate::failure::{counted::failures, held, Step};
	use chrono::{DateTime, Duration, Utc};
	use fcm_kit::{FcmTransport, Request, Response, Sender, ServiceAccount};
	use jwt_simple::prelude::RS256KeyPair;
	use metrics_util::debugging::DebuggingRecorder;
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use std::collections::HashMap;
	use std::sync::{Arc, Mutex};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";

	/// FCM, answering each device by its token: delivered unless told
	/// otherwise. It records each notice it took, as (token, title, body).
	#[derive(Clone, Default)]
	struct Fake {
		answers: Arc<Mutex<HashMap<String, Result<u16, String>>>>,
		took: Arc<Mutex<Vec<(String, String, String)>>>,
		/// What Google's token endpoint answers, when not 200: a key it
		/// won't take.
		token: Arc<Mutex<Option<u16>>>,
	}

	impl Fake {
		fn answer(&self, token: &str, answer: Result<u16, &str>) {
			self.answers.lock().unwrap().insert(token.to_owned(), answer.map_err(str::to_owned));
		}

		fn took(&self) -> Vec<(String, String, String)> {
			std::mem::take(&mut *self.took.lock().unwrap())
		}
	}

	impl FcmTransport for Fake {
		type Error = String;

		async fn send(&self, request: Request) -> Result<Response, Self::Error> {
			if request.url.ends_with("/token") {
				let refused = *self.token.lock().unwrap();
				if let Some(status) = refused {
					return Ok(Response { status, body: b"{}".to_vec() });
				}
				let body = br#"{"access_token":"ya29.test","expires_in":3600}"#.to_vec();
				return Ok(Response { status: 200, body });
			}
			let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
			let message = &body["message"];
			let token = message["token"].as_str().unwrap().to_owned();
			let answer = self.answers.lock().unwrap().get(&token).cloned().unwrap_or(Ok(200));
			let status = answer?;
			if status == 200 {
				let notification = &message["notification"];
				let token = token.clone();
				self
					.took
					.lock()
					.unwrap()
					.push((token, notification["title"].as_str().unwrap().to_owned(), notification["body"].as_str().unwrap().to_owned()));
			}
			// A refusal quotes the token back, as a provider might; a 403 to a
			// token named `mismatch…` is FCM's SENDER_ID_MISMATCH.
			let body = if status == 200 {
				b"{}".to_vec()
			} else if status == 403 && token.starts_with("mismatch") {
				br#"{"error":{"details":[{"errorCode":"SENDER_ID_MISMATCH"}]}}"#.to_vec()
			} else {
				(String::from(r#"{"error":{"message":"not sent to "#) + &token + r#""}}"#).into_bytes()
			};
			Ok(Response { status, body })
		}
	}

	fn sender(fake: &Fake) -> Sender<Fake> {
		let key = RS256KeyPair::generate(2048).unwrap();
		let file = serde_json::json!({
			"type": "service_account",
			"project_id": "some-ui",
			"client_email": "fcm@some-ui.iam.gserviceaccount.com",
			"private_key": key.to_pem().unwrap(),
			"token_uri": "https://oauth2.googleapis.com/token",
		});
		Sender::new(ServiceAccount::from_json(&file.to_string()).unwrap(), fake.clone())
	}

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		pool
	}

	async fn phone(pool: &SqlitePool, token: &str) {
		let mut conn = pool.acquire().await.unwrap();
		notice_repo::register(&mut conn, A, token, notice_repo::Kind::Run, "2026-10-26T06:00:00.000Z")
			.await
			.unwrap();
	}

	/// A run record the poller kept, under the name its start gives it.
	async fn run(pool: &SqlitePool, seq: i64, started: &str, outcome: &str, added: bool) -> String {
		let name = String::from("run-jobs-") + &started.replace(['-', ':'], "") + ".json";
		let added = if added {
			serde_json::json!([{ "folder": "brief", "name": "digest-2026-10-26.json", "title": "2 picks from 7 postings" }])
		} else {
			serde_json::json!([])
		};
		let body = serde_json::json!({
			"schema": "some-ui.routine-run/1", "routine": "jobs", "startedAt": started, "finishedAt": started,
			"outcome": outcome, "found": { "postings": 7, "scouts": 0, "decisions": 0 }, "added": added, "problems": [],
		});
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'run', ?2, ?3, 's', 0, ?4, 'now')")
			.bind(A)
			.bind(&name)
			.bind(seq)
			.bind(body.to_string().into_bytes())
			.execute(pool)
			.await
			.unwrap();
		name
	}

	async fn sent(pool: &SqlitePool) -> Vec<(String, String, i64)> {
		sqlx::query_as("SELECT name, said, devices FROM jobs_notice_sent WHERE subject_id = ?1 AND kind = 'run' ORDER BY name")
			.bind(A)
			.fetch_all(pool)
			.await
			.unwrap()
	}

	async fn devices(pool: &SqlitePool) -> Vec<String> {
		let mut conn = pool.acquire().await.unwrap();
		notice_repo::devices(&mut conn, A).await.unwrap()
	}

	/// 08:10 on the 26th in Los Angeles: eighteen minutes after the run.
	fn now() -> DateTime<Utc> {
		DateTime::parse_from_rfc3339("2026-10-26T15:10:00Z").unwrap().with_timezone(&Utc)
	}

	async fn pass(pool: &SqlitePool, sender: &Sender<Fake>, at: DateTime<Utc>) -> Outcome {
		run_once(pool, &DeletionLock::default(), A, sender, at).await.unwrap()
	}

	fn words(notice: fcm_kit::Notice<'_>) -> (String, String) {
		(notice.title.to_owned(), notice.body.to_owned())
	}

	#[tokio::test]
	async fn with_no_phone_asking_nothing_is_sent_or_recorded() {
		let pool = pool().await;
		let fake = Fake::default();
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome::default());
		assert!(fake.took().is_empty());
		assert!(sent(&pool).await.is_empty());
	}

	#[tokio::test]
	async fn a_morning_run_tells_each_phone_once() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "phone-1").await;
		phone(&pool, "phone-2").await;
		let name = run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(pass(&pool, &sender, now()).await, Outcome { noticed: 1, ..Outcome::default() });
		let (title, body) = words(PICKS);
		assert_eq!(
			fake.took(),
			[(String::from("phone-1"), title.clone(), body.clone()), (String::from("phone-2"), title, body)]
		);
		assert_eq!(sent(&pool).await, [(name, String::from("picks"), 2)]);
		assert_eq!(
			pass(&pool, &sender, now() + Duration::minutes(15)).await,
			Outcome::default(),
			"the next pass tells no one again"
		);
		assert!(fake.took().is_empty());
	}

	#[tokio::test]
	async fn a_run_that_couldnt_finish_says_so_and_a_rerun_after_the_picks_says_nothing() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "phone-1").await;
		run(&pool, 1, "2026-10-26T14:52:07Z", "partly", true).await;
		run(&pool, 2, "2026-10-26T15:05:00Z", "stopped", false).await;
		assert_eq!(
			pass(&pool, &sender, now()).await,
			Outcome {
				noticed: 1,
				skipped: 1,
				..Outcome::default()
			}
		);
		let (title, body) = words(PARTLY);
		assert_eq!(fake.took(), [(String::from("phone-1"), title, body)]);
		let said: Vec<String> = sent(&pool).await.into_iter().map(|(_, said, _)| said).collect();
		assert_eq!(said, ["trouble", "skipped"]);
	}

	#[tokio::test]
	async fn a_run_that_stopped_alone_says_it_couldnt_finish() {
		let pool = pool().await;
		let fake = Fake::default();
		phone(&pool, "phone-1").await;
		run(&pool, 1, "2026-10-26T14:52:07Z", "stopped", false).await;
		pass(&pool, &sender(&fake), now()).await;
		let (title, body) = words(STOPPED);
		assert_eq!(fake.took(), [(String::from("phone-1"), title, body)]);
	}

	/// #1176: a record older than the window tells no one, and since a phone
	/// had asked before it closed, it is a loss: stored `expired`, counted
	/// once, by the pass that stores it, and never again.
	#[tokio::test]
	async fn a_record_older_than_the_window_tells_no_one_and_is_counted_once_as_lost() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		let pool = pool().await;
		let fake = Fake::default();
		phone(&pool, "phone-1").await;
		let name = run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(pass(&pool, &sender(&fake), now() + Duration::hours(12)).await, Outcome { expired: 1, ..Outcome::default() });
		assert!(fake.took().is_empty());
		assert_eq!(sent(&pool).await, [(name, String::from("expired"), 0)]);
		assert_eq!(failures(&snapshotter, Step::JobsNoticeUntold), Some(1));
		assert_eq!(pass(&pool, &sender(&fake), now() + Duration::hours(13)).await, Outcome::default());
		assert_eq!(failures(&snapshotter, Step::JobsNoticeUntold).unwrap_or(0), 0, "never again");
	}

	/// #1176, Codex on #1230: a re-run that added nothing, on a morning
	/// another record's picks spoke for, is silent by design. First read past
	/// its window, it is recorded `skipped` as it would have been in time:
	/// never owed, never counted lost.
	#[tokio::test]
	async fn a_silent_rerun_read_past_its_window_is_skipped_not_lost() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		let pool = pool().await;
		let fake = Fake::default();
		phone(&pool, "phone-1").await;
		let picks = run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome { noticed: 1, ..Outcome::default() });
		let rerun = run(&pool, 2, "2026-10-26T15:05:00Z", "done", false).await;
		assert_eq!(pass(&pool, &sender(&fake), now() + Duration::hours(13)).await, Outcome::default());
		assert_eq!(sent(&pool).await, [(picks, String::from("picks"), 1), (rerun, String::from("skipped"), 0)]);
		assert_eq!(failures(&snapshotter, Step::JobsNoticeUntold).unwrap_or(0), 0, "never owed, never lost");
	}

	/// #1176: a record that started before any phone asked, and whose window
	/// closed before one did, was owed to no one: it is closed `skipped`,
	/// never counted lost.
	#[tokio::test]
	async fn a_record_no_phone_had_asked_for_is_not_a_loss() {
		let pool = pool().await;
		let fake = Fake::default();
		let name = run(&pool, 1, "2026-10-20T14:52:07Z", "done", true).await;
		phone(&pool, "phone-1").await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome::default());
		assert_eq!(sent(&pool).await, [(name, String::from("skipped"), 0)]);
	}

	/// #1176, invariant 9: records every phone refused, or FCM never
	/// answered, are open while they wait, a level each pass sets afresh,
	/// never a count; a pass a phone takes them in clears it, and the one
	/// that finds them past the window counts the loss once.
	#[tokio::test]
	async fn a_record_waiting_on_a_phone_is_held_open_and_a_lost_one_counted() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "phone-1").await;
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;

		fake.answer("phone-1", Ok(401));
		crate::failure::open(Step::JobsNoticeRefused, 9);
		pass(&pool, &sender, now()).await;
		let seen = held::seen(&snapshotter);
		assert_eq!((seen.open(Step::JobsNoticeRefused), seen.open(Step::JobsNoticeUnanswered)), (Some(1.0), Some(0.0)));

		fake.answer("phone-1", Ok(503));
		crate::failure::open(Step::JobsNoticeUnanswered, 9);
		pass(&pool, &sender, now()).await;
		let seen = held::seen(&snapshotter);
		assert_eq!((seen.open(Step::JobsNoticeRefused), seen.open(Step::JobsNoticeUnanswered)), (Some(0.0), Some(1.0)));
		assert_eq!(seen.counted(Step::JobsNoticeUntold).unwrap_or(0), 0, "waiting is not lost");

		crate::failure::open(Step::JobsNoticeUnanswered, 9);
		assert_eq!(pass(&pool, &sender, now() + Duration::hours(12)).await, Outcome { expired: 1, ..Outcome::default() });
		let seen = held::seen(&snapshotter);
		assert_eq!(seen.open(Step::JobsNoticeUnanswered), Some(0.0), "past the window, not waiting");
		assert_eq!(seen.counted(Step::JobsNoticeUntold), Some(1));
	}

	#[tokio::test]
	async fn a_phone_fcm_forgot_is_forgotten_and_a_send_with_no_answer_is_tried_again() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "gone").await;
		phone(&pool, "flaky").await;
		fake.answer("gone", Ok(404));
		fake.answer("flaky", Err("connection reset"));
		let name = run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(
			pass(&pool, &sender, now()).await,
			Outcome {
				forgotten: 1,
				unsent: 1,
				..Outcome::default()
			}
		);
		assert_eq!(devices(&pool).await, ["flaky"]);
		assert!(sent(&pool).await.is_empty(), "nobody took it, so it is not recorded");

		fake.answer("flaky", Ok(200));
		assert_eq!(pass(&pool, &sender, now() + Duration::minutes(15)).await, Outcome { noticed: 1, ..Outcome::default() });
		assert_eq!(fake.took().len(), 1);
		assert_eq!(sent(&pool).await, [(name, String::from("picks"), 1)]);
	}

	/// docs/identity.md invariant 24: a device token never reaches a log line,
	/// whatever FCM answers. One phone is refused, one gets no answer, one is
	/// gone and one takes it; FCM's refusal body quotes the token back.
	#[tokio::test]
	async fn no_device_token_reaches_a_log_line_whatever_fcm_answers() {
		let (captured, _guard) = crate::privacy::capture_where(crate::auth::loggable);
		let pool = pool().await;
		let fake = Fake::default();
		for (token, answer) in [
			("refused-token", Ok(400)),
			("unanswered-token", Err("connection reset")),
			("gone-token", Ok(404)),
			("taking-token", Ok(200)),
		] {
			phone(&pool, token).await;
			fake.answer(token, answer);
		}
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		run(&pool, 2, "2026-10-26T14:59:00Z", "stopped", false).await;
		pass(&pool, &sender(&fake), now()).await;
		let lines = captured.lines();
		assert!(!lines.is_empty(), "the refusal and the missing answer are logged");
		for line in &lines {
			assert!(!line.contains("-token"), "{line}");
		}
	}

	#[tokio::test]
	async fn fcm_saying_try_later_leaves_the_record_for_the_next_pass() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "phone-1").await;
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		for status in [429, 500, 503] {
			fake.answer("phone-1", Ok(status));
			assert_eq!(pass(&pool, &sender, now()).await, Outcome { unsent: 1, ..Outcome::default() }, "{status}");
			assert!(sent(&pool).await.is_empty(), "{status} is not final");
		}
		fake.answer("phone-1", Ok(200));
		assert_eq!(pass(&pool, &sender, now()).await, Outcome { noticed: 1, ..Outcome::default() });
	}

	/// JN1 (#1206): a notice every phone refused was not delivered, so it is
	/// not recorded as told. It waits, and once the cause is fixed (a key FCM
	/// takes again) the next pass within the window tells the phone. Family:
	/// final refusals of the send (400, 401, 403) and of the token endpoint,
	/// with no phone, one phone gone, or one phone that took it. A JWT home
	/// could not sign (`NoToken(0)`) takes the same arm, untested: a test key
	/// always signs.
	#[tokio::test]
	async fn a_notice_every_phone_refused_is_tried_again() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "phone-1").await;
		let name = run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		for status in [400, 401, 403] {
			fake.answer("phone-1", Ok(status));
			assert_eq!(pass(&pool, &sender, now()).await, Outcome { unsent: 1, ..Outcome::default() }, "{status}");
			assert!(sent(&pool).await.is_empty(), "{status} is not a delivery");
			assert_eq!(devices(&pool).await, ["phone-1"], "a refusal keeps the phone");
		}
		fake.answer("phone-1", Ok(200));
		assert_eq!(pass(&pool, &sender, now() + Duration::minutes(15)).await, Outcome { noticed: 1, ..Outcome::default() });
		assert_eq!(fake.took().len(), 1);
		assert_eq!(sent(&pool).await, [(name, String::from("picks"), 1)]);
	}

	/// JN1: a key Google won't take (its token endpoint refuses home's
	/// assertion) is fixed on home's side too, so the notice waits for it.
	#[tokio::test]
	async fn a_notice_home_could_not_get_a_token_for_is_tried_again() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "phone-1").await;
		*fake.token.lock().unwrap() = Some(401);
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(pass(&pool, &sender, now()).await, Outcome { unsent: 1, ..Outcome::default() });
		assert!(sent(&pool).await.is_empty());

		*fake.token.lock().unwrap() = None;
		assert_eq!(pass(&pool, &sender, now() + Duration::minutes(15)).await, Outcome { noticed: 1, ..Outcome::default() });
		assert_eq!(fake.took().len(), 1);
	}

	/// JN1: a phone FCM forgot is forgotten, and the refusing one keeps the
	/// record waiting. Bound: the refusing phone is kept and sent to again
	/// next pass, however often it refuses (#1222).
	#[tokio::test]
	async fn a_gone_phone_beside_a_refusing_one_is_forgotten_and_the_notice_waits() {
		let pool = pool().await;
		let fake = Fake::default();
		phone(&pool, "gone").await;
		phone(&pool, "refusing").await;
		fake.answer("gone", Ok(404));
		fake.answer("refusing", Ok(403));
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(
			pass(&pool, &sender(&fake), now()).await,
			Outcome {
				forgotten: 1,
				unsent: 1,
				..Outcome::default()
			}
		);
		assert_eq!(devices(&pool).await, ["refusing"]);
		assert!(sent(&pool).await.is_empty());
	}

	/// JN1: one phone took it, so it was told: another phone's refusal does
	/// not hold the record back.
	#[tokio::test]
	async fn a_notice_one_phone_took_is_recorded_whatever_the_others_said() {
		let pool = pool().await;
		let fake = Fake::default();
		phone(&pool, "refusing").await;
		phone(&pool, "taking").await;
		fake.answer("refusing", Ok(401));
		let name = run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome { noticed: 1, ..Outcome::default() });
		assert_eq!(sent(&pool).await, [(name, String::from("picks"), 1)]);
	}

	/// The phones' strike state: (token, set aside, probed).
	async fn aside(pool: &SqlitePool) -> Vec<(String, bool, bool)> {
		let mut conn = pool.acquire().await.unwrap();
		notice_repo::phones(&mut conn, A)
			.await
			.unwrap()
			.into_iter()
			.map(|phone| (phone.token, phone.set_aside_at.is_some(), phone.last_probe_at.is_some()))
			.collect()
	}

	/// #1222, C1513: a phone whose token is another sender's is set aside at
	/// the third refusal in a row, counted once; it is then included once a
	/// day, in a send that happens anyway, and taking a notice brings it back.
	#[tokio::test]
	async fn a_phone_another_sender_owns_is_set_aside_once_and_comes_back_when_it_takes_one() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "mismatch-1").await;
		fake.answer("mismatch-1", Ok(403));
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		for minutes in [0, 15, 30] {
			pass(&pool, &sender, now() + Duration::minutes(minutes)).await;
		}
		assert_eq!(aside(&pool).await, [(String::from("mismatch-1"), true, false)]);
		assert_eq!(failures(&snapshotter, Step::JobsNoticePhoneSetAside), Some(1));

		// Its next send is the day's probe; the one after skips it.
		pass(&pool, &sender, now() + Duration::minutes(45)).await;
		assert_eq!(aside(&pool).await, [(String::from("mismatch-1"), true, true)]);
		fake.answer("mismatch-1", Ok(200));
		pass(&pool, &sender, now() + Duration::minutes(60)).await;
		assert!(fake.took().is_empty(), "skipped within the day");
		assert!(sent(&pool).await.is_empty(), "a record no phone was sent is not recorded as told");
		assert_eq!(failures(&snapshotter, Step::JobsNoticePhoneSetAside).unwrap_or(0), 0, "no new count");

		// A day on, the next morning's notice probes it, and it takes it: back.
		run(&pool, 2, "2026-10-27T15:00:00Z", "done", true).await;
		pass(&pool, &sender, now() + Duration::hours(25)).await;
		assert_eq!(fake.took().len(), 1, "the probe took the morning's notice");
		assert!(aside(&pool).await.iter().all(|(_, set_aside, _)| !set_aside), "back");
	}

	/// C1513: a lone phone's 400 never strikes (its token can't be told
	/// apart from our notice); beside a phone that took the notice, it does.
	#[tokio::test]
	async fn a_400_strikes_only_beside_a_phone_that_took_the_notice() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "lone").await;
		fake.answer("lone", Ok(400));
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		for minutes in [0, 15, 30, 45] {
			pass(&pool, &sender, now() + Duration::minutes(minutes)).await;
		}
		assert_eq!(aside(&pool).await, [(String::from("lone"), false, false)], "never struck");

		phone(&pool, "taking").await;
		for (day, started) in [(1, "2026-10-27T14:52:07Z"), (2, "2026-10-28T14:52:07Z"), (3, "2026-10-29T14:52:07Z")] {
			run(&pool, day + 1, started, "done", true).await;
			pass(&pool, &sender, now() + Duration::days(day)).await;
			let lone_aside = aside(&pool).await.contains(&(String::from("lone"), true, false));
			assert_eq!(lone_aside, day == 3, "day {day}: one strike a day beside a phone that took it");
		}
	}

	/// #1180: a pass is one try for a phone, however many records wait: a
	/// refusing phone takes one strike a pass, not one per record.
	#[tokio::test]
	async fn a_phone_takes_one_strike_a_pass_however_many_records_wait() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "mismatch-1").await;
		fake.answer("mismatch-1", Ok(403));
		for (seq, started) in [(1, "2026-10-26T14:00:00Z"), (2, "2026-10-26T14:20:00Z"), (3, "2026-10-26T14:52:07Z")] {
			run(&pool, seq, started, "done", true).await;
		}
		pass(&pool, &sender, now()).await;
		pass(&pool, &sender, now() + Duration::minutes(15)).await;
		assert_eq!(aside(&pool).await, [(String::from("mismatch-1"), false, false)], "two passes, two strikes");
		pass(&pool, &sender, now() + Duration::minutes(30)).await;
		assert_eq!(aside(&pool).await, [(String::from("mismatch-1"), true, false)], "the third pass sets it aside");
	}

	/// #1222: whether a phone was owed a record is decided by the record's
	/// own times. A phone set aside after a record started was owed it, and
	/// the record that leaves its window untold is lost; one that started
	/// after the phone was set aside was owed to no one.
	#[tokio::test]
	async fn a_record_is_owed_by_its_own_times_not_the_phones_state_now() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		let pool = pool().await;
		let fake = Fake::default();
		phone(&pool, "phone-1").await;
		sqlx::query("UPDATE jobs_notice_device SET set_aside_at = '2026-10-26T15:00:00.000Z', last_probe_at = '2026-10-27T05:00:00.000Z'")
			.execute(&pool)
			.await
			.unwrap();
		let before = run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		let after = run(&pool, 2, "2026-10-26T15:10:00Z", "done", true).await;
		let at = now() + Duration::hours(13);
		assert_eq!(pass(&pool, &sender(&fake), at).await, Outcome { expired: 1, ..Outcome::default() });
		assert_eq!(
			sent(&pool).await,
			[(before, String::from("expired"), 0), (after, String::from("skipped"), 0)],
			"owed before it was set aside; the other owed to no one, and closed"
		);
		assert_eq!(failures(&snapshotter, Step::JobsNoticeUntold), Some(1));
	}

	/// #1222: records a set-aside phone was not owed are closed when they
	/// leave the window, so a phone that comes back later makes none of them
	/// a loss after the fact.
	#[tokio::test]
	async fn a_phone_that_comes_back_is_owed_nothing_it_missed_while_aside() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		let pool = pool().await;
		let fake = Fake::default();
		phone(&pool, "phone-1").await;
		sqlx::query("UPDATE jobs_notice_device SET set_aside_at = '2026-10-26T00:00:00.000Z', last_probe_at = '2026-10-27T05:00:00.000Z'")
			.execute(&pool)
			.await
			.unwrap();
		let missed = run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(pass(&pool, &sender(&fake), now() + Duration::hours(13)).await, Outcome::default());
		assert_eq!(sent(&pool).await, [(missed, String::from("skipped"), 0)], "closed, owed to no one");
		// The phone comes back (asks again); the closed record stays closed.
		phone(&pool, "phone-1").await;
		assert_eq!(pass(&pool, &sender(&fake), now() + Duration::hours(14)).await, Outcome::default());
		assert_eq!(failures(&snapshotter, Step::JobsNoticeUntold).unwrap_or(0), 0, "no loss after the fact");
	}

	/// #1222: Google's token endpoint having a bad hour (a 5xx) is a try
	/// later, held open as unanswered, never as a key home must fix.
	#[tokio::test]
	async fn a_token_endpoint_that_cannot_answer_now_is_unanswered_not_refused() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		let pool = pool().await;
		let fake = Fake::default();
		phone(&pool, "phone-1").await;
		*fake.token.lock().unwrap() = Some(503);
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome { unsent: 1, ..Outcome::default() });
		let seen = held::seen(&snapshotter);
		assert_eq!((seen.open(Step::JobsNoticeRefused), seen.open(Step::JobsNoticeUnanswered)), (Some(0.0), Some(1.0)));
	}

	/// A phone that asks for replies, as of `since`.
	async fn replies_phone(pool: &SqlitePool, token: &str, since: &str) {
		let mut conn = pool.acquire().await.unwrap();
		notice_repo::register(&mut conn, A, token, notice_repo::Kind::Reply, since).await.unwrap();
	}

	/// An event the mail pass, or the phone, wrote, as home took it in at
	/// `written`.
	async fn event(pool: &SqlitePool, id: &str, body: &serde_json::Value, written: &str) {
		let mut conn = pool.acquire().await.unwrap();
		let writer = if body.get("source").is_some() {
			jobs_repo::Writer::Mail
		} else {
			jobs_repo::Writer::Phone
		};
		jobs_repo::put_event(&mut conn, writer, A, id, body.to_string().as_bytes(), written).await.unwrap();
	}

	/// An outcome from mail, of `what`, sent a little before the morning.
	async fn outcome(pool: &SqlitePool, id: &str, what: &str, written: &str) {
		let body = serde_json::json!({
			"id": id, "at": "2026-10-26T13:00:00.000Z", "type": "outcome", "fingerprint": "acme|analyst|remote",
			"event": what, "on": "2026-10-26", "note": "", "source": "mail",
		});
		event(pool, id, &body, written).await;
	}

	async fn replies_sent(pool: &SqlitePool) -> Vec<(String, String, i64)> {
		sqlx::query_as("SELECT name, said, devices FROM jobs_notice_sent WHERE subject_id = ?1 AND kind = 'reply' ORDER BY name")
			.bind(A)
			.fetch_all(pool)
			.await
			.unwrap()
	}

	/// Home took the replies in at 15:00, ten minutes before [`now`].
	const TAKEN: &str = "2026-10-26T15:00:00.000Z";

	/// The owner's gap (2026-12-12): a reply that waits on them is told once,
	/// in one notice however many wait, and never again in a later pass.
	#[tokio::test]
	async fn a_reply_that_waits_is_told_once_whatever_the_number() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		replies_phone(&pool, "phone-1", "2026-10-25T06:00:00.000Z").await;
		outcome(&pool, "mail-1", "screen", TAKEN).await;
		let waiting = serde_json::json!({
			"id": "mail-2", "at": "2026-10-26T13:30:00.000Z", "type": "mail-waiting", "company": "Acme",
			"event": "reply", "on": "2026-10-26", "note": "", "source": "mail",
		});
		event(&pool, "mail-2", &waiting, TAKEN).await;
		assert_eq!(pass(&pool, &sender, now()).await, Outcome { noticed: 2, ..Outcome::default() });
		let (title, body) = words(REPLY);
		assert_eq!(fake.took(), [(String::from("phone-1"), title, body)], "one notice for both");
		assert_eq!(
			replies_sent(&pool).await,
			[(String::from("mail-1"), String::from("reply"), 1), (String::from("mail-2"), String::from("reply"), 1)]
		);
		assert_eq!(pass(&pool, &sender, now() + Duration::minutes(15)).await, Outcome::default(), "never again");
		assert!(fake.took().is_empty());
	}

	/// A rejection, a view, or thirty days of silence asks nothing of the
	/// owner: never told, and not recorded.
	#[tokio::test]
	async fn a_rejected_or_viewed_outcome_is_never_told() {
		let pool = pool().await;
		let fake = Fake::default();
		replies_phone(&pool, "phone-1", "2026-10-25T06:00:00.000Z").await;
		outcome(&pool, "mail-1", "rejected", TAKEN).await;
		outcome(&pool, "mail-2", "viewed", TAKEN).await;
		outcome(&pool, "mail-3", "no-reply-30d", TAKEN).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome::default());
		assert!(fake.took().is_empty());
		assert!(replies_sent(&pool).await.is_empty());
	}

	/// paulgsc/some-ui#4607: news that an application goes on asks nothing of
	/// the owner either: never told, and not recorded.
	#[tokio::test]
	async fn news_that_an_application_goes_on_is_never_told() {
		let pool = pool().await;
		let fake = Fake::default();
		replies_phone(&pool, "phone-1", "2026-10-25T06:00:00.000Z").await;
		let news = serde_json::json!({
			"id": "mail-1", "at": "2026-10-26T13:00:00.000Z", "type": "going-on",
			"fingerprint": "acme|analyst|remote", "on": "2026-10-26", "source": "mail",
		});
		event(&pool, "mail-1", &news, TAKEN).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome::default());
		assert!(fake.took().is_empty());
		assert!(replies_sent(&pool).await.is_empty());
	}

	/// A message the owner read is no answer: the reply it names still waits
	/// on them, so it is told, once, and the message is not
	/// (paulgsc/some-ui#4715).
	#[tokio::test]
	async fn a_reply_whose_message_was_read_still_waits_and_is_told() {
		let pool = pool().await;
		let fake = Fake::default();
		replies_phone(&pool, "phone-1", "2026-10-25T06:00:00.000Z").await;
		outcome(&pool, "mail-1", "reply", TAKEN).await;
		let read = serde_json::json!({
			"id": "r1", "at": "2026-10-26T13:30:00.000Z", "type": "message-read", "outcomeId": "mail-1", "asks": "When could you start?",
		});
		event(&pool, "r1", &read, TAKEN).await;
		pass(&pool, &sender(&fake), now()).await;
		assert_eq!(fake.took().len(), 1);
		let told: Vec<String> = replies_sent(&pool).await.into_iter().map(|(id, _, _)| id).collect();
		assert_eq!(told, ["mail-1"]);
	}

	/// An outcome the owner took back, or already answered, waits on them no
	/// more, so it is not told.
	#[tokio::test]
	async fn a_withdrawn_or_answered_reply_is_not_told() {
		let pool = pool().await;
		let fake = Fake::default();
		replies_phone(&pool, "phone-1", "2026-10-25T06:00:00.000Z").await;
		outcome(&pool, "mail-1", "interview", TAKEN).await;
		outcome(&pool, "mail-2", "offer", TAKEN).await;
		let withdrawn = serde_json::json!({ "id": "e1", "at": "2026-10-26T15:01:00.000Z", "type": "outcome-withdrawn", "outcomeId": "mail-1" });
		event(&pool, "e1", &withdrawn, TAKEN).await;
		let answered = serde_json::json!({ "id": "e2", "at": "2026-10-26T15:02:00.000Z", "type": "answered", "outcomeId": "mail-2", "answer": "done" });
		event(&pool, "e2", &answered, TAKEN).await;
		// Not now is an answer too: the owner has seen it.
		outcome(&pool, "mail-3", "screen", TAKEN).await;
		let later = serde_json::json!({ "id": "e3", "at": "2026-10-26T15:03:00.000Z", "type": "answered", "outcomeId": "mail-3", "answer": "later" });
		event(&pool, "e3", &later, TAKEN).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome::default());
		assert!(fake.took().is_empty());
	}

	/// After a rollback, an event this build can't read may be the owner's
	/// answer to a reply: that one is not told, and stays open while its
	/// window is, so a build that reads the answer decides. Past it, it is
	/// counted once as lost. A reply nothing unread names is told.
	#[tokio::test]
	async fn a_reply_an_unread_event_names_waits_untold_and_is_counted_once_lost() {
		let pool = pool().await;
		let fake = Fake::default();
		replies_phone(&pool, "phone-1", "2026-10-25T06:00:00.000Z").await;
		outcome(&pool, "mail-1", "interview", TAKEN).await;
		outcome(&pool, "mail-2", "offer", TAKEN).await;
		let newer = serde_json::json!({ "id": "e1", "at": "2026-10-26T15:01:00.000Z", "type": "answered", "outcomeId": "mail-1", "answer": "in-a-new-way" });
		sqlx::query("INSERT INTO jobs_event (subject_id, event_id, at, body, written_at) VALUES (?1, 'e1', '2026-10-26T15:01:00.000Z', ?2, ?3)")
			.bind(A)
			.bind(newer.to_string())
			.bind(TAKEN)
			.execute(&pool)
			.await
			.unwrap();
		let told = (String::from("mail-2"), String::from("reply"), 1);
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome { noticed: 1, ..Outcome::default() });
		assert_eq!(replies_sent(&pool).await, std::slice::from_ref(&told));
		assert_eq!(pass(&pool, &sender(&fake), now() + Duration::hours(13)).await, Outcome { expired: 1, ..Outcome::default() });
		assert_eq!(replies_sent(&pool).await, [(String::from("mail-1"), String::from("expired"), 0), told]);
		assert_eq!(pass(&pool, &sender(&fake), now() + Duration::hours(14)).await, Outcome::default(), "counted once");
		assert_eq!(fake.took().len(), 1, "and never told");
	}

	/// No backlog: a reply home took in before the phone asked for replies is
	/// closed `skipped`, sent to no one, and stays closed; one taken in after
	/// is told.
	#[tokio::test]
	async fn turning_replies_on_sends_no_backlog() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		outcome(&pool, "mail-1", "reply", "2026-10-26T14:00:00.000Z").await;
		replies_phone(&pool, "phone-1", "2026-10-26T14:30:00.000Z").await;
		assert_eq!(pass(&pool, &sender, now()).await, Outcome::default());
		assert!(fake.took().is_empty(), "the old one is not sent");
		assert_eq!(replies_sent(&pool).await, [(String::from("mail-1"), String::from("skipped"), 0)]);
		outcome(&pool, "mail-2", "reply", TAKEN).await;
		assert_eq!(pass(&pool, &sender, now()).await, Outcome { noticed: 1, ..Outcome::default() });
		assert_eq!(fake.took().len(), 1);
	}

	/// A reply a phone was owed that no phone took before its window closed
	/// is a loss, counted once, as a run record is.
	#[tokio::test]
	async fn a_reply_untold_past_its_window_is_counted_once_as_lost() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		let pool = pool().await;
		let fake = Fake::default();
		replies_phone(&pool, "phone-1", "2026-10-25T06:00:00.000Z").await;
		fake.answer("phone-1", Ok(503));
		outcome(&pool, "mail-1", "reply", TAKEN).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome { unsent: 1, ..Outcome::default() });
		assert_eq!(pass(&pool, &sender(&fake), now() + Duration::hours(12)).await, Outcome { expired: 1, ..Outcome::default() });
		assert_eq!(replies_sent(&pool).await, [(String::from("mail-1"), String::from("expired"), 0)]);
		assert_eq!(failures(&snapshotter, Step::JobsNoticeUntold), Some(1));
		assert_eq!(pass(&pool, &sender(&fake), now() + Duration::hours(13)).await, Outcome::default());
	}

	/// Each kind is the phone's own ask: a phone that asked only for runs
	/// hears no reply, and one that asked only for replies hears no run.
	#[tokio::test]
	async fn each_phone_hears_only_the_kinds_it_asked_for() {
		let pool = pool().await;
		let fake = Fake::default();
		phone(&pool, "runs-only").await;
		replies_phone(&pool, "replies-only", "2026-10-25T06:00:00.000Z").await;
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		outcome(&pool, "mail-1", "reply", TAKEN).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome { noticed: 2, ..Outcome::default() });
		let (picks, _) = words(PICKS);
		let (reply, _) = words(REPLY);
		let took: Vec<(String, String)> = fake.took().into_iter().map(|(token, title, _)| (token, title)).collect();
		assert_eq!(took, [(String::from("runs-only"), picks), (String::from("replies-only"), reply)]);
	}

	/// Review on #1480: a reply-only phone set aside for its own failures is
	/// still sent a reply in its window, as its daily probe, and taking it
	/// brings the phone back; the reply is not closed `skipped`.
	#[tokio::test]
	async fn a_set_aside_reply_phone_is_probed_with_a_reply_and_comes_back() {
		let pool = pool().await;
		let fake = Fake::default();
		replies_phone(&pool, "phone-1", "2026-10-25T06:00:00.000Z").await;
		sqlx::query("UPDATE jobs_notice_device SET strikes = 3, set_aside_at = '2026-10-25T07:00:00.000Z', last_probe_at = '2026-10-25T07:00:00.000Z'")
			.execute(&pool)
			.await
			.unwrap();
		outcome(&pool, "mail-1", "interview", TAKEN).await;
		assert_eq!(pass(&pool, &sender(&fake), now()).await, Outcome { noticed: 1, ..Outcome::default() });
		assert_eq!(fake.took().len(), 1, "the probe took it");
		assert_eq!(replies_sent(&pool).await, [(String::from("mail-1"), String::from("reply"), 1)]);
		assert!(aside(&pool).await.iter().all(|(_, set_aside, _)| !set_aside), "back");
	}

	/// The strikes are the phone's across both kinds: a phone that refuses a
	/// run and a reply in one pass takes one strike.
	#[tokio::test]
	async fn a_phone_takes_one_strike_a_pass_across_both_kinds() {
		let pool = pool().await;
		let fake = Fake::default();
		let sender = sender(&fake);
		phone(&pool, "mismatch-1").await;
		replies_phone(&pool, "mismatch-1", "2026-10-25T06:00:00.000Z").await;
		fake.answer("mismatch-1", Ok(403));
		run(&pool, 1, "2026-10-26T14:52:07Z", "done", true).await;
		outcome(&pool, "mail-1", "reply", TAKEN).await;
		pass(&pool, &sender, now()).await;
		pass(&pool, &sender, now() + Duration::minutes(15)).await;
		assert_eq!(aside(&pool).await, [(String::from("mismatch-1"), false, false)], "two passes, two strikes");
		pass(&pool, &sender, now() + Duration::minutes(30)).await;
		assert_eq!(aside(&pool).await, [(String::from("mismatch-1"), true, false)], "the third pass sets it aside");
	}
}
