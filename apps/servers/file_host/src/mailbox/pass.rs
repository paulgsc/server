//! One pass of the mailbox poller.
//!
//! It reads what each folder home reads ([`READS`]: the Jobs digests, the
//! reflections routine's word sets, dramas and run records, the `LeetType`
//! session files, the routine's answers to Studio takes' pickups, and the
//! outcomes the Jobs routine read in the owner's mail) holds
//! after home's cursor for it and keeps each file that checks out, then files
//! a transcript of each note home is done with, its words or that nothing was
//! heard, if not filed yet ([`TRANSCRIPT_SCHEMA`]), each
//! Studio take ready for pickup that home has heard ([`PICKUP_SCHEMA`]) and
//! each finished `LeetType` session whose log is due ([`LEETYPE_LOG_SCHEMA`]),
//! and hands the mailbox what is filed: the
//! decisions and scouts the phone filed (`PUT /jobs/files/:name`, text that
//! names a voice note by id at most), which lessons it opened, each written
//! reflection it sent home (`PUT /routine/reflections/:id`, text only), each
//! drama prompt it asked for (`PUT /routine/prompts/:stamp`, text only), each
//! note it left on a feed's episode (`PUT /feeds/:feed/notes/:id`, which
//! names a take by voice note id at most), those transcripts and those logs. Last of the handing, it puts the Jobs
//! routine's index and the reflections routine's, each when what it counts
//! has moved ([`super::index`], [`super::index::reflections`]), so each
//! index counts what this pass handed. The index is a view home recomputes,
//! not a record: home keeps no copy, archiving never walks its folder, and
//! the routine cannot ask for an old one ([`ARCHIVES`]).
//!
//! A failure to reach or read the mailbox, or to write, ends the pass with
//! what it kept so far, and the next pass tries again from the cursor. A file
//! that does not check out (its bytes are not what the listing said, it is
//! not JSON, its name already holds other bytes, or it is a Jobs brief or a
//! Quickfire set that does not read as one) is refused and counted,
//! and the pass goes on: one bad file never holds back the days after it.
//! A refused file that is the newest in its folder is asked for again each
//! pass until a newer one is kept, since the cursor is the highest `seq` held.
//!
//! A transcript is text only: the note's id, what it was said for and when,
//! what was heard, its language and model, and when home heard it. Never
//! audio and never a Drive id; nothing it names points at audio. Each is
//! filed once, under the next number its note's names have
//! (`mailbox_repo::file_transcript`), so a better model's transcript goes
//! under a new name.
//!
//! A pickup (paulgsc/some-ui#2875, CONVEYOR3) is a Studio take the owner
//! moved to `ready-for-pickup`, filed once home has heard it, under the
//! ready move's number (`pickup-<note>-<seq>.json`): the take's id and
//! `ref`, what home heard (the newest transcript that heard something, as
//! the take's page shows it), its labels (`[]` for none) and when and which
//! move made it ready. Never the move's comment and never audio (the owner,
//! call C296, 2026-11-13: "labels go, the per-move comment stays home").
//! Built once: a later transcript never rebuilds a pickup filed, so a hand
//! that did not reach the mailbox sends the first bytes again. The routine
//! answers in `picked` with the issue it filed (`picked-<note>-<seq>.json`),
//! and keeping that answer moves the take to `picked-up`, only while its
//! newest move is still that ready move ([`keep`]; docs/conveyor.md).
//!
//! An outcome read in mail (paulgsc/some-ui#3789) is what the owner's Jobs
//! routine found in their mail of an application: a rejection, a reply, an
//! interview. Home keeps it and records it as the Jobs record's `outcome`
//! event, `"source": "mail"`, in the same transaction, only against an
//! application the record holds, never matched to another ([`keep_mail_read`],
//! docs/identity.md invariant 16). One whose application has not reached
//! home yet is kept and waits: the first pass of each process records those
//! whose application has arrived since ([`record_waiting_outcomes`]). The
//! same folder holds the applications the routine read
//! (`some-ui.job-application/1`), each recorded as the record's `applied`
//! event with the outcomes waiting on it, and the replies waiting on the
//! owner that match no application (`some-ui.job-waiting/1`), recorded as
//! `mail-waiting` events as they are kept, and how each next step the owner
//! left owed past its day settled (`some-ui.job-step/1`, JOBMAIL-ACT),
//! recorded as `step-settled` events as they are kept, one per step, and what
//! each message says of an appointment an ask led to
//! (`some-ui.job-booking/1`, paulgsc/some-ui#4550), recorded as `step-booking`
//! events as they are kept, one per message, and news that an application goes
//! on, asking nothing (`some-ui.job-going-on/1`, paulgsc/some-ui#4607),
//! recorded as a `going-on` event as it is kept. One message is one event but
//! for the steps and the bookings: a second file of it is kept and never recorded, counted
//! once, but for an application whose message's outcome still waits under its
//! id, which is recorded, that outcome then never recorded and counted once.
//! Nothing announces one: rejections are silent (the owner, 2026-12-08), so it
//! is only appended to the record, and a refusal is counted by why alone.
//!
//! A `LeetType` session's log is what home holds of the session
//! (`leetype_session_event`), rebuilt from that table and never from a
//! request: every event, in the order `GET /leetype/sessions/:session/events`
//! serves them, and the session file it started. When a session is due, and
//! why every session home holds is finished, is docs/identity.md invariant
//! 18's; [`file_leetype_logs`] files them.
//!
//! Handing over: the mailbox's answer is recorded, and final but for its own
//! refusal (a `422`), which is handed again hourly until it has had
//! `mailbox_repo::REFUSED_TRIES` answers (MI8); a file it can never take is `unfit`,
//! final. A failure to reach it leaves the file to be handed again. Every
//! answer but `added` and `unchanged` is a failure, counted in
//! `failures_total` and logged at error (#1172).
//!
//! With the archive token (`MAILBOX_ARCHIVE_TOKEN`), a pass also keeps the
//! mailbox small. It first puts back each archived file the routine asked
//! for, from `mailbox_archive`. Then it archives the files live there for
//! 30 days, for the owner's words, or `MAILBOX_ARCHIVE_DAYS`, for the rest
//! ([`days_live`]), oldest first, at most [`ITEMS_PER_PASS`]: each is
//! read, checked against its listing and stored in `mailbox_archive`, and
//! only then does the mailbox drop its bytes, and only if they are still the
//! ones home stored. A file home could not store stays live.
//!
//! A note said with Speak goes at any age once every run it is for has read it,
//! by a walk of its own that is made only when one is owed ([`walk_spoken`]).
//!
//! A written reflection, a drama prompt, an episode's note or a pickup is archived the same way, but its folder is listed only once one home filed there is due
//! ([`mailbox_repo::filed_due`], which reads home's own tables), and no ask
//! for one is ever listed: the routine cannot ask any of them back
//! (paulgsc/some-ui `apps/mailbox`, `ASKED`). A pickup's answer goes only
//! once its pickup has gone. Home records the mailbox's
//! answer to each ask to archive one (`mailbox_archive_answer`), and asks
//! again, by name, for one it stored whose ask heard none
//! ([`mailbox_repo::unanswered_archives`]): a stored file is due no more, so
//! the listing would never find it again. So a pass with nothing to do
//! makes no request for any of these folders.
//!
//! Last, a take whose pickup left the mailbox a day ago with no answer goes
//! back to `cooking` ([`put_back`], paulgsc/server#1706).

use crate::auth::DeletionLock;
use crate::failure::{self, Failure as Counted, Step};
use chrono::{DateTime, SecondsFormat, Utc};
use leetype_log_repo::{Event, LogError, SessionEvents};
use mailbox_kit::{Archive, Folder, Mailbox, MailboxError, MailboxTransport, Put, Restore, PAGE_LIMIT};
use mailbox_repo::{Answer, ArchiveIn, Change, Heard, ItemIn};
use rust_round_repo::quickfire;
use serde::de::IgnoredAny;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

/// The most files one pass takes from a folder, but for `outcome`
/// ([`MAIL_PER_PASS`]). More waiting are taken by the next pass.
pub const ITEMS_PER_PASS: u32 = 20;

/// The most one pass takes of what the mail check read (`outcome`): all that
/// it lists. A check's replies wait to share one pass (`bell::Cause::Mail`),
/// so one left for the next would wait twice, past MI4's 20 minutes.
const MAIL_PER_PASS: u32 = ITEMS_PER_PASS * PAGES_PER_PASS;

/// The folders archiving walks for files old enough to go home ([`days_live`]).
///
/// Every folder but `spoken`, which has a walk of its own ([`walk_spoken`]),
/// `index`, `outcome` and those `file_host` has no
/// part in or never archives (`snips`, the deploy relay's two). Its asks walk [`ASKS`].
///
/// An outcome read in mail (paulgsc/some-ui#3789) is not archived yet: a few
/// hundred bytes each, one per reply an application gets, and the mail pass
/// reads every one of them on every run.
///
/// A Quickfire key (paulgsc/some-ui#4472) says which choices are right, so
/// this is the only way one reaches home: never read ([`READS`]), its bytes
/// fetched only once it has been live for `MAILBOX_ARCHIVE_DAYS`, and served
/// by no route. The folder is listed only while a set home kept that long ago
/// has a key not archived yet (`mailbox_repo::quickfire_keys_due`), and not
/// again until a walk could find more ([`KeysWalked::worth_walking`]), so an
/// idle pass makes no request for it. A walk takes every key old enough, so
/// one whose set never reached home goes with the next due. It is last, so a
/// mailbox without the folder holds back no other.
///
/// Home's index is a view it recomputes from records it keeps, not a record
/// (owner, paulgsc/server#509): the mailbox holds only the latest per
/// routine and drops the one before when home puts a new one, so there is
/// nothing to archive or put back, and listing it would add two requests to
/// every idle pass (MI6, paulgsc/some-ui `packages/assurance`).
///
/// A written reflection's folder, a drama prompt's, an episode note's and a pickup's is listed only once one home filed there is due
/// (`mailbox_repo::filed_due`, from home's own tables), and the answers'
/// (`picked`) only once one is due whose pickup has gone (`picked_due`), and one home stored is asked for again only
/// while its ask has no answer (`mailbox_repo::unanswered_archives`), so none
/// adds a request to an idle pass.
pub const ARCHIVES: [Folder; 16] = [
	Folder::Brief,
	Folder::Decisions,
	Folder::Scout,
	Folder::Scene,
	Folder::Drama,
	Folder::Run,
	Folder::Opened,
	Folder::Transcript,
	Folder::Leetype,
	Folder::LeetypeLog,
	Folder::Reflection,
	Folder::Prompt,
	Folder::Feedback,
	Folder::Pickup,
	Folder::Picked,
	Folder::QuickfireKey,
];

/// The days a file of the owner's words stays live in the mailbox: their
/// yes of 2026-12-23 (paulgsc/server#850, some-ui's C2934). It is the
/// mailbox's own floor, and policy, not configuration.
const WORDS_DAYS: u64 = super::MIN_ARCHIVE_DAYS;

/// What home adds to a wait before it archives a file: the mailbox refuses a
/// file under 30 days old by its own clock, and that answer is final, so a
/// home a few seconds fast would leave the file there for good.
const CLOCK_SLACK: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// How long a file of `folder` stays live before home archives it: what the
/// owner said, wrote or asked for goes after [`WORDS_DAYS`], with the takes
/// they made ready and the answers to those, and everything else after
/// `MAILBOX_ARCHIVE_DAYS` (`after_days`). A note on an episode is the owner's
/// words too, but keeps the longer wait: the routine files it as an issue and
/// home is never told, so home can't warn that one is about to go unfiled
/// (paulgsc/server#1713).
const fn days_live(folder: Folder, after_days: u64) -> u64 {
	match folder {
		Folder::Transcript | Folder::Spoken | Folder::Reflection | Folder::Prompt | Folder::Pickup | Folder::Picked => WORDS_DAYS,
		Folder::Brief
		| Folder::Decisions
		| Folder::Scout
		| Folder::Scene
		| Folder::Drama
		| Folder::Run
		| Folder::Opened
		| Folder::Leetype
		| Folder::LeetypeLog
		| Folder::Feedback
		| Folder::QuickfireKey
		// Not in [`ARCHIVES`].
		| Folder::Index
		| Folder::Snips
		| Folder::Deploy
		| Folder::Deployed
		| Folder::Outcome => after_days,
	}
}

/// The folders whose asks a pass answers: every one it archives but
/// `reflection`, `prompt`, `feedback`, `pickup`, `picked` and `quickfire-key`.
///
/// Those of `spoken` are answered by its own walk ([`walk_spoken`]).
///
/// The routine cannot ask a written reflection, a drama prompt, an episode's
/// note or a take made ready back (paulgsc/some-ui `apps/mailbox`,
/// `ASKED`), and has no use for its own answer to a take, so listing their
/// asks would only add requests to every pass (MI6).
pub const ASKS: [Folder; 10] = [
	Folder::Brief,
	Folder::Decisions,
	Folder::Scout,
	Folder::Scene,
	Folder::Drama,
	Folder::Run,
	Folder::Opened,
	Folder::Transcript,
	Folder::Leetype,
	Folder::LeetypeLog,
];

/// The folders home reads and keeps in `mailbox_item`.
///
/// And the outcomes the Jobs routine read in the owner's mail (`outcome`),
/// each recorded as the Jobs record's `outcome` event as it is kept
/// ([`keep_mail_read`]).
///
/// The routine's digests (`GET /jobs/digests`) and the Jobs brief routine's
/// briefs and prep plans (`GET /jobs/briefs`, kept only when each reads as
/// one, `jobs_repo::brief`), its word sets, dramas and run
/// records (`GET /routine/files`), its `LeetType` session files
/// (`GET /leetype/session-files`), and its answers to Studio takes' pickups
/// (`picked`), each of which moves its take to `picked-up` as it is kept
/// ([`keep`]).
pub const READS: [Folder; 7] = [Folder::Brief, Folder::Scene, Folder::Drama, Folder::Run, Folder::Leetype, Folder::Picked, Folder::Outcome];

/// What an outcome the Jobs routine read in the owner's mail, in the
/// mailbox's `outcome` folder, is (paulgsc/some-ui#3789, `@some-ui/job-desk`).
pub const OUTCOME_SCHEMA: &str = "some-ui.job-outcome/1";

/// The schema of an application read in mail.
///
/// What the Jobs routine read in the owner's mail, in the same `outcome`
/// folder (paulgsc/some-ui#3789, `@some-ui/job-desk`): a confirmation that
/// the owner applied, through Indeed or anywhere.
pub const APPLICATION_SCHEMA: &str = mailbox_repo::APPLICATION_SCHEMA;

/// What a reply the Jobs routine read in the owner's mail that waits on them
/// but matches no application, in the same `outcome` folder, is
/// (paulgsc/some-ui#3789, `@some-ui/job-desk`).
pub const WAITING_SCHEMA: &str = mailbox_repo::WAITING_SCHEMA;

/// What the Jobs routine's mail pass found of a next step the owner left
/// owed past its day, in the same `outcome` folder, is (paulgsc/some-ui#3789,
/// JOBMAIL-ACT, `@some-ui/job-desk` `step.ts`).
pub const STEP_SCHEMA: &str = mailbox_repo::STEP_SCHEMA;

/// What a message says of an appointment an ask led to is put as, in the
/// `outcome` folder (paulgsc/some-ui#4550).
pub const BOOKING_SCHEMA: &str = mailbox_repo::BOOKING_SCHEMA;

/// What news that an application goes on, asking nothing, is put as, in the
/// `outcome` folder (paulgsc/some-ui#4607).
pub const GOING_ON_SCHEMA: &str = mailbox_repo::GOING_ON_SCHEMA;

/// The one note an application read in mail carries (`@some-ui/job-desk`).
const APPLIED_NOTE: &str = "Applied, by email";

/// What a transcript put to the mailbox's `transcript` folder is
/// (paulgsc/some-ui `apps/mailbox/README.md`, "What a put must satisfy").
pub const TRANSCRIPT_SCHEMA: &str = "some-ui.voice-transcript/1";

/// What a `LeetType` session's log put to the mailbox's `leetype-log` folder
/// is (paulgsc/some-ui `apps/mailbox`, the `leetype-log` folder's rules).
pub const LEETYPE_LOG_SCHEMA: &str = "some-ui.leetype-log/1";

/// What a Studio take's pickup put to the mailbox's `pickup` folder is
/// (paulgsc/some-ui `apps/mailbox/README.md`, "A take ready for pickup").
pub const PICKUP_SCHEMA: &str = "some-ui.take-pickup/1";

/// What the routine's answer to a pickup in the mailbox's `picked` folder is
/// (paulgsc/some-ui `apps/mailbox/README.md`, "An answer to a pickup").
pub const PICKED_SCHEMA: &str = "some-ui.take-picked/1";

/// What a written reflection put to the mailbox's `reflection` folder is
/// (paulgsc/some-ui `apps/mailbox/README.md`, "What a put must satisfy").
pub const REFLECTION_SCHEMA: &str = "some-ui.reflection/1";

/// A written reflection as the mailbox takes it, and its name there.
///
/// The routine's minimum (paulgsc/some-ui#2174, decision D2): its id, the
/// session it is about, when it was written and the typed line. Nothing of
/// the one-tap answers, of how far into the session, or of any audio.
#[must_use]
pub fn reflection_file(reflection: &reflection_repo::Reflection) -> (String, Vec<u8>) {
	let name = String::from("reflection-") + &reflection.id + ".json";
	let body = serde_json::json!({
		"schema": REFLECTION_SCHEMA,
		"reflection": reflection.id,
		"session": reflection.session_id,
		"at": reflection.created_at,
		"text": reflection.body.text,
	});
	(name, body.to_string().into_bytes())
}

/// What a drama prompt put to the mailbox's `prompt` folder is
/// (paulgsc/some-ui `apps/mailbox/README.md`, "What a put must satisfy").
pub const PROMPT_SCHEMA: &str = "some-ui.drama-prompt/1";

/// What a Rust Rounds ask put to the mailbox's `prompt` folder is
/// (paulgsc/server#1584; paulgsc/some-ui#4090).
pub const RUST_ASK_SCHEMA: &str = "some-ui.rust-ask/1";

/// A drama prompt or Rust Rounds ask as the mailbox takes it, and its name
/// there: `<stamp>.prompt.json`, which the mailbox refuses unless it carries
/// the `prompt` the body names.
///
/// A drama prompt is the routine's minimum (paulgsc/some-ui#2174, decision
/// D2): its stamp and its markdown, which names its scene notes by id.
/// Nothing of their audio: what home heard in each goes as its transcript.
/// An ask is its stamp, what it asks, when, and the id of what it is about;
/// never the paste or take itself.
#[must_use]
pub fn prompt_file(asked: &drama_prompt_repo::Asked) -> (String, Vec<u8>) {
	let name = String::from(asked.stamp()) + ".prompt.json";
	let body = match asked {
		drama_prompt_repo::Asked::Drama(prompt) => serde_json::json!({
			"schema": PROMPT_SCHEMA,
			"prompt": prompt.stamp,
			"text": prompt.text,
		}),
		drama_prompt_repo::Asked::Rust(ask) => serde_json::json!({
			"schema": RUST_ASK_SCHEMA,
			"prompt": ask.stamp,
			"ask": ask.ask.as_str(),
			"due": ask.due,
			"ref": ask.of_ref,
		}),
	};
	(name, body.to_string().into_bytes())
}

/// What the paste a `try` ask names is, put to the mailbox's `prompt`
/// folder beside the ask (paulgsc/server#1584).
pub const RUST_PASTE_SCHEMA: &str = "some-ui.rust-paste/1";

/// The paste a `try` ask names, as the mailbox takes it, and its name there.
///
/// `<stamp>.paste.json`: the ask's stamp, the paste's ref and its text (at
/// most 20,000 characters, as home keeps it). The routine reads it with the
/// ask, since `pnpm monday pull` copies only the weeks that have ended.
#[must_use]
pub fn paste_file(ask: &drama_prompt_repo::RustAsk, text: &str) -> (String, Vec<u8>) {
	let name = ask.stamp.clone() + ".paste.json";
	let body = serde_json::json!({
		"schema": RUST_PASTE_SCHEMA,
		"prompt": ask.stamp,
		"ref": ask.of_ref,
		"text": text,
	});
	(name, body.to_string().into_bytes())
}

/// What a note on an episode put to the mailbox's `feedback` folder is
/// (paulgsc/some-ui `apps/mailbox/README.md`, "What a put must satisfy").
pub const FEEDBACK_SCHEMA: &str = "some-ui.episode-note/1";

/// A note on a feed's episode as the mailbox takes it, and its name there.
///
/// paulgsc/some-ui#2745 (SFEED6): the note whole, but when it reached home.
/// A spoken note names its take by voice note id only: what home heard in
/// it goes as that take's transcript, in `transcript`, and nothing of its
/// audio goes anywhere. Home files no issue from it (SFEED decision 6): the
/// routine reads it.
#[must_use]
pub fn feedback_file(note: &episode_note_repo::Note) -> (String, Vec<u8>) {
	let name = String::from("feedback-") + &note.id + ".json";
	let body = serde_json::json!({
		"schema": FEEDBACK_SCHEMA,
		"note": note.id,
		"feed": note.feed,
		"episode": note.episode,
		"atMs": note.at_ms,
		"categories": note.categories,
		"take": note.take,
		"writtenAt": note.written_at,
	});
	(name, body.to_string().into_bytes())
}

/// The largest body the mailbox takes (paulgsc/some-ui `apps/mailbox`,
/// `MAX_BODY_BYTES`): a log over it is refused at filing, never handed.
pub const MAILBOX_BODY_CEILING: usize = 1_048_576;

/// The most pages one pass lists per folder. Inbound passes over a file home
/// already holds (one put back after archiving, under a new `seq`) without
/// fetching or counting it, so a page of them never stops the pass short of
/// a new digest behind them. The bound: home's cursor moves only when it
/// keeps a new file, so more than 200 files put back at once ahead of a new
/// digest hold it back until they are archived again.
const PAGES_PER_PASS: u32 = 10;

/// How long after the mailbox refused a file home hands it again, up to
/// [`mailbox_repo::REFUSED_TRIES`] answers (paulgsc/some-ui#3508).
const REFUSED_AGAIN_AFTER: std::time::Duration = std::time::Duration::from_secs(3_600);

/// What a pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
	/// Files kept this pass.
	pub kept: usize,
	/// Of `kept`, what the mail check read (`outcome`) and its own files in
	/// `run`, one of them a list for each 25 messages: counted in no metric
	/// and no log line, since a check may read a few replies, each a rejection, and
	/// their number is shown nowhere unasked (the owner's C1896).
	pub kept_of_mail: usize,
	/// Files refused this pass, each by why: `mismatch`, `bad_name`,
	/// `not_json` or `rewritten` for a file read, `not_an_outcome` for an
	/// outcome read in mail that is not one ([`keep_mail_read`]), and
	/// `unreadable`, `no_file`
	/// or `too_big` for a `LeetType` session's log not filed
	/// (`metrics::mailbox::REFUSALS`).
	pub refused: Vec<&'static str>,
	/// Files the poller filed for the mailbox itself this pass: transcripts
	/// and `LeetType` session logs.
	pub filed: usize,
	/// Filed files handed to the mailbox this pass, each by its answer:
	/// `added`, `unchanged`, `conflict`, `refused` or `unfit`
	/// (`mailbox_repo::Answer`).
	pub handed: Vec<&'static str>,
	/// Indexes put this pass (`index`), each by the mailbox's answer, as
	/// `handed`; an index over the mailbox's ceiling, never put (`too_big`),
	/// is in `refused`.
	pub indexed: Vec<&'static str>,
	/// Of `refused`'s files read, those newer than every file kept in their
	/// folder: the cursor is the newest file kept, so the next pass fetches
	/// each again. Each is a failure that persists, held as a level
	/// (`failures_open`, #1201), never counted; once a newer file kept passes
	/// one, it is lost, and counted once (`passed_over`).
	pub open_incoming: usize,
	/// Files archived home this pass, each by what came of it
	/// (`metrics::mailbox::ARCHIVE_ANSWERS`).
	pub archived: Vec<&'static str>,
	/// Asked-for files put back this pass, each by what came of it
	/// (`metrics::mailbox::RESTORE_ANSWERS`).
	pub restored: Vec<&'static str>,
	/// The subject has no account: the pass stopped and wrote nothing more.
	pub no_account: bool,
	/// A phase that moves files between home and the mailbox (reading,
	/// filing, handing over) stopped at [`ITEMS_PER_PASS`], or its own most, with work left, so
	/// the next pass should not wait the held bell's hour (MBP2). Archiving
	/// is not counted, its files a month old and able to wait for the
	/// backstop, but for a walk of `spoken`, whose notes leave once read.
	pub more: bool,
}

impl Outcome {
	/// The files kept that a metric or a log line may count.
	#[must_use]
	pub const fn kept_to_say(&self) -> usize {
		self.kept - self.kept_of_mail
	}
}

/// Why a pass ended early, and what it had done by then.
///
/// Every phase that failed is in `failures`, in the order the pass ran them,
/// so a second failure in an independent phase is never hidden behind the
/// first. Never empty.
#[derive(Debug)]
pub struct PassError {
	pub outcome: Outcome,
	pub failures: Vec<(Phase, Failure)>,
}

/// The independent phases of a pass, in the order it runs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
	/// Reading [`READS`] after the cursor.
	Inbound,
	/// Filing transcripts home heard and `LeetType` sessions' logs.
	Filing,
	/// Handing the mailbox what is filed.
	Outbound,
	/// Putting the routines' indexes (`index`).
	Index,
	/// Putting back what the routine asked for.
	Asks,
	/// Archiving what is old.
	Archive,
	/// Moving back the takes no run picked up.
	PutBack,
}

impl Phase {
	#[must_use]
	pub const fn name(self) -> &'static str {
		match self {
			Self::Inbound => "inbound",
			Self::Filing => "filing",
			Self::Outbound => "outbound",
			Self::Index => "index",
			Self::Asks => "asks",
			Self::Archive => "archive",
			Self::PutBack => "put back",
		}
	}
}

#[derive(Debug)]
pub enum Failure {
	Mailbox(MailboxError),
	Storage(sqlx::Error),
}

impl Failure {
	/// Which `metrics::mailbox::PASS_ERROR_CLASSES` bucket this lands in.
	#[must_use]
	pub const fn class(&self) -> &'static str {
		match self {
			Self::Mailbox(err) => err.kind(),
			Self::Storage(_) => "storage",
		}
	}
}

impl fmt::Display for Failure {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Mailbox(err) => err.fmt(f),
			Self::Storage(err) => write!(f, "database error: {err}"),
		}
	}
}

impl PassError {
	/// Each `metrics::mailbox::PASS_ERROR_CLASSES` bucket a failed phase lands
	/// in, once each, in the order the phases ran.
	#[must_use]
	pub fn classes(&self) -> Vec<&'static str> {
		let mut classes: Vec<&'static str> = Vec::new();
		for (_, failure) in &self.failures {
			if !classes.contains(&failure.class()) {
				classes.push(failure.class());
			}
		}
		classes
	}
}

impl fmt::Display for PassError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		for (n, (phase, failure)) in self.failures.iter().enumerate() {
			if n > 0 {
				f.write_str("; ")?;
			}
			write!(f, "{}: {failure}", phase.name())?;
		}
		Ok(())
	}
}

impl std::error::Error for PassError {}

/// Now, as ISO-8601 UTC to the millisecond.
#[must_use]
pub fn now() -> String {
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The mailbox as the archive token reaches it, and how long a file stays
/// live there before home archives it.
pub struct Archiving<'a, T> {
	pub mailbox: &'a Mailbox<T>,
	pub after_days: u64,
}

/// `back` before `now`, in the mailbox's own format, so the two compare as
/// text; `None` when `now` does not read.
fn before(now: &str, back: std::time::Duration) -> Option<String> {
	let now = DateTime::parse_from_rfc3339(now).ok()?.with_timezone(&Utc);
	let back = chrono::Duration::from_std(back).ok()?;
	Some((now - back).to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// One pass of the poller.
///
/// It reads each of [`READS`] after `subject`'s cursor and keeps what checks
/// out (the first pass of a process then queues the programs of every week
/// of Rust Rounds home holds, [`queue_held_weeks`], and records each outcome
/// read in mail kept before its application reached home, once it has,
/// [`record_waiting_outcomes`]), then hands the mailbox
/// what the phone filed and it has not answered, then puts each routine's
/// index if what it counts moved since `last_index` (making
/// each of the newest Rust Rounds and interview weeks past its deadline
/// final first, `index::rust` and `index::interview`), then, with
/// `archiving`, answers the routine's asks and archives what is old, then
/// moves back each take whose pickup went unanswered ([`put_back`]).
///
/// The phases are independent: a failure ends its own phase, and the pass
/// reports every phase that failed. `settle` is how long a `LeetType`
/// session's newest event must have been home before its log is filed
/// (`mailbox::SETTLE`), so a send still in flight is never filed in part.
///
/// # Errors
/// A [`PassError`] when the mailbox cannot be reached or read (anything but
/// a file that does not check out, or an answer that is final), or the
/// database fails.
#[allow(clippy::too_many_arguments)] // what a pass reads, holds and remembers, each from the poller
pub async fn run_once<T: MailboxTransport>(
	db: &SqlitePool,
	mailbox: &Mailbox<T>,
	archiving: Option<&Archiving<'_, T>>,
	subject: &str,
	deletion: &DeletionLock,
	settle: std::time::Duration,
	last_index: &super::index::LastIndexes,
	now: &(impl Fn() -> String + Sync),
) -> Result<Outcome, PassError> {
	let mut outcome = Outcome::default();
	let mut inbound = Ok(());
	for folder in READS {
		if inbound.is_err() || outcome.no_account {
			break;
		}
		inbound = read_folder(db, mailbox, folder, subject, deletion, now, &mut outcome).await;
	}
	if inbound.is_ok() && !outcome.no_account {
		// What this pass refused and no newer keep passed is what is open
		// (#1201). A folder that stopped at its most saw only its
		// first files, and the next pass sees the rest.
		failure::open(Step::MailboxReadIncoming, outcome.open_incoming);
	}
	if inbound.is_ok() && !outcome.no_account && !last_index.weeks_queued.load(Ordering::Relaxed) {
		inbound = queue_held_weeks(db, subject, deletion, now).await;
		if inbound.is_ok() {
			last_index.weeks_queued.store(true, Ordering::Relaxed);
		}
	}
	if inbound.is_ok() && !outcome.no_account && !last_index.outcomes_recorded.load(Ordering::Relaxed) {
		match record_waiting_outcomes(db, subject, deletion, now).await {
			Ok(true) => last_index.outcomes_recorded.store(true, Ordering::Relaxed),
			Ok(false) => outcome.more = true,
			Err(err) => inbound = Err(err),
		}
	}
	if !outcome.no_account {
		say_unread(db, subject, &last_index.unread_said).await;
	}
	let filing = if outcome.no_account {
		Ok(())
	} else {
		let transcripts = file_transcripts(db, subject, deletion, now, &mut outcome).await;
		let back = if outcome.no_account {
			Ok(())
		} else {
			take_back_spoken(db, subject, deletion, now, &mut outcome).await
		};
		let pickups = if outcome.no_account {
			Ok(())
		} else {
			file_pickups(db, subject, deletion, now, &mut outcome).await
		};
		let logs = if outcome.no_account {
			Ok(())
		} else {
			file_leetype_logs(db, subject, deletion, settle, now, &mut outcome).await
		};
		transcripts.and(back).and(pickups).and(logs)
	};
	let outbound = if outcome.no_account {
		Ok(())
	} else {
		hand_over(db, mailbox, subject, deletion, now, &mut outcome).await
	};
	// After outbound, so each index counts what this pass handed.
	let index = if outcome.no_account {
		Ok(())
	} else {
		let jobs = super::index::put_jobs_index(db, mailbox, subject, &last_index.jobs, now, &mut outcome).await;
		let reflections = super::index::put_reflections_index(db, mailbox, subject, &last_index.reflections, now, &mut outcome).await;
		let call = super::index::put_call_index(db, mailbox, subject, &last_index.call, now, &mut outcome).await;
		let rust = super::index::put_rust_index(db, mailbox, subject, deletion, &last_index.rust, now, &mut outcome).await;
		let interview = super::index::put_interview_index(db, mailbox, subject, deletion, &last_index.interview, now, &mut outcome).await;
		let quickfire = super::index::put_quickfire_index(db, mailbox, subject, &last_index.quickfire, now, &mut outcome).await;
		let phones = super::index::put_phones_index(db, mailbox, subject, &last_index.phones, now, &mut outcome).await;
		// What the mailbox last answered for each routine, so a put that did
		// not reach it leaves that routine as it stood.
		failure::open(Step::MailboxPutIndex, last_index.open());
		jobs.and(reflections).and(call).and(rust).and(interview).and(quickfire).and(phones)
	};
	let (asks, old) = match archiving {
		Some(archiving) if !outcome.no_account => answer_and_archive(db, archiving, subject, deletion, last_index, now, &mut outcome).await,
		_ => (Ok(()), Ok(())),
	};
	// Only once this pass went through every answer it found: one still
	// waiting in the mailbox may be the take's. One home refused, as its bytes
	// don't check out, counts as none: made ready again, a take the routine
	// has filed is answered with the same issue.
	let back = if inbound.is_ok() && !outcome.no_account && !outcome.more {
		put_back(db, subject, deletion, now).await
	} else {
		Ok(())
	};
	let failures: Vec<(Phase, Failure)> = [
		(Phase::Inbound, inbound),
		(Phase::Filing, filing),
		(Phase::Outbound, outbound),
		(Phase::Index, index),
		(Phase::Asks, asks),
		(Phase::Archive, old),
		(Phase::PutBack, back),
	]
	.into_iter()
	.filter_map(|(phase, result)| result.err().map(|failure| (phase, failure)))
	.collect();
	if failures.is_empty() {
		Ok(outcome)
	} else {
		Err(PassError { outcome, failures })
	}
}

/// Counts as one failure, once per process, that `subject`'s Jobs record
/// holds events this build can't read: home checks every event it takes, so
/// only one another build wrote can be such, and none is new until a restart.
/// A read that fails is tried again next pass. The log says how many: never
/// an event's id or its kind.
async fn say_unread(db: &SqlitePool, subject: &str, said: &AtomicBool) {
	if said.load(Ordering::Relaxed) {
		return;
	}
	let read = match db.acquire().await {
		Ok(mut conn) => jobs_repo::record(&mut conn, subject).await,
		Err(err) => Err(err),
	};
	match read {
		Ok(record) => {
			if !record.unread.is_empty() {
				Counted::alone(
					Step::JobsRecordUnread,
					&format_args!(
						"{} events of the Jobs record can't be read by this build; they are kept, and served by id alone",
						record.unread.len()
					),
				);
			}
			said.store(true, Ordering::Relaxed);
		}
		Err(err) => tracing::error!(error = %err, "could not read the Jobs record to count the events this build can't read"),
	}
}

async fn read_folder<T: MailboxTransport>(
	db: &SqlitePool,
	mailbox: &Mailbox<T>,
	folder: Folder,
	subject: &str,
	deletion: &DeletionLock,
	now: &(impl Fn() -> String + Sync),
	outcome: &mut Outcome,
) -> Result<(), Failure> {
	let mut after = cursor(db, subject, folder).await.map_err(Failure::Storage)?;
	let mut fetched = 0;
	let most = if folder == Folder::Outcome { MAIL_PER_PASS } else { ITEMS_PER_PASS };
	// The files refused in this folder this pass, by `seq` and why, newer
	// than every file kept so far: `outcome.open_incoming` counts them
	// (#1201). A file kept after one moves the cursor past it, so it is never
	// listed again: no longer open, and lost, which is counted once, here.
	let mut open: Vec<(i64, &'static str)> = Vec::new();
	for _ in 0..PAGES_PER_PASS {
		let items = mailbox.list(folder, after, ITEMS_PER_PASS).await.map_err(Failure::Mailbox)?;
		let full = items.len() >= ITEMS_PER_PASS as usize;
		for item in &items {
			after = after.max(item.seq);
			if held_sha256(db, subject, folder.as_str(), &item.name).await?.as_deref() == Some(item.sha256.to_ascii_lowercase().as_str()) {
				continue;
			}
			if fetched == most {
				outcome.more = true;
				return Ok(());
			}
			fetched += 1;
			let (refused, kept) = (outcome.refused.len(), outcome.kept);
			let read = read_one(db, (mailbox, folder), subject, deletion, now, outcome, item).await?;
			if let Some(why) = outcome.refused.get(refused) {
				open.push((item.seq, *why));
				outcome.open_incoming += 1;
			} else if outcome.kept > kept {
				for (_, why) in open.iter().filter(|(seq, _)| *seq < item.seq) {
					// The folder and why, never the file's name or body.
					Counted::alone(
						Step::MailboxPassedOver,
						&format_args!("{}: a file refused as {why} is passed by a newer one kept, and is never read again", folder.as_str()),
					);
					outcome.open_incoming -= 1;
				}
				open.retain(|(seq, _)| *seq > item.seq);
			}
			if !read {
				return Ok(());
			}
		}
		if !full {
			return Ok(());
		}
	}
	// Every page this pass may read was full: there may be more behind them.
	outcome.more = true;
	Ok(())
}

/// Fetches, checks and keeps one file; `false` when the subject has no
/// account, which ends the pass.
async fn read_one<T: MailboxTransport>(
	db: &SqlitePool,
	(mailbox, folder): (&Mailbox<T>, Folder),
	subject: &str,
	deletion: &DeletionLock,
	now: &(impl Fn() -> String + Sync),
	outcome: &mut Outcome,
	item: &mailbox_kit::ItemMeta,
) -> Result<bool, Failure> {
	let body = match mailbox.get(folder, item).await {
		Ok(body) => body,
		Err(err @ (MailboxError::Mismatch | MailboxError::BadName)) => {
			outcome.refused.push(err.kind());
			return Ok(true);
		}
		Err(err) => return Err(Failure::Mailbox(err)),
	};
	if serde_json::from_slice::<IgnoredAny>(&body).is_err() {
		outcome.refused.push("not_json");
		return Ok(true);
	}
	// A next step's deck the mail pass wrote is kept only if it reads as one
	// under its own name; a retired prep plan never does (paulgsc/some-ui#3789,
	// JOBMAIL-STEP).
	if folder == Folder::Brief && jobs_repo::brief::is_brief_name(&item.name) && !jobs_repo::brief::reads(&item.name, &body) {
		outcome.refused.push("not_a_brief");
		return Ok(true);
	}
	// A Quickfire set is kept only if it reads as one under its own name, as
	// home would serve what else it says, an answer included, to the phone
	// (paulgsc/some-ui#4472).
	if folder == Folder::Brief && item.name.starts_with(quickfire::MAILBOX_PREFIX) {
		let problems = match quickfire::read(&body) {
			Ok(set) if quickfire::mailbox_name(&set.id) == item.name => Vec::new(),
			Ok(_) => vec![(String::from("id"), "is not the one its name says")],
			Err(problems) => problems,
		};
		if !problems.is_empty() {
			// Home's own words for each field, never the set's.
			tracing::warn!(?problems, "a Quickfire set was refused");
			outcome.refused.push("not_a_set");
			return Ok(true);
		}
	}
	let kept = ItemIn {
		folder: folder.as_str(),
		name: &item.name,
		seq: item.seq,
		sha256: &item.sha256.to_ascii_lowercase(),
		body: &body,
	};
	let kept = if folder == Folder::Outcome {
		match keep_mail_read(db, deletion, subject, kept, &now()).await {
			Ok(Recorded::Kept(change)) => Ok(change),
			Ok(Recorded::Unrecorded(change, why)) => {
				// Kept, so the cursor moves on and nothing stays open; counted
				// once, here, by why alone.
				Counted::alone(Step::MailboxReadBody, &format_args!("outcome: {why}"));
				Ok(change)
			}
			Ok(Recorded::Refused(why)) => {
				outcome.refused.push(why);
				return Ok(true);
			}
			Err(err) => Err(err),
		}
	} else {
		keep(db, deletion, subject, kept, &now()).await
	};
	match kept {
		Ok(Change::Added) => {
			outcome.kept += 1;
			let of_check =
				folder == Folder::Run && (mailbox_repo::Routine::of_run(&item.name) == Some(mailbox_repo::Routine::Mail) || mailbox_repo::MailBeside::of(&item.name).is_some());
			outcome.kept_of_mail += usize::from(folder == Folder::Outcome || of_check);
		}
		Ok(Change::Unchanged) => {}
		Ok(Change::NoAccount) => {
			outcome.no_account = true;
			return Ok(false);
		}
		Err(mailbox_repo::MailboxError::Rewritten) => outcome.refused.push("rewritten"),
		Err(mailbox_repo::MailboxError::Storage(err)) => return Err(Failure::Storage(err)),
	}
	Ok(true)
}

/// Queues the Rust programs of every week of Rust Rounds `subject` holds that
/// reads as the week its name says, once per process (RR25,
/// paulgsc/some-ui#3249), under the deletion hold in one `BEGIN IMMEDIATE`
/// transaction, as [`keep`] queues a new one. The weeks are read inside that
/// transaction, so a deletion that lands while the sweep waits for the hold
/// leaves it nothing to queue.
///
/// A week is queued as it is kept, but only if home reads it then: one kept
/// by an older build that could not read its schema queued nothing, and the
/// mailbox never lists a file home holds again (one name holds one body, and
/// the cursor is past it). An upgrade is a restart, so the first pass after
/// it queues what the older build left. Queueing is idempotent, so a week
/// queued already writes nothing, and the log counts only programs written.
/// A year holds 52 weeks, each read once per process.
async fn queue_held_weeks(db: &SqlitePool, subject: &str, deletion: &DeletionLock, now: &(impl Fn() -> String + Sync)) -> Result<(), Failure> {
	let at = now();
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(Failure::Storage)?;
	let held = mailbox_repo::rust_weeks(&mut tx, subject).await.map_err(storage)?;
	let weeks = crate::handlers::rust_rounds::current_weeks(held);
	let mut written = 0;
	for (_, week) in &weeks {
		written += rust_round_repo::queue_week(&mut tx, week, &at).await.map_err(Failure::Storage)?;
	}
	tx.commit().await.map_err(Failure::Storage)?;
	if written > 0 {
		tracing::info!(written, "queued programs of weeks home held before it could read them");
	}
	Ok(())
}

/// Records each outcome read in mail that home kept before the owner's
/// application for it reached home, and whose application has reached it
/// since (paulgsc/some-ui#3789): the oldest [`ITEMS_PER_PASS`] of them, under
/// the deletion hold in one `BEGIN IMMEDIATE` transaction, as
/// [`keep_mail_read`] records a new one. `true` when none was left beyond
/// them, or none of them could be recorded, so the process sweeps no more.
/// A head batch of files no build takes any more is read again by every
/// later process, and holds back those behind it: latent, as `keep_mail_read`
/// keeps only what [`mail_outcome`] takes (paulgsc/server#1414).
///
/// An info line says whether any was recorded and whether any still waits,
/// yes or no: never how many (the owner's C1896), never a failure, and never
/// the posting, the company or the outcome.
async fn record_waiting_outcomes(db: &SqlitePool, subject: &str, deletion: &DeletionLock, now: &(impl Fn() -> String + Sync)) -> Result<bool, Failure> {
	let at = now();
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(Failure::Storage)?;
	let waiting = mailbox_repo::waiting_outcomes(&mut tx, subject, None, i64::from(ITEMS_PER_PASS)).await.map_err(storage)?;
	let recorded = record_held_outcomes(&mut tx, subject, &waiting, &at).await.map_err(Failure::Storage)?;
	let unrecorded = mailbox_repo::outcomes_unrecorded(&mut tx, subject).await.map_err(storage)?;
	tx.commit().await.map_err(Failure::Storage)?;
	if recorded > 0 || unrecorded > 0 {
		tracing::info!(
			recorded = recorded > 0,
			waiting = unrecorded > 0,
			"whether outcomes read in mail were recorded once their application reached home, and whether any still waits on one"
		);
	}
	// Done when the batch was not full, or recorded nothing: a full batch of
	// files no build takes any more would otherwise be read every pass.
	Ok(waiting.len() < ITEMS_PER_PASS as usize || recorded == 0)
}

/// Records each of `waiting`, outcomes read in mail that home holds and the
/// Jobs record does not, as the record's `outcome` event, in `tx`, and
/// answers how many it recorded. One a later build no longer takes, or the
/// record refuses, is counted by why alone and skipped: never the posting,
/// the company or the outcome.
///
/// # Errors
/// Any `sqlx` failure.
async fn record_held_outcomes(tx: &mut sqlx::SqliteConnection, subject: &str, waiting: &[mailbox_repo::WaitingOutcome], at: &str) -> Result<u32, sqlx::Error> {
	let mut recorded = 0;
	for file in waiting {
		// Kept because it read as an outcome then: one a later build no
		// longer takes is counted, by why alone, and skipped.
		let Some(outcome) = mail_outcome(&file.name, &file.body) else {
			Counted::alone(Step::MailboxReadBody, &"outcome: a held outcome read in mail no longer reads as one, and is not recorded");
			continue;
		};
		match jobs_repo::put_event(tx, jobs_repo::Writer::Mail, subject, &outcome.id, &outcome.body, at).await {
			Ok(_) => recorded += 1,
			Err(jobs_repo::JobsError::Storage(err)) => return Err(err),
			Err(err) => Counted::alone(Step::MailboxReadBody, &format_args!("outcome: a held outcome read in mail is not recorded: {err}")),
		}
	}
	Ok(recorded)
}

/// The SHA-256 `mailbox_item` holds for `subject`'s (`folder`, `name`), if any.
async fn held_sha256(db: &SqlitePool, subject: &str, folder: &str, name: &str) -> Result<Option<String>, Failure> {
	let mut conn = db.acquire().await.map_err(Failure::Storage)?;
	mailbox_repo::held_sha256(&mut conn, subject, folder, name).await.map_err(storage)
}

/// Hands each filed file the mailbox has not answered, oldest first, at most
/// [`ITEMS_PER_PASS`]. Every answer is recorded: taken, already held, held
/// with other bytes (`conflict`), refused, or never to be taken (`unfit`).
/// The last three are failures, each counted as the mailbox answers it
/// ([`Handing`]). Each is final but a refusal: a
/// refused file is handed again [`REFUSED_AGAIN_AFTER`] its last refusal, after
/// the files never answered, until it has had [`mailbox_repo::REFUSED_TRIES`]
/// answers. A failure to reach the mailbox records nothing, so the next pass
/// hands that file again.
async fn hand_over<T: MailboxTransport>(
	db: &SqlitePool,
	mailbox: &Mailbox<T>,
	subject: &str,
	deletion: &DeletionLock,
	now: &(impl Fn() -> String + Sync),
	outcome: &mut Outcome,
) -> Result<(), Failure> {
	let pending = {
		let mut conn = db.acquire().await.map_err(Failure::Storage)?;
		// A clock that does not read hands no refused file again.
		let refused_before = before(&now(), REFUSED_AGAIN_AFTER).unwrap_or_default();
		mailbox_repo::pending_outgoing(&mut conn, subject, &refused_before, i64::from(ITEMS_PER_PASS))
			.await
			.map_err(storage)?
	};
	outcome.more |= pending.len() >= ITEMS_PER_PASS as usize;
	for file in pending {
		let folder = match file.folder.as_str() {
			"decisions" => Folder::Decisions,
			"scout" => Folder::Scout,
			"opened" => Folder::Opened,
			"transcript" => Folder::Transcript,
			"spoken" => Folder::Spoken,
			"leetype-log" => Folder::LeetypeLog,
			"reflection" => Folder::Reflection,
			"prompt" => Folder::Prompt,
			"feedback" => Folder::Feedback,
			"pickup" => Folder::Pickup,
			// `PUT /jobs/files/:name`, `PUT /routine/opened`,
			// `PUT /routine/reflections/:id`, `PUT /routine/prompts/:stamp`,
			// `PUT /feeds/:feed/notes/:id`, `file_transcripts`,
			// `file_pickups` and `file_leetype_logs` file only these.
			_ => continue,
		};
		// Read again here, since the owner may have said so since the file was
		// made or read above, or while the mailbox couldn't be reached.
		if folder == Folder::Spoken && (stays_home(db, subject, &file.body).await.map_err(storage)? || replaced(db, subject, &file).await.map_err(storage)?) {
			continue;
		}
		let handing = match mailbox.put(folder, &file.name, file.body).await {
			Ok(Put::Added { .. }) => Handing::Added,
			Ok(Put::Unchanged { .. }) => Handing::Unchanged,
			Ok(Put::Conflict) => Handing::Conflict(Counted::record(
				Step::MailboxHandOverConflict,
				&format_args!("{}: the mailbox holds other bytes under the name", file.folder),
			)),
			// The folder and the mailbox's own reason (at most 200 characters,
			// `mailbox_kit`), never the file's body.
			Err(err @ MailboxError::Refused(_)) => Handing::Refused(Counted::record(Step::MailboxHandOver, &format_args!("{}: {err}", file.folder))),
			Err(err @ (MailboxError::TooBig | MailboxError::BadName)) => Handing::Unfit(Counted::record(Step::MailboxHandOverUnfit, &format_args!("{}: {err}", file.folder))),
			Err(err) => return Err(Failure::Mailbox(err)),
		};
		let answer = handing.stored();
		match record(db, deletion, subject, (&file.folder, &file.name), answer, &now()).await.map_err(storage)? {
			Change::NoAccount => {
				outcome.no_account = true;
				return Ok(());
			}
			Change::Added | Change::Unchanged => outcome.handed.push(answer.as_str()),
		}
	}
	Ok(())
}

/// Whether `body`, a file of `spoken`, holds words that stay home now
/// (`voice_repo::spoken::stays_home`). One that takes them back holds none, and
/// goes.
async fn stays_home(db: &SqlitePool, subject: &str, body: &[u8]) -> Result<bool, mailbox_repo::MailboxError> {
	let Ok(filed) = serde_json::from_slice::<FiledNote>(body) else {
		return Ok(false);
	};
	if filed.text.is_empty() {
		return Ok(false);
	}
	let mut conn = db.acquire().await?;
	// Taken back, its words stay home until they are filed again, though the
	// owner has said since that they are about the app: put back before that,
	// they would follow the file that took them back.
	Ok(
		mailbox_repo::spoken_taken_back(&mut conn, subject, &filed.note).await?
			|| voice_repo::spoken::stays_home(&mut conn, subject, &filed.note, &filed.of_ref).await.map_err(unread_voice)?,
	)
}

/// Whether `file`, one of `spoken`, has been replaced by a newer file of its
/// note, made since it was read, perhaps to take its words back.
async fn replaced(db: &SqlitePool, subject: &str, file: &mailbox_repo::Outgoing) -> Result<bool, mailbox_repo::MailboxError> {
	let Ok(filed) = serde_json::from_slice::<FiledNote>(&file.body) else {
		return Ok(false);
	};
	let mut conn = db.acquire().await?;
	mailbox_repo::spoken_replaced(&mut conn, subject, &filed.note, &file.name).await
}

/// A file of `spoken`, as read back. Home writes every one in this shape; a
/// body that isn't is no note's.
#[derive(serde::Deserialize)]
struct FiledNote {
	note: String,
	#[serde(rename = "ref")]
	of_ref: String,
	text: String,
}

/// What came of handing a file, as the pass carries it to the store. A
/// failure carries its count (#1172, epic #1174): a refusal in the mailbox's
/// own words, which is handed again; a file that can never be taken (`unfit`);
/// or a name the mailbox holds other bytes under. None is stored without being
/// counted first, since only `Counted::record` makes the token each holds.
/// The count is made when the mailbox answers, one per handing: if storing
/// the answer then fails with a storage error, the file is handed again and
/// that handing is counted too (with no account, the file has gone with it).
#[derive(Debug)]
enum Handing {
	Added,
	Unchanged,
	Conflict(Counted),
	Refused(Counted),
	Unfit(Counted),
}

impl Handing {
	/// The answer `mailbox_handed` is to store. The token has done its work
	/// once the failure was counted, and goes here, on the way to the store;
	/// each was counted at its own step.
	fn stored(self) -> Answer {
		let (answer, counted) = match self {
			Self::Added => return Answer::Added,
			Self::Unchanged => return Answer::Unchanged,
			Self::Conflict(counted) => (Answer::Conflict, counted),
			Self::Refused(counted) => (Answer::Refused, counted),
			Self::Unfit(counted) => (Answer::Unfit, counted),
		};
		debug_assert_eq!(
			counted.step(),
			match answer {
				Answer::Conflict => Step::MailboxHandOverConflict,
				Answer::Refused => Step::MailboxHandOver,
				_ => Step::MailboxHandOverUnfit,
			}
		);
		answer
	}
}

/// Takes back the words of each note said with Speak that are to stay home
/// after all ([`take_back`]), at most [`ITEMS_PER_PASS`]; the next pass takes
/// back more.
async fn take_back_spoken(db: &SqlitePool, subject: &str, deletion: &DeletionLock, now: &(impl Fn() -> String + Sync), outcome: &mut Outcome) -> Result<(), Failure> {
	let notes = {
		let mut conn = db.acquire().await.map_err(Failure::Storage)?;
		mailbox_repo::spoken_to_take_back(&mut conn, subject, i64::from(ITEMS_PER_PASS)).await.map_err(storage)?
	};
	outcome.more |= notes.len() >= ITEMS_PER_PASS as usize;
	for note in &notes {
		match take_back(db, deletion, subject, note, &now()).await.map_err(storage)? {
			None => {}
			Some(Change::NoAccount) => {
				outcome.no_account = true;
				return Ok(());
			}
			Some(Change::Added | Change::Unchanged) => outcome.filed += 1,
		}
	}
	Ok(())
}

/// Files a transcript of each note home is done with and has not filed, its
/// words or that nothing was heard (#1669), oldest heard first,
/// at most [`ITEMS_PER_PASS`]; more are filed by the next pass.
async fn file_transcripts(db: &SqlitePool, subject: &str, deletion: &DeletionLock, now: &(impl Fn() -> String + Sync), outcome: &mut Outcome) -> Result<(), Failure> {
	let heard = {
		let mut conn = db.acquire().await.map_err(Failure::Storage)?;
		mailbox_repo::unfiled_transcripts(&mut conn, subject, i64::from(ITEMS_PER_PASS)).await.map_err(storage)?
	};
	outcome.more |= heard.len() >= ITEMS_PER_PASS as usize;
	for transcript in &heard {
		match file_transcript(db, deletion, subject, transcript, &now()).await.map_err(storage)? {
			// Set aside, or superseded, since it was read above: filed for no routine.
			None => {}
			Some(Change::NoAccount) => {
				outcome.no_account = true;
				return Ok(());
			}
			Some(Change::Added | Change::Unchanged) => outcome.filed += 1,
		}
	}
	Ok(())
}

/// Files a pickup for each Studio take the owner moved to
/// `ready-for-pickup` that home has heard and has not filed one for, the
/// one whose ready move home stored first, at most [`ITEMS_PER_PASS`]; more
/// are filed by the next pass (`mailbox_repo::unfiled_pickups`).
async fn file_pickups(db: &SqlitePool, subject: &str, deletion: &DeletionLock, now: &(impl Fn() -> String + Sync), outcome: &mut Outcome) -> Result<(), Failure> {
	let ready = {
		let mut conn = db.acquire().await.map_err(Failure::Storage)?;
		mailbox_repo::unfiled_pickups(&mut conn, subject, i64::from(ITEMS_PER_PASS)).await.map_err(storage)?
	};
	outcome.more |= ready.len() >= ITEMS_PER_PASS as usize;
	for take in &ready {
		match file_pickup(db, deletion, subject, take, &now()).await? {
			// Moved, let go of or no longer heard since it was read above.
			None => {}
			Some(Change::NoAccount) => {
				outcome.no_account = true;
				return Ok(());
			}
			Some(Change::Added | Change::Unchanged) => outcome.filed += 1,
		}
	}
	Ok(())
}

/// A Studio take's pickup as the mailbox takes it (paulgsc/some-ui#2875,
/// CONVEYOR3): which take, what home heard in it, its labels (`[]` for
/// none) and its ready move, by number and when the owner made it. Never
/// the move's comment and never audio: "labels go, the per-move comment
/// stays home" (the owner, call C296, 2026-11-13).
///
/// With what home made of what it heard (HEARD1,
/// `voice_repo::verdict::Verdict`), null when it has no verdict.
fn pickup_body(take: &voice_repo::conveyor::TakeStation, of_ref: &str, heard: &str, verdict: Option<&voice_repo::verdict::Verdict>, ready_at: &str) -> Vec<u8> {
	serde_json::json!({
		"schema": PICKUP_SCHEMA,
		"note": take.id,
		"ref": of_ref,
		"heard": heard,
		"verdict": verdict,
		"labels": take.labels,
		"readyAt": ready_at,
		"seq": take.seq,
	})
	.to_string()
	.into_bytes()
}

/// One heard word as the mailbox takes it (paulgsc/server#577, ST22): its
/// text, when it was said in milliseconds from the note's start, and how
/// sure the model was of it, left out where the model did not say.
#[derive(serde::Serialize)]
struct FiledWord<'a> {
	text: &'a str,
	#[serde(rename = "startMs")]
	start_ms: i64,
	#[serde(rename = "endMs")]
	end_ms: i64,
	#[serde(skip_serializing_if = "Option::is_none")]
	p: Option<f64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	language: Option<&'a str>,
}

/// A transcript as the mailbox takes it: text, its words with their times
/// and how sure the model was of each, what home made of it (HEARD1,
/// `voice_repo::verdict::Verdict`, null for words kept before verdicts
/// were), and nothing that points at audio. `said` is what the owner said a
/// note said with Speak is about, its key left out while they haven't.
pub(crate) fn transcript_body(
	heard: &Heard,
	words: &[voice_repo::transcript::Word],
	verdict: Option<&voice_repo::verdict::Verdict>,
	said: Option<voice_repo::spoken::SaidAbout>,
) -> Vec<u8> {
	// No text is a silence, a blank hearing among them (paulgsc/server#913):
	// filed with no words, so it reads as one whole.
	let words = if heard.text.is_empty() { &[][..] } else { words };
	let words: Vec<FiledWord<'_>> = words
		.iter()
		.map(|word| FiledWord {
			text: &word.text,
			start_ms: word.start_ms,
			end_ms: word.end_ms,
			p: word.p,
			language: word.language.as_deref(),
		})
		.collect();
	let mut body = serde_json::json!({
		"schema": TRANSCRIPT_SCHEMA,
		"note": heard.note_id,
		"of": heard.of_kind,
		"ref": heard.of_ref,
		"at": heard.recorded_at,
		"text": heard.text,
		"language": heard.language,
		"model": heard.model,
		"heardAt": heard.heard_at,
		"words": words,
		"verdict": verdict,
	});
	if let Some(said) = said {
		body["about"] = said.as_str().into();
	}
	body.to_string().into_bytes()
}

/// Files the log of each `LeetType` session with events that arrived after
/// the last log filed, in the order they arrived, at most [`ITEMS_PER_PASS`];
/// more are filed by the next pass.
///
/// It stops at the first session whose newest event reached home less than
/// `settle` ago: the phone may still be sending it, and the mark is the
/// subject's, so filing a later session would pass over the rest of it. A
/// session that cannot be filed (an event that does not read back, no
/// `started` event, a body over the mailbox's ceiling) is recorded and
/// counted as refused, and the mark moves past it: it is looked at again
/// only once an event of it arrives.
async fn file_leetype_logs(
	db: &SqlitePool,
	subject: &str,
	deletion: &DeletionLock,
	settle: std::time::Duration,
	now: &(impl Fn() -> String + Sync),
	outcome: &mut Outcome,
) -> Result<(), Failure> {
	let Some(settled) = before(&now(), settle) else {
		return Ok(());
	};
	let due = {
		let mut conn = db.acquire().await.map_err(Failure::Storage)?;
		mailbox_repo::unfiled_leetype_logs(&mut conn, subject, i64::from(ITEMS_PER_PASS)).await.map_err(storage)?
	};
	outcome.more |= due.len() >= ITEMS_PER_PASS as usize;
	for due in &due {
		if due.last_written >= settled {
			break;
		}
		match file_leetype_log(db, deletion, subject, due, &now()).await? {
			Logged::NoAccount => {
				outcome.no_account = true;
				return Ok(());
			}
			Logged::Filed => outcome.filed += 1,
			Logged::Refused(why) => outcome.refused.push(why),
		}
	}
	Ok(())
}

/// What filing one session's log came to.
enum Logged {
	Filed,
	/// Not filed, and why (`metrics::mailbox::REFUSALS`): recorded as such.
	Refused(&'static str),
	/// The subject has no account: nothing written.
	NoAccount,
}

/// A `LeetType` session's log as the mailbox takes it: the session, the
/// session file it started, and every event home holds of it, as
/// `GET /leetype/sessions/:session/events` serves them. Nothing else: an
/// event home holds carries no soundbite (`leetype_log_repo::SOUNDBITES`).
/// `None` for a session home holds no `started` event of.
fn leetype_log_body(held: &SessionEvents) -> Option<Vec<u8>> {
	let file = held.events.iter().find_map(|event| match event {
		Event::Started { file, .. } => Some(file.as_str()),
		_ => None,
	})?;
	let body = serde_json::json!({
		"schema": LEETYPE_LOG_SCHEMA,
		"session": held.session,
		"file": file,
		"events": held.events,
	});
	Some(body.to_string().into_bytes())
}

/// A pass's work with the archive token, as the two phases its failures are
/// named by: the routine's asks, and archiving, the walk of `spoken` ([`walk_spoken`],
/// its asks included) with the rest.
async fn answer_and_archive<T: MailboxTransport>(
	db: &SqlitePool,
	archiving: &Archiving<'_, T>,
	subject: &str,
	deletion: &DeletionLock,
	last_index: &super::index::LastIndexes,
	now: &(impl Fn() -> String + Sync),
	outcome: &mut Outcome,
) -> (Result<(), Failure>, Result<(), Failure>) {
	let spoken = walk_spoken(db, archiving, subject, deletion, &last_index.spoken_walked, now, outcome).await;
	let of_spoken = outcome.restored.len();
	let asks = answer_asks(db, archiving, subject, &ASKS, outcome).await;
	if asks.is_ok() {
		// Every ask listed was answered or found open: what is open now,
		// up to the one page of asks a folder lists (`PAGE_LIMIT`), with
		// those the last walk of `spoken` found, which this pass may not
		// have listed.
		let still = last_index.spoken_walked.lock().await.open;
		failure::open(Step::MailboxRestore, still + unanswered(&outcome.restored[of_spoken..]));
	}
	let old = if outcome.no_account {
		Ok(())
	} else {
		archive_old(db, archiving, subject, deletion, &last_index.keys_walked, now, outcome).await
	};
	(asks, spoken.and(old))
}

/// Puts back each archived file the routine asked for, from home's archive.
/// The mailbox takes only the bytes it archived; an ask home holds nothing
/// for (`missing`) stays open.
async fn answer_asks<T: MailboxTransport>(db: &SqlitePool, archiving: &Archiving<'_, T>, subject: &str, folders: &[Folder], outcome: &mut Outcome) -> Result<(), Failure> {
	for &folder in folders {
		let asks = archiving.mailbox.wanted(folder, PAGE_LIMIT).await.map_err(Failure::Mailbox)?;
		for ask in asks {
			let body = {
				let mut conn = db.acquire().await.map_err(Failure::Storage)?;
				mailbox_repo::archived_body(&mut conn, subject, folder.as_str(), &ask.name).await.map_err(storage)?
			};
			let Some(body) = body else {
				outcome.restored.push("missing");
				continue;
			};
			// Asked back, the words of one taken back since stay home, whoever
			// asks and whenever they did; the ask stays open, and is asked again.
			// Enough of them to fill the one page read would hide a later ask.
			if folder == Folder::Spoken && stays_home(db, subject, &body).await.map_err(storage)? {
				outcome.restored.push("kept_home");
				continue;
			}
			let answer = match archiving.mailbox.restore(folder, &ask.name, body).await {
				Ok(Restore::Restored { .. }) => "restored",
				Ok(Restore::Unchanged { .. }) => "unchanged",
				Ok(Restore::Conflict) => "conflict",
				Err(MailboxError::Refused(_) | MailboxError::TooBig | MailboxError::BadName | MailboxError::NotFound) => "refused",
				Err(err) => return Err(Failure::Mailbox(err)),
			};
			outcome.restored.push(answer);
		}
	}
	Ok(())
}

/// Where the walks of `spoken` stand, in memory only. The folder is for the
/// routines' runs, and home has no part in it until they have read a note, so
/// an idle pass asks nothing of it (MI6).
#[derive(Debug, Default)]
pub struct SpokenWalked {
	/// Whose notes; another's count as never walked.
	subject: String,
	/// The mailbox rang since the last whole walk.
	rung: bool,
	/// When the last whole walk began; `None` when none has ended since the
	/// process started or the mailbox rang.
	at: Option<String>,
	/// Where a walk that stopped at its most goes on from; 0 for the start.
	from: i64,
	/// Whether it has left a file live.
	left: bool,
	/// How many asks it could not answer, which stay open.
	open: usize,
}

/// How long a note can wait for a walk when nothing rings: the last run read
/// it while the bell was down, or nobody did and its 30 days are up.
const SPOKEN_WALK: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

impl SpokenWalked {
	/// The mailbox rang ([`super::bell::Cause::Ring`]): every run a note is
	/// for may have read it, or a run asks for one back. The loop doesn't keep
	/// which folder rang, so each such ring owes a walk, from the start.
	///
	/// An ask whose own ring was lost waits for the next one, which every
	/// file a routine puts is, or for the process to start: a walk made for it
	/// alone would be a request a day more than an idle day may make.
	pub fn rang(&mut self) {
		self.rung = true;
		self.at = None;
		self.from = 0;
	}

	#[cfg(test)]
	pub(super) const fn is_rung(&self) -> bool {
		self.rung
	}

	/// Whether this pass walks the folder: the mailbox rang, a walk stopped
	/// short, none has been made yet and home has put a note there, or a day
	/// has passed and the last left one there or home has put one since.
	async fn due(&self, db: &SqlitePool, subject: &str, now: &str) -> Result<bool, Failure> {
		if self.rung || self.from > 0 {
			return Ok(true);
		}
		let since = match &self.at {
			None => "",
			// One later than now was written before the clock was set back.
			Some(at) if at.as_str() <= now && before(now, SPOKEN_WALK).is_none_or(|day_ago| at.as_str() > day_ago.as_str()) => return Ok(false),
			Some(_) if self.left => return Ok(true),
			Some(at) => at,
		};
		let mut conn = db.acquire().await.map_err(Failure::Storage)?;
		mailbox_repo::spoken_put_since(&mut conn, subject, since).await.map_err(storage)
	}
}

/// What a whole walk of `quickfire-key` left, so an idle pass does not list
/// the folder again for keys the mailbox lacks or holds back.
#[derive(Debug, Default)]
pub struct KeysWalked {
	/// Whose keys.
	pub subject: String,
	/// The names still due (`mailbox_repo::quickfire_keys_due`).
	pub left: Vec<String>,
	/// When the first key too young to take went live: a key can come after
	/// its set, and so be due before it is old enough.
	pub young: Option<String>,
}

impl KeysWalked {
	/// Whether walking the folder for `subject`'s `due` keys could find one
	/// the last walk did not, with files live since `cutoff` old enough.
	#[must_use]
	pub fn worth_walking(&self, subject: &str, due: &[String], cutoff: &str) -> bool {
		!due.is_empty() && (self.subject != subject || self.left != due || self.young.as_deref().is_some_and(|since| since <= cutoff))
	}
}

/// A pass's part in `spoken`, the notes said with Speak (paulgsc/some-ui#4724),
/// when one is due ([`SpokenWalked`]).
///
/// It puts back what a run asked for, then archives each note every run it is
/// for has read, at any age, and each live for its [`days_live`] that somebody
/// hasn't, as [`archive_old`] does: home's bytes first. It fetches at most
/// [`ITEMS_PER_PASS`] and then stops, for the next pass to go on from there, so
/// notes that stay live at the head never hold back those behind them.
async fn walk_spoken<T: MailboxTransport>(
	db: &SqlitePool,
	archiving: &Archiving<'_, T>,
	subject: &str,
	deletion: &DeletionLock,
	walked: &tokio::sync::Mutex<SpokenWalked>,
	now: &(impl Fn() -> String + Sync),
	outcome: &mut Outcome,
) -> Result<(), Failure> {
	let folder = Folder::Spoken;
	let started = now();
	// The one pass loop is the only caller, so this never waits.
	let mut walked = walked.lock().await;
	if walked.subject != subject {
		*walked = SpokenWalked {
			subject: subject.to_owned(),
			rung: walked.rung,
			..SpokenWalked::default()
		};
	}
	if !walked.due(db, subject, &started).await? {
		return Ok(());
	}
	answer_asks(db, archiving, subject, &[folder], outcome).await?;
	walked.open = unanswered(&outcome.restored);
	let live = std::time::Duration::from_secs(days_live(folder, archiving.after_days) * 24 * 60 * 60) + CLOCK_SLACK;
	let Some(cutoff) = before(&started, live) else {
		return Ok(());
	};
	let mut after = walked.from;
	let mut left = after > 0 && walked.left;
	let mut budget = ITEMS_PER_PASS;
	let mut is_whole = false;
	'walk: for _ in 0..PAGES_PER_PASS {
		let items = archiving.mailbox.list(folder, after, PAGE_LIMIT).await.map_err(Failure::Mailbox)?;
		for item in &items {
			if item.read_at.is_none() && item.live_since() > cutoff.as_str() {
				left = true;
			} else if budget == 0 {
				break 'walk;
			} else {
				let Some(answer) = archive_one(db, archiving, subject, deletion, now, folder, item).await? else {
					outcome.no_account = true;
					return Ok(());
				};
				let is_gone = matches!(answer, "archived" | "unchanged" | "gone");
				left |= !is_gone;
				outcome.archived.push(if is_gone && item.read_at.is_none() { "aged_unread" } else { answer });
				// Only a file fetched spends the budget.
				if answer != "rewritten" {
					budget -= 1;
				}
			}
			after = item.seq;
		}
		if items.len() < PAGE_LIMIT as usize {
			is_whole = true;
			break;
		}
	}
	walked.rung = false;
	walked.left = left;
	walked.at = is_whole.then_some(started);
	walked.from = if is_whole { 0 } else { after };
	outcome.more |= !is_whole;
	Ok(())
}

/// How many of `restored`'s asks stay open for want of something: one home
/// declines, its words taken back, is answered as it should be.
fn unanswered(restored: &[&'static str]) -> usize {
	restored.iter().filter(|answer| !matches!(**answer, "restored" | "unchanged" | "kept_home")).count()
}

/// Archives the files live in the mailbox for their folder's [`days_live`], oldest
/// first, at most [`ITEMS_PER_PASS`]. Each is stored in `mailbox_archive`
/// before the mailbox is asked to drop it, and the ask names the bytes home
/// stored, so the mailbox drops nothing home does not hold.
async fn archive_old<T: MailboxTransport>(
	db: &SqlitePool,
	archiving: &Archiving<'_, T>,
	subject: &str,
	deletion: &DeletionLock,
	keys_walked: &tokio::sync::Mutex<KeysWalked>,
	now: &(impl Fn() -> String + Sync),
	outcome: &mut Outcome,
) -> Result<(), Failure> {
	let mut budget = ITEMS_PER_PASS as usize;
	for folder in ARCHIVES {
		let live = std::time::Duration::from_secs(days_live(folder, archiving.after_days).saturating_mul(24 * 60 * 60)).saturating_add(CLOCK_SLACK);
		let Some(cutoff) = before(&now(), live) else {
			return Ok(());
		};
		// Home knows which of these it filed or read, and when, so it lists
		// each folder only once one is old enough. One it stored whose ask heard no answer is no longer due, so
		// it is asked for again by name first.
		if answers_recorded(folder) {
			let owed = {
				let mut conn = db.acquire().await.map_err(Failure::Storage)?;
				let limit = i64::try_from(budget).unwrap_or(i64::MAX);
				mailbox_repo::unanswered_archives(&mut conn, subject, folder.as_str(), limit).await.map_err(storage)?
			};
			for file in owed {
				let item = mailbox_kit::ItemMeta {
					seq: file.seq,
					name: file.name,
					size: u64::try_from(file.size).unwrap_or_default(),
					sha256: file.sha256,
					content_type: String::from("application/json"),
					put_at: file.put_at,
					live_since: None,
					read_at: None,
				};
				outcome.archived.push(ask_archive(db, archiving, subject, deletion, now, folder, &item).await?);
				budget -= 1;
			}
			if budget == 0 {
				return Ok(());
			}
			let mut conn = db.acquire().await.map_err(Failure::Storage)?;
			let due = match folder {
				Folder::Picked => mailbox_repo::picked_due(&mut conn, subject, &cutoff).await,
				Folder::QuickfireKey => {
					let walked = keys_walked.lock().await;
					let due = mailbox_repo::quickfire_keys_due(&mut conn, subject, &cutoff).await;
					due.map(|due| walked.worth_walking(subject, &due, &cutoff))
				}
				_ => mailbox_repo::filed_due(&mut conn, subject, folder.as_str(), &cutoff).await,
			};
			if !due.map_err(storage)? {
				continue;
			}
		}
		// Forgotten as the walk starts, so one that breaks off is made again,
		// whatever an earlier one left.
		if matches!(folder, Folder::QuickfireKey) {
			*keys_walked.lock().await = KeysWalked::default();
		}
		// Paged, so files that stay live at the head (each counted below)
		// never hold back the old ones behind them.
		let mut after = 0;
		// Once a walk reaches the end: when the first file too young to take
		// went live, if there is one.
		let mut ended: Option<Option<String>> = None;
		for _ in 0..PAGES_PER_PASS {
			let items = archiving.mailbox.list(folder, after, PAGE_LIMIT).await.map_err(Failure::Mailbox)?;
			let full = items.len() >= PAGE_LIMIT as usize;
			after = items.last().map_or(after, |item| item.seq);
			// Later `seq`s went live later: the first young file ends the folder.
			let old: Vec<_> = items.iter().take_while(|item| item.live_since() <= cutoff.as_str()).collect();
			let young = items.get(old.len());
			for item in old {
				if budget == 0 {
					return Ok(());
				}
				let Some(answer) = archive_one(db, archiving, subject, deletion, now, folder, item).await? else {
					outcome.no_account = true;
					return Ok(());
				};
				outcome.archived.push(answer);
				// Only a file fetched spends the budget.
				if !matches!(answer, "unread" | "rewritten" | "held") {
					budget -= 1;
				}
			}
			if young.is_some() || !full {
				ended = Some(young.map(|item| item.live_since().to_owned()));
				break;
			}
		}
		if let (Some(young), Folder::QuickfireKey) = (ended, folder) {
			let mut conn = db.acquire().await.map_err(Failure::Storage)?;
			let left = mailbox_repo::quickfire_keys_due(&mut conn, subject, &cutoff).await.map_err(storage)?;
			*keys_walked.lock().await = KeysWalked {
				subject: subject.to_owned(),
				left,
				young,
			};
		}
	}
	Ok(())
}

/// Archives one old file: what came of it, or `None` when the subject has no
/// account. A digest the phone's feed does not hold, or a name home archived
/// with other bytes, is answered without fetching it.
async fn archive_one<T: MailboxTransport>(
	db: &SqlitePool,
	archiving: &Archiving<'_, T>,
	subject: &str,
	deletion: &DeletionLock,
	now: &(impl Fn() -> String + Sync),
	folder: Folder,
	item: &mailbox_kit::ItemMeta,
) -> Result<Option<&'static str>, Failure> {
	let sha256 = item.sha256.to_ascii_lowercase();
	// A file home reads goes home only once home has kept it for the phone.
	if READS.contains(&folder) {
		match held_sha256(db, subject, folder.as_str(), &item.name).await? {
			None => return Ok(Some("unread")),
			Some(held) if held != sha256 => return Ok(Some("rewritten")),
			Some(_) => {}
		}
	}
	// An answer outlives the take it answers, so the routine never finds
	// the take without it.
	if matches!(folder, Folder::Picked) {
		let mut conn = db.acquire().await.map_err(Failure::Storage)?;
		if !mailbox_repo::pickup_gone(&mut conn, subject, &item.name).await.map_err(storage)? {
			return Ok(Some("unread"));
		}
	}
	let archived = {
		let mut conn = db.acquire().await.map_err(Failure::Storage)?;
		mailbox_repo::archived_sha256(&mut conn, subject, folder.as_str(), &item.name).await.map_err(storage)?
	};
	if archived.as_ref().is_some_and(|archived| *archived != sha256) {
		return Ok(Some("rewritten"));
	}
	let body = match archiving.mailbox.get(folder, item).await {
		Ok(body) => body,
		Err(err @ (MailboxError::Mismatch | MailboxError::BadName)) => return Ok(Some(err.kind())),
		// The mailbox gives no one a Quickfire key's bytes until the Monday
		// after its week (paulgsc/some-ui#4472): it waits for the next walk.
		// Any other folder's `403` is a token that may not archive it.
		Err(MailboxError::Forbidden) if matches!(folder, Folder::QuickfireKey) => return Ok(Some("held")),
		Err(err) => return Err(Failure::Mailbox(err)),
	};
	let file = ArchiveIn {
		folder: folder.as_str(),
		name: &item.name,
		seq: item.seq,
		sha256: &sha256,
		put_at: &item.put_at,
		body: &body,
	};
	match keep_archived(db, deletion, subject, file, &now()).await {
		Ok(Change::Added | Change::Unchanged) => {}
		Ok(Change::NoAccount) => return Ok(None),
		Err(mailbox_repo::MailboxError::Rewritten) => return Ok(Some("rewritten")),
		Err(mailbox_repo::MailboxError::Storage(err)) => return Err(Failure::Storage(err)),
	}
	ask_archive(db, archiving, subject, deletion, now, folder, item).await.map(Some)
}

/// How long after the mailbox let a pickup go home still waits for a run's
/// answer: one that read it just before may be at work, and a day is well
/// past the longest run.
const ANSWER_GRACE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Moves each take whose pickup left the mailbox unanswered back to cooking,
/// at most [`ITEMS_PER_PASS`], so it stops saying it is ready for a pickup no
/// run can see (paulgsc/server#1706, docs/conveyor.md). One the owner moved
/// since it was read is left where they put it.
async fn put_back(db: &SqlitePool, subject: &str, deletion: &DeletionLock, now: &(impl Fn() -> String + Sync)) -> Result<(), Failure> {
	let Some(before) = before(&now(), ANSWER_GRACE) else {
		return Ok(());
	};
	let takes = {
		let mut conn = db.acquire().await.map_err(Failure::Storage)?;
		mailbox_repo::unpicked(&mut conn, subject, &before, i64::from(ITEMS_PER_PASS)).await.map_err(storage)?
	};
	for take in takes {
		let _hold = deletion.hold().await;
		let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(Failure::Storage)?;
		voice_repo::conveyor::put_back(&mut tx, subject, &take.note_id, take.seq, &now())
			.await
			.map_err(|err| storage(conveyor_failed(err)))?;
		tx.commit().await.map_err(Failure::Storage)?;
	}
	Ok(())
}

/// A conveyor write's failure, as the mailbox's.
fn conveyor_failed(err: voice_repo::VoiceError) -> mailbox_repo::MailboxError {
	match err {
		voice_repo::VoiceError::Storage(err) => mailbox_repo::MailboxError::Storage(err),
		other => mailbox_repo::MailboxError::Storage(sqlx::Error::Protocol(other.to_string())),
	}
}

/// The folders whose archive answers home records (`mailbox_archive_answer`):
/// a written reflection's, a drama prompt's, an episode note's, a pickup's and its answer's, and a Quickfire key, which home lists only while one is due, so a stored one whose ask heard no answer
/// would never be listed again.
const fn answers_recorded(folder: Folder) -> bool {
	matches!(
		folder,
		Folder::Reflection | Folder::Prompt | Folder::Feedback | Folder::Pickup | Folder::Picked | Folder::QuickfireKey
	)
}

/// Asks the mailbox to drop `item`, whose bytes home holds in
/// `mailbox_archive`, naming their SHA-256: what it answered. For a folder
/// of [`answers_recorded`] the answer is recorded
/// (`mailbox_archive_answer`), so one whose ask never reached the mailbox is
/// asked for again.
async fn ask_archive<T: MailboxTransport>(
	db: &SqlitePool,
	archiving: &Archiving<'_, T>,
	subject: &str,
	deletion: &DeletionLock,
	now: &(impl Fn() -> String + Sync),
	folder: Folder,
	item: &mailbox_kit::ItemMeta,
) -> Result<&'static str, Failure> {
	let answer = match archiving.mailbox.archive(folder, item).await {
		Ok(Archive::Archived) => "archived",
		Ok(Archive::Unchanged) => "unchanged",
		Err(err @ MailboxError::Mismatch) => err.kind(),
		Err(MailboxError::Refused(_)) => "refused",
		Err(MailboxError::NotFound) => "gone",
		Err(err) => return Err(Failure::Mailbox(err)),
	};
	if answers_recorded(folder) {
		// No account: the deletion that took it took the archive too.
		record_archive_answer(db, deletion, subject, folder.as_str(), &item.name, answer, &now())
			.await
			.map_err(storage)?;
	}
	Ok(answer)
}

pub(super) fn storage(err: mailbox_repo::MailboxError) -> Failure {
	match err {
		mailbox_repo::MailboxError::Storage(err) => Failure::Storage(err),
		mailbox_repo::MailboxError::Rewritten => Failure::Storage(sqlx::Error::Protocol(String::from("a read or an answer cannot rewrite"))),
	}
}

async fn cursor(db: &SqlitePool, subject: &str, folder: Folder) -> Result<i64, sqlx::Error> {
	let mut conn = db.acquire().await?;
	mailbox_repo::cursor(&mut conn, subject, folder.as_str()).await.map_err(|err| match err {
		mailbox_repo::MailboxError::Storage(err) => err,
		mailbox_repo::MailboxError::Rewritten => sqlx::Error::Protocol(String::from("a cursor read cannot rewrite")),
	})
}

/// One write, under the deletion hold (docs/identity.md invariant 9):
/// `keep_item` and `record_handed` check the subject's account in the
/// statement that writes, and the hold keeps a deletion from landing between
/// them. Held for this write only, never across a request to the mailbox.
///
/// A list of the takes Drive holds, new in `brief` as `drive-takes-*`
/// (paulgsc/some-ui `apps/mailbox`, `some-ui.drive-takes/1`), has its takes
/// home holds recorded as on Drive in the same transaction
/// (`voice_repo::on_drive`, paulgsc/some-ui#2401). A week of Rust Rounds,
/// new in `brief` as `rust-week-<id>.json` (`some-ui.rust-week/1` or `/2`,
/// paulgsc/some-ui#2687, #3249), has each ticket's program and each academy
/// starter that is Rust queued for the recorder in the same transaction
/// (`rust_round_repo::queue_week`; one in another language is only kept,
/// paulgsc/some-ui#4475). So does a
/// revision of a week, `rust-week-<id>-r<N>.json` carrying the same `id`
/// (RR34, C2564): it is kept beside the revisions before it, and the newest
/// that reads and follows the week as it stood (C2565) is the week from then
/// on (`handlers::rust_rounds::current_weeks`); one that does not follow is
/// kept, queues nothing and is counted, once, as any file that does not read
/// as its name says. A
/// program is queued once whatever holds it, so the tickets a revision keeps
/// as they were queue nothing again. A week kept
/// while home could not read it (a `/2` week kept by a build that read only
/// `/1`) queued nothing then, and the mailbox never lists it again: the first
/// pass of each process queues every held week that reads
/// ([`queue_held_weeks`]). So a week home can read has its programs queued
/// from the transaction that keeps it, or, kept before home could read it,
/// from the first pass after the upgrade. The routine's answer to a
/// pickup, new in `picked` (`some-ui.take-picked/1`, paulgsc/some-ui#2875),
/// moves its take to `picked-up` with its issue in the same transaction
/// (`voice_repo::conveyor::pick_up`), only while the take's newest move is
/// still the ready move it names by number; otherwise the take stays where
/// the owner put it. Any other file, or one that does not read as its name
/// says, is kept as every `brief` file is, and records nothing.
async fn keep(db: &SqlitePool, deletion: &DeletionLock, subject: &str, item: ItemIn<'_>, now: &str) -> Result<Change, mailbox_repo::MailboxError> {
	let in_brief = item.folder == Folder::Brief.as_str();
	let names_listed = in_brief && item.name.starts_with(voice_repo::on_drive::DRIVE_TAKES_PREFIX);
	let listed = names_listed.then(|| voice_repo::on_drive::listed_in(item.body)).flatten();
	let names_week = in_brief && item.name.starts_with(rust_round_repo::week::MAILBOX_PREFIX);
	let week = names_week
		.then(|| rust_round_repo::week::read(item.body).ok())
		.flatten()
		.filter(|week| rust_round_repo::week::parse_name(item.name).is_some_and(|(id, _)| id == week.id));
	// A mock interview's week records nothing when it is kept: it is read
	// here only so one that does not read as its name says is counted, as
	// its essay is then never owed (#1178).
	let names_interview = in_brief && item.name.starts_with(rust_round_repo::interview::MAILBOX_PREFIX);
	let interview_reads = names_interview && rust_round_repo::interview::read(item.body).is_ok_and(|week| rust_round_repo::interview::mailbox_name(&week.id) == item.name);
	let names_picked = item.folder == Folder::Picked.as_str();
	let picked = names_picked.then(|| picked(item)).flatten();
	// The routine's answer to an ask leaves the ring by its name alone, so
	// one the phone could never be shown is heard of here (RR40).
	let names_answer = in_brief && item.name.starts_with(drama_prompt_repo::ANSWER_PREFIX);
	let answer_reads = names_answer && drama_prompt_repo::read_answer(item.name, item.body).is_some();
	// A run record is read only as its own routine's, by its name, so one of
	// a routine home does not know is served to no one. What a mail check
	// leaves beside its record is known, and served to no one on purpose.
	let unknown_run = item.folder == Folder::Run.as_str() && mailbox_repo::Routine::of_run(item.name).is_none() && mailbox_repo::MailBeside::of(item.name).is_none();
	// Named as one of those, and not reading as it, or a run of no routine
	// home knows: kept as a plain file,
	// counted once, when it is first kept (#1175).
	let unread = [
		(names_listed && listed.is_none(), "a Drive takes list"),
		(names_week && week.is_none(), "a Rust Rounds week"),
		(names_interview && !interview_reads, "a mock interview's week"),
		(names_picked && picked.is_none(), "a pickup's answer"),
		(names_answer && !answer_reads, "the answer to a Rust Rounds ask"),
		(unknown_run, "a run of a routine home knows"),
	]
	.into_iter()
	.find_map(|(unread, what)| unread.then_some(what));
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	// A revision of a week stands only if it follows the week as it stood
	// before it, among the revisions numbered below it (C2565), as every
	// reader folds them (`handlers::rust_rounds::current_weeks`): read in
	// the transaction that keeps it. It is judged once, against what is
	// held then, so it agrees with the readers' fold when no lower-numbered
	// revision arrives after it, which the routine's numbering keeps (N is the
	// highest held plus one, and a run that loses a race lists again). One
	// that did would not change what any reader answers, which is always the
	// fold of every file held, only this one count and queueing, and
	// `queue_held_weeks` queues the standing week at the next start.
	let revised = week.as_ref().zip(rust_round_repo::week::parse_name(item.name)).filter(|(_, (_, revision))| *revision > 1);
	let follows = match revised {
		Some((week, (_, revision))) => {
			let mut held = mailbox_repo::rust_week_revisions(&mut tx, subject, &week.id).await?;
			held.retain(|file| file.revision < i64::from(revision));
			crate::handlers::rust_rounds::current_weeks(held)
				.first()
				.is_none_or(|(standing, _)| rust_round_repo::week::follows(&standing.body, item.body))
		}
		None => true,
	};
	let unread = unread.or_else(|| (!follows).then_some("a revision that follows its week as it stood (C2565)"));
	let change = mailbox_repo::keep_item(&mut tx, subject, item, now).await?;
	// A cards essay of the owner's own (paulgsc/some-ui#4472) is made only when
	// both the view every reader goes through, asked now that it is held, and
	// the pass that gives it to the worker read it as one.
	let essay = in_brief.then(|| item.name.strip_prefix("cards-essay-")).flatten();
	let unread = match essay.filter(|_| unread.is_none()) {
		Some(file) => {
			let given = file.strip_suffix(".json").is_some_and(|key| crate::cards_essays::pass::is_essay(item.body, key));
			(!given || !cards_essay_repo::reads_as_own(&mut tx, subject, item.name).await?).then_some("a cards essay")
		}
		None => unread,
	};
	if let (Change::Added, Some((at, sha256))) = (change, &listed) {
		let listed = voice_repo::on_drive::Listed { at, name: item.name, sha256 };
		voice_repo::on_drive::record(&mut tx, subject, listed, now).await?;
	}
	if let (Change::Added, Some(week), true) = (change, &week, follows) {
		rust_round_repo::queue_week(&mut tx, week, now).await?;
	}
	if let (Change::Added, Some(picked)) = (change, &picked) {
		voice_repo::conveyor::pick_up(&mut tx, subject, &picked.note, (picked.seq, &picked.issue), now)
			.await
			.map_err(conveyor_failed)?;
	}
	tx.commit().await?;
	if let (Change::Added, Some(what)) = (change, unread) {
		Counted::alone(Step::MailboxReadBody, &format_args!("{}: kept as a plain file, as it does not read as {what}", item.folder));
	}
	Ok(change)
}

/// The routine's answer to a pickup, `some-ui.take-picked/1`.
#[derive(serde::Deserialize)]
struct Picked {
	schema: String,
	note: String,
	seq: i64,
	issue: String,
}

/// `item` as an answer to a pickup, if it reads as one under its own name.
fn picked(item: ItemIn<'_>) -> Option<Picked> {
	serde_json::from_slice::<Picked>(item.body)
		.ok()
		.filter(|picked| picked.schema == PICKED_SCHEMA && mailbox_repo::picked_name(&picked.note, picked.seq) == item.name)
}

/// An outcome the Jobs routine read in the owner's mail,
/// `some-ui.job-outcome/1` (paulgsc/some-ui `packages/job-desk`): the Jobs
/// record's `outcome` event, under its id (`mail-<message>`, one per
/// message), with the schema it was put as. The routine's note is its own
/// few words, never the message's.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MailOutcome {
	schema: String,
	id: String,
	fingerprint: String,
	outcome: serde_json::Value,
	on: String,
	/// When the message was sent: the event's `at`.
	sent: String,
	note: String,
}

/// An application the Jobs routine read in the owner's mail,
/// `some-ui.job-application/1` (paulgsc/some-ui `packages/job-desk`): the
/// Jobs record's `applied` event, under its id (`mail-<message>`, one per
/// message), with the schema it was put as. Its note is the routine's one
/// fixed line, never the message's words.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MailApplication {
	schema: String,
	id: String,
	fingerprint: String,
	company: String,
	title: String,
	location: String,
	board: jobs_repo::Board,
	on: String,
	/// When the message was sent: the event's `at`.
	sent: String,
	note: String,
}

/// A reply the Jobs routine read in the owner's mail that waits on them and
/// matches no application, `some-ui.job-waiting/1` (paulgsc/some-ui
/// `packages/job-desk`): the Jobs record's `mail-waiting` event, under its
/// id, with the schema it was put as.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MailWaiting {
	schema: String,
	id: String,
	company: String,
	outcome: jobs_repo::Waiting,
	on: String,
	/// When the message was sent: the event's `at`.
	sent: String,
	note: String,
}

/// How a next step the owner left owed past its day settled, as the Jobs
/// routine's mail pass found it in their mail, `some-ui.job-step/1`
/// (paulgsc/some-ui `packages/job-desk` `step.ts`, JOBMAIL-ACT): the Jobs
/// record's `step-settled` event, under its id (`step-<outcomeId>`, one per
/// step), with the schema it was put as. Each way it settles carries its own
/// fields, which `jobs_repo::parse_event` holds; it says no word of any email.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MailStep {
	schema: String,
	id: String,
	outcome_id: String,
	due: String,
	settled: jobs_repo::Settled,
	/// Left out when it does not apply, never `null` (zod's `.optional()`).
	#[serde(default, deserialize_with = "present")]
	on: Option<String>,
	#[serde(default, deserialize_with = "present")]
	evidence: Option<jobs_repo::Evidence>,
}

/// What one message says of an appointment an ask led to,
/// `some-ui.job-booking/1` (paulgsc/some-ui `packages/job-desk`
/// `booking.ts`): the Jobs record's `step-booking` event, under its id
/// (`booking-<outcomeId>-<message>`, one a message), `at` the instant the
/// message was sent, as the file has it.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MailBooking {
	schema: String,
	id: String,
	outcome_id: String,
	sent: String,
	says: jobs_repo::Says,
	/// Left out of a cancellation, never `null`.
	#[serde(default, deserialize_with = "present")]
	appointment: Option<jobs_repo::Appointment>,
}

/// News the Jobs routine read in the owner's mail that an application goes
/// on, asking nothing, `some-ui.job-going-on/1` (paulgsc/some-ui
/// `packages/job-desk`): the Jobs record's `going-on` event, under its id,
/// with the schema it was put as. It says no word of the email.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MailGoingOn {
	schema: String,
	id: String,
	fingerprint: String,
	on: String,
	/// When the message was sent: the event's `at`.
	sent: String,
}

/// A field that is left out when it does not apply: present, it holds a
/// value, never `null`.
fn present<'de, D: serde::Deserializer<'de>, T: serde::Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
	T::deserialize(deserializer).map(Some)
}

/// What [`keep_mail_read`] did with a file it read.
enum Recorded {
	/// Kept, and recorded when it is new.
	Kept(Change),
	/// Kept and not recorded, and why: the record holds its id as another
	/// event, or its message's outcome waits under it. One message is one
	/// event, and the record is never rewritten; the file is kept so the
	/// cursor moves on, and it is counted once, as a failure, never held open.
	Unrecorded(Change, &'static str),
	/// Neither kept nor recorded, and why (`metrics::mailbox::REFUSALS`).
	Refused(&'static str),
}

/// An outcome read in mail as the Jobs record takes it.
struct ToRecord {
	id: String,
	fingerprint: String,
	/// The `outcome` event, as `jobs_repo::put_event` takes it.
	body: Vec<u8>,
}

/// A file of the `outcome` folder as the Jobs record takes it: the folder
/// holds what the mail pass read, told apart by `schema`.
enum MailRead {
	/// An application: the record's `applied` event.
	Application(ToRecord),
	/// What came of one: the record's `outcome` event.
	Outcome(ToRecord),
	/// A reply that waits on the owner and matches no application: the
	/// record's `mail-waiting` event, recorded as it is kept.
	Waiting(ToRecord),
	/// How a next step the owner left owed settled: the record's
	/// `step-settled` event, recorded as it is kept.
	Step(ToRecord),
	/// What a message says of an appointment: the record's `step-booking`
	/// event, recorded as it is kept.
	Booking(ToRecord),
	/// That an application goes on: the record's `going-on` event, recorded
	/// as it is kept.
	GoingOn(ToRecord),
}

/// `item` as what the mail pass read, if it reads as an application under
/// its own name (`applied-<id>.json`), an outcome under its own
/// (`outcome-<id>.json`), a reply waiting on the owner under its own
/// (`waiting-<id>.json`), how a step settled under its own
/// (`step-<outcomeId>.json`), what a message says of an appointment under its
/// own (`<id>.json`, the id being `booking-<outcomeId>-<message>`) or that an
/// application goes on under its own (`going-on-<id>.json`), and holds every
/// rule the record holds. A step's file says no instant: its event is `at`
/// home's `now`, when home kept it.
fn mail_read(name: &str, bytes: &[u8], now: &str) -> Option<MailRead> {
	mail_application(name, bytes)
		.map(MailRead::Application)
		.or_else(|| mail_outcome(name, bytes).map(MailRead::Outcome))
		.or_else(|| mail_waiting(name, bytes).map(MailRead::Waiting))
		.or_else(|| mail_step(name, bytes, now).map(MailRead::Step))
		.or_else(|| mail_booking(name, bytes).map(MailRead::Booking))
		.or_else(|| mail_going_on(name, bytes).map(MailRead::GoingOn))
}

/// `item` as the Jobs record's `going-on` event, if it reads as one under
/// its own name and holds every rule the record holds.
fn mail_going_on(name: &str, bytes: &[u8]) -> Option<ToRecord> {
	let Ok(file) = serde_json::from_slice::<MailGoingOn>(bytes) else {
		return None;
	};
	let named = String::from("going-on-") + &file.id + ".json";
	if file.schema != GOING_ON_SCHEMA || named != name || !is_sent(&file.sent) || !sent_on(&file.sent, &file.on) {
		return None;
	}
	let body = serde_json::json!({
		"id": &file.id,
		"at": file.sent,
		"type": "going-on",
		"fingerprint": &file.fingerprint,
		"on": file.on,
		"source": jobs_repo::Source::Mail,
	});
	let body = body.to_string().into_bytes();
	jobs_repo::parse_event(&file.id, &body).is_ok().then_some(ToRecord {
		id: file.id,
		fingerprint: file.fingerprint,
		body,
	})
}

/// `item` as the Jobs record's `step-booking` event, if it reads as one
/// under its own name and holds every rule the record holds, each value of
/// its appointment included: half of one kept would stay half for good, since
/// the record takes an id once.
fn mail_booking(name: &str, bytes: &[u8]) -> Option<ToRecord> {
	let Ok(file) = serde_json::from_slice::<MailBooking>(bytes) else {
		return None;
	};
	if file.schema != BOOKING_SCHEMA || name.strip_suffix(".json") != Some(file.id.as_str()) {
		return None;
	}
	let mut body = serde_json::json!({
		"id": &file.id,
		"at": file.sent,
		"type": "step-booking",
		"outcomeId": file.outcome_id,
		"says": file.says,
		"source": jobs_repo::Source::Mail,
	});
	if let Some(appointment) = file.appointment {
		body["appointment"] = serde_json::json!(appointment);
	}
	let body = body.to_string().into_bytes();
	jobs_repo::parse_event(&file.id, &body).is_ok().then_some(ToRecord {
		id: file.id,
		fingerprint: String::new(),
		body,
	})
}

/// `item` as the Jobs record's `step-settled` event, at `now`, if it reads
/// as one under its own name and holds every rule the record holds.
fn mail_step(name: &str, bytes: &[u8], now: &str) -> Option<ToRecord> {
	let Ok(file) = serde_json::from_slice::<MailStep>(bytes) else {
		return None;
	};
	let named = String::from("step-") + &file.outcome_id + ".json";
	if file.schema != STEP_SCHEMA || named != name {
		return None;
	}
	let mut body = serde_json::json!({
		"id": &file.id,
		"at": now,
		"type": "step-settled",
		"outcomeId": file.outcome_id,
		"due": file.due,
		"settled": file.settled,
		"source": jobs_repo::Source::Mail,
	});
	if let Some(on) = file.on {
		body["on"] = serde_json::Value::String(on);
	}
	if let Some(evidence) = file.evidence {
		body["evidence"] = serde_json::json!(evidence);
	}
	let body = body.to_string().into_bytes();
	jobs_repo::parse_event(&file.id, &body).is_ok().then_some(ToRecord {
		id: file.id,
		fingerprint: String::new(),
		body,
	})
}

/// Whether `on` is the day `sent` fell on where the Jobs routine dates the
/// owner's day ([`super::index::JOBS_ZONE`]), as `@some-ui/job-desk` holds an
/// application or a waiting reply to.
fn sent_on(sent: &str, on: &str) -> bool {
	DateTime::parse_from_rfc3339(sent).is_ok_and(|sent| sent.with_timezone(&super::index::JOBS_ZONE).format("%Y-%m-%d").to_string() == on)
}

/// `item` as the Jobs record's `mail-waiting` event, if it reads as one
/// under its own name and holds every rule the record holds.
fn mail_waiting(name: &str, bytes: &[u8]) -> Option<ToRecord> {
	let Ok(file) = serde_json::from_slice::<MailWaiting>(bytes) else {
		return None;
	};
	let named = String::from("waiting-") + &file.id + ".json";
	if file.schema != WAITING_SCHEMA || named != name || !is_sent(&file.sent) || !sent_on(&file.sent, &file.on) {
		return None;
	}
	let body = serde_json::json!({
		"id": &file.id,
		"at": file.sent,
		"type": "mail-waiting",
		"company": file.company,
		"event": file.outcome,
		"on": file.on,
		"note": file.note,
		"source": jobs_repo::Source::Mail,
	});
	let body = body.to_string().into_bytes();
	jobs_repo::parse_event(&file.id, &body).is_ok().then_some(ToRecord {
		id: file.id,
		fingerprint: String::new(),
		body,
	})
}

/// `item` as the Jobs record's `applied` event, if it reads as one under its
/// own name and holds every rule the record holds.
fn mail_application(name: &str, bytes: &[u8]) -> Option<ToRecord> {
	let Ok(file) = serde_json::from_slice::<MailApplication>(bytes) else {
		return None;
	};
	let named = String::from("applied-") + &file.id + ".json";
	if file.schema != APPLICATION_SCHEMA || named != name || !is_sent(&file.sent) || !sent_on(&file.sent, &file.on) || file.note != APPLIED_NOTE {
		return None;
	}
	let body = serde_json::json!({
		"id": &file.id,
		"at": file.sent,
		"type": "applied",
		"fingerprint": &file.fingerprint,
		"company": file.company,
		"title": file.title,
		"location": file.location,
		"board": file.board,
		"on": file.on,
		"note": file.note,
		"source": jobs_repo::Source::Mail,
	});
	let body = body.to_string().into_bytes();
	jobs_repo::parse_event(&file.id, &body).is_ok().then_some(ToRecord {
		id: file.id,
		fingerprint: file.fingerprint,
		body,
	})
}

/// `item` as the Jobs record's `outcome` event, if it reads as one under its
/// own name and holds every rule the record holds.
fn mail_outcome(name: &str, bytes: &[u8]) -> Option<ToRecord> {
	let Ok(file) = serde_json::from_slice::<MailOutcome>(bytes) else {
		return None;
	};
	let named = String::from("outcome-") + &file.id + ".json";
	if file.schema != OUTCOME_SCHEMA || named != name || !is_sent(&file.sent) {
		return None;
	}
	let body = serde_json::json!({
		"id": &file.id,
		"at": file.sent,
		"type": "outcome",
		"fingerprint": &file.fingerprint,
		"event": file.outcome,
		"on": file.on,
		"note": file.note,
		"source": jobs_repo::Source::Mail,
	});
	let body = body.to_string().into_bytes();
	jobs_repo::parse_event(&file.id, &body).is_ok().then_some(ToRecord {
		id: file.id,
		fingerprint: file.fingerprint,
		body,
	})
}

/// When a message was sent as `some-ui.job-outcome/1` holds it (paulgsc/some-ui
/// `packages/job-desk`): `YYYY-MM-DDTHH:MM:SS`, up to nine digits of a
/// second, then `Z`, on a real calendar day, with no hour 24 and no leap
/// second.
fn is_sent(text: &str) -> bool {
	let bytes = text.as_bytes();
	let shape = bytes.len() >= 20
		&& bytes.iter().enumerate().all(|(n, byte)| match n {
			4 | 7 => *byte == b'-',
			10 => *byte == b'T',
			13 | 16 => *byte == b':',
			19 => *byte == b'.' || (*byte == b'Z' && bytes.len() == 20),
			_ if n == bytes.len() - 1 => *byte == b'Z',
			_ => byte.is_ascii_digit(),
		}) && (bytes.len() == 20 || (22..=30).contains(&bytes.len()));
	shape && bytes[17] < b'6' && DateTime::parse_from_rfc3339(text).is_ok()
}

/// Keeps what the Jobs routine read in the owner's mail, and records it in
/// the Jobs record in the same transaction, as [`keep`] does a pickup's
/// answer (paulgsc/some-ui#3789): an application as the record's `applied`
/// event, what came of one as its `outcome` event, a reply that waits on
/// the owner but matches no application as its `mail-waiting` event, how a
/// step the owner left owed settled as its `step-settled` event, what a
/// message says of an appointment as its `step-booking` event, and that an
/// application goes on as its `going-on` event, each of the last four waiting
/// on nothing. The last names its application, but is recorded whether or not
/// the record holds that yet: the routine matched it, and the phone shows it
/// on the application's own page alone.
///
/// Refused, and neither kept nor recorded, as a broken file is: one that
/// reads as none of them under its own name (`not_an_outcome`, the folder's
/// refusal). One whose id the record holds as another event (an outcome
/// and a waiting reply read of one message, say) is kept and not recorded,
/// and counted once ([`Recorded::Unrecorded`]): one message is one event,
/// and a file the record can never take must not hold the folder open.
///
/// An outcome about a posting the owner holds no application for yet (no
/// `taken` or `applied` event with its fingerprint, `jobs_repo::applied_to`;
/// never matched to another) is a normal state, not a failure: the phone may
/// not have sent the pick taken home yet, or the routine not read the
/// confirmation yet. It is kept and not recorded, and no line says so, since
/// a line for each would count them: the first pass of each process says
/// whether any waits. An application recorded here records, in the same transaction, the
/// outcomes held and waiting on its posting (the oldest [`ITEMS_PER_PASS`]
/// of them), so the order the two were read in never matters;
/// [`record_waiting_outcomes`] records the rest, and those whose pick taken
/// reached home since, on the first pass of a later process.
///
/// A second file of a message whose outcome was kept first and still waits
/// under its id: a waiting reply, or news that the application goes on, is
/// kept and not recorded, so the outcome keeps waiting; an application is
/// recorded, since the outcome may wait on it alone, and that outcome is then
/// never recorded. Each is counted once.
///
/// Idempotent on the event's id: the record takes the same event again as
/// `unchanged` and writes nothing.
async fn keep_mail_read(db: &SqlitePool, deletion: &DeletionLock, subject: &str, item: ItemIn<'_>, now: &str) -> Result<Recorded, mailbox_repo::MailboxError> {
	let Some(read) = mail_read(item.name, item.body, now) else {
		return Ok(Recorded::Refused("not_an_outcome"));
	};
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let change = mailbox_repo::keep_item(&mut tx, subject, item, now).await?;
	if change != Change::Added {
		tx.commit().await?;
		return Ok(Recorded::Kept(change));
	}
	// A second file of one message whose outcome was kept first and waits
	// under this id, which the record does not hold yet. A waiting reply, or
	// news that the application goes on, is kept and not recorded: the
	// outcome keeps waiting. An application is recorded, since the outcome may
	// wait on it alone, and the outcome under its id is then never recorded,
	// counted once below.
	let shadowed = matches!(read, MailRead::Application(_) | MailRead::Waiting(_) | MailRead::GoingOn(_)) && held_outcome_of(&mut tx, subject, &read).await?;
	if shadowed && !matches!(read, MailRead::Application(_)) {
		tx.commit().await?;
		return Ok(Recorded::Unrecorded(change, SECOND_FILE));
	}
	let (event, application) = match read {
		MailRead::Application(application) => (application, true),
		MailRead::Waiting(event) | MailRead::Step(event) | MailRead::Booking(event) | MailRead::GoingOn(event) => (event, false),
		MailRead::Outcome(outcome) => {
			if !jobs_repo::applied_to(&mut tx, subject, &outcome.fingerprint).await? {
				if jobs_repo::holds(&mut tx, subject, &outcome.id).await? {
					tx.commit().await?;
					return Ok(Recorded::Unrecorded(change, HELD_OTHERWISE));
				}
				tx.commit().await?;
				// Said nowhere: a line for each would count them.
				return Ok(Recorded::Kept(change));
			}
			(outcome, false)
		}
	};
	match jobs_repo::put_event(&mut tx, jobs_repo::Writer::Mail, subject, &event.id, &event.body, now).await {
		Ok(_) => {}
		// Held as another event, or as one this build can't read (after a
		// rollback): an error here would end every pass at this file.
		Err(jobs_repo::JobsError::Rewritten | jobs_repo::JobsError::Unreadable) => {
			// `put_event` decides before it writes: only the file is kept.
			tx.commit().await?;
			return Ok(Recorded::Unrecorded(change, HELD_OTHERWISE));
		}
		Err(jobs_repo::JobsError::Storage(err)) => return Err(mailbox_repo::MailboxError::Storage(err)),
		Err(other) => return Err(mailbox_repo::MailboxError::Storage(sqlx::Error::Protocol(other.to_string()))),
	}
	// An outcome waits on its application, never the other way: only an
	// application can let held outcomes be recorded.
	if application {
		let waiting = mailbox_repo::waiting_outcomes(&mut tx, subject, Some(&event.fingerprint), i64::from(ITEMS_PER_PASS)).await?;
		record_held_outcomes(&mut tx, subject, &waiting, now).await?;
	}
	tx.commit().await?;
	if shadowed {
		Counted::alone(Step::MailboxReadBody, &format_args!("outcome: {SHADOWED}"));
	}
	Ok(Recorded::Kept(change))
}

/// Why a file read in mail is kept and never recorded: the record holds its
/// id as another event.
const HELD_OTHERWISE: &str = "a file read in mail under an id the Jobs record holds as another event, or as one it can't read, is kept and not recorded";
/// Why: its message's outcome was kept first and waits under its id.
const SECOND_FILE: &str = "a second file of one message, whose outcome waits under its id, is kept and not recorded";
/// Why an outcome kept to wait is never recorded: an application read of
/// its own message took its id.
const SHADOWED: &str = "an outcome kept to wait is never recorded: an application read of its own message took its id";

/// Whether `subject` holds the outcome file of the message `read` is of,
/// still waiting: one the mail pass read first, under the same id, which the
/// record holds no event under yet.
async fn held_outcome_of(tx: &mut sqlx::SqliteConnection, subject: &str, read: &MailRead) -> Result<bool, mailbox_repo::MailboxError> {
	let (MailRead::Application(file) | MailRead::Outcome(file) | MailRead::Waiting(file) | MailRead::Step(file) | MailRead::Booking(file) | MailRead::GoingOn(file)) = read;
	let name = String::from("outcome-") + &file.id + ".json";
	let held = mailbox_repo::held_sha256(tx, subject, Folder::Outcome.as_str(), &name).await?.is_some();
	Ok(held && !jobs_repo::holds(tx, subject, &file.id).await?)
}

/// As [`keep`], for a file about to be archived.
async fn keep_archived(db: &SqlitePool, deletion: &DeletionLock, subject: &str, file: ArchiveIn<'_>, now: &str) -> Result<Change, mailbox_repo::MailboxError> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let change = mailbox_repo::keep_archived(&mut tx, subject, file, now).await?;
	tx.commit().await?;
	Ok(change)
}

/// As [`keep`], for the mailbox's answer to an ask to archive a file.
async fn record_archive_answer(
	db: &SqlitePool,
	deletion: &DeletionLock,
	subject: &str,
	folder: &str,
	name: &str,
	answer: &str,
	now: &str,
) -> Result<Change, mailbox_repo::MailboxError> {
	let _hold = deletion.hold().await;
	let mut conn = db.acquire().await?;
	mailbox_repo::record_archive_answer(&mut conn, subject, folder, name, answer, now).await
}

/// As [`keep`], for a transcript filed under its note's next number, which
/// is read in the same transaction; `None`, filing nothing, when the owner
/// set the note aside, or deleted it for good from My data, since
/// [`mailbox_repo::unfiled_transcripts`] read it
/// (`mailbox_repo::set_aside_from_routines` and `voice_repo::holds`, checked
/// in that transaction, so a mark or a delete committed between the read and
/// this write is seen, and words the owner deleted never leave home).
pub(crate) async fn file_transcript(db: &SqlitePool, deletion: &DeletionLock, subject: &str, heard: &Heard, now: &str) -> Result<Option<Change>, mailbox_repo::MailboxError> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let held = voice_repo::holds(&mut tx, subject, &heard.note_id).await.map_err(mailbox_repo::MailboxError::Storage)?;
	if !held {
		return Ok(None);
	}
	let aside = mailbox_repo::set_aside_from_routines(&mut tx, subject, &heard.note_id).await?;
	let filed = mailbox_repo::transcript_filed(&mut tx, subject, &heard.note_id, &heard.model).await?;
	// Superseded since it was read above: the owner asked home to hear the
	// note again (some-ui#3339), and its fresh key is filed in its turn. One
	// filed already may still go again, for what the owner has said since.
	if !filed
		&& voice_repo::transcript::superseded(&mut tx, subject, &heard.note_id, &heard.model)
			.await
			.map_err(mailbox_repo::MailboxError::Storage)?
	{
		return Ok(None);
	}
	let spoken = heard.of_kind == voice_repo::Of::Soundbite.as_str();
	if aside
		|| (spoken
			&& voice_repo::spoken::stays_home(&mut tx, subject, &heard.note_id, &heard.of_ref)
				.await
				.map_err(unread_voice)?)
	{
		return Ok(None);
	}
	let said = if spoken {
		voice_repo::spoken::said_about(&mut tx, subject, &heard.note_id).await.map_err(unread_voice)?
	} else {
		None
	};
	// Filed already, it goes again only for a word its newest file doesn't say,
	// as it went last but for that word.
	let again = if filed {
		let told = mailbox_repo::told_about(&mut tx, subject, &heard.note_id).await?;
		let Some((_, about)) = said.filter(|(_, about)| told.as_deref() != Some(about.as_str())) else {
			return Ok(None);
		};
		let last = mailbox_repo::last_spoken_words(&mut tx, subject, &heard.note_id).await?;
		let Some((last, _)) = last else {
			return Ok(None);
		};
		let mut last = read_back(&last)?;
		last["about"] = about.as_str().into();
		Some(last.to_string().into_bytes())
	} else {
		None
	};
	let body = if let Some(again) = again {
		again
	} else {
		let words = voice_repo::transcript::words_heard_by(&mut tx, subject, &heard.note_id, &heard.model)
			.await
			.map_err(mailbox_repo::MailboxError::Storage)?;
		let verdict = voice_repo::verdict::of_ending(&mut tx, subject, &heard.note_id, &heard.model).await.map_err(unread_voice)?;
		// A silence kept before verdicts were has none, and the mailbox takes no
		// text only beside one: judged here as any silence is, for the file alone
		// (#1669). Stored, it would ask for the owner's attention.
		let verdict = verdict.or_else(|| {
			let silence = heard.text.is_empty().then_some(voice_repo::transcript::Outcome::Silent)?;
			crate::transcribe::verdict::judge(&silence, None, None, true)
		});
		transcript_body(heard, &words, verdict.as_ref(), said.map(|(_, about)| about))
	};
	let sha256 = hex::encode(Sha256::digest(&body));
	let n = mailbox_repo::next_transcript_number(&mut tx, subject, &heard.note_id).await?;
	let folder = if spoken { mailbox_repo::SPOKEN } else { mailbox_repo::TRANSCRIPT };
	let change = if filed {
		mailbox_repo::file_spoken_again(&mut tx, subject, (&heard.note_id, n), (&sha256, &body), now).await?
	} else {
		mailbox_repo::file_transcript(&mut tx, subject, folder, (&heard.note_id, &heard.model, n), (&sha256, &body), now).await?
	};
	if spoken {
		let file = mailbox_repo::SpokenFile {
			note_id: &heard.note_id,
			n,
			about_seq: said.map(|(seq, _)| seq),
			worded: true,
		};
		mailbox_repo::keep_spoken(&mut tx, subject, file, now).await?;
	}
	tx.commit().await?;
	Ok(Some(change))
}

/// As [`file_transcript`], for a note said with Speak whose words the mailbox
/// was handed and are to stay home now (`mailbox_repo::spoken_to_take_back`).
///
/// Filed once more with no words, so the routine drops what it was told.
/// `None` where they may stay there after all: the owner said again that it is
/// about the app, or another pass took them back.
async fn take_back(db: &SqlitePool, deletion: &DeletionLock, subject: &str, note_id: &str, now: &str) -> Result<Option<Change>, mailbox_repo::MailboxError> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let last = mailbox_repo::last_spoken_words(&mut tx, subject, note_id).await?;
	let Some((file, _)) = last.filter(|(_, newest)| *newest) else {
		return Ok(None);
	};
	let mut file = read_back(&file)?;
	let of_ref = file["ref"].as_str().unwrap_or_default();
	if !voice_repo::spoken::stays_home(&mut tx, subject, note_id, of_ref).await.map_err(unread_voice)? {
		return Ok(None);
	}
	let said = voice_repo::spoken::said_about(&mut tx, subject, note_id).await.map_err(unread_voice)?;
	// The one shape the mailbox takes without words (some-ui's `spoken-shapes.ts`).
	file["text"] = "".into();
	file["language"] = serde_json::Value::Null;
	file["words"] = serde_json::json!([]);
	file["verdict"] = serde_json::Value::Null;
	file["about"] = voice_repo::spoken::SaidAbout::This.as_str().into();
	let body = file.to_string().into_bytes();
	let sha256 = hex::encode(Sha256::digest(&body));
	let n = mailbox_repo::next_transcript_number(&mut tx, subject, note_id).await?;
	let change = mailbox_repo::file_spoken_again(&mut tx, subject, (note_id, n), (&sha256, &body), now).await?;
	let file = mailbox_repo::SpokenFile {
		note_id,
		n,
		about_seq: said.map(|(seq, _)| seq),
		worded: false,
	};
	mailbox_repo::keep_spoken(&mut tx, subject, file, now).await?;
	tx.commit().await?;
	Ok(Some(change))
}

/// A file of `spoken` home wrote, read back to be written again.
fn read_back(body: &[u8]) -> Result<serde_json::Value, mailbox_repo::MailboxError> {
	serde_json::from_slice(body).map_err(|err| mailbox_repo::MailboxError::Storage(sqlx::Error::Decode(Box::new(err))))
}

/// A note's own record that could not be read, as a failure of the filing.
fn unread_voice(err: voice_repo::VoiceError) -> mailbox_repo::MailboxError {
	match err {
		voice_repo::VoiceError::Storage(err) => mailbox_repo::MailboxError::Storage(err),
		other => mailbox_repo::MailboxError::Storage(sqlx::Error::Protocol(other.to_string())),
	}
}

/// As [`keep`], for a Studio take's pickup, built and filed in one
/// transaction from the take as it stands; `None`, filing nothing, when the
/// take is no longer at that ready move (moved on, let go of, named as an
/// answer or deleted since [`mailbox_repo::unfiled_pickups`] read it), its
/// newest hearing holds no text, or a pickup is already filed under its
/// name: that one's bytes are the pickup's for good, and never built again.
async fn file_pickup(db: &SqlitePool, deletion: &DeletionLock, subject: &str, ready: &mailbox_repo::Ready, now: &str) -> Result<Option<Change>, Failure> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(Failure::Storage)?;
	let name = mailbox_repo::pickup_name(&ready.note_id, ready.seq);
	if mailbox_repo::outgoing_filed(&mut tx, subject, mailbox_repo::PICKUP, &name).await.map_err(storage)? {
		return Ok(None);
	}
	let take = voice_repo::conveyor::station(&mut tx, subject, &ready.note_id).await.map_err(voice_storage)?;
	let Some(take) = take.filter(|take| take.station == voice_repo::conveyor::Station::ReadyForPickup && take.seq == ready.seq) else {
		return Ok(None);
	};
	let Some(ready_at) = take.history.last().map(|newest| newest.at.clone()) else {
		return Ok(None);
	};
	let heard = match voice_repo::transcript::heard(&mut tx, subject, &ready.note_id).await.map_err(voice_storage)? {
		voice_repo::transcript::Hearing::Heard(heard) if !heard.text.trim_matches(mailbox_repo::BLANK).is_empty() => heard.text,
		_ => return Ok(None),
	};
	let verdict = voice_repo::verdict::of_note(&mut tx, subject, &ready.note_id).await.map_err(voice_storage)?;
	let body = pickup_body(&take, &ready.of_ref, &heard, verdict.as_ref(), &ready_at);
	let sha256 = hex::encode(Sha256::digest(&body));
	let change = mailbox_repo::file_outgoing(&mut tx, subject, mailbox_repo::PICKUP, &name, &sha256, &body, now)
		.await
		.map_err(storage)?;
	tx.commit().await.map_err(Failure::Storage)?;
	Ok(Some(change))
}

/// A `voice_repo` failure as a pass's: a stored row that does not read back
/// is as much a storage failure as `sqlx`'s own.
fn voice_storage(err: voice_repo::VoiceError) -> Failure {
	match err {
		voice_repo::VoiceError::Storage(err) => Failure::Storage(err),
		other => Failure::Storage(sqlx::Error::Protocol(other.to_string())),
	}
}

/// As [`keep`], for a `LeetType` session's log, built from the session's
/// events as they stand and filed under its next number with `due.top` as
/// its mark, all in one transaction. A session it cannot file is recorded as
/// refused, with the same mark, and nothing is filed for the mailbox.
async fn file_leetype_log(db: &SqlitePool, deletion: &DeletionLock, subject: &str, due: &mailbox_repo::Due, now: &str) -> Result<Logged, Failure> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(Failure::Storage)?;
	let body = match leetype_log_repo::session_events(&mut tx, subject, &due.session).await {
		Ok(held) => leetype_log_body(&held).ok_or("no_file"),
		Err(LogError::Storage(err)) => return Err(Failure::Storage(err)),
		Err(LogError::Unreadable | LogError::Invalid(_) | LogError::Rewritten) => Err("unreadable"),
	};
	let body = match body {
		Ok(body) if body.len() > MAILBOX_BODY_CEILING => Err("too_big"),
		other => other,
	};
	let body = match body {
		Ok(body) => body,
		Err(why) => {
			// Recorded, so the mark moves past it: no run of refusals ever
			// holds back the sessions after them.
			let change = mailbox_repo::refuse_leetype_log(&mut tx, subject, (&due.session, due.top), why, now)
				.await
				.map_err(storage)?;
			tx.commit().await.map_err(Failure::Storage)?;
			return Ok(if change == Change::NoAccount { Logged::NoAccount } else { Logged::Refused(why) });
		}
	};
	let sha256 = hex::encode(Sha256::digest(&body));
	let n = mailbox_repo::next_leetype_log_number(&mut tx, subject, &due.session).await.map_err(storage)?;
	let change = mailbox_repo::file_leetype_log(&mut tx, subject, (&due.session, n, due.top), (&sha256, &body), now)
		.await
		.map_err(storage)?;
	tx.commit().await.map_err(Failure::Storage)?;
	Ok(if change == Change::NoAccount { Logged::NoAccount } else { Logged::Filed })
}

/// As [`keep`], for the mailbox's answer to a handed file.
async fn record(
	db: &SqlitePool,
	deletion: &DeletionLock,
	subject: &str,
	(folder, name): (&str, &str),
	answer: Answer,
	now: &str,
) -> Result<Change, mailbox_repo::MailboxError> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let change = mailbox_repo::record_handed(&mut tx, subject, folder, name, answer, now).await?;
	tx.commit().await?;
	Ok(change)
}

#[cfg(test)]
mod tests {
	use super::{file_pickup, file_transcript, run_once, say_unread, Failure, Outcome, Phase, ARCHIVES, ITEMS_PER_PASS};
	use crate::auth::DeletionLock;
	use crate::mailbox::index::LastIndexes;
	use mailbox_kit::{Mailbox, MailboxError, MailboxTransport, Method, Request, Response, Token};
	use sha2::{Digest, Sha256};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use std::collections::HashMap;
	use std::sync::Mutex;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const OWNER: &str = "subject-owner";
	const BASE: &str = "https://mailbox.example.test";
	/// The poll interval a `LeetType` session's newest event must be older than.
	const SETTLE: std::time::Duration = std::time::Duration::from_secs(900);

	/// A mailbox in memory: `brief`'s items in `seq` order, the listed SHA-256
	/// of each (which a test may make lie), and a switch that fails listings.
	#[derive(Default)]
	struct Fake {
		items: Mutex<Vec<(i64, String, String, String)>>,
		/// `picked`'s items, as `items` is `brief`'s.
		picked: Mutex<Vec<(i64, String, String, String)>>,
		/// The `outcome` folder's files, as `items`.
		outcomes: Mutex<Vec<(i64, String, String, String)>>,
		/// The `run` folder's files, as `items`.
		runs: Mutex<Vec<(i64, String, String, String)>>,
		bodies: Mutex<HashMap<String, String>>,
		listing_fails: Mutex<bool>,
		gets: Mutex<Vec<String>>,
		/// What each put said: the next canned answer, else `201 added`.
		put_answers: Mutex<Vec<(u16, &'static str)>>,
		puts_fail: Mutex<bool>,
		puts: Mutex<Vec<String>>,
		/// Run on home's database as the next put arrives.
		at_put: Mutex<Option<(SqlitePool, &'static str)>>,
		/// The body of each put, in `puts` order.
		put_bodies: Mutex<Vec<String>>,
		/// The body of each `LeetType` session log put.
		logs: Mutex<Vec<String>>,
		/// Each index put, `(name, body)`, apart from `puts`, answered
		/// `index_answer` (else `201 added`) unless `index_fails`.
		indexes: Mutex<Vec<(String, String)>>,
		index_answer: Mutex<Option<(u16, &'static str)>>,
		index_fails: Mutex<bool>,
		/// Home's memory of the last index it put, kept across this fake's
		/// passes as the poller keeps it across ticks.
		last_index: LastIndexes,
	}

	impl Fake {
		fn add(&self, seq: i64, name: &str, body: &str) {
			let sha = hex::encode(Sha256::digest(body.as_bytes()));
			self.items.lock().unwrap().push((seq, name.to_owned(), body.to_owned(), sha));
			self.bodies.lock().unwrap().insert(name.to_owned(), body.to_owned());
		}

		fn add_picked(&self, seq: i64, name: &str, body: &str) {
			let sha = hex::encode(Sha256::digest(body.as_bytes()));
			self.picked.lock().unwrap().push((seq, name.to_owned(), body.to_owned(), sha));
			self.bodies.lock().unwrap().insert(name.to_owned(), body.to_owned());
		}

		fn add_run(&self, seq: i64, name: &str, body: &str) {
			let sha = hex::encode(Sha256::digest(body.as_bytes()));
			self.runs.lock().unwrap().push((seq, name.to_owned(), body.to_owned(), sha));
			self.bodies.lock().unwrap().insert(name.to_owned(), body.to_owned());
		}

		fn add_outcome(&self, seq: i64, name: &str, body: &str) {
			let sha = hex::encode(Sha256::digest(body.as_bytes()));
			self.outcomes.lock().unwrap().push((seq, name.to_owned(), body.to_owned(), sha));
			self.bodies.lock().unwrap().insert(name.to_owned(), body.to_owned());
		}
	}

	fn answer(status: u16, body: &str) -> Response {
		Response {
			status,
			body: body.as_bytes().to_vec(),
		}
	}

	impl MailboxTransport for &Fake {
		type Error = &'static str;

		async fn send(&self, request: Request) -> Result<Response, Self::Error> {
			let path = request.url.strip_prefix(BASE).unwrap().to_owned();
			if request.method == Method::Put {
				if let Some(name) = path.strip_prefix("/v1/index/items/") {
					if *self.index_fails.lock().unwrap() {
						return Err("connection refused");
					}
					let body = String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()).into_owned();
					self.indexes.lock().unwrap().push((name.to_owned(), body));
					let (status, body) = self.index_answer.lock().unwrap().unwrap_or((201, r#"{"change":"added","seq":1}"#));
					return Ok(answer(status, body));
				}
				assert!(
					[
						"/v1/decisions/items/",
						"/v1/scout/items/",
						"/v1/opened/items/",
						"/v1/spoken/items/", "/v1/transcript/items/",
						"/v1/leetype-log/items/",
						"/v1/reflection/items/",
						"/v1/prompt/items/",
						"/v1/feedback/items/",
						"/v1/pickup/items/"
					]
					.iter()
					.any(|put| path.starts_with(put)),
					"puts only decisions, scouts, which lessons were opened, transcripts, LeetType session logs, indexes, written reflections, drama prompts, episode notes and pickups: {path}"
				);
				if *self.puts_fail.lock().unwrap() {
					return Err("connection refused");
				}
				let at_put = self.at_put.lock().unwrap().take();
				if let Some((pool, sql)) = at_put {
					sqlx::query(sql).execute(&pool).await.unwrap();
				}
				let body = String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()).into_owned();
				if path.starts_with("/v1/leetype-log/items/") {
					self.logs.lock().unwrap().push(body.clone());
				}
				self.put_bodies.lock().unwrap().push(body);
				self.puts.lock().unwrap().push(path);
				let mut answers = self.put_answers.lock().unwrap();
				let (status, body) = if answers.is_empty() {
					(201, r#"{"change":"added","seq":1}"#)
				} else {
					answers.remove(0)
				};
				return Ok(answer(status, body));
			}
			assert_eq!(request.method, Method::Get, "and reads nothing but the folders home reads");
			if ["/v1/scene/items?", "/v1/drama/items?", "/v1/leetype/items?"].iter().any(|read| path.starts_with(read)) {
				return Ok(answer(200, r#"{"items":[]}"#));
			}
			let listing = path
				.strip_prefix("/v1/brief/items?")
				.map(|query| (query, &self.items))
				.or_else(|| path.strip_prefix("/v1/picked/items?").map(|query| (query, &self.picked)))
				.or_else(|| path.strip_prefix("/v1/run/items?").map(|query| (query, &self.runs)))
				.or_else(|| path.strip_prefix("/v1/outcome/items?").map(|query| (query, &self.outcomes)));
			if let Some((query, items)) = listing {
				if *self.listing_fails.lock().unwrap() {
					return Err("connection refused");
				}
				let after: i64 = query.split('&').find_map(|pair| pair.strip_prefix("after=")).unwrap().parse().unwrap();
				let limit: usize = query.split('&').find_map(|pair| pair.strip_prefix("limit=")).unwrap().parse().unwrap();
				let listed: Vec<serde_json::Value> = items
					.lock()
					.unwrap()
					.iter()
					.filter(|(seq, ..)| *seq > after)
					.take(limit)
					.map(|(seq, name, body, sha)| {
						serde_json::json!({
							"seq": seq, "name": name, "size": body.len(), "sha256": sha,
							"contentType": "application/json", "putAt": "2026-10-23T14:59:07.446Z"
						})
					})
					.collect();
				return Ok(answer(200, &serde_json::json!({ "items": listed }).to_string()));
			}
			let name = path
				.strip_prefix("/v1/brief/items/")
				.or_else(|| path.strip_prefix("/v1/picked/items/"))
				.or_else(|| path.strip_prefix("/v1/run/items/"))
				.or_else(|| path.strip_prefix("/v1/outcome/items/"))
				.unwrap()
				.to_owned();
			self.gets.lock().unwrap().push(name.clone());
			Ok(self.bodies.lock().unwrap().get(&name).map_or_else(|| answer(404, "{}"), |body| answer(200, body)))
		}
	}

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(OWNER)
			.bind(OWNER.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		// Before every note these tests say, whatever day they run.
		sends_from(&pool, "2026-01-01T00:00:00.000Z").await;
		pool
	}

	fn digest(day: &str) -> (String, String) {
		(
			String::from("digest-") + day + ".json",
			serde_json::json!({ "schema": "some-ui.job-digest/1", "day": day, "picks": [] }).to_string(),
		)
	}

	async fn pass(pool: &SqlitePool, fake: &Fake) -> Result<Outcome, super::PassError> {
		pass_at(pool, fake, "2026-10-23T15:00:00.000Z").await
	}

	async fn pass_at(pool: &SqlitePool, fake: &Fake, now: &str) -> Result<Outcome, super::PassError> {
		let mailbox = Mailbox::new(BASE, Token::new(String::from("home-token")), fake).unwrap();
		run_once(pool, &mailbox, None, OWNER, &DeletionLock::default(), SETTLE, &fake.last_index, &|| String::from(now)).await
	}

	async fn held(pool: &SqlitePool) -> Vec<String> {
		sqlx::query_scalar("SELECT name FROM mailbox_item ORDER BY seq").fetch_all(pool).await.unwrap()
	}

	/// paulgsc/some-ui#3789 (JOBMAIL-STEP, JOBMAIL-ACT): a next step's deck
	/// the mail pass wrote is kept, verbatim, when it reads as
	/// `some-ui.job-brief/3` or `/2` under its own name; one that does not,
	/// one named for another outcome, the retired /1 and a retired prep plan
	/// are refused, neither kept nor counted as read, as a broken file is.
	#[tokio::test]
	async fn a_brief_is_kept_only_when_it_reads_as_one() {
		const BRIEF: &str = include_str!("../../../../../crates/db/jobs/testdata/sample.brief.json");
		const BRIEF_2: &str = include_str!("../../../../../crates/db/jobs/testdata/sample.brief.2.json");
		let (pool, fake) = (pool().await, Fake::default());
		fake.add(1, "job-brief-mail-18c2f0a9b3d4e5f7.json", BRIEF);
		fake.add(2, "job-brief-mail-18c2f0a9b3d4e5f7-r2.json", BRIEF);
		fake.add(3, "job-brief-mail-other.json", BRIEF);
		fake.add(4, "job-brief-mail-18c2f0a9b3d4e5f7-r3.json", &BRIEF.replacen('{', "{\"mood\": \"tired\",", 1));
		fake.add(5, "job-prep-mail-18c2f0a9b3d4e5f7.json", BRIEF);
		fake.add(6, "job-brief-mail-18c2f0a9b3d4e5f7-r4.json", &BRIEF.replacen("job-brief/3", "job-brief/1", 1));
		let (name, body) = digest("2026-12-09");
		fake.add(7, &name, &body);
		fake.add(8, "job-brief-mail-18c2f0a9b3d4e5f7-r5.json", BRIEF_2);
		fake.add(9, "job-brief-mail-18c2f0a9b3d4e5f7-r6.json", &BRIEF.replacen("job-brief/3", "job-brief/2", 1));
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!(outcome.refused, ["not_a_brief", "not_a_brief", "not_a_brief", "not_a_brief", "not_a_brief"]);
		assert_eq!(
			held(&pool).await,
			[
				"job-brief-mail-18c2f0a9b3d4e5f7.json",
				"job-brief-mail-18c2f0a9b3d4e5f7-r2.json",
				name.as_str(),
				"job-brief-mail-18c2f0a9b3d4e5f7-r5.json"
			]
		);
		let body: Vec<u8> = sqlx::query_scalar("SELECT body FROM mailbox_item WHERE name = 'job-brief-mail-18c2f0a9b3d4e5f7.json'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(body, BRIEF.as_bytes(), "verbatim");
	}

	#[tokio::test]
	async fn a_new_digest_is_kept() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 1);
		let (seq, stored): (i64, Vec<u8>) = sqlx::query_as("SELECT seq, body FROM mailbox_item WHERE subject_id = ?1 AND folder = 'brief' AND name = ?2")
			.bind(OWNER)
			.bind(&name)
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!((seq, stored), (10, body.into_bytes()), "the mailbox's seq and the bytes as it held them");
	}

	/// A `studio` voice note `id` home holds, its audio hashing to `sha256`.
	async fn studio_take(pool: &SqlitePool, id: &str, sha256: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'studio', 'ep04:s1:t', 'then', 'audio/webm', 1, ?3, 'now')",
		)
		.bind(OWNER)
		.bind(id)
		.bind(sha256)
		.execute(pool)
		.await
		.unwrap();
	}

	async fn on_drive(pool: &SqlitePool) -> Vec<(String, String, String)> {
		sqlx::query_as("SELECT note_id, listed_at, list_name FROM studio_take_on_drive ORDER BY note_id")
			.fetch_all(pool)
			.await
			.unwrap()
	}

	/// HF11 (paulgsc/some-ui#2401): the build-journal session's list of the
	/// takes Drive holds, in `brief`, is kept as any `brief` file is, and each
	/// take home holds that it names is recorded as on Drive, once; the Jobs
	/// index, which does not count it, is not put again for it. Each list
	/// arrives after the digest, so a `jobs_as_of` that counted every `brief`
	/// file would move with it and put the index again.
	#[tokio::test]
	async fn a_list_of_drives_takes_records_the_takes_home_holds_and_moves_no_index() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(1, &name, &body);
		pass(&pool, &fake).await.unwrap();
		let indexes = fake.indexes.lock().unwrap().len();
		studio_take(&pool, "t1", &"a".repeat(64)).await;
		studio_take(&pool, "t2", &"b".repeat(64)).await;
		let list = serde_json::json!({
			"schema": "some-ui.drive-takes/1",
			"at": "2026-11-01T09:15:00.000Z",
			"takes": [{ "sha256": "a".repeat(64) }, { "sha256": "c".repeat(64) }],
		})
		.to_string();
		fake.add(2, "drive-takes-20261101T091500Z.json", &list);
		assert_eq!(pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap().kept, 1);
		assert_eq!(
			on_drive(&pool).await,
			vec![(
				String::from("t1"),
				String::from("2026-11-01T09:15:00.000Z"),
				String::from("drive-takes-20261101T091500Z.json")
			)]
		);
		assert_eq!(fake.indexes.lock().unwrap().len(), indexes, "a list of Drive's takes moves no Jobs index");
		// A later list naming t1 and t2 records t2 alone; t1 stays as first listed.
		let later = serde_json::json!({
			"schema": "some-ui.drive-takes/1",
			"at": "2026-11-02T09:00:00.000Z",
			"takes": [{ "sha256": "a".repeat(64) }, { "sha256": "b".repeat(64) }],
		})
		.to_string();
		fake.add(3, "drive-takes-20261102T090000Z.json", &later);
		pass_at(&pool, &fake, "2026-10-23T15:30:00.000Z").await.unwrap();
		assert_eq!(fake.indexes.lock().unwrap().len(), indexes, "nor does a later one");
		let recorded: Vec<(String, String)> = on_drive(&pool).await.into_iter().map(|(note, at, _)| (note, at)).collect();
		assert_eq!(
			recorded,
			vec![
				(String::from("t1"), String::from("2026-11-01T09:15:00.000Z")),
				(String::from("t2"), String::from("2026-11-02T09:00:00.000Z"))
			]
		);
	}

	/// The programs `rust_round_source` queues, in arrival order.
	async fn queued(pool: &SqlitePool) -> Vec<String> {
		sqlx::query_scalar("SELECT source FROM rust_round_source ORDER BY seq").fetch_all(pool).await.unwrap()
	}

	fn rust_week(id: &str, programs: &[&str]) -> String {
		let tickets: Vec<_> = programs
			.iter()
			.enumerate()
			.map(|(n, program)| serde_json::json!({ "id": String::from("QM-") + &n.to_string(), "program": program }))
			.collect();
		serde_json::json!({ "schema": "some-ui.rust-week/1", "id": id, "tickets": tickets }).to_string()
	}

	/// A week of Rust Rounds riding `brief` is kept as any `brief` file is,
	/// with each ticket's program queued for the recorder in the same
	/// transaction, a program home holds already once (paulgsc/some-ui#2687).
	/// One that does not read as a week, or whose id is not its name's, is
	/// kept and queues nothing.
	#[tokio::test]
	async fn a_week_is_kept_with_its_programs_queued() {
		let (pool, fake) = (pool().await, Fake::default());
		fake.add(
			1,
			"rust-week-2026-w46.json",
			&rust_week("2026-w46", &["fn main() {}\n", "fn main() { 1; }\n", "fn main() {}\n"]),
		);
		fake.add(2, "rust-week-2026-w47.json", &rust_week("2026-w48", &["fn main() { 2; }\n"]));
		fake.add(3, "rust-week-2026-w49.json", r#"{"schema":"some-ui.rust-week/1","id":"2026-w49","tickets":[]}"#);
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 3);
		assert_eq!(queued(&pool).await, ["fn main() {}\n", "fn main() { 1; }\n"]);
		assert_eq!(held(&pool).await, ["rust-week-2026-w46.json", "rust-week-2026-w47.json", "rust-week-2026-w49.json"]);
	}

	/// A `/2` week is kept as a `/1` week is, with each ticket's program and
	/// then each academy's starter queued in the same transaction, a program
	/// home holds already once (RR25, paulgsc/some-ui#3249). One whose
	/// academy home cannot read is kept and queues nothing, not even its
	/// tickets' programs.
	#[tokio::test]
	async fn a_v2_week_is_kept_with_its_programs_and_starters_queued() {
		let (pool, fake) = (pool().await, Fake::default());
		let exercise = |starter: &str| serde_json::json!({ "title": "t", "starter": starter });
		let week = serde_json::json!({ "schema": "some-ui.rust-week/2", "id": "2026-w47", "tickets": [
			{ "id": "TB-101", "program": "fn main() {}\n", "academy": [exercise("fn main() { 11; }\n"), exercise("fn main() {}\n")] },
			{ "id": "TB-102", "program": "fn main() { 2; }\n", "academy": [exercise("fn main() { 21; }\n")] },
		] });
		fake.add(1, "rust-week-2026-w47.json", &week.to_string());
		let mut unread = week.clone();
		unread["id"] = serde_json::json!("2026-w48");
		unread["tickets"][1]["academy"] = serde_json::json!([]);
		fake.add(2, "rust-week-2026-w48.json", &unread.to_string());
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 2);
		assert_eq!(
			queued(&pool).await,
			["fn main() {}\n", "fn main() { 2; }\n", "fn main() { 11; }\n", "fn main() { 21; }\n"],
			"the tickets' programs first, then the starters, each distinct program once"
		);
		assert_eq!(held(&pool).await, ["rust-week-2026-w47.json", "rust-week-2026-w48.json"]);
	}

	/// RR38 (C2551 item 5): a `/2` week whose academy holds a tour and a
	/// what-if around an exercise is kept, with only that exercise's starter
	/// queued beside the ticket's program.
	#[tokio::test]
	async fn a_week_with_a_tour_and_a_what_if_queues_only_its_starter() {
		let (pool, fake) = (pool().await, Fake::default());
		let week = serde_json::json!({ "schema": "some-ui.rust-week/2", "id": "2026-w47", "tickets": [
			{ "id": "TB-101", "program": "fn main() {}\n", "academy": [
				{ "kind": "tour", "title": "t" },
				{ "kind": "starter", "starter": "fn main() { 11; }\n" },
				{ "kind": "whatIf", "title": "w", "patch": "-a\n+b\n" },
			] },
		] });
		fake.add(1, "rust-week-2026-w47.json", &week.to_string());
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 1);
		assert_eq!(queued(&pool).await, ["fn main() {}\n", "fn main() { 11; }\n"]);
	}

	/// A `/2` week an older build kept without reading it (home held the
	/// file and queued nothing) has its programs and starters queued by the
	/// first pass of a build that reads it, though the mailbox never lists the
	/// file again and no file is kept (RR25, paulgsc/some-ui#3249).
	#[tokio::test]
	async fn a_week_kept_unread_is_queued_by_the_first_pass_after_the_upgrade() {
		let (pool, fake) = (pool().await, Fake::default());
		let exercise = |starter: &str| serde_json::json!({ "title": "t", "starter": starter });
		let week = serde_json::json!({ "schema": "some-ui.rust-week/2", "id": "2026-w47", "tickets": [
			{ "id": "TB-101", "program": "fn main() {}\n", "academy": [exercise("fn main() { 11; }\n")] },
		] })
		.to_string();
		let name = "rust-week-2026-w47.json";
		hold_unqueued(&pool, 1, name, &week).await;
		fake.add(1, name, &week);
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 0, "the file is held already");
		assert_eq!(queued(&pool).await, ["fn main() {}\n", "fn main() { 11; }\n"]);
		assert_eq!(held(&pool).await, [name]);
	}

	/// A week whose programs are queued writes nothing more to the
	/// recorder's queue, at the next pass or after a restart.
	#[tokio::test]
	async fn a_queued_week_is_not_queued_again() {
		let (pool, fake) = (pool().await, Fake::default());
		fake.add(1, "rust-week-2026-w46.json", &rust_week("2026-w46", &["fn main() {}\n", "fn main() { 1; }\n"]));
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 1);
		let rows = || async {
			sqlx::query_as::<_, (i64, String)>("SELECT seq, queued_at FROM rust_round_source ORDER BY seq")
				.fetch_all(&pool)
				.await
				.unwrap()
		};
		let first = rows().await;
		assert_eq!(first.len(), 2);
		pass_at(&pool, &fake, "2026-10-24T15:00:00.000Z").await.unwrap();
		assert_eq!(rows().await, first);
		let restarted = Fake::default();
		restarted.add(1, "rust-week-2026-w46.json", &rust_week("2026-w46", &["fn main() {}\n", "fn main() { 1; }\n"]));
		assert_eq!(pass_at(&pool, &restarted, "2026-10-25T15:00:00.000Z").await.unwrap().kept, 0);
		assert_eq!(rows().await, first, "each program as first queued");
	}

	/// Holds `body` under `name` in `brief` as a build that queued nothing
	/// for it kept it, the mailbox never listing it again.
	async fn hold_unqueued(pool: &SqlitePool, seq: i64, name: &str, body: &str) {
		let sha256 = hex::encode(Sha256::digest(body.as_bytes()));
		let old = mailbox_repo::ItemIn {
			folder: mailbox_kit::Folder::Brief.as_str(),
			name,
			seq,
			sha256: &sha256,
			body: body.as_bytes(),
		};
		let mut conn = pool.acquire().await.unwrap();
		mailbox_repo::keep_item(&mut conn, OWNER, old, "2026-11-16T08:00:00.000Z").await.unwrap();
	}

	/// The held weeks are swept once per process: a later pass with the
	/// same memory reads none again, and the first pass after a restart does
	/// (RR25).
	#[tokio::test]
	async fn held_weeks_are_swept_once_per_process() {
		let (pool, fake) = (pool().await, Fake::default());
		hold_unqueued(&pool, 1, "rust-week-2026-w46.json", &rust_week("2026-w46", &["fn main() {}\n"])).await;
		pass(&pool, &fake).await.unwrap();
		assert_eq!(queued(&pool).await, ["fn main() {}\n"]);
		hold_unqueued(&pool, 2, "rust-week-2026-w47.json", &rust_week("2026-w47", &["fn main() { 1; }\n"])).await;
		pass_at(&pool, &fake, "2026-10-24T15:00:00.000Z").await.unwrap();
		assert_eq!(queued(&pool).await, ["fn main() {}\n"], "the same process sweeps no more");
		pass_at(&pool, &Fake::default(), "2026-10-25T15:00:00.000Z").await.unwrap();
		assert_eq!(queued(&pool).await, ["fn main() {}\n", "fn main() { 1; }\n"], "a restart sweeps again");
	}

	/// A sweep that fails is tried again at the next pass of the same
	/// process, and the pass that failed reports it (RR25).
	#[tokio::test]
	async fn a_failed_sweep_is_tried_again_next_pass() {
		let (pool, fake) = (pool().await, Fake::default());
		hold_unqueued(&pool, 1, "rust-week-2026-w46.json", &rust_week("2026-w46", &["fn main() {}\n"])).await;
		sqlx::query("CREATE TRIGGER sweep_fails BEFORE INSERT ON rust_round_source BEGIN SELECT RAISE(ABORT, 'no room'); END")
			.execute(&pool)
			.await
			.unwrap();
		assert!(pass(&pool, &fake).await.is_err());
		assert!(queued(&pool).await.is_empty());
		sqlx::query("DROP TRIGGER sweep_fails").execute(&pool).await.unwrap();
		pass_at(&pool, &fake, "2026-10-24T15:00:00.000Z").await.unwrap();
		assert_eq!(queued(&pool).await, ["fn main() {}\n"]);
	}

	/// A held file that does not read as the week its name says is passed
	/// over, and the week beside it that does is queued (RR25).
	#[tokio::test]
	async fn a_held_week_that_does_not_read_is_skipped_and_the_rest_queued() {
		let (pool, fake) = (pool().await, Fake::default());
		hold_unqueued(&pool, 1, "rust-week-2026-w46.json", r#"{"schema":"some-ui.rust-week/2","id":"2026-w46","tickets":"#).await;
		hold_unqueued(&pool, 2, "rust-week-2026-w47.json", &rust_week("2026-w48", &["fn main() { 2; }\n"])).await;
		hold_unqueued(&pool, 3, "rust-week-2026-w49.json", &rust_week("2026-w49", &["fn main() { 3; }\n"])).await;
		pass(&pool, &fake).await.unwrap();
		assert_eq!(queued(&pool).await, ["fn main() { 3; }\n"]);
	}

	/// The sweep reads the held weeks under the deletion hold, so a deletion
	/// that lands while it waits for the hold leaves it nothing to queue
	/// (RR25). The deletion starts once the pass has had time to reach the
	/// hold: a sweep that read first would hold this pool's one connection
	/// while it waits, and the deletion could never run.
	#[tokio::test]
	async fn a_sweep_waits_out_a_deletion_in_flight_and_queues_nothing() {
		let (pool, fake) = (pool().await, Fake::default());
		hold_unqueued(&pool, 1, "rust-week-2026-w46.json", &rust_week("2026-w46", &["fn main() {}\n"])).await;
		let deletion = DeletionLock::default();
		let exclusive = deletion.exclude().await;
		let mailbox = Mailbox::new(BASE, Token::new(String::from("home-token")), &fake).unwrap();
		let running = run_once(&pool, &mailbox, None, OWNER, &deletion, SETTLE, &fake.last_index, &|| {
			String::from("2026-10-23T15:00:00.000Z")
		});
		let delete = async {
			tokio::time::sleep(std::time::Duration::from_millis(200)).await;
			sqlx::query("DELETE FROM mailbox_item WHERE subject_id = ?1").bind(OWNER).execute(&pool).await.unwrap();
			sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(OWNER).execute(&pool).await.unwrap();
			drop(exclusive);
		};
		let joined = tokio::time::timeout(std::time::Duration::from_secs(10), async { tokio::join!(running, delete) });
		assert!(joined.await.is_ok(), "the sweep holds no connection while it waits for the hold");
		assert!(queued(&pool).await.is_empty());
	}

	/// A file under the list's name that does not read as one is kept as
	/// any `brief` file is, and records nothing.
	#[tokio::test]
	async fn a_list_that_does_not_read_records_nothing() {
		let (pool, fake) = (pool().await, Fake::default());
		studio_take(&pool, "t1", &"a".repeat(64)).await;
		let wrong = serde_json::json!({ "schema": "some-ui.job-digest/1", "takes": [{ "sha256": "a".repeat(64) }] }).to_string();
		fake.add(1, "drive-takes-20261101T091500Z.json", &wrong);
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 1);
		assert!(on_drive(&pool).await.is_empty());
	}

	#[tokio::test]
	async fn a_held_item_is_not_fetched_again() {
		let (pool, fake) = (pool().await, Fake::default());
		let (first, body) = digest("2026-10-22");
		fake.add(9, &first, &body);
		pass(&pool, &fake).await.unwrap();
		let (second, body) = digest("2026-10-23");
		fake.add(10, &second, &body);
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 1);
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default(), "an idle pass lists and fetches nothing");
		assert_eq!(*fake.gets.lock().unwrap(), [first, second.clone()], "each file fetched once");
		assert_eq!(held(&pool).await.last(), Some(&second));
	}

	#[tokio::test]
	async fn a_sha_mismatch_is_not_kept() {
		let (pool, fake) = (pool().await, Fake::default());
		let (bad, body) = digest("2026-10-22");
		fake.add(9, &bad, &body);
		fake
			.bodies
			.lock()
			.unwrap()
			.insert(bad, String::from(r#"{"schema":"some-ui.job-digest/1","tampered":true}"#));
		let (good, body) = digest("2026-10-23");
		fake.add(10, &good, &body);
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!((outcome.kept, outcome.refused), (1, vec!["mismatch"]), "refused, and the next day still kept");
		assert_eq!(held(&pool).await, [good]);
	}

	/// #1201: a refused file newer than every file kept in its folder is
	/// fetched and refused again by every pass, so it is held as a level, not
	/// counted. Once a newer file is kept the cursor passes it and it is open
	/// no more; one passed in the same pass was never open.
	#[tokio::test]
	async fn a_refused_newest_file_is_held_open_until_a_newer_one_is_kept() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		fake.add(9, "digest-2026-10-21.json", "not json");
		let (bad, body) = digest("2026-10-22");
		fake.add(10, &bad, &body);
		fake.bodies.lock().unwrap().insert(bad, String::from("{}"));
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!((outcome.refused, outcome.open_incoming), (vec!["not_json", "mismatch"], 2));
		assert_eq!(open_level(&snapshotter, "read_incoming"), Some(2.0));
		// Set apart from what a pass sets: the pass replaces it, never adds.
		crate::failure::open(crate::failure::Step::MailboxReadIncoming, 9);
		assert_eq!(pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap().open_incoming, 2);
		assert_eq!(open_level(&snapshotter, "read_incoming"), Some(2.0), "the same two, met again, are two");

		let (good, body) = digest("2026-10-23");
		fake.add(11, &good, &body);
		// Set apart from what a pass sets, so a 0 read is the pass's own.
		crate::failure::open(crate::failure::Step::MailboxReadIncoming, 9);
		let outcome = pass_at(&pool, &fake, "2026-10-23T15:30:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.open_incoming), (1, 0));
		// Passed, each is lost: counted once, by the pass whose keep passed it.
		assert_eq!(failures(&snapshotter), [(String::from("passed_over"), 2)]);
		fake.add(12, "digest-2026-10-24.json", "not json");
		assert_eq!(pass_at(&pool, &fake, "2026-10-23T15:45:00.000Z").await.unwrap().open_incoming, 1);
		assert_eq!(open_level(&snapshotter, "read_incoming"), Some(1.0), "and never counted again");
	}

	/// A run record of a routine home does not know is kept, as every file is,
	/// and counted once, never guessed to be another routine's. The log names
	/// neither the file nor the routine.
	#[tokio::test]
	async fn a_run_of_a_routine_home_does_not_know_is_kept_and_counted_once() {
		let (captured, _capture) = crate::privacy::capture_where(|meta| *meta.level() == tracing::Level::ERROR);
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		let names = ["jobs", "reflections", "mail", "mailstart", "mailseen", "chores"].map(|routine| String::from("run-") + routine + "-20261023T145207Z.json");
		for (seq, name) in (1..).zip(&names) {
			fake.add_run(seq, name, r#"{"schema":"some-ui.routine-run/1"}"#);
		}
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!((outcome.kept, outcome.kept_to_say()), (6, 3), "each is kept, and the mail check's own are counted nowhere");
		assert!(outcome.refused.is_empty());
		pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap();
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)], "the unknown one alone, once");
		let lines = captured.lines();
		let cause = "cause=run: kept as a plain file, as it does not read as a run of a routine home knows";
		assert_eq!(lines.iter().filter(|line| *line == cause).count(), 1, "{lines:#?}");
		assert!(!lines.iter().any(|line| line.contains("chores")), "never the file's name: {lines:#?}");
	}

	/// #1201: a refused file passed in the same pass by a newer one kept was
	/// never open, and is lost: counted once, then never again, however many
	/// passes follow.
	#[tokio::test]
	async fn a_refused_file_a_newer_keep_passes_is_counted_once_and_never_again() {
		let (captured, _capture) = crate::privacy::capture_where(|meta| *meta.level() == tracing::Level::ERROR);
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		fake.add(9, "digest-2026-10-21.json", "not json");
		let (good, body) = digest("2026-10-22");
		fake.add(10, &good, &body);
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!((outcome.kept, outcome.refused, outcome.open_incoming), (1, vec!["not_json"], 0));
		for at in ["2026-10-23T15:15:00.000Z", "2026-10-23T15:30:00.000Z"] {
			pass_at(&pool, &fake, at).await.unwrap();
		}
		assert_eq!(failures(&snapshotter), [(String::from("passed_over"), 1)]);
		let lines = captured.lines();
		let cause = "cause=brief: a file refused as not_json is passed by a newer one kept, and is never read again";
		assert_eq!(lines.iter().filter(|line| *line == cause).count(), 1, "{lines:#?}");
		assert!(!lines.iter().any(|line| line.contains("digest-2026-10-21")), "never the file's name: {lines:#?}");
	}

	#[tokio::test]
	async fn a_non_json_body_is_not_kept() {
		let (pool, fake) = (pool().await, Fake::default());
		fake.add(9, "digest-2026-10-22.json", "not json");
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!((outcome.kept, outcome.refused), (0, vec!["not_json"]));
		assert!(held(&pool).await.is_empty());
	}

	#[tokio::test]
	async fn a_pass_stops_at_twenty() {
		let (pool, fake) = (pool().await, Fake::default());
		for n in 1..=25 {
			let day = String::from("2026-09-") + &format_day(n);
			let (name, body) = digest(&day);
			fake.add(i64::from(n), &name, &body);
		}
		let first = pass(&pool, &fake).await.unwrap();
		assert_eq!((first.kept, first.more), (ITEMS_PER_PASS as usize, true), "work left: the next pass is not an hour away");
		let second = pass(&pool, &fake).await.unwrap();
		assert_eq!((second.kept, second.more), (5, false), "the rest on the next pass, and nothing owed after it");
		assert_eq!(held(&pool).await.len(), 25);
	}

	fn format_day(n: u8) -> String {
		if n < 10 {
			String::from("0") + &n.to_string()
		} else {
			n.to_string()
		}
	}

	#[tokio::test]
	async fn a_listing_error_keeps_nothing_half_written() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		*fake.listing_fails.lock().unwrap() = true;
		let err = pass(&pool, &fake).await.unwrap_err();
		assert!(matches!(err.failures[..], [(Phase::Inbound, Failure::Mailbox(MailboxError::Transport(_)))]));
		assert_eq!((err.classes(), err.outcome), (vec!["transport"], Outcome::default()));
		assert!(held(&pool).await.is_empty());
		*fake.listing_fails.lock().unwrap() = false;
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 1, "the next pass tries again");
	}

	#[tokio::test]
	async fn nothing_is_written_for_a_deleted_subject() {
		let (pool, fake) = (pool().await, Fake::default());
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(OWNER).execute(&pool).await.unwrap();
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		let outcome = pass(&pool, &fake).await.unwrap();
		assert!(outcome.no_account);
		assert_eq!(outcome.kept, 0);
		assert!(held(&pool).await.is_empty());
	}

	/// The owner's box (#510): `MAILBOX_SUBJECT` unset, and the poller keeps
	/// the files as the only account's, found at the pass, so an account made
	/// after the box booted is served without a restart; before it exists,
	/// and once a second one does, a pass has no subject (`no_account`).
	#[tokio::test]
	async fn with_no_override_the_poller_runs_for_the_only_account() {
		use crate::auth::owner::Owner;
		use crate::mailbox::pass_subject;

		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(pass_subject(&pool, None).await.unwrap(), Owner::NoAccount, "a fresh box");

		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(OWNER)
			.bind(OWNER.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		assert_eq!(pass_subject(&pool, None).await.unwrap(), Owner::Subject(String::from(OWNER)));
		assert_eq!(
			pass_subject(&pool, Some("subject-configured")).await.unwrap(),
			Owner::Subject(String::from("subject-configured"))
		);

		let fake = Fake::default();
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		let mailbox = Mailbox::new(BASE, Token::new(String::from("home-token")), &fake).unwrap();
		let Owner::Subject(subject) = pass_subject(&pool, None).await.unwrap() else {
			panic!("the only account is the owner's");
		};
		let outcome = run_once(&pool, &mailbox, None, &subject, &DeletionLock::default(), SETTLE, &fake.last_index, &|| {
			String::from("2026-10-23T15:00:00.000Z")
		})
		.await
		.unwrap();
		assert_eq!((outcome.kept, outcome.no_account), (1, false));
		let whose: String = sqlx::query_scalar("SELECT subject_id FROM mailbox_item").fetch_one(&pool).await.unwrap();
		assert_eq!(whose, OWNER, "kept as the owner's copy, with no subject id configured");

		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES ('subject-second', x'02')")
			.execute(&pool)
			.await
			.unwrap();
		assert_eq!(pass_subject(&pool, None).await.unwrap(), Owner::Several, "two accounts: no owner without MAILBOX_SUBJECT");
	}

	/// A pass's write waits out a deletion that holds the lock, and then finds
	/// the account gone.
	#[tokio::test]
	async fn a_write_waits_out_a_deletion_in_flight() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		let deletion = DeletionLock::default();
		let exclusive = deletion.exclude().await;
		let mailbox = Mailbox::new(BASE, Token::new(String::from("home-token")), &fake).unwrap();
		let running = run_once(&pool, &mailbox, None, OWNER, &deletion, SETTLE, &fake.last_index, &|| {
			String::from("2026-10-23T15:00:00.000Z")
		});
		let delete = async {
			tokio::task::yield_now().await;
			sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(OWNER).execute(&pool).await.unwrap();
			drop(exclusive);
		};
		let (outcome, ()) = tokio::join!(running, delete);
		assert!(outcome.unwrap().no_account);
		assert!(held(&pool).await.is_empty());
	}

	#[tokio::test]
	async fn a_disabled_mailbox_spawns_nothing() {
		use crate::Config;
		use clap::Parser;
		const REQUIRED: [&str; 13] = [
			"file_host",
			"--database-url",
			"sqlite::memory:",
			"--auth-enabled",
			"false",
			"--allowed-origins",
			"https://app.example",
			"--app-base-url",
			"https://app.example/",
			"--nats-url",
			"nats://nats:4222",
			"--redis-url",
			"redis://redis:6379",
		];
		let config = Config::try_parse_from(REQUIRED).unwrap();
		assert!(!config.mailbox_enabled, "off by default");
		assert!(super::super::MailboxContext::from_config(&config, DeletionLock::default()).unwrap().is_none());

		let on = |extra: &[&str]| {
			let args = REQUIRED.iter().chain(&["--mailbox-enabled", "true"]).chain(extra).copied();
			super::super::MailboxContext::from_config(&Config::try_parse_from(args).unwrap(), DeletionLock::default())
		};
		let url = ["--mailbox-url", BASE];
		let token = ["--mailbox-token", "home-token"];
		let subject = ["--mailbox-subject", OWNER];
		for (missing, args) in [("MAILBOX_URL", &token[..]), ("MAILBOX_TOKEN", &url[..])] {
			let err = on(args).err().unwrap().to_string();
			assert!(err.contains(missing), "{err}");
			assert!(!err.contains("home-token"), "the token is never in the error: {err}");
		}
		let all = [&url[..], &token[..]].concat();
		let insecure = [&["--mailbox-url", "http://mailbox.example.test"][..], &token[..]].concat();
		assert!(on(&insecure).is_err(), "only https");
		let context = on(&all).unwrap().unwrap();
		assert_eq!(
			(context.subject.as_deref(), context.interval.as_secs()),
			(None, 3600),
			"no MAILBOX_SUBJECT: the owner's account, per pass"
		);
		assert!(context.archive.is_none(), "no archive token, nothing archived");
		let context = on(&[&all[..], &subject[..]].concat()).unwrap().unwrap();
		assert_eq!(context.subject.as_deref(), Some(OWNER), "MAILBOX_SUBJECT is the override");
		let context = on(&[&all[..], &["--mailbox-subject", " "][..]].concat()).unwrap().unwrap();
		assert_eq!(context.subject, None, "a blank MAILBOX_SUBJECT is unset");

		let archive = ["--mailbox-archive-token", "archive-token"];
		let context = on(&[&all[..], &archive[..]].concat()).unwrap().unwrap();
		assert_eq!((context.archive.is_some(), context.archive_days), (true, 90));
		let err = on(&[&all[..], &["--mailbox-archive-token", "home-token"][..]].concat()).err().unwrap().to_string();
		assert!(err.contains("MAILBOX_ARCHIVE_TOKEN") && !err.contains("home-token"), "{err}");
		let err = on(&[&all[..], &archive[..], &["--mailbox-archive-days", "29"][..]].concat()).err().unwrap().to_string();
		assert!(err.contains("MAILBOX_ARCHIVE_DAYS"), "{err}");
		let err = on(&[&all[..], &archive[..], &["--mailbox-archive-days", "36501"][..]].concat()).err().unwrap().to_string();
		assert!(err.contains("MAILBOX_ARCHIVE_DAYS"), "{err}");
	}

	/// A file as the phone files it (`PUT /jobs/files/:name`, `PUT /routine/opened`).
	async fn filed(pool: &SqlitePool, name: &str) {
		filed_as(pool, name, b"{}").await;
	}

	async fn filed_as(pool: &SqlitePool, name: &str, body: &[u8]) {
		let folder = if name.starts_with("scouts-") {
			"scout"
		} else if name.starts_with("opened-") {
			"opened"
		} else {
			"decisions"
		};
		mailbox_repo::file_outgoing(&mut pool.acquire().await.unwrap(), OWNER, folder, name, "sha", body, "2026-10-23T15:00:00.000Z")
			.await
			.unwrap();
	}

	async fn answers(pool: &SqlitePool) -> Vec<(String, String)> {
		sqlx::query_as("SELECT name, answer FROM mailbox_handed ORDER BY rowid").fetch_all(pool).await.unwrap()
	}

	#[tokio::test]
	async fn a_filed_file_is_handed_over_once_and_its_answer_recorded() {
		let (pool, fake) = (pool().await, Fake::default());
		filed(&pool, "decisions-2026-10-23.json").await;
		filed(&pool, "scouts-20261023T101500.json").await;
		filed(&pool, "opened-20261023T101500123Z.json").await;
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["added", "added", "added"]);
		assert_eq!(
			*fake.puts.lock().unwrap(),
			[
				"/v1/decisions/items/decisions-2026-10-23.json",
				"/v1/scout/items/scouts-20261023T101500.json",
				"/v1/opened/items/opened-20261023T101500123Z.json"
			]
		);
		assert!(pass(&pool, &fake).await.unwrap().handed.is_empty(), "an answered file is not handed again");
		assert_eq!(fake.puts.lock().unwrap().len(), 3);
	}

	/// A decisions file that names a voice note by id is text, and goes to
	/// the mailbox's `decisions` folder as the phone filed it (the pass
	/// reads nothing in it, `handlers::jobs` the schema only); the note's
	/// transcript goes to `transcript` by the same id.
	#[tokio::test]
	async fn a_filed_file_is_handed_over_as_filed() {
		let (pool, fake) = (pool().await, Fake::default());
		let body = r#"{"schema":"some-ui.job-decisions/1","picks":[{"id":"e1","voice":["0b6f0f8e-1f2a-4c55-9d7e-3a1b2c3d4e5f"]}]}"#;
		filed_as(&pool, "decisions-2026-10-23.json", body.as_bytes()).await;
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["added"]);
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/decisions/items/decisions-2026-10-23.json"]);
		assert_eq!(*fake.put_bodies.lock().unwrap(), [body]);
	}

	#[tokio::test]
	async fn a_transport_error_records_nothing_and_the_next_pass_hands_it_again() {
		let (pool, fake) = (pool().await, Fake::default());
		filed(&pool, "decisions-2026-10-23.json").await;
		*fake.puts_fail.lock().unwrap() = true;
		let err = pass(&pool, &fake).await.unwrap_err();
		assert_eq!(err.classes(), ["transport"]);
		assert!(answers(&pool).await.is_empty());
		*fake.puts_fail.lock().unwrap() = false;
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["added"]);
	}

	#[tokio::test]
	async fn a_conflict_is_final_and_a_refusal_is_handed_again_an_hour_on() {
		let (pool, fake) = (pool().await, Fake::default());
		filed(&pool, "decisions-2026-10-22.json").await;
		filed(&pool, "decisions-2026-10-23.json").await;
		*fake.put_answers.lock().unwrap() = vec![(409, r#"{"error":"conflict"}"#), (422, r#"{"error":"the schema does not match the folder"}"#)];
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["conflict", "refused"]);
		assert_eq!(
			answers(&pool).await,
			[
				(String::from("decisions-2026-10-22.json"), String::from("conflict")),
				(String::from("decisions-2026-10-23.json"), String::from("refused")),
			]
		);
		let decisions = |fake: &Fake| fake.puts.lock().unwrap().iter().filter(|put| put.contains("/v1/decisions/")).cloned().collect::<Vec<_>>();
		pass_at(&pool, &fake, "2026-10-23T15:59:59.999Z").await.unwrap();
		assert_eq!(decisions(&fake).len(), 2, "a refusal younger than an hour is not handed again");
		pass_at(&pool, &fake, "2026-10-23T16:00:00.000Z").await.unwrap();
		let handed = decisions(&fake);
		assert_eq!(handed.len(), 3, "an hour on, the refused file alone is handed again: {handed:?}");
		assert!(handed[2].ends_with("/decisions-2026-10-23.json"), "{handed:?}");
		assert_eq!(answers(&pool).await.last().unwrap(), &(String::from("decisions-2026-10-23.json"), String::from("added")));
		pass_at(&pool, &fake, "2026-10-23T18:00:00.000Z").await.unwrap();
		assert_eq!(decisions(&fake).len(), 3, "once taken, it is final");
	}

	/// Every `failures_total` step counted above 0, sorted.
	fn failures(snapshotter: &metrics_util::debugging::Snapshotter) -> Vec<(String, u64)> {
		let mut counts: Vec<(String, u64)> = snapshotter
			.snapshot()
			.into_vec()
			.into_iter()
			.filter(|(key, ..)| key.key().name() == "failures_total")
			.filter_map(|(key, _, _, value)| match value {
				metrics_util::debugging::DebugValue::Counter(n) if n > 0 => key.key().labels().find(|l| l.key() == "step").map(|l| (l.value().to_owned(), n)),
				_ => None,
			})
			.collect();
		counts.sort();
		counts
	}

	/// The `failures_open` level of the mailbox pass's `step` as last set, if
	/// it ever was, asserting no `failures_total` count since the last read.
	///
	/// A snapshot drains what it reads (a gauge not set since reads 0), so
	/// each read covers what happened since the one before.
	fn open_level(snapshotter: &metrics_util::debugging::Snapshotter, step: &str) -> Option<f64> {
		use metrics_util::debugging::DebugValue;
		let snapshot = snapshotter.snapshot().into_vec();
		let counted: Vec<_> = snapshot
			.iter()
			.filter(|(key, _, _, value)| key.key().name() == "failures_total" && !matches!(value, DebugValue::Counter(0)))
			.collect();
		assert!(counted.is_empty(), "a failure held open is never counted: {counted:?}");
		snapshot.into_iter().find_map(|(key, _, _, value)| {
			let key = key.key();
			let is_it = key.name() == "failures_open" && key.labels().any(|l| l.key() == "step" && l.value() == step);
			match (is_it, value) {
				(true, DebugValue::Gauge(n)) => Some(n.into_inner()),
				_ => None,
			}
		})
	}

	/// #1172: a handing the mailbox did not take is a failure, counted in
	/// `failures_total` and logged at error with the folder and the mailbox's
	/// reason, and stored as before. A file that can never be taken (`unfit`) is
	/// final; only the mailbox's own refusal is handed again.
	#[tokio::test]
	async fn a_handing_not_taken_is_counted_and_logged_at_error_and_an_unfit_file_is_final() {
		use metrics_util::debugging::{DebugValue, DebuggingRecorder};
		let (captured, _capture) = crate::privacy::capture_where(|meta| *meta.level() == tracing::Level::ERROR);
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		// The last name has a space, which no URL carries as it stands: unfit
		// before it is ever put.
		for name in [
			"decisions-2026-10-21.json",
			"decisions-2026-10-22.json",
			"decisions-2026-10-23.json",
			"decisions 2026-10-24.json",
		] {
			filed(&pool, name).await;
		}
		*fake.put_answers.lock().unwrap() = vec![(409, r#"{"error":"conflict"}"#), (422, r#"{"error":"the schema does not match the folder"}"#), (413, "{}")];

		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["conflict", "refused", "unfit", "unfit"]);
		assert_eq!(
			answers(&pool).await.iter().map(|(_, answer)| answer.as_str()).collect::<Vec<_>>(),
			["conflict", "refused", "unfit", "unfit"]
		);
		let mut counts: Vec<(String, u64)> = snapshotter
			.snapshot()
			.into_vec()
			.into_iter()
			.filter(|(key, ..)| key.key().name() == "failures_total")
			.filter_map(|(key, _, _, value)| match value {
				DebugValue::Counter(n) if n > 0 => key.key().labels().find(|l| l.key() == "step").map(|l| (l.value().to_owned(), n)),
				_ => None,
			})
			.collect();
		counts.sort();
		assert_eq!(
			counts,
			[
				(String::from("hand_over"), 1),
				(String::from("hand_over_conflict"), 1),
				(String::from("hand_over_unfit"), 2)
			],
			"each handing not taken counted once, at its own step, and nothing else"
		);
		let lines = captured.lines();
		for cause in [
			"cause=decisions: the mailbox refused it: the schema does not match the folder",
			"cause=decisions: the body is over the mailbox's ceiling",
			"cause=decisions: the mailbox holds other bytes under the name",
			"cause=decisions: not a name an item can have",
		] {
			assert!(lines.iter().any(|line| line == cause), "{cause} in {lines:#?}");
		}

		let decisions = |fake: &Fake| fake.puts.lock().unwrap().iter().filter(|put| put.contains("/v1/decisions/")).cloned().collect::<Vec<_>>();
		pass_at(&pool, &fake, "2026-10-23T16:00:00.000Z").await.unwrap();
		let handed = decisions(&fake);
		assert_eq!(handed.len(), 4, "an hour on, the refused file alone is handed again, not the unfit ones: {handed:?}");
		assert!(handed[3].ends_with("/decisions-2026-10-22.json"), "{handed:?}");
		// The bad name never reaches the mailbox, so its finality shows in what
		// is stored: one answer each for the unfit files, two for the refused.
		let stored = answers(&pool).await;
		for (name, answers) in [("decisions 2026-10-24.json", 1), ("decisions-2026-10-23.json", 1), ("decisions-2026-10-22.json", 2)] {
			assert_eq!(stored.iter().filter(|(stored, _)| stored == name).count(), answers, "{name}: {stored:?}");
		}
	}

	/// A voice note of the owner's, and what `model` heard in it.
	async fn heard(pool: &SqlitePool, note: &str, model: &str, text: &str) {
		sqlx::query(
			"INSERT OR IGNORE INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'scene', 'drama-20261025T031000000Z', '2026-10-25T03:10:00.000Z', 'audio/ogg', 1, 's', 'now')",
		)
		.bind(OWNER)
		.bind(note)
		.execute(pool)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, ?2, ?3, 'whisper.cpp', 1, 'heard', 'ko', 0.9, 1000, ?4, 10, '2026-10-25T03:12:00.000Z')",
		)
		.bind(OWNER)
		.bind(note)
		.bind(model)
		.bind(text)
		.execute(pool)
		.await
		.unwrap();
		// Each word half a second long, as sure as its place in the text,
		// except the last, heard before confidence was kept.
		let words: Vec<&str> = text.split_whitespace().collect();
		for (at, word) in words.iter().enumerate() {
			let index = i64::try_from(at).unwrap();
			let p: Option<f64> = (at + 1 < words.len()).then_some(0.1_f64.mul_add(f64::from(u8::try_from(at).unwrap()), 0.5));
			let language = (at == 0).then_some("ko");
			sqlx::query(
				"INSERT INTO voice_transcript_word (subject_id, note_id, model, word_index, text, start_ms, end_ms, p, language) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
			)
			.bind(OWNER)
			.bind(note)
			.bind(model)
			.bind(index)
			.bind(word)
			.bind(500 * index)
			.bind(500 * index + 400)
			.bind(p)
			.bind(language)
			.execute(pool)
			.await
			.unwrap();
		}
	}

	async fn outgoing_transcripts(pool: &SqlitePool) -> Vec<String> {
		sqlx::query_scalar("SELECT name FROM mailbox_outgoing WHERE folder IN ('transcript', 'spoken') ORDER BY rowid")
			.fetch_all(pool)
			.await
			.unwrap()
	}

	#[tokio::test]
	async fn a_transcript_is_filed_and_handed_once_as_text_and_a_better_models_under_a_new_name() {
		let (pool, fake) = (pool().await, Fake::default());
		heard(&pool, "n1", "ggml-small-q5_1.bin", "다음 장면은 시장에서").await;
		// What home made of it goes with it (HEARD1).
		sqlx::query(
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, avg_logprob, compression_ratio,
			   no_speech_prob, unsure_share, language, language_p, expected_language, words_per_second, speech_ms, peak_dbfs, rms_dbfs, judged_at)
			 VALUES (?1, 'n1', 'ggml-small-q5_1.bin', 1, 'heard-1', 'garbled', 'low_confidence sparse', -0.5, 1.25, 0.125, 0.5, 'ko', 0.875,
			   NULL, 0.75, 12000, -6.5, -30.5, 'now')",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!((outcome.filed, outcome.handed), (1, vec!["added"]));
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/transcript/items/transcript-n1-1.json"]);
		let body: serde_json::Value = serde_json::from_str(&fake.put_bodies.lock().unwrap()[0]).unwrap();
		assert_eq!(
			body,
			serde_json::json!({
				"schema": "some-ui.voice-transcript/1",
				"note": "n1",
				"of": "scene",
				"ref": "drama-20261025T031000000Z",
				"at": "2026-10-25T03:10:00.000Z",
				"text": "다음 장면은 시장에서",
				"language": "ko",
				"model": "ggml-small-q5_1.bin",
				"heardAt": "2026-10-25T03:12:00.000Z",
				"words": [
					{ "text": "다음", "startMs": 0, "endMs": 400, "p": 0.5, "language": "ko" },
					{ "text": "장면은", "startMs": 500, "endMs": 900, "p": 0.6 },
					{ "text": "시장에서", "startMs": 1000, "endMs": 1400 },
				],
				"verdict": {
					"kind": "garbled",
					"reasons": ["low_confidence", "sparse"],
					"rule": "heard-1",
					"signals": {
						"avgLogprob": -0.5, "compressionRatio": 1.25, "noSpeechProb": 0.125, "unsureShare": 0.5,
						"language": "ko", "languageP": 0.875, "expectedLanguage": null,
						"wordsPerSecond": 0.75, "speechMs": 12000, "peakDbfs": -6.5, "rmsDbfs": -30.5
					}
				},
			}),
			"text only, in the mailbox's shape, each word with its time and how sure the model was: nothing that points at audio"
		);
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default(), "filed and handed once");

		heard(&pool, "n1", "ggml-medium-q5_0.bin", "다음 장면은 시장에서요").await;
		*fake.put_answers.lock().unwrap() = vec![(409, r#"{"error":"conflict"}"#)];
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["conflict"]);
		assert_eq!(outgoing_transcripts(&pool).await, ["transcript-n1-1.json", "transcript-n1-2.json"]);
		pass(&pool, &fake).await.unwrap();
		assert_eq!(fake.puts.lock().unwrap().len(), 2, "a conflict is final: not filed or handed again");
	}

	/// paulgsc/some-ui#4724, C3205: a note said with Speak is filed by the wing
	/// it was begun in and by the owner's last word on it. One of Self's, of
	/// Clock's, of the start page or of Settings leaves only as about the app;
	/// a word said after the note was filed files it once more, and one of
	/// theirs taken back goes with nothing said in it. One from before Speak
	/// never goes.
	#[tokio::test]
	async fn a_spoken_note_goes_by_its_wing_and_by_what_the_owner_said() {
		use voice_repo::spoken::{goes, say_about, Goes, Kept, SaidAbout};
		const REFS: [&str; 16] = [
			"practice",
			"practice:session:s1",
			"studio:ideas",
			"jobs",
			"jobs:company:ask-1",
			"cast:look",
			"self",
			"self:history",
			"self:over:jobs:company:ask-1",
			"clock:week",
			"start",
			"settings:home",
			"direct",
			"sessions",
			"jobsy",
			"selfie:x",
		];
		let (pool, fake) = (pool().await, Fake::default());
		for (at, of_ref) in REFS.into_iter().enumerate() {
			let note = String::from("n") + &at.to_string();
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, 'soundbite', ?3, '2027-01-04T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			)
			.bind(OWNER)
			.bind(&note)
			.bind(of_ref)
			.execute(&pool)
			.await
			.unwrap();
			heard(&pool, &note, "m", "a made up thought").await;
		}
		let id = |of_ref: &str| String::from("n") + &REFS.into_iter().position(|each| each == of_ref).unwrap().to_string();
		let say = |of_ref: &'static str, about: SaidAbout, at: &'static str| {
			let (pool, note) = (pool.clone(), id(of_ref));
			async move { say_about(&mut pool.acquire().await.unwrap(), OWNER, &note, about, at, "now").await.unwrap() }
		};
		// What a pass files, each as its name, its `about` and its words' count.
		let filed = || {
			let (pool, fake) = (pool.clone(), &fake);
			async move {
				let before = fake.puts.lock().unwrap().len();
				while pass(&pool, fake).await.unwrap() != Outcome::default() {}
				let names = fake.puts.lock().unwrap()[before..].to_vec();
				let bodies = fake.put_bodies.lock().unwrap()[before..].to_vec();
				let mut went: Vec<(String, serde_json::Value, usize)> = names
					.iter()
					.zip(&bodies)
					.map(|(name, body)| {
						let body: serde_json::Value = serde_json::from_str(body).unwrap();
						let said = body["text"].as_str().unwrap().split_whitespace().count();
						assert_eq!(body["words"].as_array().unwrap().len(), said);
						(
							name.rsplit_once('/').unwrap().1.to_owned(),
							body.get("about").cloned().unwrap_or_else(|| serde_json::json!("unsaid")),
							said,
						)
					})
					.collect();
				went.sort_by(|a, b| a.0.cmp(&b.0));
				went
			}
		};
		let file = |of_ref: &str, n: i64, about: &str, words: usize| (mailbox_repo::transcript_name(mailbox_repo::SPOKEN, &id(of_ref), n), serde_json::json!(about), words);

		let mut by_wing: Vec<_> = REFS
			.into_iter()
			.filter(|each| goes(each) == Some(Goes::ToARoutine))
			.map(|each| file(each, 1, "unsaid", 4))
			.collect();
		by_wing.sort_by(|a, b| a.0.cmp(&b.0));
		assert_eq!(by_wing.len(), 6);
		assert_eq!(filed().await, by_wing, "by wing, and nothing of Self's or Clock's");

		assert_eq!(say("direct", SaidAbout::App, "2027-01-04T10:01:00.000Z").await, Kept::NotHeld, "one from before Speak");
		assert_eq!(say("self:history", SaidAbout::This, "2027-01-04T10:01:00.000Z").await, Kept::Said);
		assert!(filed().await.is_empty(), "said to be about what was on Self: it stays");

		say("self:history", SaidAbout::App, "2027-01-04T10:03:00.000Z").await;
		say("jobs", SaidAbout::App, "2027-01-04T10:03:00.000Z").await;
		// A phone away from home sends an earlier word late: it changes nothing.
		say("jobs", SaidAbout::This, "2027-01-04T10:02:00.000Z").await;
		let mut two = [file("self:history", 1, "app", 4), file("jobs", 2, "app", 4)];
		two.sort_by(|a, b| a.0.cmp(&b.0));
		assert_eq!(filed().await, two);

		say("self:history", SaidAbout::This, "2027-01-04T10:04:00.000Z").await;
		assert_eq!(filed().await, [file("self:history", 2, "this", 0)], "taken back, with no words");
		let taken_back: serde_json::Value = serde_json::from_str(fake.put_bodies.lock().unwrap().last().unwrap()).unwrap();
		assert_eq!((&taken_back["language"], &taken_back["verdict"]), (&serde_json::Value::Null, &serde_json::Value::Null));
		assert!(filed().await.is_empty(), "each word once");

		// A better model's words go with the owner's last word, and no second time.
		heard(&pool, &id("jobs"), "m2", "a better made up thought").await;
		assert_eq!(filed().await, [file("jobs", 3, "app", 5)]);
		heard(&pool, &id("self:history"), "m2", "a better made up thought").await;
		assert!(filed().await.is_empty(), "taken back still, and said once");
		say("self:history", SaidAbout::App, "2027-01-04T10:05:00.000Z").await;
		assert_eq!(filed().await, [file("self:history", 3, "app", 5)], "about the app again: the better words alone");
	}

	/// The owner's word moves between the read and the filing: what is filed is
	/// what they said last, so nothing of Self's leaves on an old one.
	#[tokio::test]
	async fn a_spoken_note_taken_back_as_it_is_filed_never_goes() {
		use voice_repo::spoken::{say_about, SaidAbout};
		let pool = pool().await;
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'n', 'soundbite', 'self', '2027-01-04T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		heard(&pool, "n", "m", "a made up thought").await;
		let mut conn = pool.acquire().await.unwrap();
		say_about(&mut conn, OWNER, "n", SaidAbout::App, "2027-01-04T10:01:00.000Z", "now").await.unwrap();
		let read = mailbox_repo::unfiled_transcripts(&mut conn, OWNER, 10).await.unwrap();
		assert_eq!(read.len(), 1);
		say_about(&mut conn, OWNER, "n", SaidAbout::This, "2027-01-04T10:02:00.000Z", "now").await.unwrap();
		drop(conn);
		let lock = crate::auth::DeletionLock::default();
		assert_eq!(super::file_transcript(&pool, &lock, OWNER, &read[0], "now").await.unwrap(), None);
		assert!(outgoing_transcripts(&pool).await.is_empty());
	}

	/// A note said with Speak, heard, `of_ref` what it is about.
	async fn spoken(pool: &SqlitePool, note: &str, of_ref: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'soundbite', ?3, '2027-01-04T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
		)
		.bind(OWNER)
		.bind(note)
		.bind(of_ref)
		.execute(pool)
		.await
		.unwrap();
		heard(pool, note, "m", "a made up thought").await;
	}

	async fn say(pool: &SqlitePool, note: &str, about: voice_repo::spoken::SaidAbout, at: &str, now: &str) {
		let kept = voice_repo::spoken::say_about(&mut pool.acquire().await.unwrap(), OWNER, note, about, at, now)
			.await
			.unwrap();
		assert_eq!(kept, voice_repo::spoken::Kept::Said);
	}

	/// The words of every transcript the mailbox was put, blank ones left out.
	fn words_put(fake: &Fake) -> usize {
		let bodies = fake.put_bodies.lock().unwrap();
		bodies.iter().filter(|body| serde_json::from_str::<serde_json::Value>(body).unwrap()["text"] != "").count()
	}

	/// The owner takes it back while the mailbox can't be reached: the file
	/// made while they said it is about the app never goes, then or later, and
	/// holds no other file up. Said again to be, it goes.
	#[tokio::test]
	async fn words_waiting_for_the_mailbox_never_go_once_the_owner_takes_them_back() {
		use voice_repo::spoken::SaidAbout::{App, This};
		let (pool, fake) = (pool().await, Fake::default());
		for note in 0..=ITEMS_PER_PASS {
			let note = String::from("n") + &note.to_string();
			spoken(&pool, &note, "self:history").await;
			say(&pool, &note, App, "2027-01-04T10:01:00.000Z", "now").await;
		}
		*fake.puts_fail.lock().unwrap() = true;
		for _ in 0..3 {
			assert!(pass(&pool, &fake).await.is_err(), "the mailbox can't be reached");
		}
		for note in 0..=ITEMS_PER_PASS {
			say(&pool, &(String::from("n") + &note.to_string()), This, "2027-01-04T10:02:00.000Z", "now").await;
		}
		spoken(&pool, "jobs-note", "jobs").await;
		*fake.puts_fail.lock().unwrap() = false;
		fake.puts.lock().unwrap().clear();
		fake.put_bodies.lock().unwrap().clear();
		for _ in 0..6 {
			pass(&pool, &fake).await.unwrap();
		}
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default(), "settled");
		assert_eq!(words_put(&fake), 1, "the Jobs note's alone");
		assert!(fake.puts.lock().unwrap().iter().any(|put| put.contains("/spoken/items/spoken-jobs-note-1")));

		say(&pool, "n0", App, "2027-01-04T10:03:00.000Z", "now").await;
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		assert!(words_put(&fake) > 1);
	}

	/// Just before each put the owner's word is read once more, by the rule
	/// that decides what is filed.
	#[tokio::test]
	async fn what_stays_home_is_asked_again_before_each_put() {
		use voice_repo::spoken::SaidAbout::{App, This};
		let pool = pool().await;
		let body = |of_ref: &str, text: &str| serde_json::json!({ "note": "n", "ref": of_ref, "text": text }).to_string();
		let stays = |body: String| {
			let pool = pool.clone();
			async move { super::stays_home(&pool, OWNER, body.as_bytes()).await.unwrap() }
		};
		assert!(stays(body("jobs", "w")).await, "home holds no such note: it was deleted");
		spoken(&pool, "n", "self").await;
		say(&pool, "n", App, "2027-01-04T10:01:00.000Z", "now").await;
		assert!(!stays(body("self", "w")).await);
		say(&pool, "n", This, "2027-01-04T10:02:00.000Z", "now").await;
		assert!(stays(body("self", "w")).await);
		assert!(!stays(body("self", "")).await, "one taken back goes");
		assert!(!stays(body("jobs", "w")).await);
		voice_repo::set_aside::set_aside(&mut pool.acquire().await.unwrap(), OWNER, "n", "then", "now")
			.await
			.unwrap();
		assert!(stays(body("jobs", "w")).await, "let go of");
		assert!(!stays(String::from("not a transcript")).await);
	}

	/// The owner lets one note go while the one before it is being put: its
	/// words, read with the first's, stay home.
	#[tokio::test]
	async fn a_note_let_go_of_during_another_put_never_goes() {
		let (pool, fake) = (pool().await, Fake::default());
		for note in ["a", "b"] {
			spoken(&pool, note, "jobs").await;
		}
		*fake.at_put.lock().unwrap() = Some((
			pool.clone(),
			"INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) SELECT subject_id, note_id, 'then', 'now' FROM voice_note WHERE note_id = 'b'",
		));
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/spoken/items/spoken-a-1.json"]);
	}

	/// What the owner says once a note is filed goes with its newest words
	/// alone, though home heard it again since and found nothing; the same said
	/// again files nothing.
	#[tokio::test]
	async fn a_word_said_later_goes_once_with_the_newest_words() {
		use voice_repo::spoken::SaidAbout::{App, This};
		for silent in [false, true] {
			let (pool, fake) = (pool().await, Fake::default());
			spoken(&pool, "n-1", "jobs").await;
			heard(&pool, "n-1", "m1", "a better made up thought").await;
			sqlx::query(
				"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at)
				 VALUES (?1, 'n-1', 'm1', 1, 'heard-1', 'garbled', 'sparse', 900, 'now')",
			)
			.bind(OWNER)
			.execute(&pool)
			.await
			.unwrap();
			while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
			if silent {
				hear_again(&pool, "m1").await;
			}
			for (about, at, puts) in [(App, "10:03", 2), (App, "10:04", 2), (This, "10:05", 3)] {
				say(&pool, "n-1", about, &["2027-01-04T", at, ":00.000Z"].concat(), "now").await;
				while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
				let last: serde_json::Value = serde_json::from_str(fake.put_bodies.lock().unwrap().last().unwrap()).unwrap();
				assert_eq!(
					(fake.puts.lock().unwrap().len(), last["text"].as_str(), last["about"].as_str()),
					(puts, Some("a better made up thought"), Some(about.as_str())),
					"{at}, {silent}"
				);
				assert_eq!(last["verdict"]["kind"], "garbled", "{at}, {silent}: it still says how they were heard");
			}
		}
	}

	/// Words heard since the last ones went carry what the owner says: the old
	/// ones don't go again first.
	#[tokio::test]
	async fn a_word_said_as_new_words_wait_goes_with_those_alone() {
		for again in [false, true] {
			let (pool, fake) = (pool().await, Fake::default());
			spoken(&pool, "n-1", "jobs").await;
			while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
			if again {
				hear_again(&pool, "m").await;
			}
			heard(&pool, "n-1", "m1", "a better made up thought").await;
			say(&pool, "n-1", voice_repo::spoken::SaidAbout::App, "2027-01-04T10:03:00.000Z", "now").await;
			while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
			let bodies = fake.put_bodies.lock().unwrap().clone();
			let last: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
			assert_eq!(
				(bodies.len(), last["text"].as_str(), last["about"].as_str()),
				(2, Some("a better made up thought"), Some("app")),
				"{again}"
			);
		}
	}

	/// New words the owner had home hear again before they were filed never go,
	/// and hold nothing up: what the owner says goes with the words filed.
	#[tokio::test]
	async fn new_words_replaced_before_they_went_hold_up_no_word() {
		let (pool, fake) = (pool().await, Fake::default());
		spoken(&pool, "n-1", "jobs").await;
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		heard(&pool, "n-1", "m1", "a better made up thought").await;
		hear_again(&pool, "m1").await;
		say(&pool, "n-1", voice_repo::spoken::SaidAbout::App, "2027-01-04T10:03:00.000Z", "now").await;
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		let bodies = fake.put_bodies.lock().unwrap().clone();
		let last: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
		assert_eq!((bodies.len(), last["text"].as_str(), last["about"].as_str()), (2, Some("a made up thought"), Some("app")));
	}

	/// Words still waiting when the file that takes them back went never follow
	/// it, though the owner says again that they are about the app and other
	/// notes fill the pass that would file them afresh.
	#[tokio::test]
	async fn words_never_reach_the_mailbox_after_the_file_that_takes_them_back() {
		use voice_repo::spoken::SaidAbout::{App, This};
		let (pool, fake) = (pool().await, Fake::default());
		spoken(&pool, "n", "self").await;
		say(&pool, "n", App, "2027-01-04T10:01:00.000Z", "now").await;
		*fake.puts_fail.lock().unwrap() = true;
		assert!(pass(&pool, &fake).await.is_err(), "the mailbox can't be reached");
		*fake.puts_fail.lock().unwrap() = false;
		fake.puts.lock().unwrap().clear();
		say(&pool, "n", This, "2027-01-04T10:02:00.000Z", "now").await;
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		for note in 0..ITEMS_PER_PASS {
			spoken(&pool, &(String::from("a") + &note.to_string()), "jobs").await;
		}
		say(&pool, "n", App, "2027-01-04T10:03:00.000Z", "now").await;
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		let puts = fake.puts.lock().unwrap().clone();
		let of_note: Vec<&String> = puts.iter().filter(|put| put.contains("/spoken-n-")).collect();
		assert_eq!(of_note, ["/v1/spoken/items/spoken-n-2.json", "/v1/spoken/items/spoken-n-3.json"]);
		let due = mailbox_repo::pending_outgoing(&mut pool.acquire().await.unwrap(), OWNER, "", 9).await.unwrap();
		assert!(due.is_empty(), "the one replaced takes no place in a later pass");
	}

	/// The same where the newer file is made while the one before is being put.
	#[tokio::test]
	async fn a_file_replaced_during_another_put_never_goes() {
		let (pool, fake) = (pool().await, Fake::default());
		for note in ["a", "b"] {
			spoken(&pool, note, "jobs").await;
		}
		*fake.at_put.lock().unwrap() = Some((
			pool.clone(),
			"INSERT INTO mailbox_spoken (subject_id, note_id, n, about_seq, worded, filed_at) SELECT subject_id, note_id, 2, NULL, 0, 'now' FROM voice_note WHERE note_id = 'b'",
		));
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/spoken/items/spoken-a-1.json"]);
	}

	/// Home hears note `n-1` again, asked to after `model`, and finds it silent.
	async fn hear_again(pool: &SqlitePool, model: &str) {
		for sql in [
			"INSERT INTO voice_note_attention (subject_id, note_id, n, act, model, attempt, rule, acted_at, asked_under, hears_under)
			 VALUES (?1, 'n-1', 1, 'hear_again', ?2, 1, 'heard-1', 'now', ?2, 'again')",
			"INSERT INTO voice_note_hear_again_supersedes (subject_id, note_id, model, n)
			 SELECT subject_id, note_id, model, 1 FROM voice_transcript WHERE subject_id = ?1 AND note_id = 'n-1' AND ?2 <> ''",
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
			 SELECT ?1, 'n-1', 'again', 'whisper.cpp', 1, 'silent', 4000, 10, '2027-01-04T10:02:00.000Z' WHERE ?2 <> ''",
		] {
			sqlx::query(sql).bind(OWNER).bind(model).execute(pool).await.unwrap();
		}
	}

	/// Home sends nothing of what was said before it began to (C3206): those
	/// notes go one by one, as the owner says what each is about.
	#[tokio::test]
	async fn notes_said_before_home_sends_any_wait_for_the_owners_word() {
		use voice_repo::spoken::SaidAbout::This;
		let (pool, fake) = (pool().await, Fake::default());
		for note in 0..3 {
			spoken(&pool, &(String::from("n") + &note.to_string()), "jobs").await;
		}
		sends_from(&pool, "2027-01-04T10:00:00.001Z").await;
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default());
		say(&pool, "n1", This, "2027-01-20T10:00:00.000Z", "now").await;
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		assert_eq!(outgoing_transcripts(&pool).await, ["spoken-n1-1.json"]);
		sends_from(&pool, "2027-01-04T10:00:00.000Z").await;
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		assert_eq!(outgoing_transcripts(&pool).await.len(), 3, "said at that very moment, each goes");
	}

	/// Home sends notes said from `since` on, whenever its migration ran.
	async fn sends_from(pool: &SqlitePool, since: &str) {
		sqlx::query("DROP TRIGGER IF EXISTS spoken_sent_from_never_moves").execute(pool).await.unwrap();
		sqlx::query("UPDATE spoken_sent_from SET since = ?1").bind(since).execute(pool).await.unwrap();
	}

	/// One said with Speak that home found silent or couldn't hear is for
	/// nobody: no run would ever say it read it, so it is never sent.
	#[tokio::test]
	async fn a_spoken_note_home_heard_nothing_in_is_never_sent() {
		let (pool, fake) = (pool().await, Fake::default());
		for (note, text) in [("blank", " \u{a0}"), ("said", "a made up thought")] {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, 'soundbite', 'jobs', '2027-01-04T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			)
			.bind(OWNER)
			.bind(note)
			.execute(&pool)
			.await
			.unwrap();
			heard(&pool, note, "m", text).await;
		}
		for (note, outcome, verdict) in [("silent", "silent", "nothing_said"), ("failed", "deadline", "failed")] {
			for sql in [
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, 'soundbite', 'jobs', '2027-01-04T10:00:00.000Z', 'audio/webm', 1, 's', 'now') RETURNING ?3 || ?4",
				"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
				 VALUES (?1, ?2, 'm', 'whisper.cpp', 1, ?3, 4000, 10, '2027-01-04T10:01:00.000Z') RETURNING ?4",
				"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at)
				 VALUES (?1, ?2, 'm', 1, 'heard-1', ?4, '', 'now') RETURNING ?3",
			] {
				sqlx::query(sql).bind(OWNER).bind(note).bind(outcome).bind(verdict).execute(&pool).await.unwrap();
			}
		}
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		assert_eq!(outgoing_transcripts(&pool).await, ["spoken-said-1.json"]);
	}

	/// The words of one taken back stay home whoever asks for them, also when
	/// the ask was open before the owner took it back; with none in it, or
	/// said again to be about the app, it is put back.
	#[tokio::test]
	async fn a_note_taken_back_is_never_put_back_though_asked_before() {
		use voice_repo::spoken::SaidAbout::{App, This};
		let (pool, vault) = (pool().await, Vault::default());
		let words = serde_json::json!({ "note": "n", "ref": "self", "text": "a made up thought" }).to_string();
		let none = serde_json::json!({ "note": "n", "ref": "self", "text": "" }).to_string();
		spoken(&pool, "n", "self").await;
		say(&pool, "n", App, "2027-01-04T10:01:00.000Z", "now").await;
		put_spoken(&pool, &vault, 1, "spoken-n-11.json", YOUNG).await;
		put_spoken(&pool, &vault, 2, "spoken-n-12.json", YOUNG).await;
		vault
			.live
			.lock()
			.unwrap()
			.iter_mut()
			.filter(|(folder, ..)| folder == "spoken")
			.for_each(|(_, seq, _, body, _)| {
				*body = if *seq == 1 { words.clone() } else { none.clone() };
			});
		vault.read.lock().unwrap().extend([1, 2]);
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived", "archived"]);

		for name in ["spoken-n-11.json", "spoken-n-12.json"] {
			vault.wanted.lock().unwrap().push((String::from("spoken"), String::from(name)));
		}
		say(&pool, "n", This, "2027-01-04T10:02:00.000Z", "now").await;
		vault.last_index.spoken_walked.lock().await.rang();
		assert_eq!(archive_pass(&pool, &vault).await.restored, ["kept_home", "restored"]);
		assert_eq!(super::unanswered(&["kept_home", "restored", "missing"]), 1, "one kept home is no failure");
		assert!(!vault.names().contains(&String::from("spoken-n-11.json")));

		say(&pool, "n", App, "2027-01-04T10:03:00.000Z", "now").await;
		vault.last_index.spoken_walked.lock().await.rang();
		assert_eq!(archive_pass(&pool, &vault).await.restored, ["restored"]);
	}

	/// Said again to be about the app, the words of one taken back aren't put
	/// back before they are filed again, so none follow the file that took them
	/// back with no newer one after it.
	#[tokio::test]
	async fn a_note_taken_back_is_put_back_only_once_its_words_are_filed_again() {
		use voice_repo::spoken::SaidAbout::App;
		let pool = pool().await;
		let stays = || async {
			let body = serde_json::json!({ "note": "n", "ref": "self", "text": "a made up thought" }).to_string();
			super::stays_home(&pool, OWNER, body.as_bytes()).await.unwrap()
		};
		spoken(&pool, "n", "self").await;
		say(&pool, "n", App, "2027-01-04T10:01:00.000Z", "now").await;
		let mut went = vec![stays().await];
		for (n, worded) in [(1, true), (2, false), (3, true)] {
			let file = mailbox_repo::SpokenFile {
				note_id: "n",
				n,
				about_seq: None,
				worded,
			};
			mailbox_repo::keep_spoken(&mut pool.acquire().await.unwrap(), OWNER, file, "now").await.unwrap();
			went.push(stays().await);
		}
		assert_eq!(went, [false, false, true, false]);
	}

	/// A `ref` no phone writes is filed for no one, and holds no one else up.
	#[tokio::test]
	async fn a_wing_named_in_other_letters_is_no_wing_and_starves_no_one() {
		let (pool, fake) = (pool().await, Fake::default());
		for note in 0..ITEMS_PER_PASS {
			spoken(&pool, &(String::from("a") + &note.to_string()), "Jobs:x").await;
		}
		heard(&pool, "scene", "m", "a made up scene").await;
		assert_eq!(pass(&pool, &fake).await.unwrap().filed, 1);
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default());
	}

	/// Filing what was read twice, by two passes at once, files it once.
	#[tokio::test]
	async fn a_transcript_read_twice_is_filed_once() {
		use voice_repo::spoken::SaidAbout::App;
		let pool = pool().await;
		let lock = crate::auth::DeletionLock::default();
		heard(&pool, "scene", "m", "a made up scene").await;
		spoken(&pool, "said", "jobs").await;
		say(&pool, "said", App, "2027-01-04T10:01:00.000Z", "now").await;
		let read = mailbox_repo::unfiled_transcripts(&mut pool.acquire().await.unwrap(), OWNER, 10).await.unwrap();
		assert_eq!(read.len(), 2);
		for transcript in &read {
			assert!(super::file_transcript(&pool, &lock, OWNER, transcript, "now").await.unwrap().is_some());
			assert_eq!(super::file_transcript(&pool, &lock, OWNER, transcript, "now").await.unwrap(), None);
		}
		assert_eq!(outgoing_transcripts(&pool).await.len(), 2);
	}

	/// A word sent again after a later one, its first answer lost, changes
	/// nothing and files nothing more.
	#[tokio::test]
	async fn a_word_sent_again_never_undoes_a_later_one() {
		use voice_repo::spoken::SaidAbout::{App, This};
		let (pool, fake) = (pool().await, Fake::default());
		spoken(&pool, "n", "self").await;
		say(&pool, "n", App, "2027-01-04T10:01:00.000Z", "now").await;
		say(&pool, "n", This, "2027-01-04T10:02:00.000Z", "later").await;
		say(&pool, "n", App, "2027-01-04T10:01:00.000Z", "later still").await;
		pass(&pool, &fake).await.unwrap();
		assert!(fake.puts.lock().unwrap().is_empty());
		let words: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note_about").fetch_one(&pool).await.unwrap();
		assert_eq!(words, 2);
	}

	/// Let go of after it was filed as about the app, it is taken back all the
	/// same, whichever came first.
	#[tokio::test]
	async fn a_spoken_note_let_go_of_is_still_taken_back() {
		use voice_repo::spoken::SaidAbout::{App, This};
		for says_first in [true, false] {
			let (pool, fake) = (pool().await, Fake::default());
			spoken(&pool, "n", "clock").await;
			say(&pool, "n", App, "2027-01-04T10:01:00.000Z", "now").await;
			pass(&pool, &fake).await.unwrap();
			assert_eq!(words_put(&fake), 1);
			if says_first {
				say(&pool, "n", This, "2027-01-04T10:02:00.000Z", "now").await;
			}
			voice_repo::set_aside::set_aside(&mut pool.acquire().await.unwrap(), OWNER, "n", "then", "now")
				.await
				.unwrap();
			if !says_first {
				say(&pool, "n", This, "2027-01-04T10:02:00.000Z", "now").await;
			}
			while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
			assert_eq!((words_put(&fake), fake.puts.lock().unwrap().len()), (1, 2));
		}
	}

	/// The words of one filed as about the app are taken back once, whatever
	/// took them home: said not to be after home heard it again and found it
	/// silent, let go of, or deleted for good. One begun in Jobs has nothing to
	/// take back.
	#[tokio::test]
	async fn words_the_mailbox_was_handed_are_taken_back_however_they_came_home() {
		use voice_repo::spoken::SaidAbout::{App, This};
		for how in ["heard again, silent", "let go", "deleted"] {
			for of_ref in ["self", "jobs"] {
				let (pool, fake) = (pool().await, Fake::default());
				spoken(&pool, "n-1", of_ref).await;
				sqlx::query(
					"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at)
					 VALUES (?1, 'n-1', 'm', 1, 'heard-1', 'heard', '', 900, 'now')",
				)
				.bind(OWNER)
				.execute(&pool)
				.await
				.unwrap();
				say(&pool, "n-1", App, "2027-01-04T10:01:00.000Z", "now").await;
				while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
				assert!(fake.put_bodies.lock().unwrap()[0].contains("\"verdict\":{"), "{how}");
				let lock = crate::auth::DeletionLock::default();
				assert_eq!(super::take_back(&pool, &lock, OWNER, "n-1", "now").await.unwrap(), None, "about the app still");
				match how {
					"let go" => {
						voice_repo::set_aside::set_aside(&mut pool.acquire().await.unwrap(), OWNER, "n-1", "then", "now")
							.await
							.unwrap();
					}
					"deleted" => {
						sqlx::query("DELETE FROM voice_note WHERE note_id = 'n-1'").execute(&pool).await.unwrap();
					}
					_ => {
						hear_again(&pool, "m").await;
						say(&pool, "n-1", This, "2027-01-04T10:03:00.000Z", "now").await;
					}
				}
				while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
				let last: serde_json::Value = serde_json::from_str(fake.put_bodies.lock().unwrap().last().unwrap()).unwrap();
				let puts = fake.puts.lock().unwrap().len();
				if of_ref == "self" {
					assert_eq!(super::take_back(&pool, &lock, OWNER, "n-1", "now").await.unwrap(), None, "{how}: taken back once");
					assert_eq!((puts, words_put(&fake)), (2, 1), "{how}");
					assert_eq!(
						(&last["text"], &last["about"], &last["words"], &last["verdict"]),
						(&serde_json::json!(""), &serde_json::json!("this"), &serde_json::json!([]), &serde_json::Value::Null),
						"{how}"
					);
				} else if how == "heard again, silent" {
					assert_eq!((puts, &last["about"]), (2, &serde_json::json!("this")), "what they said last, with its words");
				} else {
					assert_eq!(puts, 1, "{how}: {last}");
				}
			}
		}
	}

	/// Words waiting for the mailbox as the owner lets their note go or deletes
	/// it never leave, and hold no other file up.
	#[tokio::test]
	async fn words_of_a_note_let_go_of_while_they_wait_never_go() {
		let (pool, fake) = (pool().await, Fake::default());
		*fake.puts_fail.lock().unwrap() = true;
		for note in 0..=ITEMS_PER_PASS + 1 {
			let note = String::from("n") + &note.to_string();
			spoken(&pool, &note, "practice").await;
		}
		for _ in 0..3 {
			assert!(pass(&pool, &fake).await.is_err(), "the mailbox can't be reached");
		}
		for note in 0..=ITEMS_PER_PASS + 1 {
			let note = String::from("n") + &note.to_string();
			if note == "n0" {
				sqlx::query("DELETE FROM voice_note WHERE note_id = 'n0'").execute(&pool).await.unwrap();
			} else {
				voice_repo::set_aside::set_aside(&mut pool.acquire().await.unwrap(), OWNER, &note, "then", "now")
					.await
					.unwrap();
			}
		}
		spoken(&pool, "kept", "practice").await;
		*fake.puts_fail.lock().unwrap() = false;
		fake.puts.lock().unwrap().clear();
		pass(&pool, &fake).await.unwrap();
		while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/spoken/items/spoken-kept-1.json"]);
	}

	/// A word said earlier that reaches home late, after one said later, moves
	/// nothing: not what is filed, what waits nor what is taken back.
	#[tokio::test]
	async fn an_earlier_word_that_comes_late_moves_nothing() {
		use voice_repo::spoken::SaidAbout::{App, This};
		for (last, late, words) in [(App, This, 1), (This, App, 0)] {
			let (pool, fake) = (pool().await, Fake::default());
			spoken(&pool, "n", "clock").await;
			say(&pool, "n", last, "2027-01-04T10:02:00.000Z", "now").await;
			say(&pool, "n", late, "2027-01-04T10:01:00.000Z", "later").await;
			while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
			assert_eq!((words_put(&fake), fake.puts.lock().unwrap().len()), (words, words));
		}
		// The same once the first word's file went: one begun in Jobs isn't told
		// the earlier word, and one of Clock's is taken back for the later.
		for (of_ref, later, late, puts) in [("jobs", App, This, 1), ("clock", This, App, 2)] {
			let (pool, fake) = (pool().await, Fake::default());
			spoken(&pool, "n", of_ref).await;
			say(&pool, "n", App, "2027-01-04T10:01:00.000Z", "now").await;
			while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
			say(&pool, "n", later, "2027-01-04T10:03:00.000Z", "now").await;
			say(&pool, "n", late, "2027-01-04T10:02:00.000Z", "later").await;
			while pass(&pool, &fake).await.unwrap() != Outcome::default() {}
			assert_eq!((words_put(&fake), fake.puts.lock().unwrap().len()), (1, puts), "{of_ref}");
			let waiting = mailbox_repo::unfiled_transcripts(&mut pool.acquire().await.unwrap(), OWNER, 9).await.unwrap();
			assert!(waiting.is_empty(), "{of_ref}: no pass lists it again");
		}
	}

	/// HEARD1 (paulgsc/server#908): a Rust Rounds take every attempt failed on,
	/// or one home found silent,
	/// is filed with no text, no words and no language beside its `failed`
	/// verdict, so the week's routine stops waiting for it; a failure a model
	/// then outlived by hearing the note is not.
	#[tokio::test]
	async fn a_rust_rounds_take_home_could_not_hear_or_found_silent_is_filed() {
		let (pool, fake) = (pool().await, Fake::default());
		for (note, of, of_ref) in [
			("qm311", "rust-round", "2026-w46:QM-311"),
			("thought", "soundbite", "direct"),
			("qm312", "rust-round", "2026-w46:QM-312"),
		] {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, ?3, ?4, '2026-11-12T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			)
			.bind(OWNER)
			.bind(note)
			.bind(of)
			.bind(of_ref)
			.execute(&pool)
			.await
			.unwrap();
			for attempt in 1..=3 {
				sqlx::query(
					"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, took_ms, heard_at)
					 VALUES (?1, ?2, 'ggml-small-q5_1.bin', 'whisper.cpp', ?3, 'deadline', 600000, '2026-11-14T20:3' || ?3 || ':00.000Z')",
				)
				.bind(OWNER)
				.bind(note)
				.bind(attempt)
				.execute(&pool)
				.await
				.unwrap();
			}
			sqlx::query(
				"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at)
				 VALUES (?1, ?2, 'ggml-small-q5_1.bin', 3, 'heard-1', 'failed', 'deadline', 'now')",
			)
			.bind(OWNER)
			.bind(note)
			.execute(&pool)
			.await
			.unwrap();
		}
		// A better model heard QM-312 after all: its failure is not filed.
		heard(&pool, "qm312", "ggml-medium.bin", "an immutable borrow").await;
		// QM-313 was silent: filed as nothing said, so the week stops waiting.
		for statement in [
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'qm313', 'rust-round', '2026-w46:QM-313', '2026-11-12T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
			 VALUES (?1, 'qm313', 'ggml-small-q5_1.bin', 'whisper.cpp', 1, 'silent', 4000, 10, '2026-11-14T20:40:00.000Z')",
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at)
			 VALUES (?1, 'qm313', 'ggml-small-q5_1.bin', 1, 'heard-1', 'nothing_said', '', 'now')",
		] {
			sqlx::query(statement).bind(OWNER).execute(&pool).await.unwrap();
		}

		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!(outcome.filed, 3, "QM-311's failure, QM-312's hearing and QM-313's silence");
		let puts = fake.puts.lock().unwrap().clone();
		assert!(puts.contains(&String::from("/v1/transcript/items/transcript-qm311-1.json")), "{puts:?}");
		assert!(
			!puts.iter().any(|put| put.contains("thought")),
			"no routine reads a soundbite from before Speak, so its failure stays home: {puts:?}"
		);
		let at = puts.iter().position(|put| put.contains("qm311")).unwrap();
		let body: serde_json::Value = serde_json::from_str(&fake.put_bodies.lock().unwrap()[at]).unwrap();
		assert_eq!(
			body,
			serde_json::json!({
				"schema": "some-ui.voice-transcript/1",
				"note": "qm311",
				"of": "rust-round",
				"ref": "2026-w46:QM-311",
				"at": "2026-11-12T10:00:00.000Z",
				"text": "",
				"language": null,
				"model": "ggml-small-q5_1.bin",
				"heardAt": "2026-11-14T20:33:00.000Z",
				"words": [],
				"verdict": { "kind": "failed", "reasons": ["deadline"], "rule": "heard-1", "signals": null },
			})
		);
		let at = puts.iter().position(|put| put.contains("qm313")).unwrap();
		let silent: serde_json::Value = serde_json::from_str(&fake.put_bodies.lock().unwrap()[at]).unwrap();
		assert_eq!(
			(&silent["text"], &silent["language"], &silent["words"]),
			(&serde_json::json!(""), &serde_json::Value::Null, &serde_json::json!([]))
		);
		assert_eq!(silent["verdict"]["kind"], "nothing_said");
		assert_eq!(pass(&pool, &fake).await.unwrap().filed, 0, "filed once");
	}

	/// paulgsc/server#913: a Rust Rounds take heard as white space alone,
	/// judged nothing said, is filed shaped as a silence; one judged on its
	/// signals before that is not filed as heard.
	#[tokio::test]
	async fn a_rust_rounds_take_heard_as_blank_text_is_filed_as_a_silence() {
		let (pool, fake) = (pool().await, Fake::default());
		for statement in [
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'qm314', 'rust-round', '2026-w46:QM-314', '2026-11-12T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, 'qm314', 'ggml-small-q5_1.bin', 'whisper.cpp', 1, 'heard', 'en', 0.5, 4000, ' \u{a0}\n\u{3000}', 10, '2026-11-14T20:41:00.000Z')",
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at)
			 VALUES (?1, 'qm314', 'ggml-small-q5_1.bin', 1, 'heard-1', 'nothing_said', '', 'now')",
			"INSERT INTO voice_transcript_word (subject_id, note_id, model, word_index, text, start_ms, end_ms)
			 VALUES (?1, 'qm314', 'ggml-small-q5_1.bin', 0, ' ', 0, 10)",
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'qm315', 'rust-round', '2026-w46:QM-315', '2026-11-12T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, 'qm315', 'ggml-small-q5_1.bin', 'whisper.cpp', 1, 'heard', 'en', 0.5, 4000, '\u{a0}', 10, '2026-11-14T20:42:00.000Z')",
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at)
			 VALUES (?1, 'qm315', 'ggml-small-q5_1.bin', 1, 'heard-1', 'heard', '', 4000, 'now')",
		] {
			sqlx::query(statement).bind(OWNER).execute(&pool).await.unwrap();
		}
		assert_eq!(pass(&pool, &fake).await.unwrap().filed, 1, "QM-314 alone");
		let puts = fake.puts.lock().unwrap().clone();
		assert_eq!(puts, [String::from("/v1/transcript/items/transcript-qm314-1.json")]);
		let blank: serde_json::Value = serde_json::from_str(&fake.put_bodies.lock().unwrap()[0]).unwrap();
		assert_eq!(
			(&blank["text"], &blank["language"], &blank["words"], &blank["verdict"]["kind"]),
			(&serde_json::json!(""), &serde_json::Value::Null, &serde_json::json!([]), &serde_json::json!("nothing_said")),
			"shaped as a silence"
		);
		assert_eq!(pass(&pool, &fake).await.unwrap().filed, 0, "filed once");
	}

	/// paulgsc/server#1669: a note of any kind a routine reads is answered once
	/// home is done with it, heard or not, so none is waited on for good; one
	/// home may try again is not, nor one of a kind no routine reads. A silence
	/// kept before verdicts were (`old`) is answered too, with none stored.
	#[tokio::test]
	async fn a_note_of_every_kind_a_routine_reads_is_answered_though_nothing_was_heard() {
		const READ: [&str; 7] = ["reflection", "jobs", "scene", "studio", "rust-round", "interview", "quickfire"];
		let (pool, fake) = (pool().await, Fake::default());
		for of in READ.into_iter().chain(["soundbite", "lens", "leetype", "jobs-answer"]) {
			for (how, outcome, verdict) in [
				("silent", "silent", Some("nothing_said")),
				("old", "silent", None),
				("failed", "failed", Some("failed")),
				("trying", "failed", None),
			] {
				let note = [of, "-", how].concat();
				sqlx::query(
					"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
					 VALUES (?1, ?2, ?3, 'r', '2026-12-19T23:00:16.000Z', 'audio/webm', 1, 's', 'now')",
				)
				.bind(OWNER)
				.bind(&note)
				.bind(of)
				.execute(&pool)
				.await
				.unwrap();
				sqlx::query(
					"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
					 VALUES (?1, ?2, 'ggml-small-q5_1.bin', 'whisper.cpp', 1, ?3, CASE WHEN ?3 = 'silent' THEN 4000 END, 10, '2026-12-19T23:05:00.000Z')",
				)
				.bind(OWNER)
				.bind(&note)
				.bind(outcome)
				.execute(&pool)
				.await
				.unwrap();
				if let Some(verdict) = verdict {
					sqlx::query(
						"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at)
						 VALUES (?1, ?2, 'ggml-small-q5_1.bin', 1, 'heard-1', ?3, '', 'now')",
					)
					.bind(OWNER)
					.bind(&note)
					.bind(verdict)
					.execute(&pool)
					.await
					.unwrap();
				}
			}
		}
		while pass(&pool, &fake).await.unwrap().filed > 0 {}
		let mut answered: Vec<(String, String)> = fake
			.put_bodies
			.lock()
			.unwrap()
			.iter()
			.map(|body| serde_json::from_str::<serde_json::Value>(body).unwrap())
			.map(|body| {
				assert_eq!(
					(&body["text"], &body["language"], &body["words"]),
					(&serde_json::json!(""), &serde_json::Value::Null, &serde_json::json!([]))
				);
				(body["note"].as_str().unwrap().to_owned(), body["verdict"]["kind"].as_str().unwrap().to_owned())
			})
			.collect();
		answered.sort();
		let mut expected: Vec<(String, String)> = READ
			.iter()
			.flat_map(|of| [("-silent", "nothing_said"), ("-old", "nothing_said"), ("-failed", "failed")].map(|(how, kind)| ([of, how].concat(), kind.to_owned())))
			.collect();
		expected.sort();
		assert_eq!(answered, expected);
		let judged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_transcript_verdict WHERE note_id LIKE '%-old'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(judged, 0, "a silence from before verdicts were is answered, and asks nothing new of the owner");
	}

	/// HEARD1, the interview arm: an interview take home found silent, and
	/// one every attempt failed on, are filed under their verbatim model's
	/// key with no text beside their verdict, as a Rust Rounds take's are.
	#[tokio::test]
	async fn an_interview_take_home_could_not_hear_or_found_silent_is_filed() {
		const VERBATIM: &str = "ggml-small-q5_1.bin+verbatim-1";
		let (pool, fake) = (pool().await, Fake::default());
		for (note, outcome, attempts, verdict, reason) in [("quiet", "silent", 1, "nothing_said", ""), ("lost", "deadline", 3, "failed", "deadline")] {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, 'interview', '2026-w47:about-you', '2026-11-20T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			)
			.bind(OWNER)
			.bind(note)
			.execute(&pool)
			.await
			.unwrap();
			for attempt in 1..=attempts {
				sqlx::query(
					"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
					 VALUES (?1, ?2, ?3, 'whisper.cpp', ?4, ?5, CASE WHEN ?5 = 'silent' THEN 4000 END, 10, '2026-11-20T10:0' || ?4 || ':00.000Z')",
				)
				.bind(OWNER)
				.bind(note)
				.bind(VERBATIM)
				.bind(attempt)
				.bind(outcome)
				.execute(&pool)
				.await
				.unwrap();
			}
			sqlx::query(
				"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at)
				 VALUES (?1, ?2, ?3, ?4, 'heard-1', ?5, ?6, 'now')",
			)
			.bind(OWNER)
			.bind(note)
			.bind(VERBATIM)
			.bind(attempts)
			.bind(verdict)
			.bind(reason)
			.execute(&pool)
			.await
			.unwrap();
		}

		assert_eq!(pass(&pool, &fake).await.unwrap().filed, 2);
		let puts = fake.puts.lock().unwrap().clone();
		let bodies = fake.put_bodies.lock().unwrap().clone();
		for (note, verdict) in [("quiet", "nothing_said"), ("lost", "failed")] {
			let at = puts.iter().position(|put| put.contains(note)).unwrap();
			let body: serde_json::Value = serde_json::from_str(&bodies[at]).unwrap();
			assert_eq!(
				(&body["of"], &body["model"], &body["text"]),
				(&serde_json::json!("interview"), &serde_json::json!(VERBATIM), &serde_json::json!(""))
			);
			assert_eq!((&body["language"], &body["words"]), (&serde_json::Value::Null, &serde_json::json!([])));
			assert_eq!(body["verdict"]["kind"], verdict, "{note}");
		}
	}

	/// HEARD1: a Rust Rounds take one model heard words in and another found
	/// silent is filed as heard only, so its silence is never numbered above,
	/// and buries, the words, whether the silence was judged or kept before
	/// verdicts were (#1669).
	#[tokio::test]
	async fn a_silence_never_buries_words_heard() {
		let (pool, fake) = (pool().await, Fake::default());
		// Each was heard by one model and found silent by another, QM-315's
		// silence before verdicts were: neither silence is filed.
		for note in ["qm314", "qm315"] {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, 'rust-round', '2026-w46:' || upper(?2), '2026-11-12T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			)
			.bind(OWNER)
			.bind(note)
			.execute(&pool)
			.await
			.unwrap();
		}
		heard(&pool, "qm314", "ggml-medium.bin", "a borrow checker").await;
		heard(&pool, "qm315", "ggml-medium.bin", "a lifetime").await;
		for (note, judged) in [("qm314", true), ("qm315", false)] {
			sqlx::query(
				"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
				 VALUES (?1, ?2, 'ggml-small-q5_1.bin', 'whisper.cpp', 1, 'silent', 4000, 10, '2026-11-14T21:00:00.000Z')",
			)
			.bind(OWNER)
			.bind(note)
			.execute(&pool)
			.await
			.unwrap();
			if judged {
				sqlx::query(
					"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at)
					 VALUES (?1, ?2, 'ggml-small-q5_1.bin', 1, 'heard-1', 'nothing_said', '', 'now')",
				)
				.bind(OWNER)
				.bind(note)
				.execute(&pool)
				.await
				.unwrap();
			}
		}

		assert_eq!(pass(&pool, &fake).await.unwrap().filed, 2, "each one's words, and nothing else");
		assert_eq!(
			*fake.puts.lock().unwrap(),
			["/v1/transcript/items/transcript-qm314-1.json", "/v1/transcript/items/transcript-qm315-1.json"]
		);
		for body in fake.put_bodies.lock().unwrap().iter() {
			assert_ne!(serde_json::from_str::<serde_json::Value>(body).unwrap()["text"], "");
		}
	}

	/// A note id may hold a `:` (`voice_repo::is_name`), and the mailbox's
	/// transcript names allow one: its transcript is handed, not refused.
	#[tokio::test]
	async fn a_transcript_of_a_note_whose_id_holds_a_colon_is_handed_over() {
		let (pool, fake) = (pool().await, Fake::default());
		heard(&pool, "note:1", "ggml-small-q5_1.bin", "하나").await;
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["added"]);
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/transcript/items/transcript-note:1-1.json"]);
	}

	/// D3 (paulgsc/some-ui epic #2368): a mark that lands between the read
	/// of what waits to be filed and the write that files it is seen in the
	/// write's transaction, and nothing is filed or handed.
	#[tokio::test]
	async fn a_note_set_aside_after_it_was_read_is_not_filed() {
		let (pool, fake) = (pool().await, Fake::default());
		heard(&pool, "n1", "ggml-small-q5_1.bin", "하나").await;
		let waiting = mailbox_repo::unfiled_transcripts(&mut pool.acquire().await.unwrap(), OWNER, 10).await.unwrap();
		assert_eq!(waiting.len(), 1);
		sqlx::query("INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, 'n1', 'then', 'now')")
			.bind(OWNER)
			.execute(&pool)
			.await
			.unwrap();
		let filed = file_transcript(&pool, &DeletionLock::default(), OWNER, &waiting[0], "2026-10-25T04:00:00.000Z")
			.await
			.unwrap();
		assert_eq!(filed, None);
		assert!(outgoing_transcripts(&pool).await.is_empty());
		let numbered: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_transcript").fetch_one(&pool).await.unwrap();
		assert_eq!(numbered, 0, "no number taken either");
		let later = pass(&pool, &fake).await.unwrap();
		assert_eq!((later.filed, later.handed), (0, Vec::<&str>::new()), "and no later pass files it");
		assert!(!fake.puts.lock().unwrap().iter().any(|put| put.contains("/transcript/")), "nor hands it");
	}

	/// MD3 (paulgsc/some-ui#2477): a note deleted for good between the read
	/// of what waits to be filed and the write that files it is seen in the
	/// write's transaction, so the words the owner deleted never leave home.
	#[tokio::test]
	async fn a_note_deleted_after_it_was_read_is_not_filed() {
		let pool = pool().await;
		heard(&pool, "n1", "ggml-small-q5_1.bin", "하나").await;
		let waiting = mailbox_repo::unfiled_transcripts(&mut pool.acquire().await.unwrap(), OWNER, 10).await.unwrap();
		assert_eq!(waiting.len(), 1);
		for table in ["voice_transcript_word", "voice_transcript", "voice_note_audio", "voice_note"] {
			// Safe: `table` is from the list above.
			sqlx::query(sqlx::AssertSqlSafe(String::from("DELETE FROM ") + table + " WHERE subject_id = ?1 AND note_id = 'n1'"))
				.bind(OWNER)
				.execute(&pool)
				.await
				.unwrap();
		}
		let filed = file_transcript(&pool, &DeletionLock::default(), OWNER, &waiting[0], "2026-10-25T04:00:00.000Z")
			.await
			.unwrap();
		assert_eq!(filed, None);
		assert!(outgoing_transcripts(&pool).await.is_empty());
	}

	/// A Studio take recorded for `ep05:s1:<n>`.
	async fn studio_take_on_conveyor(pool: &SqlitePool, note: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'studio', 'ep05:s1:' || ?2, '2026-11-13T08:00:00.000Z', 'audio/webm', 1, 's', 'now')",
		)
		.bind(OWNER)
		.bind(note)
		.execute(pool)
		.await
		.unwrap();
	}

	/// The owner's move `seq` of take `note`, as `POST /voice-notes/:id/station`
	/// stores one.
	async fn moved(pool: &SqlitePool, note: &str, (seq, from, to): (i64, &str, &str), labels: Option<&str>, comment: Option<&str>) {
		let at = String::from("2026-11-13T09:0") + &seq.to_string() + ":00.000Z";
		sqlx::query(
			"INSERT INTO studio_take_move (subject_id, note_id, seq, from_station, to_station, moved_at, labels, comment, issue, stored_at)
			 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?6)",
		)
		.bind(OWNER)
		.bind(note)
		.bind(seq)
		.bind(from)
		.bind(to)
		.bind(at)
		.bind(labels)
		.bind(comment)
		.execute(pool)
		.await
		.unwrap();
	}

	/// What home heard in take `note`, by `model`, at `heard_at`.
	async fn take_heard(pool: &SqlitePool, note: &str, model: &str, text: &str, heard_at: &str) {
		sqlx::query(
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, ?2, ?3, 'whisper.cpp', 1, 'heard', 'en', 0.9, 1000, ?4, 10, ?5)",
		)
		.bind(OWNER)
		.bind(note)
		.bind(model)
		.bind(text)
		.bind(heard_at)
		.execute(pool)
		.await
		.unwrap();
	}

	async fn outgoing_pickups(pool: &SqlitePool) -> Vec<(String, String)> {
		sqlx::query_as::<_, (String, Vec<u8>)>("SELECT name, body FROM mailbox_outgoing WHERE folder = 'pickup' ORDER BY rowid")
			.fetch_all(pool)
			.await
			.unwrap()
			.into_iter()
			.map(|(name, body)| (name, String::from_utf8(body).unwrap()))
			.collect()
	}

	/// CONVEYOR3 (paulgsc/some-ui#2875): a take the owner moved to ready for
	/// pickup is filed once home has heard it, with its labels and what was
	/// heard, never the move's comment ("labels go, the per-move comment
	/// stays home", C296). Its bytes are the pickup's for good: a later
	/// transcript changes nothing, and a hand that never reached the mailbox
	/// hands the same bytes again. A take moved on and back is filed anew,
	/// under its new ready move's number.
	#[tokio::test]
	async fn a_take_ready_for_pickup_is_filed_once_heard_with_its_labels_and_never_its_comment() {
		let (pool, fake) = (pool().await, Fake::default());
		studio_take_on_conveyor(&pool, "t1").await;
		moved(&pool, "t1", (1, "in-the-oven", "cooking"), Some(r#"["hook","intro"]"#), Some("keep this one home")).await;
		moved(&pool, "t1", (2, "cooking", "ready-for-pickup"), None, Some("still home")).await;
		// Cooking, or ready but unheard: no pickup.
		studio_take_on_conveyor(&pool, "t2").await;
		moved(&pool, "t2", (1, "in-the-oven", "cooking"), None, None).await;
		take_heard(&pool, "t2", "ggml-small.bin", "not ready", "2026-11-13T09:10:00.000Z").await;

		*fake.puts_fail.lock().unwrap() = true;
		let unheard = pass(&pool, &fake).await;
		assert!(outgoing_pickups(&pool).await.is_empty(), "{unheard:?}");

		take_heard(&pool, "t1", "ggml-small.bin", "the opener, said once", "2026-11-13T09:20:00.000Z").await;
		assert!(pass(&pool, &fake).await.is_err(), "the mailbox is not reached");
		let filed = outgoing_pickups(&pool).await;
		let expected = serde_json::json!({
			"schema": "some-ui.take-pickup/1",
			"note": "t1",
			"ref": "ep05:s1:t1",
			"heard": "the opener, said once",
			"verdict": null,
			"labels": ["hook", "intro"],
			"readyAt": "2026-11-13T09:02:00.000Z",
			"seq": 2,
		});
		assert_eq!(filed.len(), 1);
		assert_eq!(filed[0].0, "pickup-t1-2.json");
		assert_eq!(serde_json::from_str::<serde_json::Value>(&filed[0].1).unwrap(), expected);
		assert!(!filed[0].1.contains("comment") && !filed[0].1.contains("home"), "no comment leaves home: {}", filed[0].1);

		// A better model's transcript after filing changes no byte.
		take_heard(&pool, "t1", "ggml-large.bin", "something else", "2026-11-13T09:30:00.000Z").await;
		*fake.puts_fail.lock().unwrap() = false;
		pass(&pool, &fake).await.unwrap();
		assert_eq!(outgoing_pickups(&pool).await, filed);
		let handed: Vec<(String, String)> = fake
			.puts
			.lock()
			.unwrap()
			.iter()
			.zip(fake.put_bodies.lock().unwrap().iter())
			.filter(|(path, _)| path.starts_with("/v1/pickup/items/"))
			.map(|(path, body)| (path.clone(), body.clone()))
			.collect();
		assert_eq!(handed, [(String::from("/v1/pickup/items/pickup-t1-2.json"), filed[0].1.clone())]);
		pass(&pool, &fake).await.unwrap();
		assert_eq!(fake.puts.lock().unwrap().iter().filter(|path| path.starts_with("/v1/pickup/")).count(), 1, "handed once");

		// Canned and ready again: a new pickup under the new move's number,
		// with the labels it carries then, and the newest transcript.
		moved(&pool, "t1", (3, "ready-for-pickup", "canned"), Some("[]"), None).await;
		moved(&pool, "t1", (4, "canned", "ready-for-pickup"), None, None).await;
		pass(&pool, &fake).await.unwrap();
		let filed = outgoing_pickups(&pool).await;
		assert_eq!(filed.len(), 2);
		assert_eq!(filed[1].0, "pickup-t1-4.json");
		let again: serde_json::Value = serde_json::from_str(&filed[1].1).unwrap();
		assert_eq!(
			(&again["labels"], &again["heard"], &again["seq"]),
			(&serde_json::json!([]), &serde_json::json!("something else"), &serde_json::json!(4))
		);
		// Deleted for good from My data, its receipt says the words it carries
		// stayed in the mailbox's copy.
		let mut conn = pool.acquire().await.unwrap();
		let deleted = voice_repo::delete::delete(&mut conn, OWNER, "t1", voice_repo::delete::SWITCHED_ON, "2026-11-13T11:00:00.000Z")
			.await
			.unwrap();
		let voice_repo::delete::Deleted::Gone(receipt) = deleted else {
			panic!("the take is gone");
		};
		assert_eq!(receipt.stayed, [voice_repo::delete::MAILBOX_COPY]);
	}

	/// A take let go of, or named as an idea's answer, is off the conveyor
	/// (docs/conveyor.md invariant 3): no pickup is filed for it.
	#[tokio::test]
	async fn a_take_off_the_conveyor_is_never_filed_for_pickup() {
		let (pool, fake) = (pool().await, Fake::default());
		for note in ["let-go", "answer"] {
			studio_take_on_conveyor(&pool, note).await;
			moved(&pool, note, (1, "in-the-oven", "ready-for-pickup"), None, None).await;
			take_heard(&pool, note, "ggml-small.bin", "words", "2026-11-13T09:20:00.000Z").await;
		}
		sqlx::query("INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, 'let-go', 'now', 'now')")
			.bind(OWNER)
			.execute(&pool)
			.await
			.unwrap();
		sqlx::query("INSERT INTO idea_answer (subject_id, idea_id, revision, question, note_id) VALUES (?1, 'i1', 1, 'q1', 'answer')")
			.bind(OWNER)
			.execute(&pool)
			.await
			.unwrap();
		pass(&pool, &fake).await.unwrap();
		assert!(outgoing_pickups(&pool).await.is_empty());
	}

	/// A take moved on between the read that found it due and the transaction
	/// that files, files nothing; and a hearing of whitespace alone, Unicode's
	/// included, is never due, so the filer never passes it over pass after
	/// pass.
	#[tokio::test]
	async fn a_take_moved_since_it_was_read_or_heard_as_blank_is_not_filed() {
		let (pool, fake) = (pool().await, Fake::default());
		studio_take_on_conveyor(&pool, "t1").await;
		moved(&pool, "t1", (1, "in-the-oven", "ready-for-pickup"), None, None).await;
		take_heard(&pool, "t1", "ggml-small.bin", "words", "2026-11-13T09:20:00.000Z").await;
		let due = mailbox_repo::unfiled_pickups(&mut pool.acquire().await.unwrap(), OWNER, 20).await.unwrap();
		assert_eq!(due.len(), 1);
		moved(&pool, "t1", (2, "ready-for-pickup", "cooking"), None, None).await;
		let filed = file_pickup(&pool, &DeletionLock::default(), OWNER, &due[0], "2026-11-13T10:00:00.000Z").await.unwrap();
		assert_eq!(filed, None);
		assert!(outgoing_pickups(&pool).await.is_empty());

		studio_take_on_conveyor(&pool, "t2").await;
		moved(&pool, "t2", (1, "in-the-oven", "ready-for-pickup"), None, None).await;
		take_heard(&pool, "t2", "ggml-small.bin", " \n\t\u{b}\u{c}\u{a0}\u{3000} ", "2026-11-13T09:20:00.000Z").await;
		assert!(mailbox_repo::unfiled_pickups(&mut pool.acquire().await.unwrap(), OWNER, 20).await.unwrap().is_empty());
		let outcome = pass(&pool, &fake).await.unwrap();
		assert!(!outcome.more);
		assert!(outgoing_pickups(&pool).await.is_empty());
	}

	async fn take_now(pool: &SqlitePool, note: &str) -> (i64, String, Option<String>, String) {
		sqlx::query_as("SELECT seq, to_station, issue, moved_at FROM studio_take_move WHERE subject_id = ?1 AND note_id = ?2 ORDER BY seq DESC LIMIT 1")
			.bind(OWNER)
			.bind(note)
			.fetch_one(pool)
			.await
			.unwrap()
	}

	fn picked(note: &str, seq: i64, issue: &str) -> (String, String) {
		(
			mailbox_repo::picked_name(note, seq),
			serde_json::json!({ "schema": "some-ui.take-picked/1", "note": note, "seq": seq, "issue": issue }).to_string(),
		)
	}

	/// CONVEYOR3: the routine's answer names the ready move by its number,
	/// never by a clock (docs/conveyor.md invariant 2). Home moves the take
	/// to picked up with its issue, at home's clock, only while that move is
	/// still the take's newest; a take the owner moved on stays where the
	/// owner put it. An answer that does not read, or names another file than
	/// its own, is kept and moves nothing.
	#[tokio::test]
	async fn an_answered_pickup_moves_its_take_only_from_the_ready_move_it_names() {
		let (pool, fake) = (pool().await, Fake::default());
		for note in ["t1", "t2", "t3"] {
			studio_take_on_conveyor(&pool, note).await;
			moved(&pool, note, (1, "in-the-oven", "cooking"), None, None).await;
			moved(&pool, note, (2, "cooking", "ready-for-pickup"), None, None).await;
		}
		moved(&pool, "t2", (3, "ready-for-pickup", "cooking"), None, None).await;

		let (name, body) = picked("t1", 1, "paulgsc/some-ui#3001");
		fake.add_picked(1, &name, &body);
		let (name, body) = picked("t2", 2, "paulgsc/some-ui#3002");
		fake.add_picked(2, &name, &body);
		let (_, body) = picked("t3", 2, "paulgsc/some-ui#3003");
		fake.add_picked(3, "picked-t3-9.json", &body);
		let (name, body) = picked("t3", 2, "not an issue");
		fake.add_picked(4, &name.replace(".json", "-x.json"), &body);
		let outcome = pass_at(&pool, &fake, "2026-11-13T10:00:00.000Z").await.unwrap();
		assert_eq!(outcome.kept, 4, "each answer is kept as read");
		assert_eq!(take_now(&pool, "t1").await.1, "ready-for-pickup", "named move 1, not its newest");
		assert_eq!(take_now(&pool, "t2").await.1, "cooking", "the owner moved it on");
		assert_eq!(take_now(&pool, "t3").await.1, "ready-for-pickup", "an answer under another name moves nothing");

		let (name, body) = picked("t1", 2, "paulgsc/some-ui#3001");
		fake.add_picked(5, &name, &body);
		let (name, body) = picked("t3", 2, "paulgsc/some-ui#3003");
		fake.add_picked(6, &name, &body);
		let outcome = pass_at(&pool, &fake, "2026-11-13T10:15:00.000Z").await.unwrap();
		assert_eq!(outcome.kept, 2);
		assert_eq!(
			take_now(&pool, "t1").await,
			(
				3,
				String::from("picked-up"),
				Some(String::from("paulgsc/some-ui#3001")),
				String::from("2026-11-13T10:15:00.000Z")
			)
		);
		assert_eq!(take_now(&pool, "t3").await.0, 3);
		// Read again, it is held: nothing more moves.
		pass_at(&pool, &fake, "2026-11-13T10:30:00.000Z").await.unwrap();
		assert_eq!(take_now(&pool, "t1").await.0, 3);
	}

	const APPLIED: &str = "bluesight|data analyst|remote";

	/// An application the owner holds: the phone sent home the pick taken.
	async fn taken(pool: &SqlitePool, id: &str, fingerprint: &str) {
		let event = serde_json::json!({
			"id": id, "at": "2026-12-01T16:00:00.000Z", "type": "taken",
			"day": "2026-12-01", "pickId": "blu-7f2a", "fingerprint": fingerprint
		});
		let mut conn = pool.acquire().await.unwrap();
		jobs_repo::put_event(&mut conn, jobs_repo::Writer::Phone, OWNER, id, event.to_string().as_bytes(), "2026-12-01T16:00:01.000Z")
			.await
			.unwrap();
	}

	fn mail_outcome(id: &str, fingerprint: &str, event: &str) -> (String, String) {
		(
			String::from("outcome-") + id + ".json",
			serde_json::json!({
				"schema": "some-ui.job-outcome/1", "id": id, "fingerprint": fingerprint, "outcome": event,
				"on": "2026-12-08", "sent": "2026-12-08T14:00:00Z", "note": "Screening call offered"
			})
			.to_string(),
		)
	}

	async fn outcomes(pool: &SqlitePool) -> Vec<(String, String)> {
		sqlx::query_as("SELECT event_id, body FROM jobs_event WHERE subject_id = ?1 AND json_extract(body, '$.type') = 'outcome' ORDER BY rowid")
			.bind(OWNER)
			.fetch_all(pool)
			.await
			.unwrap()
	}

	/// The owner's C1896: how many replies the mail check read, each of which
	/// may be a rejection, shows in no count and no log line, though the
	/// mailbox rings for each. That any still waits on its application does,
	/// yes or no: a third of them wait until it arrives in mail, and a third
	/// until it is home and a later process sweeps them.
	#[tokio::test]
	async fn one_reply_read_in_mail_or_many_leave_the_same_counts_and_lines() {
		use crate::mailbox::bell::Cause;
		use metrics_util::debugging::{DebugValue, DebuggingRecorder};
		let mut said = Vec::new();
		for replies in [1, 4] {
			let recorder = DebuggingRecorder::new();
			let snapshotter = recorder.snapshotter();
			let _recorder = metrics::set_default_local_recorder(&recorder);
			let (captured, _guard) = crate::privacy::capture();
			let (pool, fake) = (pool().await, Fake::default());
			taken(&pool, "e-1", APPLIED).await;
			crate::metrics::mailbox::record_bell_started();
			let told = |cause: Cause, passed: Result<Outcome, super::PassError>| {
				crate::metrics::mailbox::record_pass_cause(cause);
				crate::metrics::mailbox::record_pass(passed.as_ref().unwrap(), &[]);
				crate::mailbox::log_pass(&passed, cause);
			};
			fake.add_run(1, "run-jobs-20261208T145207Z.json", r#"{"schema":"some-ui.routine-run/1"}"#);
			crate::metrics::mailbox::record_ring("run");
			told(Cause::Ring, pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await);
			let elsewhere = "acme|sw-0002|remote";
			for reply in 1..=replies {
				for (n, fingerprint) in [(0, APPLIED), (1, elsewhere), (2, INDEED)] {
					let (name, body) = mail_outcome(&(String::from("mail-") + &(3 * reply + n).to_string()), fingerprint, "rejected");
					fake.add_outcome(3 * reply + n, &name, &body);
					crate::metrics::mailbox::record_ring("outcome");
				}
			}
			told(Cause::Timer, pass_at(&pool, &fake, "2026-12-08T15:15:00.000Z").await);
			let (name, body) = mail_application("mail-1", INDEED);
			fake.add_outcome(50, &name, &body);
			crate::metrics::mailbox::record_ring("outcome");
			told(Cause::Timer, pass_at(&pool, &fake, "2026-12-08T15:30:00.000Z").await);
			let (deletion, later) = (DeletionLock::default(), || String::from("2026-12-08T16:00:00.000Z"));
			let swept = || super::record_waiting_outcomes(&pool, OWNER, &deletion, &later);
			assert!(swept().await.unwrap(), "each waits on its application");
			taken(&pool, "e-2", elsewhere).await;
			assert!(swept().await.unwrap(), "and is recorded once that is home");
			assert_eq!(i64::try_from(outcomes(&pool).await.len()).unwrap(), 3 * replies);
			let counts = snapshotter.snapshot().into_vec().into_iter().filter_map(|(key, _, _, value)| match value {
				DebugValue::Counter(count) => Some((key.key().to_string(), count)),
				_ => None,
			});
			let mut counts: Vec<(String, u64)> = counts.collect();
			counts.sort();
			said.push((counts, captured.lines()));
		}
		let [(one, one_lines), (many, many_lines)] = said.as_slice() else { panic!() };
		assert_eq!(one, many);
		let run_ring = String::from("Key(mailbox_bell_rings_total, [folder = run])");
		assert!(one.contains(&(run_ring, 1)), "another folder's ring: {one:?}");
		assert_eq!(one_lines, many_lines);
		assert!(one.contains(&(String::from("Key(mailbox_poll_items_kept_total)"), 1)), "the digest's alone: {one:?}");
		for lines in [one_lines, many_lines] {
			let swept: Vec<&str> = lines
				.iter()
				.map(String::as_str)
				.filter(|line| line.starts_with("recorded=") || line.starts_with("waiting="))
				.collect();
			assert_eq!(swept, ["recorded=false", "waiting=true", "recorded=true", "waiting=false"]);
		}
	}

	/// A check that read many replies has them all taken by the one pass they
	/// share: none waits for a second, past MI4's 20 minutes.
	#[tokio::test]
	async fn one_pass_takes_every_reply_a_check_read() {
		let (pool, fake) = (pool().await, Fake::default());
		taken(&pool, "e-1", APPLIED).await;
		let replies = i64::from(ITEMS_PER_PASS) * 2 + 5;
		for seq in 1..=replies {
			let (name, body) = mail_outcome(&(String::from("mail-") + &seq.to_string()), APPLIED, "rejected");
			fake.add_outcome(seq, &name, &body);
		}
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:15:00.000Z").await.unwrap();
		assert!(!outcome.more);
		assert_eq!(i64::try_from(outcomes(&pool).await.len()).unwrap(), replies);
	}

	/// paulgsc/some-ui#3789: an outcome the Jobs routine read in the owner's
	/// mail is kept and recorded as the Jobs record's `outcome` event, under
	/// its own id, which says it came from mail. Read again, or put again
	/// under a new number with the same bytes, it writes nothing more.
	#[tokio::test]
	async fn an_outcome_read_in_mail_is_recorded_once_as_the_records_outcome() {
		let (pool, fake) = (pool().await, Fake::default());
		taken(&pool, "e-1", APPLIED).await;
		let (name, body) = mail_outcome("mail-18c2a", APPLIED, "screen");
		fake.add_outcome(1, &name, &body);
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len()), (1, 0));
		let recorded = outcomes(&pool).await;
		assert_eq!(recorded.len(), 1);
		assert_eq!(recorded[0].0, "mail-18c2a");
		assert_eq!(
			serde_json::from_str::<serde_json::Value>(&recorded[0].1).unwrap(),
			serde_json::json!({
				"id": "mail-18c2a", "at": "2026-12-08T14:00:00Z", "type": "outcome", "fingerprint": APPLIED,
				"event": "screen", "on": "2026-12-08", "note": "Screening call offered", "source": "mail"
			}),
			"the phone's outcome event, field for field, from mail"
		);
		assert_eq!(held(&pool).await, std::slice::from_ref(&name));

		// Put again under a new number, it is held already: not even fetched.
		fake.add_outcome(2, &name, &body);
		fake.gets.lock().unwrap().clear();
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:15:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len()), (0, 0));
		assert!(fake.gets.lock().unwrap().is_empty());
		// Read by a home that no longer holds the file, the record holds the
		// event already, and writes nothing more.
		sqlx::query("DELETE FROM mailbox_item").execute(&pool).await.unwrap();
		let again = Fake::default();
		again.add_outcome(3, &name, &body);
		let outcome = pass_at(&pool, &again, "2026-12-08T15:30:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len()), (1, 0));
		assert_eq!(outcomes(&pool).await, recorded);
	}

	/// An outcome that is not an outcome read in mail under its own name is
	/// refused: neither kept nor recorded. One about a posting the owner
	/// holds no application for yet is kept and not recorded, never matched
	/// to another application, and no failure: the first pass of a later
	/// process records it once the phone has sent the pick taken home.
	#[tokio::test]
	async fn an_outcome_that_does_not_read_is_refused_and_one_with_no_application_waits_for_it() {
		let (pool, fake) = (pool().await, Fake::default());
		taken(&pool, "e-1", APPLIED).await;
		let (_, body) = mail_outcome("mail-1", APPLIED, "screen");
		fake.add_outcome(1, "outcome-mail-2.json", &body);
		let (name, mut body) = mail_outcome("mail-3", APPLIED, "screen");
		body = body.replace("\"note\"", "\"source\":\"mail\",\"note\"");
		fake.add_outcome(2, &name, &body);
		let (name, body) = mail_outcome("mail-4", APPLIED, "screen");
		fake.add_outcome(3, &name, &body.replace("some-ui.job-outcome/1", "some-ui.job-outcome/2"));
		let (name, body) = mail_outcome("mail-5", APPLIED, "ghosted");
		fake.add_outcome(4, &name, &body);
		let (waits, body) = mail_outcome("mail-6", "bluesight|data analyst|hybrid", "rejected");
		fake.add_outcome(5, &waits, &body);
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await.unwrap();
		assert_eq!(outcome.refused, ["not_an_outcome", "not_an_outcome", "not_an_outcome", "not_an_outcome"]);
		assert_eq!((outcome.kept, outcome.open_incoming), (1, 0), "kept, so the cursor moves on, and no failure is open");
		assert!(outcomes(&pool).await.is_empty(), "never matched to the remote posting's application");
		assert_eq!(held(&pool).await, std::slice::from_ref(&waits));

		// The phone sends the hybrid posting's pick taken. This process has
		// swept already: it waits for the next.
		taken(&pool, "e-2", "bluesight|data analyst|hybrid").await;
		pass_at(&pool, &fake, "2026-12-08T15:15:00.000Z").await.unwrap();
		assert!(outcomes(&pool).await.is_empty());
		let restarted = Fake::default();
		let outcome = pass_at(&pool, &restarted, "2026-12-08T15:30:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len()), (0, 0));
		let recorded = outcomes(&pool).await;
		assert_eq!(recorded.len(), 1);
		assert_eq!(recorded[0].0, "mail-6");
		assert!(recorded[0].1.contains("\"source\":\"mail\""));
		pass_at(&pool, &Fake::default(), "2026-12-08T15:45:00.000Z").await.unwrap();
		assert_eq!(outcomes(&pool).await, recorded, "recorded once");
	}

	/// The sweep records at most `ITEMS_PER_PASS` a pass, and asks for the
	/// next pass soon while more wait.
	#[tokio::test]
	async fn waiting_outcomes_are_recorded_a_batch_a_pass() {
		let (pool, fake) = (pool().await, Fake::default());
		for n in 0..21 {
			let (name, body) = mail_outcome(&(String::from("mail-") + &n.to_string()), APPLIED, "viewed");
			fake.add_outcome(n + 1, &name, &body);
		}
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await.unwrap();
		assert_eq!(outcome.kept, 21);
		assert!(outcomes(&pool).await.is_empty());
		taken(&pool, "e-1", APPLIED).await;
		let restarted = Fake::default();
		assert!(pass_at(&pool, &restarted, "2026-12-08T15:30:00.000Z").await.unwrap().more, "one waits beyond the batch");
		assert_eq!(outcomes(&pool).await.len(), 20);
		assert!(!pass_at(&pool, &restarted, "2026-12-08T15:45:00.000Z").await.unwrap().more);
		assert_eq!(outcomes(&pool).await.len(), 21);
		pass_at(&pool, &restarted, "2026-12-08T16:00:00.000Z").await.unwrap();
		assert_eq!(outcomes(&pool).await.len(), 21);
	}

	#[test]
	fn a_sent_instant_is_held_to_the_shared_schema() {
		for sent in ["2026-12-07T18:22:10Z", "2026-12-07T18:22:10.5Z", "2026-12-07T18:22:10.123456789Z"] {
			assert!(super::is_sent(sent), "{sent}");
		}
		for sent in [
			"2026-12-07T18:22:10+00:00",
			"2026-12-07 18:22:10Z",
			"2026-12-07T18:22:10.Z",
			"2026-12-07T18:22:10.1234567890Z",
			"2026-02-30T18:22:10Z",
			"2026-12-07T24:00:00Z",
			"2026-12-07T23:59:60Z",
			"2026-12-07",
		] {
			assert!(!super::is_sent(sent), "{sent}");
		}
	}

	/// A held outcome a later build no longer takes is counted and skipped,
	/// and the one behind it is still recorded (paulgsc/server#1414).
	#[tokio::test]
	async fn the_sweep_skips_a_held_outcome_it_no_longer_takes() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let pool = pool().await;
		taken(&pool, "e-1", APPLIED).await;
		let (_, stale) = mail_outcome("mail-1", APPLIED, "screen");
		let stale = stale.replace("some-ui.job-outcome/1", "some-ui.job-outcome/0");
		let (name, body) = mail_outcome("mail-2", APPLIED, "reply");
		for (seq, name, body) in [(1, "outcome-mail-1.json", stale.as_str()), (2, name.as_str(), body.as_str())] {
			sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'outcome', ?2, ?3, 's', 0, ?4, 'now')")
				.bind(OWNER)
				.bind(name)
				.bind(seq)
				.bind(body.as_bytes())
				.execute(&pool)
				.await
				.unwrap();
		}
		pass_at(&pool, &Fake::default(), "2026-12-08T15:00:00.000Z").await.unwrap();
		let events = outcomes(&pool).await;
		assert_eq!(events.len(), 1);
		assert_eq!(events[0].0, "mail-2");
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)]);
	}

	/// An id the record holds as an event this build can't read (a rollback):
	/// the file is kept, not recorded and counted once, and those after it are
	/// read.
	#[tokio::test]
	async fn an_id_held_as_an_event_this_build_cannot_read_ends_no_pass() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		taken(&pool, "e-1", APPLIED).await;
		sqlx::query("INSERT INTO jobs_event (subject_id, event_id, at, body, written_at) VALUES (?1, 'mail-1', '2026-12-08T14:00:00.000Z', ?2, 'then')")
			.bind(OWNER)
			.bind(r#"{"id":"mail-1","at":"2026-12-08T14:00:00Z","type":"of-a-new-kind"}"#)
			.execute(&pool)
			.await
			.unwrap();
		for (seq, id) in [(1, "mail-1"), (2, "mail-2")] {
			let (name, body) = mail_outcome(id, APPLIED, "screen");
			fake.add_outcome(seq, &name, &body);
		}
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len()), (2, 0));
		let ids: Vec<String> = outcomes(&pool).await.into_iter().map(|(id, _)| id).collect();
		assert_eq!(ids, ["mail-2"], "the file after it is read");
		assert_eq!(held(&pool).await, ["outcome-mail-1.json", "outcome-mail-2.json"], "each is kept");
		// The pass says too, once, that the record holds one it can't read.
		assert_eq!(failures(&snapshotter), [(String::from("jobs_record_unread"), 1), (String::from("read_body"), 1)]);
		pass_at(&pool, &fake, "2026-12-08T15:15:00.000Z").await.unwrap();
		assert_eq!(failures(&snapshotter), []);
	}

	/// Events of the Jobs record this build can't read are one failure, looked
	/// at once per process, and only once the record could be read.
	#[tokio::test]
	async fn what_the_jobs_record_holds_unread_is_counted_once() {
		static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		// A snapshot drains what it reads, so each covers what came since the last.
		let counted = || {
			let of_this = snapshotter
				.snapshot()
				.into_vec()
				.into_iter()
				.filter(|(key, ..)| key.key().labels().any(|label| label.value() == "jobs_record_unread"));
			of_this
				.map(|(_, _, _, value)| match value {
					metrics_util::debugging::DebugValue::Counter(count) => count,
					other => panic!("{other:?}"),
				})
				.sum::<u64>()
		};
		let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		let said = std::sync::atomic::AtomicBool::new(false);
		say_unread(&pool, "a", &said).await;
		assert_eq!(counted(), 0, "no table yet: the read failed, and is tried again");
		MIGRATOR.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES ('a', 'a')").execute(&pool).await.unwrap();
		for id in ["n1", "n2"] {
			sqlx::query("INSERT INTO jobs_event (subject_id, event_id, at, body, written_at) VALUES ('a', ?1, 'then', '{\"type\":\"of-a-new-kind\"}', 'then')")
				.bind(id)
				.execute(&pool)
				.await
				.unwrap();
		}
		say_unread(&pool, "a", &said).await;
		assert_eq!(counted(), 1, "both events are one failure");
		say_unread(&pool, "a", &said).await;
		assert_eq!(counted(), 0, "not looked at again");
		say_unread(&pool, "nobody", &std::sync::atomic::AtomicBool::new(false)).await;
		assert_eq!(counted(), 0, "a whole record is no failure");
	}

	/// A file read in mail under an id the record already holds as another
	/// event is kept and not recorded: the record is append-only, and one
	/// message is one event. It is counted once and the cursor moves on, so
	/// nothing stays open (C1906's refusal would alert while it is newest).
	#[tokio::test]
	async fn an_id_the_record_holds_otherwise_is_kept_unrecorded_and_counted_once() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		taken(&pool, "e-1", APPLIED).await;
		let (name, body) = mail_outcome("mail-1", APPLIED, "screen");
		fake.add_outcome(1, &name, &body);
		pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await.unwrap();
		let (_, other) = mail_outcome("mail-1", APPLIED, "rejected");
		let again = Fake::default();
		again.add_outcome(2, "outcome-mail-1.json", &other);
		sqlx::query("DELETE FROM mailbox_item").execute(&pool).await.unwrap();
		let outcome = pass_at(&pool, &again, "2026-12-08T15:15:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len(), outcome.open_incoming), (1, 0, 0));
		let held_outcomes = outcomes(&pool).await;
		assert_eq!(held_outcomes.len(), 1);
		assert!(held_outcomes[0].1.contains("\"screen\""), "the record is never rewritten");

		// One message read as an outcome and as a waiting reply: the second is
		// kept and not recorded, whatever it waits on.
		taken(&pool, "mail-9", "acme|qa|remote").await;
		let (name, body) = mail_outcome("mail-9", "other|posting|remote", "reply");
		again.add_outcome(3, &name, &body);
		let (_, body) = mail_outcome("mail-10", APPLIED, "screen");
		again.add_outcome(4, "outcome-mail-10.json", &body);
		let (name, body) = mail_waiting("mail-10", "screen");
		again.add_outcome(5, &name, &body);
		let outcome = pass_at(&pool, &again, "2026-12-08T15:30:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len(), outcome.open_incoming), (3, 0, 0));
		let ids: Vec<String> = outcomes(&pool).await.into_iter().map(|(id, _)| id).collect();
		assert_eq!(ids, ["mail-1", "mail-10"]);
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 3)], "each counted once");

		// The other order: an outcome kept to wait for its application, then
		// a second file of its message. The outcome keeps waiting; the second
		// is kept and not recorded, counted once.
		let (name, body) = mail_outcome("mail-11", "nobody|applied|here", "reply");
		again.add_outcome(6, &name, &body);
		let (name, body) = mail_waiting("mail-11", "reply");
		again.add_outcome(7, &name, &body);
		let outcome = pass_at(&pool, &again, "2026-12-08T15:40:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len(), outcome.open_incoming), (2, 0, 0));
		let under_id: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs_event WHERE event_id = 'mail-11'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(under_id, 0, "neither is recorded");
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)]);

		// An application of the outcome's own message is recorded, since the
		// outcome may wait on it alone: the outcome under its id is then never
		// recorded, and is counted once.
		let (name, body) = mail_outcome("mail-12", INDEED, "screen");
		again.add_outcome(8, &name, &body);
		let (name, body) = mail_application("mail-12", INDEED);
		again.add_outcome(9, &name, &body);
		let outcome = pass_at(&pool, &again, "2026-12-08T15:42:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len(), outcome.open_incoming), (2, 0, 0));
		let ids: Vec<String> = applications(&pool).await.into_iter().map(|(id, _)| id).collect();
		assert_eq!(ids, ["mail-12"], "the application stands");
		assert!(!outcomes(&pool).await.iter().any(|(id, _)| id == "mail-12"));
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)], "the outcome, counted once");
		pass_at(&pool, &again, "2026-12-08T15:45:00.000Z").await.unwrap();
		assert!(failures(&snapshotter).is_empty(), "and never again: a snapshot holds what came since the last");
	}

	/// A posting applied to through Indeed: no pick on the phone, no `taken`.
	const INDEED: &str = "indeed co|data analyst|remote";

	/// An application to the posting [`INDEED`] names, as the mail pass puts
	/// it (`some-ui.job-application/1`).
	fn mail_application(id: &str, fingerprint: &str) -> (String, String) {
		assert_eq!(fingerprint, INDEED, "its company, title and location are INDEED's");
		(
			String::from("applied-") + id + ".json",
			serde_json::json!({
				"schema": "some-ui.job-application/1", "id": id, "fingerprint": fingerprint,
				"company": "Indeed Co.", "title": "Data Analyst", "location": "Remote", "board": "indeed",
				"on": "2026-12-08", "sent": "2026-12-08T13:00:00Z", "note": "Applied, by email"
			})
			.to_string(),
		)
	}

	async fn applications(pool: &SqlitePool) -> Vec<(String, String)> {
		sqlx::query_as("SELECT event_id, body FROM jobs_event WHERE subject_id = ?1 AND json_extract(body, '$.type') = 'applied' ORDER BY rowid")
			.bind(OWNER)
			.fetch_all(pool)
			.await
			.unwrap()
	}

	/// paulgsc/some-ui#3789 (the owner, 2026-12-09: "Indeed will
	/// automatically generate the email confirming the application. So we
	/// need that routine to read that and do the reconciliation"): an
	/// application the Jobs routine read in the owner's mail, in the same
	/// `outcome` folder, is kept and recorded as the record's `applied`
	/// event, from mail, for a posting the phone never picked. An outcome
	/// read before it waits, and is recorded with it in the same pass; one
	/// read after it is recorded at once. Read again, nothing more is written.
	#[tokio::test]
	async fn an_application_read_in_mail_is_recorded_and_its_replies_match_it() {
		let (pool, fake) = (pool().await, Fake::default());
		// This process has swept already: what follows is recorded as it is read.
		pass_at(&pool, &fake, "2026-12-08T14:45:00.000Z").await.unwrap();
		let (early, body) = mail_outcome("mail-21", INDEED, "viewed");
		fake.add_outcome(1, &early, &body);
		let (name, body) = mail_application("mail-20", INDEED);
		fake.add_outcome(2, &name, &body);
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len(), outcome.open_incoming), (2, 0, 0));
		let applied = applications(&pool).await;
		assert_eq!(applied.len(), 1);
		assert_eq!(
			serde_json::from_str::<serde_json::Value>(&applied[0].1).unwrap(),
			serde_json::json!({
				"id": "mail-20", "at": "2026-12-08T13:00:00Z", "type": "applied", "fingerprint": INDEED,
				"company": "Indeed Co.", "title": "Data Analyst", "location": "Remote", "board": "indeed",
				"on": "2026-12-08", "note": "Applied, by email", "source": "mail"
			}),
			"the record's application, from mail, with no pick behind it"
		);
		let recorded = outcomes(&pool).await;
		assert_eq!(recorded.len(), 1, "the outcome read before its application, recorded with it");
		assert_eq!(recorded[0].0, "mail-21");

		let (later, body) = mail_outcome("mail-22", INDEED, "screen");
		fake.add_outcome(3, &later, &body);
		pass_at(&pool, &fake, "2026-12-08T15:15:00.000Z").await.unwrap();
		let ids: Vec<String> = outcomes(&pool).await.into_iter().map(|(id, _)| id).collect();
		assert_eq!(ids, ["mail-21", "mail-22"], "one read after it, recorded at once");

		// Read by a home that no longer holds the files: nothing more.
		sqlx::query("DELETE FROM mailbox_item").execute(&pool).await.unwrap();
		let again = Fake::default();
		again.add_outcome(4, &name, &mail_application("mail-20", INDEED).1);
		let outcome = pass_at(&pool, &again, "2026-12-08T15:30:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused.len()), (1, 0));
		assert_eq!(applications(&pool).await, applied);
	}

	/// An outcome a process kept before its application was read in mail is
	/// found by the sweep of a later process once one is: an `applied` event
	/// is an application as a `taken` one is (C1908).
	#[tokio::test]
	async fn the_sweep_records_an_outcome_whose_application_was_read_in_mail() {
		let pool = pool().await;
		let (name, body) = mail_outcome("mail-31", INDEED, "rejected");
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'outcome', ?2, 1, 's', 0, ?3, 'now')")
			.bind(OWNER)
			.bind(&name)
			.bind(body.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		let applied = serde_json::json!({
			"id": "mail-30", "at": "2026-12-08T13:00:00Z", "type": "applied", "fingerprint": INDEED,
			"company": "Indeed Co.", "title": "Data Analyst", "location": "Remote", "board": "indeed",
			"on": "2026-12-08", "note": "Applied, by email", "source": "mail"
		});
		let mut conn = pool.acquire().await.unwrap();
		jobs_repo::put_event(
			&mut conn,
			jobs_repo::Writer::Mail,
			OWNER,
			"mail-30",
			applied.to_string().as_bytes(),
			"2026-12-08T13:00:01.000Z",
		)
		.await
		.unwrap();
		drop(conn);
		pass_at(&pool, &Fake::default(), "2026-12-08T15:00:00.000Z").await.unwrap();
		let recorded = outcomes(&pool).await;
		assert_eq!(recorded.len(), 1);
		assert_eq!(recorded[0].0, "mail-31");
	}

	/// An application that is not one under its own name is refused as the
	/// folder's other files are, neither kept nor recorded; one under an id
	/// the record holds otherwise is kept and never recorded.
	#[tokio::test]
	async fn an_application_that_does_not_read_is_refused_and_one_under_a_held_id_kept() {
		let (pool, fake) = (pool().await, Fake::default());
		taken(&pool, "mail-40", APPLIED).await;
		let (_, body) = mail_application("mail-41", INDEED);
		fake.add_outcome(1, "outcome-mail-41.json", &body);
		let (name, body) = mail_application("mail-42", INDEED);
		fake.add_outcome(2, &name, &body.replace("\"note\"", "\"pickId\":\"blu-7f2a\",\"note\""));
		let (name, body) = mail_application("mail-43", INDEED);
		fake.add_outcome(3, &name, &body.replace("Data Analyst", "Data Scientist"));
		let (name, body) = mail_application("mail-44", INDEED);
		fake.add_outcome(4, &name, &body.replace("\"on\":\"2026-12-08\"", "\"on\":\"2026-12-07\""));
		let (name, body) = mail_application("mail-45", INDEED);
		fake.add_outcome(5, &name, &body.replace("Applied, by email", "Thanks for applying, Paul"));
		let (name, body) = mail_application("mail-46", INDEED);
		fake.add_outcome(6, &name, &body.replace("\"indeed\"", "\"monster\""));
		let (name, body) = mail_application("mail-40", INDEED);
		fake.add_outcome(7, &name, &body);
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await.unwrap();
		assert_eq!(outcome.refused, ["not_an_outcome"; 6], "its name, its shape, its fingerprint, its day, its note, its board");
		assert_eq!(outcome.kept, 1, "the one under an id held otherwise is kept, and not recorded");
		assert!(applications(&pool).await.is_empty());
	}

	fn mail_waiting(id: &str, outcome: &str) -> (String, String) {
		(
			String::from("waiting-") + id + ".json",
			serde_json::json!({
				"schema": "some-ui.job-waiting/1", "id": id, "company": "Acme", "outcome": outcome,
				"on": "2026-12-07", "sent": "2026-12-08T03:00:00Z", "note": "An interview asked for by email"
			})
			.to_string(),
		)
	}

	/// A reply that waits on the owner and matches no application is kept
	/// and recorded at once as the record's `mail-waiting` event, waiting on
	/// nothing, dated by the owner's day (`sent` at 03:00 UTC is the 7th in
	/// Los Angeles). A rejection or a view is never one, and one under an id
	/// held otherwise is kept and not recorded.
	#[tokio::test]
	async fn a_reply_waiting_on_the_owner_is_recorded_as_it_is_kept() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = mail_waiting("mail-50", "interview");
		fake.add_outcome(1, &name, &body);
		let (name, body) = mail_waiting("mail-51", "rejected");
		fake.add_outcome(2, &name, &body);
		let (name, body) = mail_waiting("mail-52", "screen");
		fake.add_outcome(3, &name, &body.replace("2026-12-07", "2026-12-08"));
		let (_, body) = mail_waiting("mail-53", "offer");
		fake.add_outcome(4, "outcome-mail-53.json", &body);
		taken(&pool, "mail-54", APPLIED).await;
		let (name, body) = mail_waiting("mail-54", "reply");
		fake.add_outcome(5, &name, &body);
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await.unwrap();
		assert_eq!(outcome.refused, ["not_an_outcome", "not_an_outcome", "not_an_outcome"]);
		assert_eq!(outcome.kept, 2, "mail-54 is kept, and not recorded: the record holds it as a pick taken");
		let waiting: Vec<(String, String)> = sqlx::query_as("SELECT event_id, body FROM jobs_event WHERE subject_id = ?1 AND json_extract(body, '$.type') = 'mail-waiting'")
			.bind(OWNER)
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(waiting.len(), 1);
		assert_eq!(
			serde_json::from_str::<serde_json::Value>(&waiting[0].1).unwrap(),
			serde_json::json!({
				"id": "mail-50", "at": "2026-12-08T03:00:00Z", "type": "mail-waiting", "company": "Acme",
				"event": "interview", "on": "2026-12-07", "note": "An interview asked for by email", "source": "mail"
			})
		);
	}

	fn mail_step(outcome_id: &str, settled: &serde_json::Value) -> (String, String) {
		let mut file = serde_json::json!({
			"schema": "some-ui.job-step/1", "id": String::from("step-") + outcome_id,
			"outcomeId": outcome_id, "due": "2026-12-12"
		});
		for (key, value) in settled.as_object().unwrap() {
			file[key] = value.clone();
		}
		(String::from("step-") + outcome_id + ".json", file.to_string())
	}

	async fn steps_settled(pool: &SqlitePool) -> Vec<serde_json::Value> {
		let bodies: Vec<String> = sqlx::query_scalar("SELECT body FROM jobs_event WHERE subject_id = ?1 AND json_extract(body, '$.type') = 'step-settled' ORDER BY rowid")
			.bind(OWNER)
			.fetch_all(pool)
			.await
			.unwrap();
		bodies.iter().map(|body| serde_json::from_str(body).unwrap()).collect()
	}

	/// Several asks of one message (paulgsc/some-ui#4551): the first keeps
	/// the message's id and each after it adds `-a2` to `-a9`. Each is its own
	/// event, answered and settled on its own, with a deck of its own. Asks
	/// of one application, in `outcome`, and asks of a reply that matches
	/// none, in `waiting`, alike.
	#[tokio::test]
	async fn asks_of_one_message_are_each_kept_answered_and_settled_alone() {
		const BRIEF: &str = include_str!("../../../../../crates/db/jobs/testdata/sample.brief.json");
		let (pool, fake) = (pool().await, Fake::default());
		taken(&pool, "e-1", APPLIED).await;
		let (first, second, last) = ("mail-18c2f0a9b3d4e5f7", "mail-18c2f0a9b3d4e5f7-a2", "mail-18c2f0a9b3d4e5f7-a9");
		let (alone, beside) = ("mail-28c2f0a9b3d4e5f7", "mail-28c2f0a9b3d4e5f7-a2");
		let asks = [
			mail_outcome(first, APPLIED, "screen"),
			mail_outcome(second, APPLIED, "screen"),
			mail_outcome(last, APPLIED, "interview"),
			mail_waiting(alone, "reply"),
			mail_waiting(beside, "reply"),
		];
		for (seq, (name, body)) in (1..).zip(&asks) {
			fake.add_outcome(seq, name, body);
		}
		let decks = [first, second].map(|id| (String::from("job-brief-") + id + ".json", BRIEF.replace(first, id)));
		for (seq, (name, body)) in (1..).zip(&decks) {
			fake.add(seq, name, body);
		}
		let outcome = pass_at(&pool, &fake, "2026-12-08T15:00:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused), (7, vec![]));
		let events = || sqlx::query_scalar::<_, String>("SELECT event_id FROM jobs_event WHERE event_id LIKE '%mail-%' ORDER BY rowid").fetch_all(&pool);
		assert_eq!(events().await.unwrap(), [first, second, last, alone, beside], "each its own event");

		// The owner answers one of each message's, and the other stays unanswered.
		for (n, id) in [second, beside].into_iter().enumerate() {
			let answer = String::from("answer-") + &n.to_string();
			let body = serde_json::json!({ "id": answer, "at": "2026-12-09T10:00:00.000Z", "type": "answered", "outcomeId": id, "answer": "go" });
			let mut conn = pool.acquire().await.unwrap();
			jobs_repo::put_event(&mut conn, jobs_repo::Writer::Phone, OWNER, &answer, body.to_string().as_bytes(), "2026-12-09T10:00:01.000Z")
				.await
				.unwrap();
		}
		let answered: Vec<String> = sqlx::query_scalar("SELECT json_extract(body, '$.outcomeId') FROM jobs_event WHERE json_extract(body, '$.type') = 'answered' ORDER BY rowid")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(answered, [second, beside]);

		// Their steps settle one at a time, each otherwise than the other.
		let lapsed = serde_json::json!({ "settled": "lapsed" });
		let done = serde_json::json!({ "settled": "done", "evidence": "completed" });
		for (seq, (id, settled)) in (10..).zip([(second, &lapsed), (first, &done), (beside, &lapsed)]) {
			let (name, body) = mail_step(id, settled);
			fake.add_outcome(seq, &name, &body);
		}
		let outcome = pass_at(&pool, &fake, "2026-12-13T18:00:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused), (3, vec![]));
		let settled: Vec<(String, String)> = sqlx::query_as(
			"SELECT json_extract(body, '$.outcomeId'), json_extract(body, '$.settled') FROM jobs_event WHERE json_extract(body, '$.type') = 'step-settled' ORDER BY rowid",
		)
		.fetch_all(&pool)
		.await
		.unwrap();
		let of = |id: &str, how: &str| (String::from(id), String::from(how));
		assert_eq!(settled, [of(second, "lapsed"), of(first, "done"), of(beside, "lapsed")]);

		// Each deck is served under its own name.
		let mut conn = pool.acquire().await.unwrap();
		let served = mailbox_repo::briefs_after(&mut conn, OWNER, None, 9).await.unwrap().unwrap();
		let names: Vec<&str> = served.iter().map(|brief| brief.name.as_str()).collect();
		assert_eq!(names, [decks[0].0.as_str(), decks[1].0.as_str()]);
		assert!(
			!jobs_repo::brief::is_file_for(&decks[1].0, first),
			"the second ask's deck is not a correction of the first's"
		);
	}

	/// paulgsc/some-ui#3789 (JOBMAIL-ACT): how a step the owner left owed
	/// settled, as the mail pass found it (`some-ui.job-step/1`), is kept and
	/// recorded at once as the record's `step-settled` event, `at` the pass's
	/// now, saying it came from mail: booked (with its day or without), done,
	/// or lapsed, each with exactly its own evidence. One that is not one
	/// under its own name is refused, neither kept nor recorded.
	#[tokio::test]
	async fn a_step_settled_in_mail_is_recorded_as_it_is_kept() {
		let (pool, fake) = (pool().await, Fake::default());
		let settled = [
			mail_step("mail-60", &serde_json::json!({ "settled": "scheduled", "on": "2026-12-15", "evidence": "invite" })),
			mail_step("mail-61", &serde_json::json!({ "settled": "scheduled", "evidence": "booking" })),
			mail_step("mail-62", &serde_json::json!({ "settled": "done", "evidence": "completed" })),
			mail_step("mail-63", &serde_json::json!({ "settled": "lapsed" })),
		];
		for (seq, (name, body)) in (1..).zip(&settled) {
			fake.add_outcome(seq, name, body);
		}
		let refused = [
			(
				"a lapsed step with evidence",
				mail_step("mail-70", &serde_json::json!({ "settled": "lapsed", "evidence": "booking" })),
			),
			("a done step booked", mail_step("mail-71", &serde_json::json!({ "settled": "done", "evidence": "invite" }))),
			("a booked step with no evidence", mail_step("mail-72", &serde_json::json!({ "settled": "scheduled" }))),
			(
				"a day on a done step",
				mail_step("mail-73", &serde_json::json!({ "settled": "done", "on": "2026-12-15", "evidence": "completed" })),
			),
			(
				"a day said as null",
				mail_step("mail-74", &serde_json::json!({ "settled": "scheduled", "on": null, "evidence": "invite" })),
			),
			(
				"a way it settles the phone does not know",
				mail_step("mail-75", &serde_json::json!({ "settled": "declined" })),
			),
			(
				"a due day not on the calendar",
				mail_step("mail-76", &serde_json::json!({ "settled": "lapsed", "due": "2026-02-30" })),
			),
			(
				"a key beyond the schema",
				mail_step("mail-77", &serde_json::json!({ "settled": "lapsed", "note": "Nothing found" })),
			),
			(
				"an id not its reply's",
				mail_step("mail-78", &serde_json::json!({ "settled": "lapsed", "id": "step-mail-79" })),
			),
			(
				"another schema",
				mail_step("mail-80", &serde_json::json!({ "settled": "lapsed", "schema": "some-ui.job-step/2" })),
			),
		];
		for (seq, (_, (name, body))) in (10..).zip(&refused) {
			fake.add_outcome(seq, name, body);
		}
		let (_, body) = mail_step("mail-81", &serde_json::json!({ "settled": "lapsed" }));
		fake.add_outcome(30, "step-mail-82.json", &body);
		let outcome = pass_at(&pool, &fake, "2026-12-13T18:00:00.000Z").await.unwrap();
		assert_eq!(outcome.refused, ["not_an_outcome"; 11], "{:?}", refused.map(|(why, _)| why));
		assert_eq!(outcome.kept, 4);
		let at = "2026-12-13T18:00:00.000Z";
		assert_eq!(
			steps_settled(&pool).await,
			[
				serde_json::json!({
					"id": "step-mail-60", "at": at, "type": "step-settled", "outcomeId": "mail-60", "due": "2026-12-12",
					"settled": "scheduled", "on": "2026-12-15", "evidence": "invite", "source": "mail"
				}),
				serde_json::json!({
					"id": "step-mail-61", "at": at, "type": "step-settled", "outcomeId": "mail-61", "due": "2026-12-12",
					"settled": "scheduled", "evidence": "booking", "source": "mail"
				}),
				serde_json::json!({
					"id": "step-mail-62", "at": at, "type": "step-settled", "outcomeId": "mail-62", "due": "2026-12-12",
					"settled": "done", "evidence": "completed", "source": "mail"
				}),
				serde_json::json!({
					"id": "step-mail-63", "at": at, "type": "step-settled", "outcomeId": "mail-63", "due": "2026-12-12",
					"settled": "lapsed", "source": "mail"
				}),
			]
		);
		// Served to the phone with what else home read in mail (`?source=mail`).
		let mut conn = pool.acquire().await.unwrap();
		let from_mail = jobs_repo::from_mail(&mut conn, OWNER).await.unwrap();
		assert_eq!(from_mail.events.iter().filter(|event| matches!(event, jobs_repo::Event::StepSettled { .. })).count(), 4);
		// Read again, it writes nothing more.
		drop(conn);
		let again = pass_at(&pool, &fake, "2026-12-14T18:00:00.000Z").await.unwrap();
		assert_eq!(again.kept, 0);
		assert_eq!(steps_settled(&pool).await.len(), 4);
	}

	fn going_on(id: &str, fingerprint: &str, sent: &str, on: &str) -> (String, serde_json::Value) {
		let file = serde_json::json!({ "schema": "some-ui.job-going-on/1", "id": id, "fingerprint": fingerprint, "on": on, "sent": sent });
		(String::from("going-on-") + id + ".json", file)
	}

	/// paulgsc/some-ui#4607: news that an application goes on is kept and
	/// recorded at once as an event of its own, whether or not its application
	/// is home yet, and each of two. It is no outcome: none waits because of
	/// it, none is recorded by it, and nothing counts it.
	#[tokio::test]
	async fn news_that_an_application_goes_on_is_recorded_at_once_and_is_no_outcome() {
		let (pool, fake) = (pool().await, Fake::default());
		for (seq, id, sent, on) in [
			(1, "mail-70", "2027-01-20T18:04:11Z", "2027-01-20"),
			// Seven in the evening of the 21st, the owner's day.
			(2, "mail-71-a2", "2027-01-22T03:00:00Z", "2027-01-21"),
		] {
			let (name, file) = going_on(id, APPLIED, sent, on);
			fake.add_outcome(seq, &name, &file.to_string());
		}
		let (name, body) = mail_outcome("mail-72", APPLIED, "screen");
		fake.add_outcome(3, &name, &body);
		let outcome = pass_at(&pool, &fake, "2027-01-22T18:00:00.000Z").await.unwrap();
		assert_eq!((outcome.refused.len(), outcome.kept, outcome.kept_to_say()), (0, 3, 0));
		let mut conn = pool.acquire().await.unwrap();
		let served: Vec<serde_json::Value> = jobs_repo::from_mail(&mut conn, OWNER)
			.await
			.unwrap()
			.events
			.iter()
			.map(|event| serde_json::to_value(event).unwrap())
			.collect();
		assert_eq!(
			served,
			[
				serde_json::json!({ "id": "mail-70", "at": "2027-01-20T18:04:11Z", "type": "going-on", "fingerprint": APPLIED, "on": "2027-01-20", "source": "mail" }),
				serde_json::json!({ "id": "mail-71-a2", "at": "2027-01-22T03:00:00Z", "type": "going-on", "fingerprint": APPLIED, "on": "2027-01-21", "source": "mail" }),
			],
			"and the outcome still waits on its application"
		);
		assert_eq!(mailbox_repo::outcomes_unrecorded(&mut conn, OWNER).await.unwrap(), 1, "the outcome alone");
		drop(conn);
		assert_eq!(pass_at(&pool, &fake, "2027-01-22T18:15:00.000Z").await.unwrap().kept, 0, "read again, it writes nothing");
	}

	/// `@some-ui/job-desk`'s `src/sample.going-on.json`, copied into
	/// `jobs_repo`'s testdata: the file the mail check writes is the one home
	/// records.
	#[tokio::test]
	async fn the_shared_sample_of_going_on_is_recorded_as_it_says() {
		const SAMPLE: &str = include_str!("../../../../../crates/db/jobs/testdata/sample.going-on.json");
		let (pool, fake) = (pool().await, Fake::default());
		fake.add_outcome(1, "going-on-mail-18c2f0a9b3d4e5f9.json", SAMPLE);
		let outcome = pass_at(&pool, &fake, "2026-12-08T18:00:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused), (1, vec![]));
		let body: String = sqlx::query_scalar("SELECT CAST(body AS TEXT) FROM jobs_event").fetch_one(&pool).await.unwrap();
		assert_eq!(
			serde_json::from_str::<serde_json::Value>(&body).unwrap(),
			serde_json::json!({
				"id": "mail-18c2f0a9b3d4e5f9", "at": "2026-12-07T18:22:10Z", "type": "going-on",
				"fingerprint": "acme|data analyst|remote", "on": "2026-12-07", "source": "mail"
			})
		);
	}

	/// One under the id of an outcome that still waits is kept and never
	/// recorded, counted once, so the outcome is recorded when its application
	/// comes, and the sweep that records it passes the news over.
	#[tokio::test]
	async fn news_under_a_waiting_outcomes_id_leaves_the_outcome_waiting() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = mail_outcome("mail-73", APPLIED, "screen");
		fake.add_outcome(1, &name, &body);
		let (name, file) = going_on("mail-73", APPLIED, "2027-01-20T18:04:11Z", "2027-01-20");
		fake.add_outcome(2, &name, &file.to_string());
		pass_at(&pool, &fake, "2027-01-22T18:00:00.000Z").await.unwrap();
		assert!(outcomes(&pool).await.is_empty());
		taken(&pool, "e-1", APPLIED).await;
		let restarted = Fake::default();
		assert!(!pass_at(&pool, &restarted, "2027-01-22T18:15:00.000Z").await.unwrap().more);
		assert_eq!(outcomes(&pool).await.len(), 1);
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)], "the second file of one message, once");
	}

	/// An ask filed under the id news was recorded under is kept, never
	/// recorded and counted once: the record's first event stands. Filed under
	/// an id of its own, as the mail check files a later reading of a message,
	/// it is recorded beside the news.
	#[tokio::test]
	async fn an_ask_read_after_the_news_is_recorded_under_an_id_of_its_own_alone() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		taken(&pool, "e-1", APPLIED).await;
		let (name, file) = going_on("mail-76", APPLIED, "2027-01-20T18:04:11Z", "2027-01-20");
		fake.add_outcome(1, &name, &file.to_string());
		pass_at(&pool, &fake, "2027-01-20T19:00:00.000Z").await.unwrap();
		let (name, body) = mail_outcome("mail-76", APPLIED, "screen");
		fake.add_outcome(2, &name, &body);
		assert_eq!(pass_at(&pool, &fake, "2027-01-21T19:00:00.000Z").await.unwrap().kept, 1);
		assert!(outcomes(&pool).await.is_empty());
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)]);
		let (name, body) = mail_outcome("mail-76-a2", APPLIED, "screen");
		fake.add_outcome(3, &name, &body);
		assert_eq!(pass_at(&pool, &fake, "2027-01-22T19:00:00.000Z").await.unwrap().kept, 1);
		assert_eq!(outcomes(&pool).await.len(), 1);
		assert!(failures(&snapshotter).is_empty(), "and nothing more is counted");
	}

	/// One off the schema, in a key or a value, or not under its own name, is
	/// refused whole, never kept.
	#[tokio::test]
	async fn news_that_does_not_read_is_refused_whole() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, good) = going_on("mail-74", APPLIED, "2027-01-20T18:04:11Z", "2027-01-20");
		let mut off = Vec::new();
		for (key, value) in [
			("schema", "some-ui.job-going-on/2"),
			("fingerprint", "acme"),
			("on", "2027-01-21"),
			("sent", "2027-01-20T10:04:11-08:00"),
			("note", "We'd like to move ahead"),
			("company", "Acme"),
			("id", "mail-75"),
		] {
			let mut file = good.clone();
			file[key] = serde_json::json!(value);
			off.push((name.clone(), file));
		}
		off.push((String::from("outcome-mail-74.json"), good.clone()));
		off.push((String::from("going-on.json"), good));
		for (seq, (name, file)) in (1..).zip(&off) {
			fake.add_outcome(seq, name, &file.to_string());
			let outcome = pass_at(&pool, &fake, "2027-01-22T18:00:00.000Z").await.unwrap();
			assert_eq!((outcome.kept, outcome.refused), (0, vec!["not_an_outcome"]), "{name}: {file}");
			fake.outcomes.lock().unwrap().clear();
		}
	}

	/// `@some-ui/job-desk`'s `src/sample.bookings.json`, copied into
	/// `jobs_repo`'s testdata: a call confirmed and moved, one confirmed and
	/// cancelled, one in person.
	const BOOKINGS: &str = include_str!("../../../../../crates/db/jobs/testdata/sample.bookings.json");

	fn bookings() -> Vec<serde_json::Value> {
		let said: Vec<serde_json::Value> = serde_json::from_str(BOOKINGS).unwrap();
		said.into_iter().map(|said| said["event"].clone()).collect()
	}

	/// A booking's file as the record's event: its `sent` is the event's `at`,
	/// as written, and nothing else is changed.
	fn as_booked(file: &serde_json::Value) -> serde_json::Value {
		let mut event = file.clone();
		let members = event.as_object_mut().unwrap();
		members.remove("schema");
		let sent = members.remove("sent").unwrap();
		event["at"] = sent;
		event["type"] = serde_json::json!("step-booking");
		event["source"] = serde_json::json!("mail");
		event
	}

	fn booking_name(file: &serde_json::Value) -> String {
		String::from(file["id"].as_str().unwrap()) + ".json"
	}

	/// paulgsc/some-ui#4550: what each message says of an appointment is kept
	/// and recorded at once as an event of its own, `at` the instant the
	/// message was sent, in whatever order the files come; so a move and a
	/// cancellation stand beside the first time, and the phone, given all of
	/// them, picks the one sent last. A settled step's event is never made of
	/// one. Read again, nothing is written.
	#[tokio::test]
	async fn each_booking_in_mail_is_an_event_of_its_own_whatever_order_it_comes_in() {
		let files = bookings();
		let mut expected: Vec<serde_json::Value> = files.iter().map(as_booked).collect();
		expected.sort_by_key(|event| event["at"].as_str().unwrap().to_owned());
		for backwards in [false, true] {
			let (pool, fake) = (pool().await, Fake::default());
			let mut order: Vec<&serde_json::Value> = files.iter().collect();
			if backwards {
				order.reverse();
			}
			for (seq, file) in (1..).zip(order) {
				fake.add_outcome(seq, &booking_name(file), &file.to_string());
			}
			let outcome = pass_at(&pool, &fake, "2027-01-03T18:00:00.000Z").await.unwrap();
			assert!(outcome.refused.is_empty());
			assert_eq!(outcome.kept, files.len());
			assert!(steps_settled(&pool).await.is_empty());
			let mut conn = pool.acquire().await.unwrap();
			let from_mail = jobs_repo::from_mail(&mut conn, OWNER).await.unwrap();
			assert!(from_mail.unread.is_empty());
			let served: Vec<serde_json::Value> = from_mail.events.iter().map(|event| serde_json::to_value(event).unwrap()).collect();
			assert_eq!(served, expected, "backwards: {backwards}");
			assert_eq!(mailbox_repo::outcomes_unrecorded(&mut conn, OWNER).await.unwrap(), 0);
			drop(conn);
			assert_eq!(pass_at(&pool, &fake, "2027-01-04T18:00:00.000Z").await.unwrap().kept, 0);
		}
	}

	/// A booking off the schema, in a key or in a value, or not under its own
	/// name, is refused whole and counted, never kept or half recorded.
	#[tokio::test]
	async fn a_booking_that_does_not_read_is_refused_whole() {
		let (pool, fake) = (pool().await, Fake::default());
		let booked = bookings()[0].clone();
		let cancelled = bookings()[3].clone();
		let mut off: Vec<serde_json::Value> = Vec::new();
		for (pointer, value) in [
			("/schema", serde_json::json!("some-ui.job-booking/2")),
			("/sent", serde_json::json!("2026-12-29T23:40:00.500Z")),
			("/sent", serde_json::json!("2026-12-29T15:40:00-08:00")),
			("/says", serde_json::json!("moved")),
			("/outcomeId", serde_json::json!("mail-18f0000000000006")),
			("/appointment", serde_json::Value::Null),
			("/appointment/mode", serde_json::json!("fax")),
			("/appointment/join", serde_json::json!("http://meet.northline-systems.example/intro")),
			("/appointment/place", serde_json::json!("Davis office ")),
			("/appointment/at/day", serde_json::json!("2026-02-30")),
			("/appointment/at/time", serde_json::json!("2 PM")),
			("/appointment/at/zone", serde_json::json!("PST")),
		] {
			let mut file = booked.clone();
			*file.pointer_mut(pointer).unwrap() = value;
			off.push(file);
		}
		let mut noted = booked.clone();
		noted["note"] = serde_json::json!("See you then");
		off.push(noted);
		let mut unsaid = booked.clone();
		unsaid.as_object_mut().unwrap().remove("appointment");
		off.push(unsaid);
		let mut both = cancelled;
		both["appointment"] = booked["appointment"].clone();
		off.push(both.clone());
		both["appointment"] = serde_json::Value::Null;
		off.push(both);
		for (seq, file) in (10..).zip(&mut off) {
			// Each a message of its own, so no two share a name.
			let id = String::from(file["id"].as_str().unwrap());
			file["id"] = serde_json::json!(id + &seq.to_string());
			let name = booking_name(file);
			assert!(super::mail_read(&name, file.to_string().as_bytes(), "2027-01-03T18:00:00.000Z").is_none(), "{file}");
			fake.add_outcome(seq, &name, &file.to_string());
		}
		fake.add_outcome(50, "booking-mail-18f0000000000005-18f0000000000099.json", &booked.to_string());
		let outcome = pass_at(&pool, &fake, "2027-01-03T18:00:00.000Z").await.unwrap();
		assert_eq!(outcome.kept, 0);
		assert_eq!(outcome.refused, vec!["not_an_outcome"; off.len() + 1]);
		let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs_event").fetch_one(&pool).await.unwrap();
		assert_eq!(held, 0);
	}

	/// A step settled under an id the record holds as another event is kept
	/// and never recorded, counted once. A step file held with no event
	/// under its id at all (none reaches that today: one is recorded as it is
	/// kept) is never counted as an outcome waiting to be recorded either.
	#[tokio::test]
	async fn a_step_settled_under_a_held_id_is_kept_and_never_waits() {
		let (pool, fake) = (pool().await, Fake::default());
		taken(&pool, "step-mail-90", APPLIED).await;
		let (name, body) = mail_step("mail-90", &serde_json::json!({ "settled": "lapsed" }));
		fake.add_outcome(1, &name, &body);
		let outcome = pass_at(&pool, &fake, "2026-12-13T18:00:00.000Z").await.unwrap();
		assert!(outcome.refused.is_empty());
		assert_eq!(outcome.kept, 1);
		assert!(steps_settled(&pool).await.is_empty());
		let (name, body) = mail_step("mail-91", &serde_json::json!({ "settled": "lapsed" }));
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'outcome', ?2, 2, 's', 0, ?3, 'now')")
			.bind(OWNER)
			.bind(&name)
			.bind(body.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		// So is news that an application goes on, held with no event.
		let (name, file) = going_on("mail-92", APPLIED, "2026-12-08T18:04:11Z", "2026-12-08");
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'outcome', ?2, 4, 's', 0, ?3, 'now')")
			.bind(OWNER)
			.bind(&name)
			.bind(file.to_string().as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		// So is a booking held with no event.
		let booking = &bookings()[0];
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'outcome', ?2, 3, 's', 0, ?3, 'now')")
			.bind(OWNER)
			.bind(booking_name(booking))
			.bind(booking.to_string().as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(mailbox_repo::outcomes_unrecorded(&mut conn, OWNER).await.unwrap(), 0);
	}

	#[tokio::test]
	async fn no_transcript_is_filed_for_a_deleted_subject() {
		let (pool, fake) = (pool().await, Fake::default());
		heard(&pool, "n1", "ggml-small-q5_1.bin", "하나").await;
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(OWNER).execute(&pool).await.unwrap();
		// The note and transcript a deletion took, written again by hand, as a
		// race with the transcriber could leave them for a moment.
		heard(&pool, "n1", "ggml-small-q5_1.bin", "하나").await;
		let outcome = pass(&pool, &fake).await.unwrap();
		assert!(outcome.no_account);
		assert_eq!(outcome.filed, 0);
		assert!(outgoing_transcripts(&pool).await.is_empty());
		assert!(fake.puts.lock().unwrap().is_empty());
	}

	/// docs/identity.md invariant 19: a transcript's text reaches no log line,
	/// and neither does the mailbox's URL.
	#[tokio::test]
	async fn no_transcript_text_or_mailbox_url_reaches_a_log_line() {
		let (captured, _guard) = crate::privacy::capture();
		let (pool, fake) = (pool().await, Fake::default());
		heard(&pool, "n1", "ggml-small-q5_1.bin", "비밀스러운 문장").await;
		crate::mailbox::log_pass(&pass(&pool, &fake).await, crate::mailbox::bell::Cause::Ring);
		*fake.puts_fail.lock().unwrap() = true;
		heard(&pool, "n2", "ggml-small-q5_1.bin", "비밀스러운 문장").await;
		crate::mailbox::log_pass(&pass(&pool, &fake).await, crate::mailbox::bell::Cause::Ring);
		let lines = captured.lines();
		assert!(lines.iter().any(|line| line.contains("filed")), "sanity check: the pass was logged: {lines:?}");
		assert!(lines.iter().any(|line| line.contains("failed")), "sanity check: the failure was logged: {lines:?}");
		for line in &lines {
			assert!(!line.contains("비밀"), "a transcript's text reached a log line");
			assert!(!line.contains("mailbox.example.test"), "the mailbox's URL reached a log line");
		}
	}

	/// The mailbox as the archive token sees it: every folder's live files,
	/// what it archived, the routine's open asks, and every archive asked of
	/// it. A request with home's token gets an empty `brief` and nothing else.
	/// One live file: (folder, seq, name, body, live since).
	type Live = (String, i64, String, String, String);

	#[derive(Default)]
	struct Vault {
		live: Mutex<Vec<Live>>,
		/// (folder, name, sha256)
		archived: Mutex<Vec<(String, String, String)>>,
		/// (folder, name)
		wanted: Mutex<Vec<(String, String)>>,
		/// The live copies every run they are for has read, by `seq`.
		read: Mutex<Vec<i64>>,
		/// (path, If-Match) of each archive asked for
		deletes: Mutex<Vec<(String, Option<String>)>>,
		/// An archive asked for fails to reach the mailbox (`Reach::Never`),
		/// or is done and its answer lost (`Reach::AnswerLost`).
		deletes_reach: Mutex<Option<Reach>>,
		/// Home's own listings and reads fail to reach the mailbox.
		reads_fail: Mutex<bool>,
		/// Every request, as `<METHOD> <path>`, either token's.
		seen: Mutex<Vec<String>>,
		/// Home's memory of each routine's last index, kept across passes.
		last_index: LastIndexes,
	}

	fn sha(body: &str) -> String {
		hex::encode(Sha256::digest(body.as_bytes()))
	}

	#[derive(Clone, Copy)]
	enum Reach {
		Never,
		AnswerLost,
	}

	impl Vault {
		fn add(&self, folder: &str, seq: i64, name: &str, body: &str, live_since: &str) {
			self
				.live
				.lock()
				.unwrap()
				.push((folder.to_owned(), seq, name.to_owned(), body.to_owned(), live_since.to_owned()));
		}

		fn names(&self) -> Vec<String> {
			self.live.lock().unwrap().iter().map(|(_, _, name, ..)| name.clone()).collect()
		}

		/// An archive asked for, as the mailbox answers it: these bytes live
		/// go, these bytes gone already are `unchanged`.
		fn archive(&self, folder: String, name: String, path: String, if_match: Option<&str>) -> Result<Response, &'static str> {
			self.deletes.lock().unwrap().push((path, if_match.map(str::to_owned)));
			let reach = *self.deletes_reach.lock().unwrap();
			if matches!(reach, Some(Reach::Never)) {
				return Err("connection refused");
			}
			let tag = |held: &str| if_match == Some(&*(String::from("\"") + held + "\""));
			let held = self
				.live
				.lock()
				.unwrap()
				.iter()
				.find(|(f, _, n, ..)| *f == folder && *n == name)
				.map(|(.., body, _)| sha(body));
			let Some(held) = held else {
				let archived = self.archived.lock().unwrap().iter().any(|(f, n, h)| *f == folder && *n == name && tag(h));
				return Ok(if archived {
					answer(200, r#"{"change":"unchanged"}"#)
				} else {
					answer(404, r#"{"error":"not_found"}"#)
				});
			};
			if !tag(&held) {
				return Ok(answer(412, r#"{"error":"mismatch"}"#));
			}
			self.live.lock().unwrap().retain(|(f, _, n, ..)| !(*f == folder && *n == name));
			self.archived.lock().unwrap().push((folder, name, held));
			if matches!(reach, Some(Reach::AnswerLost)) {
				return Err("connection reset");
			}
			Ok(answer(200, r#"{"change":"archived"}"#))
		}
	}

	impl MailboxTransport for &Vault {
		type Error = &'static str;

		async fn send(&self, request: Request) -> Result<Response, Self::Error> {
			let path = request.url.strip_prefix(BASE).unwrap().to_owned();
			let verb = match request.method {
				Method::Get => "Get ",
				Method::Put => "Put ",
				Method::Delete => "Delete ",
			};
			self.seen.lock().unwrap().push(String::from(verb) + &path);
			if request.token.expose() == "home-token" {
				// The index a pass puts once it holds a digest (`index`), and what
				// home heard in a note.
				if request.method == Method::Put && ["/v1/index/items/", "/v1/transcript/items/", "/v1/spoken/items/"].iter().any(|put| path.starts_with(put)) {
					return Ok(answer(201, r#"{"change":"added","seq":1}"#));
				}
				assert!(
					request.method == Method::Get
						&& [
							"/v1/brief/items",
							"/v1/scene/items",
							"/v1/drama/items",
							"/v1/run/items",
							"/v1/leetype/items",
							"/v1/picked/items",
							"/v1/outcome/items"
						]
						.iter()
						.any(|read| path.starts_with(read)),
					"home's token: {path}"
				);
				if *self.reads_fail.lock().unwrap() {
					return Err("connection refused");
				}
			} else {
				assert_eq!(request.token.expose(), "archive-token");
				assert!(!path.starts_with("/v1/index/"), "archiving never walks home's index: {path}");
			}
			let query = |key: &str| -> Option<i64> { path.split(['?', '&']).find_map(|pair| pair.strip_prefix(key)?.strip_prefix('=')?.parse().ok()) };
			let (after, limit) = (query("after").unwrap_or(0), query("limit").unwrap_or(50));
			let mut parts = path.trim_start_matches("/v1/").splitn(3, '/');
			let (folder, rest) = (parts.next().unwrap().to_owned(), parts.next().unwrap().to_owned());
			let name = parts.next().map(str::to_owned);
			match (request.method, rest.split('?').next().unwrap(), name) {
				(Method::Get, "items", None) => {
					let listed: Vec<serde_json::Value> = self
						.live
						.lock()
						.unwrap()
						.iter()
						.filter(|(f, seq, ..)| *f == folder && *seq > after)
						.take(usize::try_from(limit).unwrap())
						.map(|(f, seq, name, body, since)| {
							let mut item = serde_json::json!({
								"seq": seq, "name": name, "size": body.len(), "sha256": sha(body),
								"contentType": "application/json", "putAt": "2026-01-01T00:00:00.000Z", "liveSince": since
							});
							if f == "spoken" {
								let read = self.read.lock().unwrap().contains(seq).then_some("2026-10-23T14:00:00.000Z");
								item["readBy"] = serde_json::json!([]);
								item["readAt"] = serde_json::json!(read);
							}
							item
						})
						.collect();
					Ok(answer(200, &serde_json::json!({ "items": listed }).to_string()))
				}
				// What some-ui's Worker answers for a key whose week's Monday
				// has not come.
				(Method::Get, "items", Some(name)) if folder == "quickfire-key" && name.contains("held") => Ok(answer(403, r#"{"error":"forbidden"}"#)),
				(Method::Get, "items", Some(name)) => {
					let found = self
						.live
						.lock()
						.unwrap()
						.iter()
						.find(|(f, _, n, ..)| *f == folder && *n == name)
						.map(|(_, _, _, body, _)| body.clone());
					Ok(found.map_or_else(|| answer(404, "{}"), |body| answer(200, &body)))
				}
				(Method::Get, "wanted", None) => {
					let asks: Vec<serde_json::Value> = self
						.wanted
						.lock()
						.unwrap()
						.iter()
						.filter(|(f, _)| *f == folder)
						.map(|(_, name)| serde_json::json!({ "name": name, "askedAt": "2026-10-23T14:00:00.000Z" }))
						.collect();
					Ok(answer(200, &serde_json::json!({ "items": asks }).to_string()))
				}
				(Method::Delete, "items", Some(name)) => self.archive(folder, name, path, request.if_match.as_deref()),
				(Method::Put, "items", Some(name)) => {
					let body = String::from_utf8(request.body.unwrap()).unwrap();
					let archived = self.archived.lock().unwrap().iter().any(|(f, n, h)| *f == folder && *n == name && *h == sha(&body));
					if !archived {
						return Ok(answer(409, r#"{"error":"conflict"}"#));
					}
					self.wanted.lock().unwrap().retain(|(f, n)| !(*f == folder && *n == name));
					self.add(&folder, 99, &name, &body, "2026-10-23T15:00:00.000Z");
					Ok(answer(201, r#"{"change":"restored","seq":99}"#))
				}
				other => panic!("the archive token asked for {other:?}"),
			}
		}
	}

	const OLD: &str = "2026-07-01T00:00:00.000Z";
	const YOUNG: &str = "2026-10-01T00:00:00.000Z";
	/// Over the 30 days the owner's words stay, and under the 90 the rest does.
	const FORTY_DAYS: &str = "2026-09-13T00:00:00.000Z";

	async fn archive_pass(pool: &SqlitePool, vault: &Vault) -> Outcome {
		archive_pass_ending(pool, vault).await.unwrap()
	}

	async fn archive_pass_ending(pool: &SqlitePool, vault: &Vault) -> Result<Outcome, super::PassError> {
		vault_pass_at(pool, vault, "2026-10-23T15:00:00.000Z").await
	}

	async fn vault_pass_at(pool: &SqlitePool, vault: &Vault, now: &str) -> Result<Outcome, super::PassError> {
		let home = Mailbox::new(BASE, Token::new(String::from("home-token")), vault).unwrap();
		let archive = Mailbox::new(BASE, Token::new(String::from("archive-token")), vault).unwrap();
		let archiving = super::Archiving {
			mailbox: &archive,
			after_days: 90,
		};
		run_once(pool, &home, Some(&archiving), OWNER, &DeletionLock::default(), SETTLE, &vault.last_index, &|| {
			String::from(now)
		})
		.await
	}

	async fn archived_home(pool: &SqlitePool) -> Vec<(String, String, Vec<u8>)> {
		sqlx::query_as("SELECT folder, name, body FROM mailbox_archive ORDER BY folder, name")
			.fetch_all(pool)
			.await
			.unwrap()
	}

	/// Home put `name` in the mailbox's `spoken` folder at `at`, and it is live there.
	async fn put_spoken(pool: &SqlitePool, vault: &Vault, seq: i64, name: &str, at: &str) {
		for sql in [
			"INSERT INTO mailbox_outgoing (subject_id, folder, name, sha256, body, filed_at) VALUES (?1, 'spoken', ?2, 's', x'7b7d', ?3)",
			"INSERT INTO mailbox_handed (subject_id, folder, name, answer, handed_at) VALUES (?1, 'spoken', ?2, 'added', ?3)",
		] {
			sqlx::query(sql).bind(OWNER).bind(name).bind(at).execute(pool).await.unwrap();
		}
		vault.add("spoken", seq, name, "{}", at);
	}

	/// How many requests the passes since the last call made for `spoken`.
	fn asked_of_spoken(vault: &Vault) -> usize {
		std::mem::take(&mut *vault.seen.lock().unwrap()).iter().filter(|seen| seen.contains("/v1/spoken/")).count()
	}

	/// paulgsc/some-ui#4724, C3223: a note said with Speak leaves as soon as
	/// every run it is for has read it, wherever it is in the folder; one
	/// somebody hasn't read after its 30 days, and is counted apart.
	#[tokio::test]
	async fn a_spoken_note_goes_home_once_it_is_read_and_an_unread_one_at_its_age() {
		let (pool, vault) = (pool().await, Vault::default());
		put_spoken(&pool, &vault, 1, "spoken-a-1.json", FORTY_DAYS).await;
		put_spoken(&pool, &vault, 2, "spoken-b-1.json", YOUNG).await;
		put_spoken(&pool, &vault, 3, "spoken-c-1.json", YOUNG).await;
		vault.read.lock().unwrap().push(3);
		let outcome = archive_pass(&pool, &vault).await;
		assert_eq!(outcome.archived, ["aged_unread", "archived"]);
		assert_eq!(vault.names(), ["spoken-b-1.json"], "nobody has read it, and it is young");
		let home: Vec<_> = archived_home(&pool).await.into_iter().map(|(_, name, _)| name).collect();
		assert_eq!(home, ["spoken-a-1.json", "spoken-c-1.json"], "their bytes are home's first");
	}

	/// MI6: an idle pass asks nothing of the folder. A walk is owed when the
	/// process starts and when the mailbox rings, once home has put a note
	/// there; else once a day, and only while one may be there.
	#[tokio::test]
	async fn the_spoken_folder_is_listed_only_when_a_note_may_be_ready_to_leave() {
		let (pool, vault) = (pool().await, Vault::default());
		let at = |now: &'static str| vault_pass_at(&pool, &vault, now);
		at("2026-10-23T15:00:00.000Z").await.unwrap();
		assert_eq!(asked_of_spoken(&vault), 0, "home has put none");

		put_spoken(&pool, &vault, 1, "spoken-a-1.json", "2026-10-23T15:10:00.000Z").await;
		at("2026-10-23T15:15:00.000Z").await.unwrap();
		assert_eq!(asked_of_spoken(&vault), 2, "its asks and its files");
		at("2026-10-24T15:00:00.000Z").await.unwrap();
		assert_eq!(asked_of_spoken(&vault), 0, "within a day, and nothing rang");
		at("2026-10-20T15:00:00.000Z").await.unwrap();
		assert_eq!(asked_of_spoken(&vault), 2, "the clock was set back: the last walk says nothing of now");

		vault.last_index.spoken_walked.lock().await.rang();
		at("2026-10-24T15:05:00.000Z").await.unwrap();
		assert_eq!(asked_of_spoken(&vault), 2, "it rang, though nobody has read it");
		vault.read.lock().unwrap().push(1);
		at("2026-10-25T15:05:00.000Z").await.unwrap();
		assert_eq!(asked_of_spoken(&vault), 4, "a day on it is found read, fetched and let go");
		assert!(vault.names().is_empty());

		at("2026-10-30T15:00:00.000Z").await.unwrap();
		assert_eq!(asked_of_spoken(&vault), 0, "none is there, however long it has been");
		put_spoken(&pool, &vault, 2, "spoken-b-1.json", "2026-10-30T15:10:00.000Z").await;
		at("2026-10-30T15:15:00.000Z").await.unwrap();
		assert_eq!(asked_of_spoken(&vault), 2, "one put since is");
	}

	/// What stays live at the head, a file home holds other bytes of among
	/// it, never holds back a read note behind it, however many there are: a
	/// walk goes on from where the last one stopped.
	#[tokio::test]
	async fn read_notes_behind_many_that_stay_all_leave_over_a_few_passes() {
		let (pool, vault) = (pool().await, Vault::default());
		put_spoken(&pool, &vault, 1, "spoken-other-1.json", YOUNG).await;
		sqlx::query(
			"INSERT INTO mailbox_archive (subject_id, folder, name, seq, sha256, size, put_at, body, kept_at)
			 VALUES (?1, 'spoken', 'spoken-other-1.json', 9, 'other', 2, 'then', x'7b7d', 'then')",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		for seq in 2..=(i64::from(super::PAGE_LIMIT) + 12) {
			put_spoken(&pool, &vault, seq, &["spoken-young-", &seq.to_string(), ".json"].concat(), YOUNG).await;
		}
		for seq in 100..145 {
			put_spoken(&pool, &vault, seq, &["spoken-read-", &seq.to_string(), ".json"].concat(), YOUNG).await;
		}
		vault.read.lock().unwrap().extend(std::iter::once(1).chain(100..145));
		let mut passes = Vec::new();
		for _ in 0..4 {
			let outcome = archive_pass(&pool, &vault).await;
			passes.push((outcome.archived.iter().filter(|answer| **answer == "archived").count(), outcome.more));
		}
		assert_eq!(passes, [(20, true), (20, true), (5, false), (0, false)]);
		assert!(vault.names().iter().all(|name| !name.contains("read")));
		asked_of_spoken(&vault);
		archive_pass(&pool, &vault).await;
		assert_eq!(asked_of_spoken(&vault), 0, "the walk has ended");
	}

	/// An ask home can't answer stays counted as open on the passes that don't
	/// list it, so the owner hears of it as of any other folder's.
	#[tokio::test]
	async fn a_spoken_ask_home_cannot_answer_stays_open_between_walks() {
		let (pool, vault) = (pool().await, Vault::default());
		put_spoken(&pool, &vault, 1, "spoken-a-1.json", YOUNG).await;
		vault.wanted.lock().unwrap().push((String::from("spoken"), String::from("spoken-lost-1.json")));
		assert_eq!(archive_pass(&pool, &vault).await.restored, ["missing"]);
		assert!(archive_pass(&pool, &vault).await.restored.is_empty());
		assert_eq!(vault.last_index.spoken_walked.lock().await.open, 1);
		vault.wanted.lock().unwrap().clear();
		vault.last_index.spoken_walked.lock().await.rang();
		archive_pass(&pool, &vault).await;
		assert_eq!(vault.last_index.spoken_walked.lock().await.open, 0);
	}

	/// A walk that breaks off is owed again, and one asked back stays until it
	/// is read again.
	#[tokio::test]
	async fn a_spoken_note_asked_back_returns_and_a_walk_cut_short_is_made_again() {
		let (pool, vault) = (pool().await, Vault::default());
		put_spoken(&pool, &vault, 1, "spoken-a-1.json", YOUNG).await;
		vault.read.lock().unwrap().push(1);
		*vault.deletes_reach.lock().unwrap() = Some(Reach::Never);
		assert!(archive_pass_ending(&pool, &vault).await.is_err());
		*vault.deletes_reach.lock().unwrap() = None;
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived"]);

		vault.wanted.lock().unwrap().push((String::from("spoken"), String::from("spoken-a-1.json")));
		assert!(archive_pass(&pool, &vault).await.restored.is_empty(), "nothing rang");
		vault.last_index.spoken_walked.lock().await.rang();
		let outcome = archive_pass(&pool, &vault).await;
		assert_eq!((outcome.restored, outcome.archived), (vec!["restored"], vec![]));
		vault.read.lock().unwrap().push(99);
		vault.last_index.spoken_walked.lock().await.rang();
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived"]);
	}

	#[tokio::test]
	async fn an_old_file_is_stored_home_before_the_mailbox_drops_it_and_a_young_one_stays() {
		let (pool, vault) = (pool().await, Vault::default());
		let (old, old_body) = digest("2026-07-01");
		let (young, young_body) = digest("2026-10-01");
		vault.add("brief", 1, &old, &old_body, OLD);
		vault.add("brief", 2, &young, &young_body, YOUNG);
		vault.add("decisions", 3, "decisions-2026-07-01.json", "{}", OLD);
		let outcome = archive_pass(&pool, &vault).await;
		assert_eq!(outcome.archived, ["archived", "archived"]);
		assert_eq!(vault.names(), [young], "ninety days are counted from when it went live");
		assert_eq!(
			archived_home(&pool).await,
			[
				(String::from("brief"), old.clone(), old_body.clone().into_bytes()),
				(String::from("decisions"), String::from("decisions-2026-07-01.json"), b"{}".to_vec()),
			]
		);
		assert_eq!(
			vault.deletes.lock().unwrap()[0],
			(String::from("/v1/brief/items/") + &old, Some(String::from("\"") + &sha(&old_body) + "\"")),
			"the archive names the bytes home stored"
		);
		assert!(archive_pass(&pool, &vault).await.archived.is_empty(), "nothing old is left");
	}

	/// The mailbox drops an owner's essay after its ninety days, and home, whose
	/// copy is the essay, still holds it for its owner alone.
	#[tokio::test]
	async fn an_owners_essay_outlives_the_mailboxs_copy_of_it() {
		let (pool, vault) = (pool().await, Vault::default());
		let body = serde_json::json!({ "schema": "some-ui.cut-list/2", "stamp": { "date": "2026-07-01" }, "shots": [] }).to_string();
		vault.add("brief", 1, "cards-essay-quickfire-2026-w27-2026-07-01.json", &body, OLD);
		// Pulled by one pass and archived by it or the next.
		let mut archived = archive_pass(&pool, &vault).await.archived;
		archived.extend(archive_pass(&pool, &vault).await.archived);
		assert_eq!(archived, ["archived"]);
		assert!(vault.names().is_empty(), "the mailbox has dropped it");
		let mut conn = pool.acquire().await.unwrap();
		let essays = cards_essay_repo::held(&mut conn, cards_essay_repo::Reader::Home).await.unwrap();
		assert_eq!(essays.len(), 1);
		for (who, reader, holds) in [
			("the owner", cards_essay_repo::Reader::Account(OWNER), true),
			("home", cards_essay_repo::Reader::Home, true),
			("another account", cards_essay_repo::Reader::Account("them"), false),
		] {
			assert_eq!(cards_essay_repo::holds(&mut conn, reader, &essays[0].key).await.unwrap(), holds, "{who}");
		}
	}

	#[tokio::test]
	async fn a_file_home_cannot_store_stays_live() {
		let (held, vault) = (pool().await, Vault::default());
		let (old, body) = digest("2026-07-01");
		vault.add("brief", 1, &old, &body, OLD);
		sqlx::query(
			"INSERT INTO mailbox_archive (subject_id, folder, name, seq, sha256, size, put_at, body, kept_at) VALUES (?1, 'brief', ?2, 1, 'other', 2, 'then', x'7b7d', 'now')",
		)
		.bind(OWNER)
		.bind(&old)
		.execute(&held)
		.await
		.unwrap();
		assert_eq!(archive_pass(&held, &vault).await.archived, ["rewritten"]);
		assert!(vault.deletes.lock().unwrap().is_empty(), "the mailbox was not asked to drop it");
		assert_eq!(vault.names(), std::slice::from_ref(&old));

		let (gone, vault) = (pool().await, Vault::default());
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(OWNER).execute(&gone).await.unwrap();
		vault.add("brief", 1, &old, &body, OLD);
		assert!(archive_pass(&gone, &vault).await.no_account);
		assert!(vault.deletes.lock().unwrap().is_empty(), "nor for a subject with no account");
	}

	#[tokio::test]
	async fn an_ask_is_answered_from_home_and_one_home_lacks_stays_open() {
		let (pool, vault) = (pool().await, Vault::default());
		let (kept, body) = digest("2026-07-01");
		vault.add("brief", 1, &kept, &body, OLD);
		archive_pass(&pool, &vault).await;
		vault
			.archived
			.lock()
			.unwrap()
			.push((String::from("brief"), String::from("digest-2026-06-01.json"), String::from("sha")));
		*vault.wanted.lock().unwrap() = vec![(String::from("brief"), kept.clone()), (String::from("brief"), String::from("digest-2026-06-01.json"))];
		let outcome = archive_pass(&pool, &vault).await;
		assert_eq!(outcome.restored, ["restored", "missing"]);
		assert_eq!(vault.names(), std::slice::from_ref(&kept), "the same bytes are live again");
		assert_eq!(vault.live.lock().unwrap()[0].3, body);
		assert_eq!(vault.wanted.lock().unwrap().len(), 1, "the one home lacks stays asked");
		assert!(outcome.archived.is_empty(), "a file just put back is not old");
	}

	/// #1201: an ask home cannot answer stays open, so every pass meets it
	/// again. It is held as a level, not counted: two passes over the same ask
	/// hold it at one, and it clears once the routine no longer asks.
	#[tokio::test]
	async fn an_ask_home_cannot_answer_is_held_open_and_never_counted() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, vault) = (pool().await, Vault::default());
		*vault.wanted.lock().unwrap() = vec![(String::from("brief"), String::from("digest-2026-06-01.json"))];
		assert_eq!(archive_pass(&pool, &vault).await.restored, ["missing"]);
		assert_eq!(open_level(&snapshotter, "restore"), Some(1.0));
		// Set apart from what a pass sets: the pass replaces it, never adds.
		crate::failure::open(crate::failure::Step::MailboxRestore, 9);
		assert_eq!(archive_pass(&pool, &vault).await.restored, ["missing"]);
		assert_eq!(open_level(&snapshotter, "restore"), Some(1.0), "the same ask, met again, is one");
		vault.wanted.lock().unwrap().clear();
		// Set apart from what a pass sets, so a 0 read is the pass's own.
		crate::failure::open(crate::failure::Step::MailboxRestore, 9);
		archive_pass(&pool, &vault).await;
		assert_eq!(open_level(&snapshotter, "restore"), Some(0.0));
	}

	#[tokio::test]
	async fn files_put_back_never_hold_back_a_new_digest() {
		let (pool, vault) = (pool().await, Vault::default());
		let days: Vec<(String, String)> = (1..=25).map(|n| digest(&(String::from("2026-09-") + &format_day(n)))).collect();
		for (n, (name, body)) in (1..).zip(&days) {
			vault.add("brief", n, name, body, YOUNG);
		}
		while archive_pass(&pool, &vault).await.kept > 0 {}
		assert_eq!(held(&pool).await.len(), 25);
		// All 25 come back under new seqs, ahead of the next digest.
		vault.live.lock().unwrap().clear();
		for (n, (name, body)) in (100..).zip(&days) {
			vault.add("brief", n, name, body, YOUNG);
		}
		let (next, body) = digest("2026-10-23");
		vault.add("brief", 200, &next, &body, YOUNG);
		assert_eq!(archive_pass(&pool, &vault).await.kept, 1, "the new digest, in one pass");
		assert_eq!(held(&pool).await.last(), Some(&next));
	}

	#[tokio::test]
	async fn the_routines_word_sets_and_dramas_are_kept_like_digests() {
		let (pool, vault) = (pool().await, Vault::default());
		vault.add("scene", 1, "scene-2026-10-13_morning_session-.json", r#"{"schema":"some-ui.routine-scene/1"}"#, YOUNG);
		vault.add("drama", 2, "drama-20261012T145200123Z.json", "not json", OLD);
		vault.add("drama", 3, "drama-20261013T145200123Z.json", r#"{"schema":"some-ui.routine-drama/1"}"#, YOUNG);
		let outcome = archive_pass(&pool, &vault).await;
		assert_eq!((outcome.kept, outcome.refused), (2, vec!["not_json"]));
		let kept: Vec<(String, String)> = sqlx::query_as("SELECT folder, name FROM mailbox_item ORDER BY seq").fetch_all(&pool).await.unwrap();
		assert_eq!(
			kept,
			[
				(String::from("scene"), String::from("scene-2026-10-13_morning_session-.json")),
				(String::from("drama"), String::from("drama-20261013T145200123Z.json")),
			]
		);
		assert_eq!(outcome.archived, ["unread"], "a drama the phone never got stays in the mailbox");
	}

	#[tokio::test]
	async fn a_digest_the_feed_does_not_hold_is_not_archived() {
		let (pool, vault) = (pool().await, Vault::default());
		vault.add("brief", 1, "digest-2026-07-01.json", "not json", OLD);
		let outcome = archive_pass(&pool, &vault).await;
		assert_eq!((outcome.refused, outcome.archived), (vec!["not_json"], vec!["unread"]));
		assert!(vault.deletes.lock().unwrap().is_empty());
	}

	#[tokio::test]
	async fn files_that_stay_live_at_the_head_never_hold_back_older_ones() {
		let (pool, vault) = (pool().await, Vault::default());
		for n in 1..=55 {
			let name = String::from("decisions-2026-06-01-") + &n.to_string() + ".json";
			vault.add("decisions", n, &name, "{}", OLD);
			sqlx::query("INSERT INTO mailbox_archive (subject_id, folder, name, seq, sha256, size, put_at, body, kept_at) VALUES (?1, 'decisions', ?2, ?3, 'other', 2, 'then', x'7b7d', 'now')")
				.bind(OWNER)
				.bind(&name)
				.bind(n)
				.execute(&pool)
				.await
				.unwrap();
		}
		vault.add("decisions", 56, "decisions-2026-06-02.json", "{}", OLD);
		let outcome = archive_pass(&pool, &vault).await;
		assert_eq!(outcome.archived.iter().filter(|answer| **answer == "rewritten").count(), 55);
		assert_eq!(outcome.archived.last(), Some(&"archived"), "past two pages of stuck files");
		assert_eq!(vault.deletes.lock().unwrap().len(), 1, "and none of the stuck ones was asked to go");
	}

	#[tokio::test]
	async fn a_pass_archives_at_most_twenty() {
		let (pool, vault) = (pool().await, Vault::default());
		for n in 1..=25 {
			let (name, body) = digest(&(String::from("2026-06-") + &format_day(n)));
			vault.add("brief", i64::from(n), &name, &body, OLD);
		}
		assert_eq!(archive_pass(&pool, &vault).await.archived.len(), ITEMS_PER_PASS as usize);
		assert_eq!(archive_pass(&pool, &vault).await.archived.len(), 5, "the rest on the next pass");
		assert_eq!(archived_home(&pool).await.len(), 25);
	}

	#[tokio::test]
	async fn a_listing_error_still_hands_over_what_was_filed() {
		let (pool, fake) = (pool().await, Fake::default());
		filed(&pool, "decisions-2026-10-23.json").await;
		*fake.listing_fails.lock().unwrap() = true;
		let err = pass(&pool, &fake).await.unwrap_err();
		assert_eq!((err.classes(), err.outcome.handed), (vec!["transport"], vec!["added"]), "the phases are independent");
	}

	#[tokio::test]
	async fn every_failed_phase_is_reported_not_only_the_first() {
		let (pool, fake) = (pool().await, Fake::default());
		filed(&pool, "decisions-2026-10-23.json").await;
		*fake.listing_fails.lock().unwrap() = true;
		*fake.puts_fail.lock().unwrap() = true;
		let err = pass(&pool, &fake).await.unwrap_err();
		let phases: Vec<Phase> = err.failures.iter().map(|(phase, _)| *phase).collect();
		assert_eq!(phases, [Phase::Inbound, Phase::Outbound], "the second failure is not hidden behind the first");
		assert_eq!(err.classes(), ["transport"], "one class, counted once");
		assert_eq!(
			err.to_string(),
			"inbound: the mailbox could not be reached: connection refused; outbound: the mailbox could not be reached: connection refused"
		);
	}

	/// A `LeetType` session file as the routine puts it.
	/// A written reflection filed with home for the mailbox, as
	/// `PUT /routine/reflections/:id` files it, and the mailbox's answer to it
	/// recorded at `handed_at`.
	async fn reflection_handed(pool: &SqlitePool, id: &str, handed_at: &str) -> (String, String) {
		let reflection = reflection_repo::Reflection {
			id: id.to_owned(),
			session_id: String::from("s-7f3a91c2"),
			created_at: String::from("2026-07-01T00:00:00.000Z"),
			at_ms: None,
			body: reflection_repo::Written {
				kind: "text",
				text: String::from("The second scene felt slow."),
			},
		};
		let (name, body) = super::reflection_file(&reflection);
		let mut conn = pool.acquire().await.unwrap();
		let sha = hex::encode(Sha256::digest(&body));
		mailbox_repo::file_outgoing(&mut conn, OWNER, "reflection", &name, &sha, &body, handed_at).await.unwrap();
		mailbox_repo::record_handed(&mut conn, OWNER, "reflection", &name, mailbox_repo::Answer::Added, handed_at)
			.await
			.unwrap();
		(name, String::from_utf8(body).unwrap())
	}

	/// The ledger's MI6 (paulgsc/some-ui `packages/assurance`): with nothing
	/// to do, an archiving pass lists the seven folders home reads, ten folders'
	/// asks and ten folders' live files, 27 requests, and none of them is for
	/// written reflections, whether home filed none, or only ones too young.
	#[tokio::test]
	async fn an_idle_pass_asks_nothing_of_reflections() {
		let (pool, vault) = (pool().await, Vault::default());
		archive_pass(&pool, &vault).await;
		let idle = vault.seen.lock().unwrap().clone();
		assert_eq!(idle.len(), 27, "{idle:?}");
		assert!(!idle.iter().any(|path| path.contains(" /v1/reflection/")), "{idle:?}");

		let (name, body) = reflection_handed(&pool, "r-young", YOUNG).await;
		vault.add("reflection", 1, &name, &body, YOUNG);
		// Its arrival moves the reflections index once: work, not idle.
		assert_eq!(archive_pass(&pool, &vault).await.indexed, ["added"]);
		vault.seen.lock().unwrap().clear();
		assert!(archive_pass(&pool, &vault).await.archived.is_empty());
		let requests = vault.seen.lock().unwrap().clone();
		assert_eq!(requests.len(), 27, "a reflection too young to archive costs no request: {requests:?}");
		assert!(!requests.iter().any(|path| path.contains(" /v1/reflection/")), "{requests:?}");
	}

	/// docs/identity.md invariant 21: an old written reflection is stored home
	/// before the mailbox drops it, as any file is, and the folder is listed
	/// only while one is due; its asks are never listed.
	#[tokio::test]
	async fn an_old_reflection_is_archived_once_and_its_asks_are_never_listed() {
		let (pool, vault) = (pool().await, Vault::default());
		let (old, old_body) = reflection_handed(&pool, "r-old", OLD).await;
		let (young, young_body) = reflection_handed(&pool, "r-young", YOUNG).await;
		vault.add("reflection", 1, &old, &old_body, OLD);
		vault.add("reflection", 2, &young, &young_body, YOUNG);
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived"]);
		assert_eq!(vault.names(), [young]);
		assert_eq!(archived_home(&pool).await, [(String::from("reflection"), old, old_body.into_bytes())]);
		let requests = vault.seen.lock().unwrap().clone();
		assert!(!requests.iter().any(|path| path.contains(" /v1/reflection/wanted")), "{requests:?}");

		vault.seen.lock().unwrap().clear();
		assert!(archive_pass(&pool, &vault).await.archived.is_empty(), "nothing old is left");
		let requests = vault.seen.lock().unwrap().clone();
		assert!(
			!requests.iter().any(|path| path.contains(" /v1/reflection/")),
			"an archived one is due no more: {requests:?}"
		);
	}

	/// docs/identity.md invariant 21: a reflection home stored whose ask to
	/// archive it never reached the mailbox, or whose answer was lost, is
	/// asked for again by name on the next pass, though it is no longer due
	/// and its folder is not listed, until the mailbox answers; then an idle
	/// pass asks nothing of reflections again (MI6).
	#[tokio::test]
	async fn a_reflection_whose_archive_heard_no_answer_is_asked_for_again() {
		for (reach, again) in [(Reach::Never, "archived"), (Reach::AnswerLost, "unchanged")] {
			let (pool, vault) = (pool().await, Vault::default());
			let (name, body) = reflection_handed(&pool, "r-old", OLD).await;
			vault.add("reflection", 1, &name, &body, OLD);
			*vault.deletes_reach.lock().unwrap() = Some(reach);
			assert!(archive_pass_ending(&pool, &vault).await.is_err(), "the ask heard no answer");
			assert_eq!(archived_home(&pool).await.len(), 1, "home stored it before it asked");
			let answers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_archive_answer").fetch_one(&pool).await.unwrap();
			assert_eq!(answers, 0);

			*vault.deletes_reach.lock().unwrap() = None;
			vault.seen.lock().unwrap().clear();
			assert_eq!(archive_pass(&pool, &vault).await.archived, [again]);
			let requests = vault.seen.lock().unwrap().clone();
			let path = String::from("/v1/reflection/items/") + &name;
			assert!(
				requests.iter().filter(|seen| seen.contains(" /v1/reflection/")).eq([&(String::from("Delete ") + &path)]),
				"asked again by name, with no listing: {requests:?}"
			);
			assert_eq!(vault.deletes.lock().unwrap().last(), Some(&(path, Some(String::from("\"") + &sha(&body) + "\""))));
			assert!(vault.names().is_empty(), "the mailbox holds it no more");

			vault.seen.lock().unwrap().clear();
			assert!(archive_pass(&pool, &vault).await.archived.is_empty());
			let idle = vault.seen.lock().unwrap().clone();
			assert_eq!(idle.len(), 27, "{idle:?}");
			assert!(!idle.iter().any(|path| path.contains(" /v1/reflection/")), "answered, it is owed no more: {idle:?}");
		}
	}

	/// The same for a drama prompt: invariant 21, MI6.
	#[tokio::test]
	async fn a_prompt_whose_archive_heard_no_answer_is_asked_for_again() {
		for (reach, again) in [(Reach::Never, "archived"), (Reach::AnswerLost, "unchanged")] {
			let (pool, vault) = (pool().await, Vault::default());
			let (name, body) = prompt_handed(&pool, "drama-20260701T000000000Z", OLD).await;
			vault.add("prompt", 1, &name, &body, OLD);
			*vault.deletes_reach.lock().unwrap() = Some(reach);
			assert!(archive_pass_ending(&pool, &vault).await.is_err(), "the ask heard no answer");
			assert_eq!(archived_home(&pool).await.len(), 1, "home stored it before it asked");

			*vault.deletes_reach.lock().unwrap() = None;
			vault.seen.lock().unwrap().clear();
			assert_eq!(archive_pass(&pool, &vault).await.archived, [again]);
			let requests = vault.seen.lock().unwrap().clone();
			let path = String::from("/v1/prompt/items/") + &name;
			assert!(
				requests.iter().filter(|seen| seen.contains(" /v1/prompt/")).eq([&(String::from("Delete ") + &path)]),
				"asked again by name, with no listing: {requests:?}"
			);
			assert!(vault.names().is_empty(), "the mailbox holds it no more");

			vault.seen.lock().unwrap().clear();
			assert!(archive_pass(&pool, &vault).await.archived.is_empty());
			let idle = vault.seen.lock().unwrap().clone();
			assert_eq!(idle.len(), 27, "{idle:?}");
			assert!(!idle.iter().any(|path| path.contains(" /v1/prompt/")), "answered, it is owed no more: {idle:?}");
		}
	}

	#[tokio::test]
	async fn a_filed_reflection_is_handed_to_its_folder_as_text() {
		let (pool, fake) = (pool().await, Fake::default());
		let reflection = reflection_repo::Reflection {
			id: String::from("r1"),
			session_id: String::from("s-7f3a91c2"),
			created_at: String::from("2026-10-23T14:00:00.000Z"),
			at_ms: Some(61_000),
			body: reflection_repo::Written {
				kind: "text",
				text: String::from("More level two, please."),
			},
		};
		let (name, body) = super::reflection_file(&reflection);
		let sha = hex::encode(Sha256::digest(&body));
		mailbox_repo::file_outgoing(&mut pool.acquire().await.unwrap(), OWNER, "reflection", &name, &sha, &body, "2026-10-23T14:00:01.000Z")
			.await
			.unwrap();
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["added"]);
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/reflection/items/reflection-r1.json"]);
		let sent: serde_json::Value = serde_json::from_str(&fake.put_bodies.lock().unwrap()[0]).unwrap();
		assert_eq!(
			sent,
			serde_json::json!({
				"schema": "some-ui.reflection/1",
				"reflection": "r1",
				"session": "s-7f3a91c2",
				"at": "2026-10-23T14:00:00.000Z",
				"text": "More level two, please.",
			}),
			"the routine's minimum: no answers, no time into the session, no audio"
		);
	}

	/// A drama prompt filed with home for the mailbox, as
	/// `PUT /routine/prompts/:stamp` files it, and the mailbox's answer to it
	/// recorded at `handed_at`.
	async fn prompt_handed(pool: &SqlitePool, stamp: &str, handed_at: &str) -> (String, String) {
		let prompt = drama_prompt_repo::Prompt {
			stamp: stamp.to_owned(),
			text: String::from("Write the next scene."),
		};
		let (name, body) = super::prompt_file(&drama_prompt_repo::Asked::Drama(prompt));
		let mut conn = pool.acquire().await.unwrap();
		let sha = hex::encode(Sha256::digest(&body));
		mailbox_repo::file_outgoing(&mut conn, OWNER, "prompt", &name, &sha, &body, handed_at).await.unwrap();
		mailbox_repo::record_handed(&mut conn, OWNER, "prompt", &name, mailbox_repo::Answer::Added, handed_at)
			.await
			.unwrap();
		(name, String::from_utf8(body).unwrap())
	}

	/// The ledger's MI6 (paulgsc/some-ui `packages/assurance`): a drama
	/// prompt too young to archive costs an idle pass no request, so it stays
	/// 25, none of them for prompts.
	#[tokio::test]
	async fn an_idle_pass_asks_nothing_of_prompts() {
		let (pool, vault) = (pool().await, Vault::default());
		let (name, body) = prompt_handed(&pool, "drama-20261031T071503120Z", YOUNG).await;
		vault.add("prompt", 1, &name, &body, YOUNG);
		// Its arrival moves the reflections index once: work, not idle.
		assert_eq!(archive_pass(&pool, &vault).await.indexed, ["added"]);
		vault.seen.lock().unwrap().clear();
		assert!(archive_pass(&pool, &vault).await.archived.is_empty());
		let requests = vault.seen.lock().unwrap().clone();
		assert_eq!(requests.len(), 27, "a prompt too young to archive costs no request: {requests:?}");
		assert!(!requests.iter().any(|path| path.contains(" /v1/prompt/")), "{requests:?}");
	}

	/// docs/identity.md invariant 21: an old drama prompt is stored home
	/// before the mailbox drops it, as any file is, and the folder is listed
	/// only while one is due; its asks are never listed.
	#[tokio::test]
	async fn an_old_prompt_is_archived_once_and_its_asks_are_never_listed() {
		let (pool, vault) = (pool().await, Vault::default());
		let (old, old_body) = prompt_handed(&pool, "drama-20260701T000000000Z", OLD).await;
		let (young, young_body) = prompt_handed(&pool, "drama-20261031T071503120Z", YOUNG).await;
		vault.add("prompt", 1, &old, &old_body, OLD);
		vault.add("prompt", 2, &young, &young_body, YOUNG);
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived"]);
		assert_eq!(vault.names(), [young]);
		assert_eq!(archived_home(&pool).await, [(String::from("prompt"), old, old_body.into_bytes())]);
		let requests = vault.seen.lock().unwrap().clone();
		assert!(!requests.iter().any(|path| path.contains(" /v1/prompt/wanted")), "{requests:?}");

		vault.seen.lock().unwrap().clear();
		assert!(archive_pass(&pool, &vault).await.archived.is_empty(), "nothing old is left");
		let requests = vault.seen.lock().unwrap().clone();
		assert!(!requests.iter().any(|path| path.contains(" /v1/prompt/")), "an archived one is due no more: {requests:?}");
	}

	#[tokio::test]
	async fn a_filed_prompt_is_handed_to_its_folder_as_text() {
		let (pool, fake) = (pool().await, Fake::default());
		let prompt = drama_prompt_repo::Prompt {
			stamp: String::from("drama-20261023T140000000Z"),
			text: String::from("> **For an agent:** follow the prompt below.\n\nWrite the next scene."),
		};
		let (name, body) = super::prompt_file(&drama_prompt_repo::Asked::Drama(prompt));
		let sha = hex::encode(Sha256::digest(&body));
		mailbox_repo::file_outgoing(&mut pool.acquire().await.unwrap(), OWNER, "prompt", &name, &sha, &body, "2026-10-23T14:00:01.000Z")
			.await
			.unwrap();
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["added"]);
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/prompt/items/drama-20261023T140000000Z.prompt.json"]);
		let sent: serde_json::Value = serde_json::from_str(&fake.put_bodies.lock().unwrap()[0]).unwrap();
		assert_eq!(
			sent,
			serde_json::json!({
				"schema": "some-ui.drama-prompt/1",
				"prompt": "drama-20261023T140000000Z",
				"text": "> **For an agent:** follow the prompt below.\n\nWrite the next scene.",
			}),
			"the routine's minimum: the stamp and the markdown, no audio"
		);
	}

	fn episode_note(id: &str, take: Option<&str>) -> episode_note_repo::Note {
		episode_note_repo::Note {
			id: id.to_owned(),
			feed: String::from("playoff-delta"),
			episode: String::from("2026-SF-08"),
			at_ms: 61_000,
			categories: vec![String::from("shallow"), String::from("voice")],
			take: take.map(str::to_owned),
			written_at: String::from("2026-10-23T14:00:00.000Z"),
		}
	}

	/// A note on an episode filed with home for the mailbox, as
	/// `PUT /feeds/:feed/notes/:id` files it, and the mailbox's answer to it
	/// recorded at `handed_at`.
	async fn feedback_handed(pool: &SqlitePool, id: &str, handed_at: &str) -> (String, String) {
		let (name, body) = super::feedback_file(&episode_note(id, None));
		let mut conn = pool.acquire().await.unwrap();
		let sha = hex::encode(Sha256::digest(&body));
		mailbox_repo::file_outgoing(&mut conn, OWNER, "feedback", &name, &sha, &body, handed_at).await.unwrap();
		mailbox_repo::record_handed(&mut conn, OWNER, "feedback", &name, mailbox_repo::Answer::Added, handed_at)
			.await
			.unwrap();
		(name, String::from_utf8(body).unwrap())
	}

	/// paulgsc/some-ui#2745 (SFEED6): a note goes to `feedback` once, whole
	/// but for when it reached home, naming its take by id and nothing else
	/// of it.
	#[tokio::test]
	async fn a_filed_episode_note_is_handed_to_its_folder_naming_its_take_by_id() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = super::feedback_file(&episode_note("n1", Some("take-7")));
		let sha = hex::encode(Sha256::digest(&body));
		mailbox_repo::file_outgoing(&mut pool.acquire().await.unwrap(), OWNER, "feedback", &name, &sha, &body, "2026-10-23T14:00:01.000Z")
			.await
			.unwrap();
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["added"]);
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, Vec::<&str>::new(), "handed once");
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/feedback/items/feedback-n1.json"]);
		let sent: serde_json::Value = serde_json::from_str(&fake.put_bodies.lock().unwrap()[0]).unwrap();
		assert_eq!(
			sent,
			serde_json::json!({
				"schema": "some-ui.episode-note/1",
				"note": "n1",
				"feed": "playoff-delta",
				"episode": "2026-SF-08",
				"atMs": 61_000,
				"categories": ["shallow", "voice"],
				"take": "take-7",
				"writtenAt": "2026-10-23T14:00:00.000Z",
			})
		);
		let (_, unspoken) = super::feedback_file(&episode_note("n2", None));
		let unspoken: serde_json::Value = serde_json::from_slice(&unspoken).unwrap();
		assert_eq!(unspoken["take"], serde_json::Value::Null, "a note with no take says so");
	}

	/// MI6 and invariant 21: a note too young to archive costs an idle pass
	/// no request; an old one is stored home before the mailbox drops it, and
	/// its asks are never listed.
	#[tokio::test]
	async fn an_old_episode_note_is_archived_once_and_an_idle_pass_asks_nothing_of_notes() {
		let (pool, vault) = (pool().await, Vault::default());
		// The mailbox lists in `seq` order: the old note first. Home has filed
		// only the young one yet.
		let (old, old_body) = super::feedback_file(&episode_note("n-old", None));
		let old_body = String::from_utf8(old_body).unwrap();
		vault.add("feedback", 1, &old, &old_body, OLD);
		let (young, young_body) = feedback_handed(&pool, "n-young", YOUNG).await;
		vault.add("feedback", 2, &young, &young_body, YOUNG);
		assert!(archive_pass(&pool, &vault).await.archived.is_empty());
		let requests = vault.seen.lock().unwrap().clone();
		assert_eq!(requests.len(), 27, "a note too young to archive costs no request: {requests:?}");
		assert!(!requests.iter().any(|path| path.contains(" /v1/feedback/")), "{requests:?}");

		feedback_handed(&pool, "n-old", OLD).await;
		vault.seen.lock().unwrap().clear();
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived"]);
		assert_eq!(vault.names(), [young]);
		assert_eq!(archived_home(&pool).await, [(String::from("feedback"), old, old_body.into_bytes())]);
		let requests = vault.seen.lock().unwrap().clone();
		assert!(!requests.iter().any(|path| path.contains(" /v1/feedback/wanted")), "{requests:?}");

		vault.seen.lock().unwrap().clear();
		assert!(archive_pass(&pool, &vault).await.archived.is_empty(), "nothing old is left");
		let requests = vault.seen.lock().unwrap().clone();
		assert!(!requests.iter().any(|path| path.contains(" /v1/feedback/")), "an archived one is due no more: {requests:?}");
	}

	/// The same as a drama prompt's: invariant 21, MI6.
	#[tokio::test]
	async fn an_episode_note_whose_archive_heard_no_answer_is_asked_for_again() {
		for (reach, again) in [(Reach::Never, "archived"), (Reach::AnswerLost, "unchanged")] {
			let (pool, vault) = (pool().await, Vault::default());
			let (name, body) = feedback_handed(&pool, "n-old", OLD).await;
			vault.add("feedback", 1, &name, &body, OLD);
			*vault.deletes_reach.lock().unwrap() = Some(reach);
			assert!(archive_pass_ending(&pool, &vault).await.is_err(), "the ask heard no answer");
			assert_eq!(archived_home(&pool).await.len(), 1, "home stored it before it asked");

			*vault.deletes_reach.lock().unwrap() = None;
			vault.seen.lock().unwrap().clear();
			assert_eq!(archive_pass(&pool, &vault).await.archived, [again]);
			let requests = vault.seen.lock().unwrap().clone();
			let path = String::from("/v1/feedback/items/") + &name;
			assert!(
				requests.iter().filter(|seen| seen.contains(" /v1/feedback/")).eq([&(String::from("Delete ") + &path)]),
				"asked again by name, with no listing: {requests:?}"
			);
			assert!(vault.names().is_empty(), "the mailbox holds it no more");

			vault.seen.lock().unwrap().clear();
			assert!(archive_pass(&pool, &vault).await.archived.is_empty());
			let idle = vault.seen.lock().unwrap().clone();
			assert_eq!(idle.len(), 27, "{idle:?}");
			assert!(!idle.iter().any(|path| path.contains(" /v1/feedback/")), "answered, it is owed no more: {idle:?}");
		}
	}

	/// The owner's yes of 2026-12-23 (paulgsc/server#850): their words leave
	/// after 30 days, whatever `MAILBOX_ARCHIVE_DAYS` says, and no other folder
	/// does. Notes on episodes keep the rest's wait (#1713).
	#[test]
	fn the_owners_words_leave_after_thirty_days_and_nothing_else_does() {
		let thirty: Vec<&str> = ARCHIVES
			.iter()
			.filter(|folder| super::days_live(**folder, 90) == 30)
			.map(|folder| folder.as_str())
			.collect();
		assert_eq!(thirty, ["transcript", "reflection", "prompt", "pickup", "picked"]);
		assert!(ARCHIVES.iter().all(|folder| [30, 90].contains(&super::days_live(*folder, 90))));
	}

	/// 40 days before `archive_pass`'s moment is over 30 and under 90: a
	/// transcript goes, a digest stays.
	#[tokio::test]
	async fn a_transcript_goes_after_thirty_days_while_a_digest_of_its_age_stays() {
		let (pool, vault) = (pool().await, Vault::default());
		vault.add("transcript", 1, "transcript-n1-1.json", "{}", FORTY_DAYS);
		vault.add("transcript", 2, "transcript-n2-1.json", "{}", YOUNG);
		vault.add("brief", 3, "digest-2026-11-13.json", "{}", FORTY_DAYS);
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived"]);
		assert_eq!(
			archived_home(&pool).await,
			[(String::from("transcript"), String::from("transcript-n1-1.json"), b"{}".to_vec())]
		);
		assert_eq!(vault.names().len(), 2);
	}

	/// A take made ready goes to home's archive after 30 days, and its answer
	/// only once it has gone: an answer that went first would have the routine
	/// file the take again.
	#[tokio::test]
	async fn an_answer_is_archived_only_after_the_take_it_answers() {
		let (pool, vault) = (pool().await, Vault::default());
		let (pickup, picked) = ("pickup-n1-3.json", "picked-n1-3.json");
		answer_kept(&pool, &vault, picked, 2, FORTY_DAYS).await;
		assert!(archive_pass(&pool, &vault).await.archived.is_empty(), "home knows of no pickup due, so the answer stays");
		let requests = vault.seen.lock().unwrap().clone();
		assert_eq!(requests.len(), 27, "and neither folder is listed to archive it: {requests:?}");

		pickup_handed(&pool, &vault, pickup, 1, FORTY_DAYS).await;
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived", "archived"]);
		let deleted: Vec<String> = vault.seen.lock().unwrap().iter().filter(|path| path.starts_with("Delete ")).cloned().collect();
		assert_eq!(deleted.len(), 2);
		assert!(deleted[0].contains(pickup) && deleted[1].contains(picked), "{deleted:?}");
		assert!(vault.names().is_empty());

		vault.seen.lock().unwrap().clear();
		assert!(archive_pass(&pool, &vault).await.archived.is_empty());
		assert_eq!(vault.seen.lock().unwrap().len(), 27, "both answered, neither is listed again");
	}

	/// The mailbox refuses a file under 30 days old by its own clock, for
	/// good: home waits an hour more than that, so a skew under an hour gets
	/// none refused.
	#[tokio::test]
	async fn a_file_thirty_days_old_by_minutes_waits_for_the_clocks_to_agree() {
		// `archive_pass` runs at 2026-10-23T15:00.
		for (put, archived) in [("2026-09-23T14:30:00.000Z", 0), ("2026-09-23T13:59:00.000Z", 1)] {
			let (pool, vault) = (pool().await, Vault::default());
			pickup_handed(&pool, &vault, "pickup-n1-1.json", 1, put).await;
			assert_eq!(archive_pass(&pool, &vault).await.archived.len(), archived, "{put}");
		}
	}

	/// An answer home holds in `picked`, read at `at`.
	async fn answer_kept(pool: &SqlitePool, vault: &Vault, name: &str, seq: i64, at: &'static str) {
		vault.add("picked", seq, name, "{}", at);
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'picked', ?2, ?3, ?4, 2, x'7b7d', ?5)")
			.bind(OWNER)
			.bind(name)
			.bind(seq)
			.bind(hex::encode(Sha256::digest(b"{}")))
			.bind(at)
			.execute(pool)
			.await
			.unwrap();
	}

	/// A take made ready that home filed and the mailbox took at `at`.
	async fn pickup_handed(pool: &SqlitePool, vault: &Vault, name: &str, seq: i64, at: &'static str) {
		vault.add("pickup", seq, name, "{}", at);
		let mut conn = pool.acquire().await.unwrap();
		let sha = hex::encode(Sha256::digest(b"{}"));
		mailbox_repo::file_outgoing(&mut conn, OWNER, "pickup", name, &sha, b"{}", at).await.unwrap();
		mailbox_repo::record_handed(&mut conn, OWNER, "pickup", name, mailbox_repo::Answer::Added, at)
			.await
			.unwrap();
	}

	/// One answer free to go opens the folder; another as old, whose take is
	/// still live, stays with it.
	#[tokio::test]
	async fn an_answer_whose_take_is_still_live_stays_beside_one_that_goes() {
		let (pool, vault) = (pool().await, Vault::default());
		pickup_handed(&pool, &vault, "pickup-gone-1.json", 1, FORTY_DAYS).await;
		pickup_handed(&pool, &vault, "pickup-live-1.json", 2, YOUNG).await;
		answer_kept(&pool, &vault, "picked-live-1.json", 3, FORTY_DAYS).await;
		answer_kept(&pool, &vault, "picked-gone-1.json", 4, FORTY_DAYS).await;
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived", "unread", "archived"]);
		let mut left = vault.names();
		left.sort_unstable();
		assert_eq!(left, ["picked-live-1.json", "pickup-live-1.json"]);
	}

	/// The same as a reflection's: a take or an answer home stored whose ask
	/// heard no answer is asked for again by name, and an answer waits for its
	/// take's.
	#[tokio::test]
	async fn a_take_and_its_answer_whose_archive_heard_no_answer_are_asked_for_again() {
		let (db, vault) = (pool().await, Vault::default());
		pickup_handed(&db, &vault, "pickup-n1-1.json", 1, FORTY_DAYS).await;
		answer_kept(&db, &vault, "picked-n1-1.json", 2, FORTY_DAYS).await;
		*vault.deletes_reach.lock().unwrap() = Some(Reach::Never);
		assert!(archive_pass_ending(&db, &vault).await.is_err(), "the take's ask heard no answer");
		assert_eq!(archived_home(&db).await.len(), 1, "its answer is not even stored yet");
		*vault.deletes_reach.lock().unwrap() = None;
		assert_eq!(archive_pass(&db, &vault).await.archived, ["archived", "archived"]);
		assert!(vault.names().is_empty());

		// The take has gone, and the answer's own ask is the one lost.
		let (pool, vault) = (pool().await, Vault::default());
		pickup_handed(&pool, &vault, "pickup-n1-1.json", 1, FORTY_DAYS).await;
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived"]);
		answer_kept(&pool, &vault, "picked-n1-1.json", 2, FORTY_DAYS).await;
		*vault.deletes_reach.lock().unwrap() = Some(Reach::AnswerLost);
		assert!(archive_pass_ending(&pool, &vault).await.is_err(), "the answer's ask heard no answer");
		*vault.deletes_reach.lock().unwrap() = None;
		vault.seen.lock().unwrap().clear();
		assert_eq!(archive_pass(&pool, &vault).await.archived, ["unchanged"], "asked for again by name");
		let requests = vault.seen.lock().unwrap().clone();
		assert!(
			!requests.iter().any(|path| path.contains(" /v1/picked/items?after=0&limit=50")),
			"with no listing: {requests:?}"
		);
	}

	/// paulgsc/server#1706: a take no run picked up while the mailbox held its
	/// pickup goes back to cooking by home's own marked move, a day after the
	/// pickup went; one answered, or moved on by the owner, stays.
	#[tokio::test]
	async fn a_take_no_run_picked_up_goes_back_to_cooking_a_day_after_its_pickup_went() {
		let (pool, vault) = (pool().await, Vault::default());
		for (note, seq) in [("t1", 1), ("t2", 2), ("t3", 3), ("aside", 4)] {
			studio_take_on_conveyor(&pool, note).await;
			moved(&pool, note, (1, "in-the-oven", "ready-for-pickup"), Some(r#"["hook"]"#), None).await;
			pickup_handed(&pool, &vault, &(String::from("pickup-") + note + "-1.json"), seq, FORTY_DAYS).await;
		}
		answer_kept(&pool, &vault, "picked-t2-1.json", 5, FORTY_DAYS).await;
		moved(&pool, "t3", (2, "ready-for-pickup", "canned"), None, None).await;
		sqlx::query("INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, 'aside', 'now', 'now')")
			.bind(OWNER)
			.execute(&pool)
			.await
			.unwrap();
		archive_pass(&pool, &vault).await;
		let went: Vec<String> = sqlx::query_scalar("SELECT answered_at FROM mailbox_archive_answer WHERE folder = 'pickup'")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(went.len(), 4, "every pickup has gone");
		let station = |note: &'static str| {
			let pool = &pool;
			async move { voice_repo::conveyor::station(&mut pool.acquire().await.unwrap(), OWNER, note).await.unwrap() }
		};
		assert_eq!(station("t1").await.unwrap().seq, 1, "a run may still answer it");

		let at = |back: std::time::Duration| {
			let gone = chrono::DateTime::parse_from_rfc3339(&went[0]).unwrap();
			(gone + back).to_utc().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
		};
		let (early, day) = (at(super::ANSWER_GRACE.saturating_sub(std::time::Duration::from_millis(1))), at(super::ANSWER_GRACE));
		super::put_back(&pool, OWNER, &DeletionLock::default(), &|| early.clone()).await.unwrap();
		assert_eq!(station("t1").await.unwrap().seq, 1, "nor a moment before the day is up");
		for _ in 0..2 {
			super::put_back(&pool, OWNER, &DeletionLock::default(), &|| day.clone()).await.unwrap();
			let t1 = station("t1").await.unwrap();
			let newest = t1.history.last().unwrap();
			assert_eq!((t1.station.as_str(), t1.seq, newest.unpicked, &newest.at), ("cooking", 2, true, &day));
			assert_eq!((t1.labels, newest.comment.as_deref()), (vec![String::from("hook")], None), "the owner's labels stay");
		}
		assert_eq!((station("t2").await.unwrap().seq, station("t3").await.unwrap().seq), (1, 2));
		assert_eq!(take_now(&pool, "aside").await.0, 1, "off the conveyor, nothing moves it");

		// Made ready again it is a new pickup, and nothing has let that go.
		moved(&pool, "t1", (3, "cooking", "ready-for-pickup"), None, None).await;
		super::put_back(&pool, OWNER, &DeletionLock::default(), &|| day.clone()).await.unwrap();
		assert_eq!(station("t1").await.unwrap().seq, 3);
	}

	/// The pass itself moves a take back, and only once it has read every
	/// answer the mailbox holds: not when its read failed, nor when a full page
	/// of other answers left the take's own unread.
	#[tokio::test]
	async fn a_pass_moves_a_take_back_only_once_it_has_read_every_answer() {
		const DAY_AFTER: &str = "2026-10-24T15:00:00.000Z";
		let ready = || async {
			let (pool, vault) = (pool().await, Vault::default());
			studio_take_on_conveyor(&pool, "t1").await;
			moved(&pool, "t1", (1, "in-the-oven", "ready-for-pickup"), None, None).await;
			pickup_handed(&pool, &vault, "pickup-t1-1.json", 1, FORTY_DAYS).await;
			assert_eq!(archive_pass(&pool, &vault).await.archived, ["archived"]);
			(pool, vault)
		};

		let (pool, vault) = ready().await;
		*vault.reads_fail.lock().unwrap() = true;
		assert!(vault_pass_at(&pool, &vault, DAY_AFTER).await.is_err());
		assert_eq!(take_now(&pool, "t1").await.0, 1, "its answer may be there, unread");
		*vault.reads_fail.lock().unwrap() = false;
		vault_pass_at(&pool, &vault, DAY_AFTER).await.unwrap();
		let (seq, station, ..) = take_now(&pool, "t1").await;
		assert_eq!((seq, station.as_str()), (2, "cooking"));

		let (pool, vault) = ready().await;
		for n in 0..i64::from(ITEMS_PER_PASS) {
			vault.add("picked", 10 + n, &mailbox_repo::picked_name("other", n + 1), "{}", DAY_AFTER);
		}
		let (name, body) = picked("t1", 1, "paulgsc/some-ui#1");
		vault.add("picked", 90, &name, &body, DAY_AFTER);
		assert!(vault_pass_at(&pool, &vault, DAY_AFTER).await.unwrap().more);
		assert_eq!(take_now(&pool, "t1").await.0, 1, "its answer is still to be read");
		vault_pass_at(&pool, &vault, DAY_AFTER).await.unwrap();
		assert_eq!(take_now(&pool, "t1").await.1, "picked-up");
	}

	fn session_file(title: &str) -> String {
		serde_json::json!({
			"schema": "some-ui.leetype-session/1",
			"file": { "title": title, "oneLine": "One line.", "session": { "kind": "incident", "budgetMinutes": 25 }, "start": "a", "screens": {} },
		})
		.to_string()
	}

	/// paulgsc/some-ui#2026: a session file put into `leetype` is in
	/// `mailbox_item` after one pass, under the same checks as a digest.
	#[tokio::test]
	async fn the_routines_session_files_are_kept_and_a_bad_one_refused_and_counted() {
		let (pool, vault) = (pool().await, Vault::default());
		sqlx::query(
			"INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'leetype', 't1-04-held.json', 1, 'other', 2, x'7b7d', 'now')",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		vault.add("leetype", 2, "t1-01-raft.json", &session_file("Raft"), YOUNG);
		vault.add("leetype", 3, "t1-02-paxos.json", "not json", YOUNG);
		vault.add("leetype", 4, "t1-04-held.json", &session_file("Other bytes"), YOUNG);
		vault.add("leetype", 5, "t1-03-zab.json", &session_file("Zab"), YOUNG);
		let outcome = archive_pass(&pool, &vault).await;
		assert_eq!((outcome.kept, outcome.refused), (2, vec!["not_json", "rewritten"]));
		let kept: Vec<(String, Vec<u8>)> = sqlx::query_as("SELECT name, body FROM mailbox_item WHERE folder = 'leetype' AND seq > 1 ORDER BY seq")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(
			kept,
			[
				(String::from("t1-01-raft.json"), session_file("Raft").into_bytes()),
				(String::from("t1-03-zab.json"), session_file("Zab").into_bytes()),
			],
			"each verbatim, and a bad one never holds back the file after it"
		);
		assert_eq!(archive_pass(&pool, &vault).await.kept, 0, "kept once");
	}

	/// One event of the owner's `LeetType` session, through the log's own
	/// checks, as `PUT /leetype/sessions/:session/events/:id` stores it,
	/// reaching home at `written`.
	async fn played_at(pool: &SqlitePool, event: &serde_json::Value, written: &str) {
		let (session, id) = (event["session"].as_str().unwrap(), event["id"].as_str().unwrap());
		leetype_log_repo::put_event(&mut pool.acquire().await.unwrap(), OWNER, session, id, event.to_string().as_bytes(), written)
			.await
			.unwrap();
	}

	/// As [`played_at`], well before the test's passes.
	async fn played(pool: &SqlitePool, event: &serde_json::Value) {
		played_at(pool, event, "2026-10-23T14:00:00.000Z").await;
	}

	fn started(session: &str, id: &str) -> serde_json::Value {
		serde_json::json!({ "id": id, "at": "2026-10-23T13:00:00.000Z", "session": session, "type": "started", "file": "t1-01-raft.json", "form": "full", "declaredMinutes": 25 })
	}

	fn ended(session: &str, id: &str) -> serde_json::Value {
		serde_json::json!({ "id": id, "at": "2026-10-23T13:20:00.000Z", "session": session, "type": "ended", "file": "t1-01-raft.json", "screen": "end", "how": "declared" })
	}

	/// Every key in `value`, at any depth.
	fn keys(value: &serde_json::Value, into: &mut Vec<String>) {
		match value {
			serde_json::Value::Object(map) => {
				for (key, inner) in map {
					into.push(key.clone());
					keys(inner, into);
				}
			}
			serde_json::Value::Array(items) => items.iter().for_each(|inner| keys(inner, into)),
			_ => {}
		}
	}

	/// paulgsc/some-ui#2027: a session's log goes up once, holding exactly
	/// what `GET /leetype/sessions/:session/events` serves and no soundbite;
	/// an event of it that arrives later sends it up again as `.r2`.
	#[tokio::test]
	async fn a_sessions_log_is_filed_and_handed_with_what_home_holds_and_no_soundbite() {
		use serde_json::json;
		let (pool, fake) = (pool().await, Fake::default());
		let file = "t1-01-raft.json";
		played(&pool, &started("s1", "e1")).await;
		played(
			&pool,
			&json!({ "id": "e2", "at": "2026-10-23T13:05:00.000Z", "session": "s1", "type": "spoken", "file": file, "screen": "say-why",
			"answer": { "as": "recorded", "seconds": 41, "strong": true } }),
		)
		.await;
		played(&pool, &ended("s1", "e3")).await;
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!((outcome.filed, outcome.handed), (1, vec!["added"]));
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/leetype-log/items/log-s1.json"]);
		let held = leetype_log_repo::session_events(&mut pool.acquire().await.unwrap(), OWNER, "s1").await.unwrap();
		let body: serde_json::Value = serde_json::from_str(&fake.logs.lock().unwrap()[0]).unwrap();
		assert_eq!(
			body,
			json!({ "schema": "some-ui.leetype-log/1", "session": "s1", "file": file, "events": serde_json::to_value(&held.events).unwrap() }),
			"the events home serves, in its order, and nothing else"
		);
		assert_eq!(body["events"].as_array().unwrap().len(), 3);
		let mut found = Vec::new();
		keys(&body, &mut found);
		for soundbite in leetype_log_repo::SOUNDBITES {
			assert!(!found.iter().any(|key| key == soundbite), "a filed log holds no {soundbite}");
		}
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default(), "filed and handed once");

		played(
			&pool,
			&json!({ "id": "e4", "at": "2026-10-23T13:21:00.000Z", "session": "s1", "type": "reading", "file": file, "reading": "r1", "action": "read" }),
		)
		.await;
		assert_eq!(pass(&pool, &fake).await.unwrap().handed, ["added"]);
		assert_eq!(fake.puts.lock().unwrap()[1], "/v1/leetype-log/items/log-s1.r2.json");
		let again: serde_json::Value = serde_json::from_str(&fake.logs.lock().unwrap()[1]).unwrap();
		assert_eq!(again["events"].as_array().unwrap().len(), 4, "with every event, the earlier ones included");
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default());
	}

	/// Every session home holds is finished, whether or not it ended (the
	/// phone sends only finished ones), but one still arriving waits a poll
	/// interval, and so does every session after it, so a send in flight is
	/// never filed in part.
	#[tokio::test]
	async fn a_session_still_arriving_waits_a_poll_interval_and_holds_back_the_ones_after_it() {
		let (pool, fake) = (pool().await, Fake::default());
		played(&pool, &started("s1", "e1")).await;
		played_at(&pool, &started("s2", "e1"), "2026-10-23T14:50:00.000Z").await;
		played_at(&pool, &started("s3", "e1"), "2026-10-23T14:51:00.000Z").await;
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!(outcome.filed, 1, "s1, which never ended, is filed; s2 arrived ten minutes ago");
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/leetype-log/items/log-s1.json"]);
		played_at(&pool, &ended("s2", "e2"), "2026-10-23T14:55:00.000Z").await;
		assert_eq!(pass_at(&pool, &fake, "2026-10-23T15:20:00.000Z").await.unwrap().filed, 2, "both, once quiet");
		let names = fake.puts.lock().unwrap()[1..].to_vec();
		assert_eq!(
			names,
			["/v1/leetype-log/items/log-s3.json", "/v1/leetype-log/items/log-s2.json"],
			"in the order they arrived"
		);
		let s2: serde_json::Value = serde_json::from_str(&fake.logs.lock().unwrap()[2]).unwrap();
		assert_eq!(s2["events"].as_array().unwrap().len(), 2, "whole");
	}

	/// A session that cannot be filed is counted and passed over, and never
	/// holds back the sessions after it.
	#[tokio::test]
	async fn a_session_that_cannot_be_filed_is_refused_and_the_next_still_goes() {
		let (pool, fake) = (pool().await, Fake::default());
		let raw = |session: &'static str, id: &'static str, body: String| {
			let pool = pool.clone();
			async move {
				sqlx::query("INSERT INTO leetype_session_event (subject_id, session_id, event_id, at, type, body, written_at) VALUES (?1, ?2, ?3, '2026-10-23T13:00:00.000Z', 'parked', ?4, '2026-10-23T14:00:00.000Z')")
					.bind(OWNER)
					.bind(session)
					.bind(id)
					.bind(body)
					.execute(&pool)
					.await
					.unwrap();
			}
		};
		raw("bad", "e1", String::from("not an event")).await;
		played(&pool, &ended("nofile", "e1")).await;
		played(&pool, &started("big", "e1")).await;
		let screen = "x".repeat(super::MAILBOX_BODY_CEILING);
		raw(
			"big",
			"e2",
			serde_json::json!({ "id": "e2", "at": "2026-10-23T13:00:00.000Z", "session": "big", "type": "parked", "file": "t1-01-raft.json", "screen": screen }).to_string(),
		)
		.await;
		played(&pool, &started("good", "e1")).await;
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!(outcome.refused, ["unreadable", "no_file", "too_big"]);
		assert_eq!((outcome.filed, outcome.handed), (1, vec!["added"]));
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/leetype-log/items/log-good.json"]);
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default(), "each refusal is recorded, and not looked at again");
	}

	/// Codex on paulgsc/server#583: more refused sessions than a pass takes
	/// never hold back a valid one after them, since each refusal is recorded
	/// and moves the mark; a refused session that gains an event is tried
	/// again, and filed once it can be.
	#[tokio::test]
	async fn refusals_never_hold_back_a_later_session_and_a_refused_one_is_retried_with_new_events() {
		let (pool, fake) = (pool().await, Fake::default());
		for n in 0..25 {
			played(&pool, &ended(&(String::from("r") + &n.to_string()), "e1")).await;
		}
		played(&pool, &started("good", "e1")).await;
		let first = pass(&pool, &fake).await.unwrap();
		assert_eq!((first.refused.len(), first.filed), (ITEMS_PER_PASS as usize, 0));
		let second = pass(&pool, &fake).await.unwrap();
		assert_eq!((second.refused, second.filed), (vec!["no_file"; 5], 1), "the valid one, on the second pass");
		assert_eq!(*fake.puts.lock().unwrap(), ["/v1/leetype-log/items/log-good.json"]);
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default(), "a refusal is not looked at again on its own");

		played(&pool, &started("r3", "e0")).await;
		let retried = pass(&pool, &fake).await.unwrap();
		assert_eq!((retried.refused.len(), retried.filed), (0, 1), "its new event makes it due, and now it can be filed");
		assert_eq!(fake.puts.lock().unwrap()[1], "/v1/leetype-log/items/log-r3.json");
		let refusals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_leetype_log WHERE refused = 'no_file'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(refusals, 25, "each refusal recorded once");
	}

	#[tokio::test]
	async fn no_leetype_log_is_filed_for_a_deleted_subject() {
		let (pool, fake) = (pool().await, Fake::default());
		played(&pool, &ended("s1", "e1")).await;
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(OWNER).execute(&pool).await.unwrap();
		// The events a deletion took, written again by hand, as a race with
		// the phone's send could leave them for a moment.
		played(&pool, &started("s1", "e0")).await;
		played(&pool, &ended("s1", "e1")).await;
		let outcome = pass(&pool, &fake).await.unwrap();
		assert!(outcome.no_account);
		assert_eq!(outcome.filed, 0);
		let filed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_outgoing").fetch_one(&pool).await.unwrap();
		assert_eq!(filed, 0);
		assert!(fake.puts.lock().unwrap().is_empty());
	}

	/// The indexes the fake took, as `(name, day, asOf, digests)`.
	fn indexes(fake: &Fake) -> Vec<(String, String, String, Vec<String>)> {
		fake
			.indexes
			.lock()
			.unwrap()
			.iter()
			.map(|(name, body)| {
				let index: serde_json::Value = serde_json::from_str(body).unwrap();
				let digests = index["from"]["digests"].as_array().unwrap().iter().map(|name| name.as_str().unwrap().to_owned()).collect();
				(name.clone(), index["day"].as_str().unwrap().to_owned(), index["asOf"].as_str().unwrap().to_owned(), digests)
			})
			.collect()
	}

	/// The last index the fake took, parsed.
	fn last_put(fake: &Fake) -> serde_json::Value {
		let (_, body) = fake.indexes.lock().unwrap().last().cloned().unwrap();
		serde_json::from_str(&body).unwrap()
	}

	/// HF7 (#509): home puts the Jobs index once it holds something it
	/// counts, and a new one only when that moves or the day does. It keeps
	/// no copy: the index is a view of records home keeps (owner, #509).
	#[tokio::test]
	async fn the_jobs_index_is_put_when_what_it_counts_moves_and_only_then() {
		let (pool, fake) = (pool().await, Fake::default());
		assert_eq!(pass(&pool, &fake).await.unwrap(), Outcome::default(), "nothing to count: no index");
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		let first = pass(&pool, &fake).await.unwrap();
		assert_eq!((first.kept, first.indexed), (1, vec!["added"]));
		let at = String::from("2026-10-23T15:00:00.000Z");
		assert_eq!(
			indexes(&fake),
			[(
				String::from("index-jobs-20261023T150000000Z.json"),
				String::from("2026-10-23"),
				at.clone(),
				vec![name.clone()]
			)]
		);
		assert_eq!(
			pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap(),
			Outcome::default(),
			"nothing moved: none put"
		);

		let (next, body) = digest("2026-10-24");
		fake.add(11, &next, &body);
		let moved = pass_at(&pool, &fake, "2026-10-24T15:00:00.000Z").await.unwrap();
		assert_eq!(moved.indexed, ["added"]);
		// No open pick can lapse, so no day turn moves the index (MI6).
		for now in ["2026-10-25T07:00:00.000Z", "2026-10-26T07:00:00.000Z", "2026-11-30T08:00:00.000Z"] {
			assert!(pass_at(&pool, &fake, now).await.unwrap().indexed.is_empty(), "{now}");
		}
		let put = indexes(&fake);
		assert_eq!(
			put[1..],
			[(
				String::from("index-jobs-20261024T150000000Z.json"),
				String::from("2026-10-24"),
				String::from("2026-10-24T15:00:00.000Z"),
				vec![name, next]
			)]
		);
		assert_eq!(last_put(&fake)["validThrough"], serde_json::Value::Null);
		let kept: i64 = sqlx::query_scalar(
			"SELECT (SELECT COUNT(*) FROM mailbox_outgoing WHERE folder = 'index') + (SELECT COUNT(*) FROM mailbox_handed WHERE folder = 'index')
			 + (SELECT COUNT(*) FROM mailbox_archive WHERE folder = 'index')",
		)
		.fetch_one(&pool)
		.await
		.unwrap();
		assert_eq!(kept, 0, "home keeps no copy of an index and no answer to one");
	}

	/// A digest for `day` that picks one software posting, `pick`, which no
	/// decision answers.
	fn digest_picking(day: &str, pick: &str) -> (String, String) {
		let body = serde_json::json!({
			"schema": "some-ui.job-digest/1", "day": day, "read": [],
			"picks": [{
				"id": pick, "fingerprint": String::from("acme|") + pick + "|remote", "track": "software",
				"posting": { "title": "Backend Engineer", "company": "Acme", "applyUrl": String::from("https://jobs.lever.co/acme/") + pick }
			}]
		});
		(String::from("digest-") + day + ".json", body.to_string())
	}

	/// MI6: a day turn with open picks that do not lapse puts nothing; the
	/// day one lapses puts exactly one, which then holds again.
	#[tokio::test]
	async fn the_index_is_put_on_the_day_a_pick_lapses_and_on_no_other_quiet_day() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest_picking("2026-10-23", "sw-0001");
		fake.add(10, &name, &body);
		assert_eq!(pass(&pool, &fake).await.unwrap().indexed, ["added"]);
		assert_eq!(last_put(&fake)["validThrough"], "2026-10-25", "it lapses on the 26th");
		// The 24th and 25th in Los Angeles: open, untouched, not lapsed yet.
		for now in ["2026-10-24T07:00:00.000Z", "2026-10-25T07:00:00.000Z", "2026-10-26T06:59:00.000Z"] {
			assert!(pass_at(&pool, &fake, now).await.unwrap().indexed.is_empty(), "{now}");
		}
		assert_eq!(pass_at(&pool, &fake, "2026-10-26T07:00:00.000Z").await.unwrap().indexed, ["added"], "the day it lapses");
		let lapsed = last_put(&fake);
		assert_eq!(lapsed["day"], "2026-10-26");
		assert_eq!(lapsed["queue"]["lapsed"][0]["pickId"], "sw-0001");
		assert_eq!(lapsed["validThrough"], serde_json::Value::Null, "nothing left to lapse");
		for now in ["2026-10-26T15:00:00.000Z", "2026-10-27T07:00:00.000Z", "2026-11-03T08:00:00.000Z"] {
			assert!(pass_at(&pool, &fake, now).await.unwrap().indexed.is_empty(), "{now}");
		}
		assert_eq!(indexes(&fake).len(), 2);
	}

	#[tokio::test]
	async fn the_index_counts_what_its_own_pass_handed() {
		let (pool, fake) = (pool().await, Fake::default());
		let body = r#"{"schema":"some-ui.job-decisions/1","sharedAt":"2026-10-23T14:00:00Z","picks":[],"notes":{},"disagreements":[],"outcomes":[]}"#;
		filed_as(&pool, "decisions-2026-10-23.json", body.as_bytes()).await;
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!((outcome.handed, outcome.indexed), (vec!["added"], vec!["added"]));
		let index = last_put(&fake);
		assert_eq!(index["from"]["decisions"], serde_json::json!(["decisions-2026-10-23.json"]));
		assert_eq!(index["from"]["backfill"], serde_json::json!([]));
		assert_eq!(index["new"]["decisions"], serde_json::json!([{ "name": "decisions-2026-10-23.json", "repeats": [] }]));
	}

	/// #1702: of two Jobs notes a file names, the owner deletes one before
	/// anything is filed of it, which is never waited for, and one whose
	/// transcript the mailbox took, which is still to be read; and that delete
	/// puts the index once more.
	#[tokio::test]
	async fn a_jobs_note_deleted_before_anything_was_filed_is_waited_for_no_more() {
		let (pool, fake) = (pool().await, Fake::default());
		let body = serde_json::json!({
			"schema": "some-ui.job-decisions/1", "sharedAt": "2026-10-23T14:00:00Z", "disagreements": [], "outcomes": [],
			"picks": [{
				"day": "2026-10-22", "pickId": "sw-0001", "fingerprint": "acme|sw-0001|remote", "id": "ev-1",
				"decision": "taken", "voice": ["words.webm", "lost.webm"], "debrief": null, "fit": [],
			}],
			"notes": { "words.webm": "words", "lost.webm": "lost" },
		})
		.to_string();
		filed_as(&pool, "decisions-2026-10-23.json", body.as_bytes()).await;
		for note in ["words", "lost"] {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, 'jobs', 'sw-0001', '2026-10-23T13:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			)
			.bind(OWNER)
			.bind(note)
			.execute(&pool)
			.await
			.unwrap();
		}
		heard(&pool, "words", "ggml-small-q5_1.bin", "maybe said").await;
		sqlx::query(
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, took_ms, heard_at)
			 VALUES (?1, 'lost', 'ggml-small-q5_1.bin', 'whisper.cpp', 1, 'failed', 10, '2026-10-23T13:05:00.000Z')",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		for (note, verdict, speech_ms) in [("words", "garbled", Some(400)), ("lost", "failed", None)] {
			sqlx::query(
				"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at)
				 VALUES (?1, ?2, 'ggml-small-q5_1.bin', 1, 'heard-1', ?3, '', ?4, '2026-10-23T13:06:00.000Z')",
			)
			.bind(OWNER)
			.bind(note)
			.bind(verdict)
			.bind(speech_ms)
			.execute(&pool)
			.await
			.unwrap();
		}
		let delete = |note: &'static str, at: &'static str| {
			let pool = pool.clone();
			async move {
				let mut tx = pool.begin().await.unwrap();
				let deleted = voice_repo::delete::delete(&mut tx, OWNER, note, voice_repo::delete::SWITCHED_ON, at).await.unwrap();
				assert!(matches!(deleted, voice_repo::delete::Deleted::Gone(_)), "{deleted:?}");
				tx.commit().await.unwrap();
			}
		};
		delete("lost", "2026-10-23T14:55:00.000Z").await;
		pass(&pool, &fake).await.unwrap();
		let notes = last_put(&fake)["notes"].clone();
		assert_eq!(notes.as_array().unwrap().len(), 1, "nothing is waited for that will not come: {notes}");
		assert_eq!(
			(&notes[0]["note"], &notes[0]["transcript"]["name"]),
			(&serde_json::json!("words"), &serde_json::json!("transcript-words-1.json"))
		);

		delete("words", "2026-10-23T15:05:00.000Z").await;
		assert_eq!(pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap().indexed, ["added"]);
		assert_eq!(last_put(&fake)["notes"], notes, "its words are still to be read");
		assert!(pass_at(&pool, &fake, "2026-10-23T15:30:00.000Z").await.unwrap().indexed.is_empty(), "and then it holds");
	}

	#[tokio::test]
	async fn a_file_the_mailbox_turned_down_is_not_counted() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		filed(&pool, "decisions-2026-10-23.json").await;
		*fake.put_answers.lock().unwrap() = vec![(409, r#"{"error":"conflict"}"#)];
		pass(&pool, &fake).await.unwrap();
		assert_eq!(last_put(&fake)["from"]["decisions"], serde_json::json!([]), "the mailbox holds other bytes under that name");
	}

	/// MB2's one-time backfill (owner, #509): a decisions or
	/// scouts file the routine put in `brief` is kept as any `brief` file is,
	/// counted by the index under its own name, and named in `from.backfill`.
	#[tokio::test]
	async fn a_backfilled_file_in_brief_is_counted_and_said_to_be_backfilled() {
		let (pool, fake) = (pool().await, Fake::default());
		let decisions = r#"{"schema":"some-ui.job-decisions/1","sharedAt":"2026-10-20T14:00:00Z","picks":[],"notes":{},"disagreements":[],"outcomes":[]}"#;
		let scouts = r#"{"schema":"some-ui.job-scouts/1","scouts":[]}"#;
		fake.add(10, "decisions-2026-10-20.json", decisions);
		fake.add(11, "scouts-20261021T101500.json", scouts);
		let outcome = pass(&pool, &fake).await.unwrap();
		assert_eq!((outcome.kept, outcome.indexed), (2, vec!["added"]));
		let index = last_put(&fake);
		assert_eq!(index["from"]["digests"], serde_json::json!([]), "a backfilled file is not a digest");
		assert_eq!(index["from"]["decisions"], serde_json::json!(["decisions-2026-10-20.json"]));
		assert_eq!(index["from"]["scout"], serde_json::json!(["scouts-20261021T101500.json"]));
		assert_eq!(index["from"]["backfill"], serde_json::json!(["decisions-2026-10-20.json", "scouts-20261021T101500.json"]));
		assert_eq!(index["skipped"], serde_json::json!([]));
	}

	#[tokio::test]
	async fn an_index_the_mailbox_did_not_answer_is_put_afresh_by_the_next_pass() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		*fake.index_fails.lock().unwrap() = true;
		let err = pass(&pool, &fake).await.unwrap_err();
		assert!(matches!(err.failures[..], [(Phase::Index, Failure::Mailbox(MailboxError::Transport(_)))]));
		assert_eq!(err.outcome.kept, 1, "the phases are independent");
		*fake.index_fails.lock().unwrap() = false;
		let next = pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap();
		assert_eq!(next.indexed, ["added"]);
		let put = indexes(&fake);
		assert_eq!(put.len(), 1);
		assert_eq!(put[0].0, "index-jobs-20261023T151500000Z.json", "computed again, under this pass's time");
		assert!(pass_at(&pool, &fake, "2026-10-23T15:30:00.000Z").await.unwrap().indexed.is_empty());
	}

	/// An answer is final, a refusal included: home does not put the same
	/// index again each pass, only once what it counts moves.
	#[tokio::test]
	async fn a_refused_index_is_not_put_again_until_what_it_counts_moves() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		*fake.index_answer.lock().unwrap() = Some((422, r#"{"error":"the jobs index carries picked"}"#));
		assert_eq!(pass(&pool, &fake).await.unwrap().indexed, ["refused"]);
		assert!(pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap().indexed.is_empty());
		let (next, body) = digest("2026-10-24");
		fake.add(11, &next, &body);
		assert_eq!(pass_at(&pool, &fake, "2026-10-24T15:00:00.000Z").await.unwrap().indexed, ["refused"]);
		assert_eq!(indexes(&fake).len(), 2);
	}

	/// #1201: an index the mailbox refused is not put again until what it
	/// counts moves, and a restart puts it again, so it is held as a level,
	/// never counted: open while the last answer was a refusal, through a
	/// restart's put refused again, and clear once one is taken.
	#[tokio::test]
	async fn a_refused_index_is_held_open_until_one_is_taken() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		*fake.index_answer.lock().unwrap() = Some((422, r#"{"error":"the jobs index carries picked"}"#));
		pass(&pool, &fake).await.unwrap();
		assert_eq!(open_level(&snapshotter, "put_index"), Some(1.0));
		// Set apart from what a pass sets: the pass replaces it, never adds.
		crate::failure::open(crate::failure::Step::MailboxPutIndex, 9);
		assert!(pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap().indexed.is_empty());
		assert_eq!(open_level(&snapshotter, "put_index"), Some(1.0), "not put again, still open");

		let restarted = Fake::default();
		restarted.add(10, &name, &body);
		*restarted.index_answer.lock().unwrap() = Some((422, r#"{"error":"the jobs index carries picked"}"#));
		assert_eq!(pass_at(&pool, &restarted, "2026-10-23T15:30:00.000Z").await.unwrap().indexed, ["refused"]);
		assert_eq!(open_level(&snapshotter, "put_index"), Some(1.0), "a restart's put refused again is still one");
		*restarted.index_answer.lock().unwrap() = None;
		let (next, body) = digest("2026-10-24");
		restarted.add(11, &next, &body);
		// Set apart from what a pass sets, so a 0 read is the pass's own.
		crate::failure::open(crate::failure::Step::MailboxPutIndex, 9);
		assert_eq!(pass_at(&pool, &restarted, "2026-10-24T15:00:00.000Z").await.unwrap().indexed, ["added"]);
		assert_eq!(open_level(&snapshotter, "put_index"), Some(0.0));
	}

	/// #1201: a routine with nothing left to count has no index, so a refusal
	/// remembered from before is open no more.
	#[tokio::test]
	async fn a_refused_index_is_open_no_more_once_nothing_is_left_to_count() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		*fake.index_answer.lock().unwrap() = Some((422, r#"{"error":"the jobs index carries picked"}"#));
		pass(&pool, &fake).await.unwrap();
		assert_eq!(open_level(&snapshotter, "put_index"), Some(1.0));
		sqlx::query("DELETE FROM mailbox_item").execute(&pool).await.unwrap();
		fake.items.lock().unwrap().clear();
		crate::failure::open(crate::failure::Step::MailboxPutIndex, 9);
		pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap();
		assert_eq!(open_level(&snapshotter, "put_index"), Some(0.0));
	}

	/// #1175: a file named as a Rust week that does not read as one is kept as a
	/// plain brief, and counted once, when it is first kept; a later pass that
	/// lists nothing new counts nothing.
	#[tokio::test]
	async fn a_week_that_does_not_read_is_counted_once_when_kept() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		fake.add(10, "rust-week-2026-w46.json", r#"{"schema":"some-ui.rust-week/2","id":"2026-w46","tickets":5}"#);
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 1);
		pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap();
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)]);
	}

	/// RR40 (paulgsc/some-ui#4156): the routine's answer to an ask that does
	/// not read as one leaves the ring by its name all the same, so it is
	/// counted once, when kept; one that reads is not.
	#[tokio::test]
	async fn an_answer_that_does_not_read_is_counted_once_when_kept() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		let answer = |digits: &str, rest: &str| {
			String::from(r#"{"schema":"some-ui.rust-answer/1","prompt":"rust-"#) + digits + r#"","at":"2026-10-23T14:00:00.000Z","outcome":"# + rest + "}"
		};
		fake.add(
			10,
			"rust-answer-20261023T130000000Z.json",
			&answer("20261023T130000000Z", r#""replied","reply":["Right."]"#),
		);
		fake.add(11, "rust-answer-20261023T130000001Z.json", &answer("20261023T130000001Z", r#""folded","note":"RR-9""#));
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 2);
		assert_eq!(failures(&snapshotter), []);
		fake.add(12, "rust-answer-20261023T130000002Z.json", &answer("20261023T130000002Z", r#""replied""#));
		assert_eq!(pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap().kept, 1);
		pass_at(&pool, &fake, "2026-10-23T15:30:00.000Z").await.unwrap();
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)]);
	}

	/// RR34 (C2564): a week revised to fold a focus in is a new file,
	/// `rust-week-<id>-r<N>.json` with the same `id`, kept beside the week
	/// put before and queuing only its new programs; it is not counted as a
	/// file that does not read. One whose `id` is another week's, or named
	/// `-r1` or `-r02`, is no revision, and one that rewrites a started
	/// ticket does not follow (C2565): each is kept, queues nothing and is
	/// counted once.
	#[tokio::test]
	async fn a_weeks_revision_is_kept_beside_it_with_its_new_programs_queued() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		fake.add(10, "rust-week-2026-w46.json", &rust_week("2026-w46", &["fn main() {}\n"]));
		fake.add(11, "rust-week-2026-w46-r2.json", &rust_week("2026-w46", &["fn main() {}\n", "fn main() { 2; }\n"]));
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 2);
		assert_eq!(
			queued(&pool).await,
			["fn main() {}\n", "fn main() { 2; }\n"],
			"the ticket kept as it was queues nothing again"
		);
		assert_eq!(failures(&snapshotter), []);

		fake.add(12, "rust-week-2026-w46-r3.json", &rust_week("2026-w47", &["fn main() { 3; }\n"]));
		fake.add(13, "rust-week-2026-w46-r1.json", &rust_week("2026-w46", &["fn main() { 4; }\n"]));
		fake.add(14, "rust-week-2026-w46-r02.json", &rust_week("2026-w46", &["fn main() { 5; }\n"]));
		// Reads, but rewrites the started ticket (C2565): kept, queues nothing.
		fake.add(
			15,
			"rust-week-2026-w46-r4.json",
			&rust_week("2026-w46", &["fn main() { 6; }\n", "fn main() { 2; }\n", "fn main() { 7; }\n"]),
		);
		assert_eq!(pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap().kept, 4);
		assert_eq!(queued(&pool).await, ["fn main() {}\n", "fn main() { 2; }\n"]);
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 4)], "each counted once, when kept");
		assert_eq!(held(&pool).await.len(), 6, "every file is kept");

		let mut conn = pool.acquire().await.unwrap();
		let held = mailbox_repo::rust_weeks(&mut conn, OWNER).await.unwrap();
		let current = crate::handlers::rust_rounds::current_weeks(held);
		let ids: Vec<(&str, i64)> = current.iter().map(|(file, _)| (file.id.as_str(), file.revision)).collect();
		assert_eq!(ids, [("2026-w46", 2)], "the newest revision that reads and follows is the week");
		drop(conn);

		// Put out of order, r6 before r5: each is judged against the revisions
		// numbered below it, as the readers fold them, so both stand.
		let (p0, p2, p8, p9) = ("fn main() {}\n", "fn main() { 2; }\n", "fn main() { 8; }\n", "fn main() { 9; }\n");
		fake.add(16, "rust-week-2026-w46-r6.json", &rust_week("2026-w46", &[p0, p2, p8, p9]));
		fake.add(17, "rust-week-2026-w46-r5.json", &rust_week("2026-w46", &[p0, p2, p8]));
		assert_eq!(pass_at(&pool, &fake, "2026-10-23T15:30:00.000Z").await.unwrap().kept, 2);
		assert_eq!(failures(&snapshotter), [], "neither is counted");
		assert_eq!(queued(&pool).await, [p0, p2, p8, p9]);
		let mut conn = pool.acquire().await.unwrap();
		let held = mailbox_repo::rust_weeks(&mut conn, OWNER).await.unwrap();
		let current = crate::handlers::rust_rounds::current_weeks(held);
		assert_eq!(current.iter().map(|(file, _)| file.revision).collect::<Vec<_>>(), [6]);
	}

	/// #1178: a mock interview's week that does not read as its name says is
	/// never owed an essay, so it is counted the same way, once, when kept. One
	/// that reads is not counted.
	#[tokio::test]
	async fn an_interview_week_that_does_not_read_is_counted_once_when_kept() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		fake.add(10, "interview-week-2026-w46.json", r#"{"schema":"some-ui.interview-week/1","id":"2026-w46"}"#);
		assert_eq!(pass(&pool, &fake).await.unwrap().kept, 1);
		pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap();
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)]);
	}
	/// A cards essay of the owner's (paulgsc/some-ui#4472) that will never be
	/// made is a failure the owner hears of, once: one whose stamp is another
	/// day's, or that either reader of it does not read. A good one is none, a public essay
	/// of its name or not.
	#[tokio::test]
	async fn an_owners_essay_that_will_not_be_taken_is_counted_once_when_kept() {
		let (captured, _guard) = crate::privacy::capture();
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		let public = cards_essay_repo::Essay {
			key: "held-2027-01-18",
			day: "2027-01-18",
			body: b"{}",
			taken_at: "now",
		};
		cards_essay_repo::keep(&mut pool.acquire().await.unwrap(), &public).await.unwrap();
		let stamped = |day: &str| serde_json::json!({ "schema": "some-ui.cut-list/2", "title": "My-week-in-types", "stamp": { "date": day }, "shots": [] }).to_string();
		fake.add(10, "cards-essay-good-2027-01-18.json", &stamped("2027-01-18"));
		fake.add(11, "cards-essay-held-2027-01-18.json", &stamped("2027-01-18"));
		fake.add(12, "cards-essay-misdated-2027-01-18.json", &stamped("2027-01-19"));
		// JSON that names its schema twice: the view reads the first, the pass
		// the last, and one that either does not read is never made.
		let first = stamped("2027-01-18").replacen('{', r#"{"schema":"no","#, 1);
		fake.add(13, "cards-essay-first-2027-01-18.json", &first);
		let last = r#"{"schema":"some-ui.cut-list/2","stamp":{"date":"2027-01-18"},"schema":"no"}"#;
		fake.add(14, "cards-essay-last-2027-01-18.json", last);
		assert_eq!(pass_at(&pool, &fake, "2027-01-18T17:00:00.000Z").await.unwrap().kept, 5);
		pass_at(&pool, &fake, "2027-01-18T17:15:00.000Z").await.unwrap();
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 3)]);
		let lines = captured.lines();
		assert!(lines.iter().any(|line| line.contains("a cards essay")), "{lines:#?}");
		assert!(!lines.iter().any(|line| line.contains("My-week-in-types")), "{lines:#?}");
	}

	/// Home's memory of its last index lives as long as the poller: after a
	/// restart the first pass puts one again, and the mailbox drops the one
	/// before it, so a restart costs one put and leaves one index.
	#[tokio::test]
	async fn after_a_restart_the_first_pass_puts_the_index_once() {
		let (pool, fake) = (pool().await, Fake::default());
		let (name, body) = digest("2026-10-23");
		fake.add(10, &name, &body);
		assert_eq!(pass(&pool, &fake).await.unwrap().indexed, ["added"]);
		let restarted = Fake::default();
		restarted.add(10, &name, &body);
		assert_eq!(pass_at(&pool, &restarted, "2026-10-23T15:15:00.000Z").await.unwrap().indexed, ["added"]);
		assert!(pass_at(&pool, &restarted, "2026-10-23T15:30:00.000Z").await.unwrap().indexed.is_empty());
		assert_eq!(last_put(&restarted), last_put(&fake), "the same rows give the same index");
	}

	/// ST36 (paulgsc/some-ui#2635): home puts the call index only once it
	/// holds a week, and a new one only when it takes another.
	#[tokio::test]
	async fn the_call_index_is_put_once_a_week_is_held_and_again_for_each_new_week() {
		let (pool, fake) = (pool().await, Fake::default());
		let calls = |fake: &Fake| -> Vec<serde_json::Value> {
			let puts = fake.indexes.lock().unwrap();
			puts
				.iter()
				.filter(|(name, _)| name.starts_with("index-call-"))
				.map(|(_, body)| serde_json::from_str(body).unwrap())
				.collect()
		};
		let keep = |from: &'static str, to: &'static str| {
			let pool = pool.clone();
			async move {
				let week = call_week_repo::Week {
					from,
					to,
					body: b"{}",
					taken_at: "2026-10-23T15:10:00.000Z",
				};
				call_week_repo::keep(&mut pool.acquire().await.unwrap(), &week).await.unwrap();
			}
		};
		pass(&pool, &fake).await.unwrap();
		assert!(calls(&fake).is_empty(), "none before home holds a week");
		keep("2026-10-16", "2026-10-22").await;
		assert_eq!(pass_at(&pool, &fake, "2026-10-23T15:15:00.000Z").await.unwrap().indexed, ["added"]);
		assert!(
			pass_at(&pool, &fake, "2026-10-30T15:15:00.000Z").await.unwrap().indexed.is_empty(),
			"nothing taken, nothing put"
		);
		keep("2026-10-23", "2026-10-29").await;
		assert_eq!(pass_at(&pool, &fake, "2026-10-30T15:30:00.000Z").await.unwrap().indexed, ["added"]);
		let puts = calls(&fake);
		let held: Vec<&str> = puts[1]["held"].as_array().unwrap().iter().map(|week| week["from"].as_str().unwrap()).collect();
		assert_eq!(held, ["2026-10-23", "2026-10-16"]);
	}

	/// paulgsc/some-ui#4345: home puts what its phones run and the counts of
	/// recordings, and nothing else a phone told, once one has told, and again
	/// only when that moves.
	#[tokio::test]
	async fn the_phones_index_holds_builds_and_counts_alone_and_is_put_when_they_move() {
		let (pool, fake) = (pool().await, Fake::default());
		let auth = auth_repo::AuthRepository::new(pool.clone());
		for (token, id, paired_on) in [(b"p1", 1, "2026-10-01"), (b"p2", 2, "2026-10-01")] {
			let phone = auth_repo::NewPhone {
				token_hash: token,
				pairing_id: &[id; 16],
				paired_on,
				label: Some("Ana's tablet"),
				scope: &[9; 16],
			};
			auth.pair_phone(OWNER, &phone, i64::MAX - 2, 0).await.unwrap();
		}
		heard(&pool, "n1", "ggml-small-q5_1.bin", "하나").await;
		// Held since before a rollback: of a kind the mailbox may not take, so
		// named by nothing below, as a phone's count of one is not.
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'newer', 'of-a-new-kind', 'x', '2026-12-23T10:00:00.000Z', 'audio/webm', 1, 's', 'now')",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		let put = |fake: &Fake| -> Vec<serde_json::Value> {
			let puts = fake.indexes.lock().unwrap();
			puts
				.iter()
				.filter(|(name, _)| name.starts_with("index-phones-"))
				.map(|(_, body)| {
					let read: serde_json::Value = serde_json::from_str(body).unwrap();
					assert_eq!(*body, read.to_string(), "compact: the mailbox refuses any other spelling");
					read
				})
				.collect()
		};
		pass_at(&pool, &fake, "2026-12-24T10:00:00.000Z").await.unwrap();
		assert!(put(&fake).is_empty(), "none until a phone has told");

		let report = |waiting: serde_json::Value, off: serde_json::Value| {
			serde_json::json!({
				"build": "7b1e9dfa".repeat(5), "builtAt": "2026-12-24T02:40:49Z", "waiting": waiting,
				"refused": { "voiceNotes:studio": 1, "clock": 9 }, "uncounted": ["voiceNotes:soundbite"],
				"room": { "usedPercent": 90, "notKept": ["usage"] }, "off": off, "failures": { "unknown": 3 }, "leftOut": 1
			})
			.to_string()
		};
		let waiting = serde_json::json!({ "voiceNotes:studio": 2, "voiceNotes:scene": 1, "voiceNotes:of-a-new-kind": 3, "jobs": 5 });
		let left = Some(r#"{"voiceNotes:studio":"2026-12-20"}"#);
		assert!(auth.tell_running(b"p2", &report(waiting.clone(), serde_json::json!([])), left, "2026-12-24").await.unwrap());
		assert_eq!(pass_at(&pool, &fake, "2026-12-24T10:15:00.000Z").await.unwrap().indexed, ["added"]);
		let recordings = serde_json::json!({
			"scene": { "held": 1, "waiting": 1, "refused": 0 },
			"studio": { "held": 0, "waiting": 2, "refused": 1 }
		});
		assert_eq!(
			put(&fake),
			[serde_json::json!({
				"schema": "some-ui.routine-index/1", "routine": "phones", "home": crate::mailbox::index::phones::HOME,
				"phones": [{ "phone": 1, "build": null }, { "phone": 2, "build": "7b1e9dfa".repeat(5) }],
				"recordings": recordings
			})]
		);

		assert!(auth
			.tell_running(b"p2", &report(waiting.clone(), serde_json::json!(["usage"])), left, "2026-12-25")
			.await
			.unwrap());
		assert!(
			pass_at(&pool, &fake, "2026-12-25T10:15:00.000Z").await.unwrap().indexed.is_empty(),
			"what it does not say moves nothing"
		);
		auth.extend_session(b"p2", i64::MAX - 1).await.unwrap();
		auth.extend_session(b"p1", i64::MAX).await.unwrap();
		assert!(
			pass_at(&pool, &fake, "2026-12-25T10:20:00.000Z").await.unwrap().indexed.is_empty(),
			"using a phone never renumbers it"
		);
		assert!(auth.tell_running(b"p1", &report(waiting, serde_json::json!([])), left, "2026-12-25").await.unwrap());
		assert_eq!(pass_at(&pool, &fake, "2026-12-25T10:30:00.000Z").await.unwrap().indexed, ["added"]);
		assert_eq!(
			put(&fake)[1]["recordings"]["studio"],
			serde_json::json!({ "held": 0, "waiting": 4, "refused": 2 }),
			"over every phone"
		);

		for id in [1, 2] {
			assert!(auth.end_phone(OWNER, &[id; 16], 0).await.unwrap());
		}
		assert_eq!(pass_at(&pool, &fake, "2026-12-25T10:45:00.000Z").await.unwrap().indexed, ["added"]);
		let last = &put(&fake)[2];
		assert_eq!(
			(&last["phones"], &last["recordings"]),
			(&serde_json::json!([]), &serde_json::json!({ "scene": { "held": 1, "waiting": 0, "refused": 0 } })),
			"what a phone told leaves with it"
		);
		assert!(pass_at(&pool, &fake, "2026-12-25T11:00:00.000Z").await.unwrap().indexed.is_empty(), "once");
	}

	/// The index is a view, never archived or asked for (owner, #509), a snip
	/// list is never archived (C946), and the deploy relay's folders are
	/// envctl's, not `file_host`'s (RELAY, #787).
	/// Notes said with Speak are archived by a walk of their own.
	#[test]
	fn archiving_walks_every_folder_but_the_index_and_what_is_never_archived() {
		let unwalked = [
			mailbox_kit::Folder::Index,
			mailbox_kit::Folder::Snips,
			mailbox_kit::Folder::Outcome,
			mailbox_kit::Folder::Deploy,
			mailbox_kit::Folder::Deployed,
		];
		assert!(unwalked.iter().all(|folder| !ARCHIVES.contains(folder)));
		let mut walked: Vec<&str> = ARCHIVES
			.iter()
			.chain(&unwalked)
			.chain(&[mailbox_kit::Folder::Spoken])
			.map(|folder| folder.as_str())
			.collect();
		walked.sort_unstable();
		let mut every: Vec<&str> = mailbox_kit::Folder::ALL.iter().map(|folder| folder.as_str()).collect();
		every.sort_unstable();
		assert_eq!(walked, every);
	}

	/// MI6 (paulgsc/some-ui `packages/assurance`): with archiving, a pass with
	/// nothing to do lists seven folders it reads (`picked` the sixth,
	/// CONVEYOR3; `outcome` the seventh, paulgsc/some-ui#3789), ten folders'
	/// asks and ten folders' live files, 27 requests, and never the index;
	/// once home holds a file, a pass where nothing arrived, no pick lapsed
	/// and no moment the reflections index carries passed, on a later day
	/// included, makes the same 27, a session only spoken about among them.
	///
	/// Named `an_idle_pass_makes_twenty_five_requests_and_none_reaches_the_index`
	/// until `picked` was read, and
	/// `an_idle_pass_makes_twenty_six_requests_and_none_reaches_the_index`
	/// until `outcome` was: some-ui's assurance ledger may name this proof by
	/// either name until it moves to this one.
	#[tokio::test]
	async fn an_idle_pass_makes_twenty_seven_requests_and_none_reaches_the_index() {
		let (pool, vault) = (pool().await, Vault::default());
		let last = LastIndexes::default();
		let pass = |now: &'static str| {
			let (pool, vault, last) = (&pool, &vault, &last);
			async move {
				vault.seen.lock().unwrap().clear();
				let home = Mailbox::new(BASE, Token::new(String::from("home-token")), vault).unwrap();
				let archive = Mailbox::new(BASE, Token::new(String::from("archive-token")), vault).unwrap();
				let archiving = super::Archiving {
					mailbox: &archive,
					after_days: 90,
				};
				let outcome = run_once(pool, &home, Some(&archiving), OWNER, &DeletionLock::default(), SETTLE, last, &|| String::from(now))
					.await
					.unwrap();
				(outcome, vault.seen.lock().unwrap().clone())
			}
		};
		let (_, seen) = pass("2026-10-23T15:00:00.000Z").await;
		assert_eq!(seen.len(), 27, "{seen:?}");
		assert!(seen.iter().all(|request| request.starts_with("Get ") && !request.contains("/v1/index/")), "{seen:?}");

		let (name, body) = digest_picking("2026-10-23", "sw-0001");
		vault.add("brief", 1, &name, &body, YOUNG);
		let (busy, seen) = pass("2026-10-23T15:15:00.000Z").await;
		assert_eq!(busy.indexed, ["added"]);
		assert_eq!(seen.iter().filter(|request| request.starts_with("Put /v1/index/items/index-jobs-")).count(), 1);
		// Nothing arrived, and on the 24th and 25th in Los Angeles the open pick
		// has not lapsed: 27 requests, the same as an empty mailbox's.
		for now in ["2026-10-23T15:30:00.000Z", "2026-10-24T15:30:00.000Z", "2026-10-25T15:30:00.000Z"] {
			let (idle, seen) = pass(now).await;
			assert!(idle.indexed.is_empty(), "{now}");
			assert_eq!(seen.len(), 27, "nothing moved on {now}: {seen:?}");
			assert!(seen.iter().all(|request| !request.contains("/v1/index/")), "{seen:?}");
		}

		// The reflections index (HF7) adds no listing either: a written
		// reflection waiting on a voice note home holds and has not heard puts
		// one when it arrives and one when its two-day wait ends, and nothing
		// on the passes between.
		let (name, body) = reflection_handed(&pool, "r-waits", "2026-10-25T15:40:00.000Z").await;
		vault.add("reflection", 2, &name, &body, "2026-10-25T15:40:00.000Z");
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'said-1', 'reflection', 's-7f3a91c2', '2026-06-30T20:00:00.000Z', 'audio/webm', 1, 's', '2026-10-25T15:41:00.000Z')",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		let reflections_put = |seen: &[String]| seen.iter().filter(|request| request.starts_with("Put /v1/index/items/index-reflections-")).count();
		let (arrived, seen) = pass("2026-10-25T15:45:00.000Z").await;
		assert_eq!((arrived.indexed, reflections_put(&seen), seen.len()), (vec!["added"], 1, 28), "{seen:?}");
		// The 26th in Los Angeles: the Jobs pick lapses, which is the Jobs
		// index's one put, not the reflections index's.
		let (lapsed, seen) = pass("2026-10-26T15:00:00.000Z").await;
		assert_eq!((lapsed.indexed, reflections_put(&seen), seen.len()), (vec!["added"], 0, 28), "{seen:?}");
		for now in ["2026-10-26T15:30:00.000Z", "2026-10-27T15:39:59.999Z"] {
			let (idle, seen) = pass(now).await;
			assert!(idle.indexed.is_empty(), "{now}");
			assert_eq!(seen.len(), 27, "still waiting on {now}: {seen:?}");
		}
		let (missed, seen) = pass("2026-10-27T15:40:00.000Z").await;
		assert_eq!((missed.indexed, reflections_put(&seen), seen.len()), (vec!["added"], 1, 28), "the wait ends: {seen:?}");
		// The last is the day before the reflection has been there for 30.
		for now in ["2026-10-27T15:55:00.000Z", "2026-10-28T15:30:00.000Z", "2026-11-23T15:30:00.000Z"] {
			let (idle, seen) = pass(now).await;
			assert!(idle.indexed.is_empty(), "{now}");
			assert_eq!(seen.len(), 27, "nothing moved on {now}: {seen:?}");
		}

		// So does a session reflected on only by voice (paulgsc/some-ui#4415):
		// one put with its transcript, one as its two hours end, none between.
		for insert in [
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'said-2', 'reflection', 's-0c9e1b77', '2026-11-23T15:40:00.000Z', 'audio/webm', 1, 's', '2026-11-23T15:41:00.000Z')",
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, 'said-2', 'small', 'whisper.cpp', 1, 'heard', 'en', 0.9, 1000, 'What I thought of it.', 10, '2026-11-23T15:42:00.000Z')",
		] {
			sqlx::query(insert).bind(OWNER).execute(&pool).await.unwrap();
		}
		let (_, seen) = pass("2026-11-23T15:45:00.000Z").await;
		assert_eq!((reflections_put(&seen), seen.len()), (1, 29), "its transcript and the index: {seen:?}");
		for (now, puts) in [("2026-11-23T16:00:00.000Z", 0), ("2026-11-23T17:40:00.000Z", 1), ("2026-11-23T17:55:00.000Z", 0)] {
			let (_, seen) = pass(now).await;
			assert_eq!((reflections_put(&seen), seen.len()), (puts, 27 + puts), "{now}: {seen:?}");
		}
	}

	/// RR18 (paulgsc/some-ui#2693): no read of the week after its deadline is
	/// needed. The first pass past `due` makes the standing draft final and
	/// puts the week's record, in `GET /rust-weeks/:id/record`'s shape, as
	/// `index-rust-*`; it puts nothing before, nothing again while the record
	/// holds, and again when a put failed or the record moved.
	#[tokio::test]
	async fn the_rust_index_puts_each_week_final_once_its_deadline_passes() {
		let (pool, fake) = (pool().await, Fake::default());
		let rust = |fake: &Fake| -> Vec<serde_json::Value> {
			let puts = fake.indexes.lock().unwrap();
			puts
				.iter()
				.filter(|(name, _)| name.starts_with("index-rust-"))
				.map(|(_, body)| serde_json::from_str(body).unwrap())
				.collect()
		};
		let ticket = |key: &str| serde_json::json!({ "id": key, "program": "fn main() {}\n" });
		let week = serde_json::json!({
			"schema": "some-ui.rust-week/1", "id": "2026-w46",
			"opens": "2026-11-09T00:00:00-08:00", "due": "2026-11-15T23:59:00-08:00",
			"tickets": [ticket("QM-1"), ticket("QM-2")],
		});
		fake.add(10, "rust-week-2026-w46.json", &week.to_string());
		pass_at(&pool, &fake, "2026-11-12T17:00:00.000Z").await.unwrap();
		let sent: rust_round_repo::sent::Sent = serde_json::from_value(serde_json::json!({
			"week": "2026-w46", "at": "2026-11-12T18:00:00.000Z",
			"answers": [{ "ticket": "QM-1", "take": "2026-w46:QM-1", "recordedAt": "2026-11-12T17:30:00.000Z" }],
			"passed": ["QM-2"],
			// RR29: the decision at a fork goes with the record, by fork.
			"verdicts": [{ "ref": "2026-w46:QM-1:1:verdict", "decision": { "kind": "option", "option": "B" } }],
		}))
		.unwrap();
		rust_round_repo::sent::put_draft(&mut pool.acquire().await.unwrap(), OWNER, &sent, None, "2026-11-12T18:00:01.000Z")
			.await
			.unwrap();
		let open = pass_at(&pool, &fake, "2026-11-15T20:00:00.000Z").await.unwrap();
		assert!(rust(&fake).is_empty() && open.indexed.is_empty(), "nothing before the deadline, and never a draft");

		// The first pass past `due` (07:59Z): final, and put.
		assert_eq!(pass_at(&pool, &fake, "2026-11-16T08:15:00.000Z").await.unwrap().indexed, ["added"]);
		let final_ = rust_round_repo::sent::is_final(&mut pool.acquire().await.unwrap(), OWNER, "2026-w46").await.unwrap();
		assert!(final_, "the pass made the week final; no read of it was needed");
		let put = rust(&fake);
		assert_eq!(put.len(), 1);
		assert_eq!(
			(&put[0]["schema"], &put[0]["routine"]),
			(&serde_json::json!("some-ui.routine-index/1"), &serde_json::json!("rust"))
		);
		let held = crate::handlers::rust_rounds::reads_as_named("2026-w46", week.to_string().as_bytes()).unwrap();
		let record = crate::handlers::rust_week_record::week_record(&mut pool.acquire().await.unwrap(), OWNER, held, "2026-11-16T08:15:00.000Z")
			.await
			.unwrap()
			.unwrap();
		assert_eq!(put[0]["weeks"], serde_json::json!([serde_json::to_value(&record).unwrap()]), "the record's own shape");
		assert_eq!(put[0]["weeks"][0]["sent"]["draft"], serde_json::json!(false));
		assert_eq!(put[0]["weeks"][0]["unanswered"], serde_json::json!(["QM-2"]));
		assert_eq!(
			put[0]["weeks"][0]["tickets"][0]["decisions"],
			serde_json::json!([{ "fork": 1, "decision": { "kind": "option", "option": "B" } }])
		);
		assert_eq!(put[0]["weeks"][0]["tickets"][1]["decisions"], serde_json::json!([]));

		// Nothing moved: nothing put.
		assert!(pass_at(&pool, &fake, "2026-11-16T09:15:00.000Z").await.unwrap().indexed.is_empty());

		// A paste of the week reaches home late, and the mailbox is down: the
		// pass says so, remembers nothing, and the next one puts it.
		let paste = rust_round_repo::sent::Paste {
			at: String::from("2026-11-14T09:00:00.000Z"),
			text: String::from("error[E0502]: cannot borrow"),
			note: None,
		};
		rust_round_repo::sent::put_paste(&mut pool.acquire().await.unwrap(), OWNER, "2026-w46", &paste, "2026-11-16T09:20:00.000Z")
			.await
			.unwrap();
		*fake.index_fails.lock().unwrap() = true;
		let failed = pass_at(&pool, &fake, "2026-11-16T09:30:00.000Z").await.unwrap_err();
		assert!(failed.failures.iter().any(|(phase, _)| *phase == Phase::Index));
		*fake.index_fails.lock().unwrap() = false;
		assert_eq!(pass_at(&pool, &fake, "2026-11-16T09:45:00.000Z").await.unwrap().indexed, ["added"]);
		let put = rust(&fake);
		assert_eq!(put.len(), 2);
		assert_eq!(put[1]["weeks"][0]["pastes"][0]["text"], serde_json::json!("error[E0502]: cannot borrow"));
		assert_eq!(put[1]["asOf"], serde_json::json!("2026-11-16T09:20:00.000Z"));
		assert_eq!(put[1]["weeks"][0]["tickets"], put[0]["weeks"][0]["tickets"], "a final's takes never move");
		// The Worker exempts a paste's text from its base64-run scan only in
		// serde's compact spelling (paulgsc/some-ui#2864), so the body put is
		// compact, never pretty-printed.
		let raw = fake.indexes.lock().unwrap().last().map(|(_, body)| body.clone()).unwrap();
		assert!(raw.contains(r#""text":"error[E0502]: cannot borrow""#), "{raw}");
		assert!(!raw.contains('\n') && !raw.contains("\": "), "compact: {raw}");

		// A restart forgets what was put, so it puts once more, the same bytes.
		let restarted = Fake::default();
		restarted.add(10, "rust-week-2026-w46.json", &week.to_string());
		assert_eq!(pass_at(&pool, &restarted, "2026-11-16T10:00:00.000Z").await.unwrap().indexed, ["added"]);
		assert_eq!(rust(&restarted), [put[1].clone()]);
	}

	/// A Quickfire set (paulgsc/some-ui#4472) that says more than the format
	/// does, an answer say, or that is not the one its name says, is refused
	/// and never kept; the one after it is.
	#[tokio::test]
	async fn a_quickfire_set_that_says_an_answer_is_never_kept() {
		use crate::handlers::quickfire_sets::tests::set_body;
		let (pool, fake) = (pool().await, Fake::default());
		let mut told = set_body("2027-w02-react");
		told["cards"][0]["answer"] = serde_json::json!("B");
		fake.add(10, "quickfire-set-2027-w02-react.json", &told.to_string());
		fake.add(11, "quickfire-set-2027-w02-rust.json", &set_body("2027-w02-nextjs").to_string());
		fake.add(12, "quickfire-set-2027-w02-typescript.json", &set_body("2027-w02-typescript").to_string());
		let outcome = pass_at(&pool, &fake, "2027-01-11T17:00:00.000Z").await.unwrap();
		assert_eq!((outcome.kept, outcome.refused), (1, vec!["not_a_set", "not_a_set"]));
		let held: Vec<String> = sqlx::query_scalar("SELECT name FROM mailbox_item").fetch_all(&pool).await.unwrap();
		assert_eq!(held, ["quickfire-set-2027-w02-typescript.json"]);
	}

	/// Quickfire's index (paulgsc/some-ui#4472) holds each closed set's
	/// record as its route answers it: none before `due`, once after it, and
	/// again when a late pick changes it.
	#[tokio::test]
	async fn the_quickfire_index_puts_each_closed_sets_picks_and_takes() {
		use crate::handlers::quickfire_sets::{reads_as_named, set_record, tests::set_body};
		let (pool, fake) = (pool().await, Fake::default());
		let puts = |fake: &Fake| -> Vec<serde_json::Value> {
			let puts = fake.indexes.lock().unwrap();
			puts
				.iter()
				.filter(|(name, _)| name.starts_with("index-quickfire-"))
				.map(|(_, body)| serde_json::from_str(body).unwrap())
				.collect()
		};
		for (seq, id) in [(10, "2027-w02-rust"), (11, "2027-w02-react"), (12, "2027-w03-react")] {
			fake.add(seq, &rust_round_repo::quickfire::mailbox_name(id), &set_body(id).to_string());
		}
		pass_at(&pool, &fake, "2027-01-12T17:00:00.000Z").await.unwrap();
		let pick = |choice: &str, at: &str| rust_round_repo::quickfire::Pick {
			card: String::from("q1"),
			choice: choice.to_owned(),
			at: at.to_owned(),
		};
		let put = |pick| {
			let pool = pool.clone();
			async move {
				let mut conn = pool.acquire().await.unwrap();
				rust_round_repo::quickfire::put_pick(&mut conn, OWNER, "2027-w02-react", &pick, "2027-01-12T18:00:01.000Z")
					.await
					.unwrap();
			}
		};
		put(pick("A", "2027-01-12T18:00:00.000Z")).await;
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'why', 'quickfire', '2027-w02-react:q1', '2027-01-12T18:01:00.000Z', 'audio/webm', 1, 's', 'now')",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		pass_at(&pool, &fake, "2027-01-17T20:00:00.000Z").await.unwrap();
		assert!(puts(&fake).is_empty(), "no set is due yet");

		pass_at(&pool, &fake, "2027-01-18T08:15:00.000Z").await.unwrap();
		pass_at(&pool, &fake, "2027-01-18T09:15:00.000Z").await.unwrap();
		let first = puts(&fake);
		assert_eq!(first.len(), 1, "once while nothing moves");
		assert_eq!(
			(&first[0]["routine"], &first[0]["asOf"]),
			(&serde_json::json!("quickfire"), &serde_json::json!("2027-01-18T07:59:00.000Z"))
		);
		let sets: Vec<&serde_json::Value> = first[0]["sets"].as_array().unwrap().iter().map(|set| &set["set"]).collect();
		assert_eq!(sets, ["2027-w02-react", "2027-w02-rust"], "the open week's is not there");
		let set = reads_as_named("2027-w02-react", set_body("2027-w02-react").to_string().as_bytes()).unwrap();
		let record = set_record(&mut pool.acquire().await.unwrap(), OWNER, set, "2027-01-18T08:15:00.000Z").await.unwrap();
		assert_eq!(first[0]["sets"][0], serde_json::to_value(record).unwrap(), "as the route answers it");
		assert_eq!(first[0]["sets"][0]["cards"][0]["takes"][0]["take"], serde_json::json!("why"));

		put(pick("B", "2027-01-18T10:00:00.000Z")).await;
		pass_at(&pool, &fake, "2027-01-18T10:15:00.000Z").await.unwrap();
		let again = puts(&fake);
		assert_eq!(again.len(), 2, "a late pick is put");
		assert_eq!(again[1]["sets"][0]["cards"][0]["pick"]["choice"], serde_json::json!("B"));

		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'more', 'quickfire', '2027-w02-react:q1', '2027-01-18T10:20:00.000Z', 'audio/webm', 1, 's', 'now')",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		pass_at(&pool, &fake, "2027-01-18T10:30:00.000Z").await.unwrap();
		let takes = &puts(&fake)[2]["sets"][0]["cards"][0]["takes"];
		assert_eq!(takes[1]["take"], serde_json::json!("more"), "and so is a late take");

		sqlx::query("DELETE FROM voice_note WHERE note_id = 'why'").execute(&pool).await.unwrap();
		pass_at(&pool, &fake, "2027-01-18T10:45:00.000Z").await.unwrap();
		let takes = &puts(&fake)[3]["sets"][0]["cards"][0]["takes"];
		assert_eq!(takes.as_array().unwrap().len(), 1, "a take deleted from My data is listed no more: {takes}");
		assert_eq!(takes[0]["take"], serde_json::json!("more"));
	}

	/// The index reaches back seventeen weeks of every topic and no further,
	/// and one that would be over the mailbox's ceiling leaves out its oldest
	/// sets and says so once, with the pass that puts it.
	#[tokio::test]
	async fn the_quickfire_index_reaches_seventeen_weeks_and_says_what_a_full_one_leaves_out() {
		let (captured, _guard) = crate::privacy::capture();
		let (pool, fake) = (pool().await, Fake::default());
		let sets = |fake: &Fake| -> Vec<String> {
			let body = {
				let puts = fake.indexes.lock().unwrap();
				puts.iter().rfind(|(name, _)| name.starts_with("index-quickfire-")).unwrap().1.clone()
			};
			assert!(body.len() <= super::MAILBOX_BODY_CEILING);
			let index: serde_json::Value = serde_json::from_str(&body).unwrap();
			index["sets"].as_array().unwrap().iter().map(|set| set["set"].as_str().unwrap().to_owned()).collect()
		};
		let told = || captured.lines().iter().filter(|line| line.contains("its oldest sets were left out")).count();
		let mut conn = pool.acquire().await.unwrap();
		for week in 2..20 {
			for (topic, seq) in rust_round_repo::quickfire::TOPICS.iter().zip(week * 10..) {
				let id = [if week < 10 { "2027-w0" } else { "2027-w" }, &week.to_string(), "-", topic].concat();
				let mut body = crate::handlers::quickfire_sets::tests::set_body(&id);
				if *topic == "decisions" {
					// Its cards are decisions alone.
					body["cards"].as_array_mut().unwrap().remove(0);
					body["cards"][0]["id"] = serde_json::json!("q1");
				}
				let body = body.to_string();
				let item = super::ItemIn {
					folder: "brief",
					name: &rust_round_repo::quickfire::mailbox_name(&id),
					seq,
					sha256: &sha(&body),
					body: body.as_bytes(),
				};
				mailbox_repo::keep_item(&mut conn, OWNER, item, "2027-01-11T17:00:00.000Z").await.unwrap();
			}
		}
		drop(conn);
		pass_at(&pool, &fake, "2027-06-01T17:00:00.000Z").await.unwrap();
		let whole = sets(&fake);
		assert_eq!(whole.len(), 85, "eighteen weeks are held, and all are closed");
		assert!(!whole.iter().any(|set| set.starts_with("2027-w02")), "the eighteenth back is not there");
		assert_eq!(whole.iter().filter(|set| set.starts_with("2027-w03")).count(), 5);
		assert_eq!(told(), 0);

		// Late picks on two sets, each under the ceiling and the two over it: the
		// index stops short of the older one.
		sqlx::query(
			"WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 7000)
			 INSERT INTO quickfire_pick (subject_id, set_id, card, choice, at, received_at)
			 SELECT ?1, week.column1, 'q1', 'A', strftime('%Y-%m-%dT%H:%M:%S.000Z', '2027-05-20', '+' || i || ' seconds'), '2027-05-30T00:00:00.000Z'
			 FROM n CROSS JOIN (VALUES ('2027-w19-react'), ('2027-w10-react')) AS week",
		)
		.bind(OWNER)
		.execute(&pool)
		.await
		.unwrap();
		pass_at(&pool, &fake, "2027-06-01T18:00:00.000Z").await.unwrap();
		let cut = sets(&fake);
		let older = whole.iter().position(|set| set == "2027-w10-react").unwrap();
		assert_eq!(cut, whole[..older], "the newest stay, as many as fit");
		assert_eq!(told(), 1);
		pass_at(&pool, &fake, "2027-06-01T19:00:00.000Z").await.unwrap();
		assert_eq!(told(), 1, "nothing moved, so nothing is put or said");
	}

	/// A set (`2026-w20-react`) home kept in `brief` at `kept_at`, and its key,
	/// live in the mailbox since then unless `keyless`.
	async fn set_with_key(pool: &SqlitePool, vault: &Vault, seq: i64, id: &str, kept_at: &str, keyless: bool) {
		let body = crate::handlers::quickfire_sets::tests::set_body(id).to_string();
		let item = super::ItemIn {
			folder: "brief",
			name: &rust_round_repo::quickfire::mailbox_name(id),
			seq,
			sha256: &sha(&body),
			body: body.as_bytes(),
		};
		mailbox_repo::keep_item(&mut pool.acquire().await.unwrap(), OWNER, item, kept_at).await.unwrap();
		if !keyless {
			vault.add("quickfire-key", seq, &["quickfire-key-", id, ".json"].concat(), "{}", kept_at);
		}
	}

	/// What a pass at `now` asked of the mailbox but the indexes it put.
	async fn asked(pool: &SqlitePool, vault: &Vault, now: &str) -> (Outcome, Vec<String>) {
		vault.seen.lock().unwrap().clear();
		let outcome = vault_pass_at(pool, vault, now).await.unwrap();
		let seen = vault.seen.lock().unwrap().iter().filter(|request| !request.contains("/v1/index/")).cloned().collect();
		(outcome, seen)
	}

	/// A Quickfire key (paulgsc/some-ui#4472) is archived once its set has
	/// been home for the wait, and touched no other way: with none due an idle
	/// pass makes MI6's 27 requests; the due one costs one listing, its bytes
	/// and the ask; then 27 again. A young one's bytes are never fetched, and
	/// home's own token (which the vault holds to the folders home reads)
	/// never names the folder.
	#[tokio::test]
	async fn a_quickfire_key_is_only_ever_archived_and_costs_an_idle_pass_nothing() {
		let (pool, vault) = (pool().await, Vault::default());
		set_with_key(&pool, &vault, 1, "2026-w20-react", OLD, false).await;
		set_with_key(&pool, &vault, 2, "2026-w40-react", YOUNG, false).await;
		let (idle, seen) = asked(&pool, &vault, "2026-09-28T15:00:00.000Z").await;
		assert_eq!((idle.archived.len(), seen.len()), (0, 27), "neither is due: {seen:?}");

		let (done, seen) = asked(&pool, &vault, "2026-10-23T15:00:00.000Z").await;
		assert_eq!(done.archived, ["archived"]);
		let keys: Vec<&String> = seen.iter().filter(|request| request.contains("/v1/quickfire-key/")).collect();
		assert_eq!((seen.len(), keys.len()), (30, 3), "one listing, the bytes and the ask: {seen:?}");
		assert!(keys[0].starts_with("Get /v1/quickfire-key/items?"), "{keys:?}");
		assert!(!keys.iter().any(|request| request.contains("w40")), "{keys:?}");
		assert_eq!(
			archived_home(&pool).await,
			[(String::from("quickfire-key"), String::from("quickfire-key-2026-w20-react.json"), b"{}".to_vec())]
		);
		let (_, seen) = asked(&pool, &vault, "2026-10-23T16:00:00.000Z").await;
		assert_eq!(seen.len(), 27, "nothing due is left: {seen:?}");
	}

	/// A key the mailbox holds back (`403`) is passed over and the one after
	/// it archived. Neither it nor a key that never came has the folder listed
	/// again, until another key is due.
	#[tokio::test]
	async fn a_key_held_back_or_missing_is_passed_over_and_asked_for_once() {
		let (pool, vault) = (pool().await, Vault::default());
		vault.add("quickfire-key", 1, "quickfire-key-held.json", "{}", OLD);
		set_with_key(&pool, &vault, 2, "2026-w20-react", OLD, false).await;
		set_with_key(&pool, &vault, 3, "2026-w20-rust", OLD, true).await;
		assert_eq!(asked(&pool, &vault, "2026-10-23T15:00:00.000Z").await.0.archived, ["held", "archived"]);
		assert_eq!(vault.names(), ["quickfire-key-held.json"]);
		let (idle, seen) = asked(&pool, &vault, "2026-10-23T16:00:00.000Z").await;
		assert_eq!((idle.archived.len(), seen.len()), (0, 27), "{seen:?}");
		set_with_key(&pool, &vault, 4, "2026-w21-react", OLD, false).await;
		assert_eq!(asked(&pool, &vault, "2026-10-23T17:00:00.000Z").await.0.archived, ["held", "archived"]);
	}

	/// A key that came a day after its set is due before it is old enough: a
	/// pass between the two leaves it, asks for nothing more, and takes it
	/// once it is, though no other key came due.
	#[tokio::test]
	async fn a_key_put_after_its_set_is_archived_once_it_is_old_enough() {
		let (pool, vault) = (pool().await, Vault::default());
		set_with_key(&pool, &vault, 1, "2026-w20-react", OLD, true).await;
		vault.add("quickfire-key", 1, "quickfire-key-2026-w20-react.json", "{}", "2026-07-02T00:00:00.000Z");
		for (now, requests) in [("2026-09-29T12:00:00.000Z", 28), ("2026-09-29T13:00:00.000Z", 27)] {
			let (between, seen) = asked(&pool, &vault, now).await;
			assert_eq!((between.archived.len(), seen.len()), (0, requests), "{now}: {seen:?}");
		}
		assert_eq!(asked(&pool, &vault, "2026-09-30T12:00:00.000Z").await.0.archived, ["archived"]);
	}

	/// A walk that breaks off is not remembered: the next pass lists the
	/// folder again for the keys behind where it stopped, whether an ask
	/// failed or the pass had archived its most.
	#[tokio::test]
	async fn a_walk_of_the_keys_that_breaks_off_is_walked_again() {
		let (pool, vault) = (pool().await, Vault::default());
		set_with_key(&pool, &vault, 1, "2026-w20-react", OLD, false).await;
		set_with_key(&pool, &vault, 2, "2026-w20-rust", OLD, false).await;
		*vault.deletes_reach.lock().unwrap() = Some(Reach::Never);
		assert!(vault_pass_at(&pool, &vault, "2026-10-23T15:00:00.000Z").await.is_err());
		*vault.deletes_reach.lock().unwrap() = None;
		let (next, _) = asked(&pool, &vault, "2026-10-23T16:00:00.000Z").await;
		assert_eq!(next.archived, ["archived", "archived"], "the one whose ask failed, then the one behind it");

		for seq in 0..21 {
			let id = ["2026-w", &(21 + seq).to_string(), "-react"].concat();
			set_with_key(&pool, &vault, 10 + seq, &id, OLD, false).await;
		}
		assert_eq!(asked(&pool, &vault, "2026-10-23T17:00:00.000Z").await.0.archived.len(), 20);
		assert_eq!(asked(&pool, &vault, "2026-10-23T18:00:00.000Z").await.0.archived.len(), 1);
		assert_eq!(asked(&pool, &vault, "2026-10-23T19:00:00.000Z").await.1.len(), 27);
	}

	/// The keys left due after a broken walk can be the very ones an earlier
	/// whole walk left: it is walked again all the same.
	#[tokio::test]
	async fn a_broken_walk_forgets_what_an_earlier_one_left() {
		let (pool, vault) = (pool().await, Vault::default());
		set_with_key(&pool, &vault, 1, "2026-w20-react", OLD, true).await;
		assert!(asked(&pool, &vault, "2026-10-23T15:00:00.000Z").await.0.archived.is_empty(), "its key never came");
		set_with_key(&pool, &vault, 2, "2026-w20-rust", OLD, false).await;
		vault.add("quickfire-key", 3, "quickfire-key-2026-w20-react.json", "{}", OLD);
		*vault.deletes_reach.lock().unwrap() = Some(Reach::Never);
		assert!(vault_pass_at(&pool, &vault, "2026-10-23T16:00:00.000Z").await.is_err());
		*vault.deletes_reach.lock().unwrap() = None;
		let (next, _) = asked(&pool, &vault, "2026-10-23T17:00:00.000Z").await;
		assert_eq!(next.archived, ["archived", "archived"], "the one whose ask failed, and the late one");
	}

	/// Keys held back cost none of a pass's archives: a full pass's worth of
	/// them never holds back the one behind.
	#[tokio::test]
	async fn held_keys_do_not_hold_back_the_one_behind_them() {
		let (pool, vault) = (pool().await, Vault::default());
		for seq in 0..i64::from(ITEMS_PER_PASS) {
			vault.add("quickfire-key", seq + 1, &["quickfire-key-held-", &seq.to_string(), ".json"].concat(), "{}", OLD);
		}
		set_with_key(&pool, &vault, 30, "2026-w20-react", OLD, false).await;
		let (done, _) = asked(&pool, &vault, "2026-10-23T15:00:00.000Z").await;
		assert_eq!(done.archived.last(), Some(&"archived"));
	}

	/// What one account's walk left says nothing of another's.
	#[test]
	fn a_walk_is_remembered_for_its_own_subject() {
		let left = vec![String::from("quickfire-key-2026-w20-react.json")];
		let walked = super::KeysWalked {
			subject: String::from("a"),
			left: left.clone(),
			young: None,
		};
		assert!(!walked.worth_walking("a", &left, OLD));
		assert!(walked.worth_walking("b", &left, OLD));
		assert!(!walked.worth_walking("b", &[], OLD));
	}

	/// A key stored whose ask heard no answer is asked for again by name,
	/// though no key is due.
	#[tokio::test]
	async fn a_key_whose_archive_heard_no_answer_is_asked_for_again() {
		let (pool, vault) = (pool().await, Vault::default());
		set_with_key(&pool, &vault, 1, "2026-w20-react", OLD, false).await;
		*vault.deletes_reach.lock().unwrap() = Some(Reach::Never);
		assert!(vault_pass_at(&pool, &vault, "2026-10-23T15:00:00.000Z").await.is_err());
		*vault.deletes_reach.lock().unwrap() = None;
		assert_eq!(asked(&pool, &vault, "2026-10-23T16:00:00.000Z").await.0.archived, ["archived"]);
		assert!(vault.names().is_empty());
	}

	/// No route can serve an archived file, a Quickfire key among them: the
	/// archive's bytes have one reader, which answers the mailbox's asks, and
	/// no handler or route names it, the archive or the key's folder.
	#[test]
	fn no_route_reads_the_archive_or_a_quickfire_key() {
		let sources = |dir: &str| -> Vec<(String, String)> {
			let mut files = Vec::new();
			crate::lifecycle::rust_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(dir), &mut files);
			assert!(!files.is_empty(), "{dir}");
			files
				.into_iter()
				.map(|file| {
					let source = std::fs::read_to_string(&file).unwrap();
					let served = source.split("#[cfg(test)]").next().unwrap().to_owned();
					(file.display().to_string(), served)
				})
				.collect()
		};
		for (file, source) in sources("src/handlers").into_iter().chain(sources("src/routes")) {
			for named in [
				"mailbox_archive",
				"archived_body",
				"archived_sha256",
				"unanswered_archives",
				"quickfire-key",
				"QuickfireKey",
			] {
				assert!(!source.contains(named), "{file} names {named}");
			}
		}
		let count = |dir: &str, named: &str| -> Vec<(String, usize)> {
			let found = sources(dir).into_iter().map(|(file, source)| (file, source.matches(named).count()));
			found
				.filter(|(_, times)| *times > 0)
				.map(|(file, times)| (file.rsplit_once("/src/").unwrap().0.rsplit('/').next().unwrap().to_owned(), times))
				.collect()
		};
		assert_eq!(count("src", "::archived_body("), [(String::from("file_host"), 1)], "the ask's answer");
		// Every query that reads the archive: its bytes for an ask, its hash
		// for a name, the names of folders whose asks went unanswered, and
		// whether a folder's file by name has gone. A new one is looked at here.
		let queries = [(String::from("drama_prompt"), 1), (String::from("mailbox"), 9)];
		assert_eq!(count("../../../crates/db", "FROM mailbox_archive "), queries);
		assert!(count("src", "FROM mailbox_archive ").is_empty(), "home's own code asks through those");
	}

	/// A set home kept as a plain file before it knew sets
	/// (paulgsc/some-ui#4472) is read from where it stands: nothing is queued
	/// for one, so the first pass after the upgrade indexes it. One that says
	/// an answer was kept then too, and stays out.
	#[tokio::test]
	async fn a_quickfire_set_an_older_home_kept_is_read_and_a_bad_one_never_is() {
		use crate::handlers::quickfire_sets::tests::set_body;
		let (pool, fake) = (pool().await, Fake::default());
		let mut told = set_body("2027-w02-rust");
		told["cards"][0]["answer"] = serde_json::json!("B");
		for (seq, name, body) in [
			(1, "quickfire-set-2027-w02-react.json", set_body("2027-w02-react")),
			(2, "quickfire-set-2027-w02-rust.json", told),
		] {
			let body = body.to_string();
			let item = super::ItemIn {
				folder: "brief",
				name,
				seq,
				sha256: &hex::encode(Sha256::digest(body.as_bytes())),
				body: body.as_bytes(),
			};
			mailbox_repo::keep_item(&mut pool.acquire().await.unwrap(), OWNER, item, "2027-01-11T09:00:00.000Z")
				.await
				.unwrap();
		}
		pass_at(&pool, &fake, "2027-01-18T08:15:00.000Z").await.unwrap();
		let puts = fake.indexes.lock().unwrap().clone();
		let index: serde_json::Value = serde_json::from_str(&puts.iter().find(|(name, _)| name.starts_with("index-quickfire-")).unwrap().1).unwrap();
		let sets: Vec<&serde_json::Value> = index["sets"].as_array().unwrap().iter().map(|set| &set["set"]).collect();
		assert_eq!(sets, ["2027-w02-react"]);
	}

	/// IW4 (paulgsc/some-ui#2935): an interview week is put as Rust Rounds'
	/// is, by its own index. The first pass past `due` makes the standing
	/// draft final and puts the record as `index-interview-*`; nothing
	/// before, nothing again while it holds. A Rust Rounds week in `brief`
	/// beside it is no interview week, and the reverse.
	#[tokio::test]
	async fn the_interview_index_puts_each_week_final_once_its_deadline_passes() {
		let (pool, fake) = (pool().await, Fake::default());
		let interview = |fake: &Fake| -> Vec<serde_json::Value> {
			let puts = fake.indexes.lock().unwrap();
			puts
				.iter()
				.filter(|(name, _)| name.starts_with("index-interview-"))
				.map(|(_, body)| serde_json::from_str(body).unwrap())
				.collect()
		};
		let week = serde_json::json!({
			"schema": "some-ui.interview-week/1", "id": "2026-w47",
			"opens": "2026-11-16T00:00:00-08:00", "due": "2026-11-22T23:59:00-08:00",
			"questions": [{ "id": "about-you" }, { "id": "a-conflict" }],
			"cards": [{ "id": "home-first" }],
		});
		fake.add(10, "interview-week-2026-w47.json", &week.to_string());
		fake.add(
			11,
			"rust-week-2026-w47.json",
			&serde_json::json!({
				"schema": "some-ui.rust-week/1", "id": "2026-w47",
				"opens": "2026-11-16T00:00:00-08:00", "due": "2026-11-22T23:59:00-08:00",
				"tickets": [{ "id": "QM-1", "program": "fn main() {}\n" }],
			})
			.to_string(),
		);
		pass_at(&pool, &fake, "2026-11-18T17:00:00.000Z").await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		let held: Vec<String> = mailbox_repo::interview_weeks(&mut conn, OWNER, -1).await.unwrap().into_iter().map(|week| week.id).collect();
		assert_eq!(held, ["2026-w47"], "only the interview week");
		let rust: Vec<String> = mailbox_repo::rust_weeks(&mut conn, OWNER).await.unwrap().into_iter().map(|week| week.id).collect();
		assert_eq!(rust, ["2026-w47"], "only the Rust Rounds week");
		let sent: rust_round_repo::interview::Sent = serde_json::from_value(serde_json::json!({
			"week": "2026-w47", "at": "2026-11-18T18:00:00.000Z",
			"answers": [{ "question": "about-you", "take": "n1", "recordedAt": "2026-11-18T17:30:00.000Z" }],
			"reads": [{ "card": "home-first", "take": "n2", "recordedAt": "2026-11-18T17:40:00.000Z" }],
			"passed": ["a-conflict"], "passedReads": [],
		}))
		.unwrap();
		rust_round_repo::draft::put_draft(&mut conn, OWNER, &sent, None, "2026-11-18T18:00:01.000Z").await.unwrap();
		drop(conn);
		pass_at(&pool, &fake, "2026-11-22T20:00:00.000Z").await.unwrap();
		assert!(interview(&fake).is_empty(), "nothing before the deadline, and never a draft");

		pass_at(&pool, &fake, "2026-11-23T08:15:00.000Z").await.unwrap();
		let final_ = rust_round_repo::draft::is_final(&mut pool.acquire().await.unwrap(), rust_round_repo::draft::Kind::Interview, OWNER, "2026-w47")
			.await
			.unwrap();
		assert!(final_, "the pass made the week final; no read of it was needed");
		let put = interview(&fake);
		assert_eq!(put.len(), 1);
		assert_eq!(put[0]["routine"], serde_json::json!("interview"));
		let held = crate::handlers::interview_weeks::reads_as_named("2026-w47", week.to_string().as_bytes()).unwrap();
		let record = crate::handlers::interview_weeks::week_record(&mut pool.acquire().await.unwrap(), OWNER, held, "2026-11-23T08:15:00.000Z")
			.await
			.unwrap()
			.unwrap();
		assert_eq!(put[0]["weeks"], serde_json::json!([serde_json::to_value(&record).unwrap()]), "the record's own shape");
		assert_eq!(put[0]["weeks"][0]["sent"]["draft"], serde_json::json!(false));
		assert_eq!(put[0]["weeks"][0]["unanswered"], serde_json::json!(["a-conflict"]));
		assert_eq!(put[0]["weeks"][0]["unread"], serde_json::json!([]));

		pass_at(&pool, &fake, "2026-11-23T09:15:00.000Z").await.unwrap();
		assert_eq!(interview(&fake).len(), 1, "nothing moved: nothing put");
	}

	/// paulgsc/some-ui#3844: a real job step's session
	/// (`interview-week-step-<…>.json`, `/3`) is kept as an interview week is
	/// and not counted as unreadable; the first pass past its due makes its
	/// draft final with no read of it, however many steps came after it, and
	/// it is never listed in the interview index beside a closed week (the
	/// mailbox takes only weeks there).
	#[tokio::test]
	async fn a_steps_session_is_kept_and_made_final_by_the_interview_index() {
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let (pool, fake) = (pool().await, Fake::default());
		let interview = |fake: &Fake| -> Vec<serde_json::Value> {
			let puts = fake.indexes.lock().unwrap();
			puts
				.iter()
				.filter(|(name, _)| name.starts_with("index-interview-"))
				.map(|(_, body)| serde_json::from_str(body).unwrap())
				.collect()
		};
		let session = |id: &str, due: &str| {
			serde_json::json!({
				"schema": "some-ui.interview-week/3", "id": id,
				"opens": "2026-12-10T17:00:00.000Z", "due": due,
				"occasion": { "for": "step", "outcomeId": "mail-18c2f", "kind": "phone-screen", "on": "2026-12-15", "research": [{ "url": "https://example.org/how-we-hire", "title": "How we hire" }] },
				"questions": [{ "id": "pay" }],
			})
			.to_string()
		};
		fake.add(10, "interview-week-step-mail-18c2f.json", &session("step-mail-18c2f", "2026-12-15T23:59:00-08:00"));
		fake.add(11, "interview-week-step-mail-0a1b2.json", &session("step-mail-0a1b2", "2026-12-20T23:59:00-08:00"));
		fake.add(12, "interview-week-step-mail-ffff.json", &session("step-mail-eeee", "2026-12-20T23:59:00-08:00"));
		// Received after the first step, so it is past any "newest few" cut.
		for (seq, id) in [(13, "step-mail-c1"), (14, "step-mail-c2"), (15, "step-mail-c3")] {
			fake.add(seq, &rust_round_repo::interview::mailbox_name(id), &session(id, "2026-12-20T23:59:00-08:00"));
		}
		// A week, closed only by the third pass, so the second finalizes the step
		// with no week closed and the third puts the index, showing what it lists.
		let week = serde_json::json!({
			"schema": "some-ui.interview-week/2", "id": "2026-w50",
			"opens": "2026-12-07T00:00:00-08:00", "due": "2026-12-17T23:59:00-08:00",
			"questions": [{ "id": "about-you" }],
		});
		fake.add(16, "interview-week-2026-w50.json", &week.to_string());
		assert_eq!(pass_at(&pool, &fake, "2026-12-11T17:00:00.000Z").await.unwrap().kept, 7);
		assert_eq!(failures(&snapshotter), [(String::from("read_body"), 1)], "only the misnamed one is counted");
		let mut conn = pool.acquire().await.unwrap();
		let held: Vec<String> = mailbox_repo::interview_steps(&mut conn, OWNER, -1).await.unwrap().into_iter().map(|step| step.id).collect();
		assert_eq!(
			held,
			["step-mail-c3", "step-mail-c2", "step-mail-c1", "step-mail-ffff", "step-mail-0a1b2", "step-mail-18c2f"],
			"newest received first"
		);
		let weeks: Vec<String> = mailbox_repo::interview_weeks(&mut conn, OWNER, -1).await.unwrap().into_iter().map(|week| week.id).collect();
		assert_eq!(weeks, ["2026-w50"], "no step is a week");
		let sent: rust_round_repo::interview::Sent = serde_json::from_value(serde_json::json!({
			"week": "step-mail-18c2f", "at": "2026-12-11T18:00:00.000Z",
			"answers": [{ "question": "pay", "take": "n1", "recordedAt": "2026-12-11T17:30:00.000Z" }],
			"reads": [], "passed": [], "passedReads": [],
		}))
		.unwrap();
		rust_round_repo::draft::put_draft(&mut conn, OWNER, &sent, None, "2026-12-11T18:00:01.000Z").await.unwrap();
		drop(conn);
		pass_at(&pool, &fake, "2026-12-16T09:00:00.000Z").await.unwrap();
		let final_ = rust_round_repo::draft::is_final(&mut pool.acquire().await.unwrap(), rust_round_repo::draft::Kind::Interview, OWNER, "step-mail-18c2f")
			.await
			.unwrap();
		assert!(final_, "the pass made the oldest received step final, no week closed; no read of it was needed");
		assert!(interview(&fake).is_empty(), "no week closed: no index");
		pass_at(&pool, &fake, "2026-12-18T09:00:00.000Z").await.unwrap();
		let put = interview(&fake);
		assert_eq!(put.len(), 1);
		let listed: Vec<&str> = put[0]["weeks"].as_array().unwrap().iter().map(|week| week["week"].as_str().unwrap()).collect();
		assert_eq!(listed, ["2026-w50"], "the closed week is listed; the closed step never is");
	}

	/// A week nothing was sent of is final too: every ticket a silence.
	#[tokio::test]
	async fn a_silent_week_is_put_with_nothing_sent() {
		let (pool, fake) = (pool().await, Fake::default());
		let week = serde_json::json!({
			"schema": "some-ui.rust-week/1", "id": "2026-w46",
			"opens": "2026-11-09T00:00:00-08:00", "due": "2026-11-15T23:59:00-08:00",
			"tickets": [{ "id": "QM-1", "program": "fn main() {}\n" }],
		});
		fake.add(10, "rust-week-2026-w46.json", &week.to_string());
		assert_eq!(pass_at(&pool, &fake, "2026-11-16T08:15:00.000Z").await.unwrap().indexed, ["added"]);
		let (name, body) = fake.indexes.lock().unwrap().iter().find(|(name, _)| name.starts_with("index-rust-")).cloned().unwrap();
		assert_eq!(name, "index-rust-20261116T081500000Z.json");
		let index: serde_json::Value = serde_json::from_str(&body).unwrap();
		assert_eq!(index["weeks"][0]["sent"], serde_json::json!(null));
		assert_eq!(index["weeks"][0]["unanswered"], serde_json::json!(["QM-1"]));
		assert_eq!(index["asOf"], serde_json::json!("2026-11-16T07:59:00.000Z"));
	}
}
