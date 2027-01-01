//! What a Jobs event is, and the checks a write passes before it is stored.
//! Pure: no database.
//!
//! The shape is the phone's `JobEvent` (`apps/www/src/lib/jobs/model.ts` in
//! paulgsc/some-ui), field for field and in its camelCase, and the closed
//! lists are `@some-ui/job-desk`'s (`PASS_REASONS`, `FRICTION`, `OUTCOMES`).
//! An event names its voice notes by the phone's ids for them: the audio
//! never comes here.

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;

use crate::ask::Appointment;

/// `(field, why)`: one reason a write was refused.
pub type Problem = (&'static str, &'static str);

/// The most bytes one event's body may hold.
///
/// A scout is the largest: its posting text, title, link, note and location
/// come to at most 24,548 characters, and JSON spends at most 6 bytes on one (a
/// control character as `\u001f`; a character outside the BMP is 4 bytes of
/// UTF-8), so about 147 KB. Every other event is far smaller, usually
/// a few hundred bytes.
pub const EVENT_BODY_CEILING: usize = 256 * 1024;

const MAX_ID_CHARS: usize = 64;
const MAX_NOTE_CHARS: usize = 2_000;
const MAX_ANSWER_NOTE_CHARS: usize = 500;
/// The longest fingerprint, in code points: three parts of an application
/// read in mail at their longest ([`MAX_POSTING_PART_CHARS`]), each code
/// point of which [`fingerprint`] may make as many as
/// [`MAX_FINGERPRINT_GROWTH`], and the two bars between them.
const MAX_FINGERPRINT_CHARS: usize = 3 * MAX_POSTING_PART_CHARS * MAX_FINGERPRINT_GROWTH + 2;
/// The most code points one code point becomes in a fingerprint part:
/// U+FDFA's eighteen, the longest compatibility decomposition (read off
/// `@some-ui/job-desk`'s `part()` over every code point, under Node 22).
const MAX_FINGERPRINT_GROWTH: usize = 18;
const MAX_VOICE: usize = 20;
const MAX_SHARED_VOICE: usize = 200;
/// A year of days: far more than a phone holds digests for.
const MAX_UNTOUCHED_DAYS: usize = 366;
const MAX_FILE_CHARS: usize = 128;
const MAX_URL_CHARS: usize = 2_048;
const MAX_TITLE_CHARS: usize = 300;
const MAX_POSTING_CHARS: usize = 20_000;
const MAX_POSTING_PART_CHARS: usize = 200;
const MAX_MAIL_NOTE_CHARS: usize = 200;
/// `MAX_SCOUT_LOCATION` in `@some-ui/job-desk`.
const MAX_LOCATION_CHARS: usize = 200;

/// Why a pick was passed (`PASS_REASONS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PassReason {
	Role,
	CustomerFacing,
	Seniority,
	Pay,
	Location,
	Company,
	Closed,
	Other,
}

/// What got in the way of applying (`FRICTION`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Friction {
	AccountWall,
	CompanyAts,
	RetypedResume,
	Assessment,
	CoverLetter,
	LongQuestionnaire,
	FormBroke,
}

/// What came of an application later (`OUTCOMES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
	Viewed,
	Reply,
	Screen,
	Interview,
	Offer,
	Rejected,
	#[serde(rename = "no-reply-30d")]
	NoReply30d,
}

/// Where an event came from, when it was not the phone.
///
/// Only the owner's Jobs routine, from their mail (paulgsc/some-ui#3789).
/// An outcome the owner recorded on the phone says none; what the routine
/// read in mail always says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
	Mail,
}

/// What the owner did about a next step a reply asked of them
/// (paulgsc/some-ui#3789, JOBMAIL-FIRST and JOBMAIL-STEP; the owner:
/// "Scheduled, then done"): each stops it waiting on them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Answer {
	/// I booked it, or set a day to do it, on the day `on` when there is one.
	Scheduled,
	/// I've done my part.
	Done,
	/// Retired (JOBMAIL-STEP): I'll take the next step. The phone no longer
	/// records one; every one kept still reads, as going through with no day.
	Go,
	/// I won't, and why ([`DeclineReason`]).
	NoGo,
	/// Not now (paulgsc/some-ui#4550). Every one is kept, whenever it comes:
	/// it counts only while its ask has no other answer, so any other answer
	/// stands over it, in whatever order the two were given or arrive. Home
	/// picks none; the phone and the routine do.
	Later,
}

/// Why the owner declines a next step: first-class data about them, said
/// with every `no-go` (the owner, paulgsc/some-ui#3789, call C1955).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeclineReason {
	/// I expect I won't do well at the interview.
	Interview,
	/// I expect I won't do well at the assessment.
	Assessment,
	Role,
	Company,
	Pay,
	Timing,
	Other,
}

/// How ready the owner feels for a next step they take, said with a `go`
/// or not at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Readiness {
	Ready,
	Unsure,
	NotReady,
}

/// Where an application read in mail was made (`BOARDS` in
/// `@some-ui/job-desk`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Board {
	Indeed,
	Linkedin,
	Greenhouse,
	Lever,
	Ashby,
	Workday,
	Other,
}

/// What a reply read in mail that matches no application asks of the
/// owner: only what waits on them, never a rejection or a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Waiting {
	Reply,
	Screen,
	Interview,
	Offer,
}

/// What the Jobs routine's mail pass found of a next step the owner left
/// owed past its day (`some-ui.job-step/1`, paulgsc/some-ui#3789,
/// JOBMAIL-ACT): booked, done, or nothing found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Settled {
	/// Their mail shows it booked: a booking or an invite.
	Scheduled,
	/// Their mail shows it done: a "thanks for completing".
	Done,
	/// Nothing in their mail shows either.
	Lapsed,
}

/// What two emails may share that says they go together
/// (`some-ui.job-ties/1`, paulgsc/some-ui#4720).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TieKind {
	Thread,
	Meeting,
	/// A scheduling link.
	Link,
	Posting,
}

/// One of them, as its code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tie {
	pub is: TieKind,
	pub code: String,
}

/// The domain an email came from, as its code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TieSender {
	pub site: String,
	/// Whether the domain reads like the company's name.
	pub is_like_name: bool,
}

/// A field that is always said, `null` when there is none: left out, the
/// whole does not read.
///
/// # Errors
/// Whatever `T` refuses.
pub fn said<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
	Option::deserialize(deserializer)
}

/// What one message says of an appointment an ask led to
/// (`some-ui.job-booking/1`, paulgsc/some-ui#4550).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Says {
	/// It is set, or set anew: the whole appointment as this message has it.
	Booked,
	/// It is off, with no other time to pick.
	Cancelled,
}

/// What the owner says of two emails or applications: that they are of one
/// application of theirs, or of two (paulgsc/some-ui#4720).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Grouping {
	Same,
	Apart,
}

/// What in the owner's mail shows how a step settled: a `booking` or an
/// `invite` for a scheduled one, `completed` for a done one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Evidence {
	Booking,
	Invite,
	Completed,
}

/// How applying ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DebriefResult {
	Submitted,
	GaveUp,
	Closed,
}

/// Which share sheet a `shared` event went out through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShareKind {
	Decisions,
	Scouts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Track {
	Software,
	Adjacent,
}

/// The adjacent track's role families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Family {
	Data,
	Qa,
	Solutions,
}

/// When a scout's page says its posting went up (`ScoutPostedOnSchema` in
/// `@some-ui/job-desk`, an optional member). Three states, each kept as the
/// phone sent it: the member left out, `null`, or a day.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PostedOn {
	/// Left out: the owner didn't say. A scout from before the member reads
	/// back as this.
	#[default]
	Unsaid,
	/// `null`: the page shows no posted date, and the scout is undated (SC3,
	/// owner, 2026-10-31: it can still become a pick).
	Undated,
	/// The day the page shows, as sent; [`parse_event`] holds it to
	/// `YYYY-MM-DD`.
	On(String),
}

impl PostedOn {
	/// Whether the member is left out, so it is left out when written back.
	#[must_use]
	pub const fn is_unsaid(&self) -> bool {
		matches!(self, Self::Unsaid)
	}
}

impl Serialize for PostedOn {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		match self {
			// Skipped by the field's `skip_serializing_if`; `null` if ever asked.
			Self::Unsaid | Self::Undated => serializer.serialize_none(),
			Self::On(day) => serializer.serialize_str(day),
		}
	}
}

impl<'de> Deserialize<'de> for PostedOn {
	/// Reached only for a member that is there (`#[serde(default)]` makes a
	/// missing one [`PostedOn::Unsaid`]), so `null` is [`PostedOn::Undated`].
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		Ok(Option::<String>::deserialize(deserializer)?.map_or(Self::Undated, Self::On))
	}
}

/// An optional member that, when there, is a string: `null` is not one of its
/// values (`ScoutLocationSchema.optional()` in `@some-ui/job-desk`).
fn present_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
	String::deserialize(deserializer).map(Some)
}

/// An optional member that, when there, is a list: `null` is not one of its
/// values.
fn present_list<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<String>>, D::Error> {
	Vec::deserialize(deserializer).map(Some)
}

/// A posting found by hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Scout {
	pub id: String,
	pub url: String,
	pub title: String,
	pub why: String,
	pub posting_text: Option<String>,
	pub track: Track,
	/// The adjacent family, or `None` on the software track.
	pub family: Option<Family>,
	/// Where the posting is, as its page says; left out when the owner gave
	/// none.
	#[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_string")]
	pub location: Option<String>,
	/// When its page says it went up.
	#[serde(default, skip_serializing_if = "PostedOn::is_unsaid")]
	pub posted_on: PostedOn,
}

/// One line of the phone's Jobs log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Event {
	#[serde(rename_all = "camelCase")]
	Taken {
		id: String,
		at: String,
		day: String,
		pick_id: String,
		fingerprint: String,
	},
	/// Let go unreviewed with the rest of its digest: its queue slot frees.
	#[serde(rename_all = "camelCase")]
	Archived {
		id: String,
		at: String,
		day: String,
		pick_id: String,
		fingerprint: String,
	},
	#[serde(rename_all = "camelCase")]
	Passed {
		id: String,
		at: String,
		day: String,
		pick_id: String,
		fingerprint: String,
		reasons: Vec<PassReason>,
		note: String,
		voice: Vec<String>,
	},
	/// Why I fit a pick I took, for the next run to redraft its application from.
	#[serde(rename_all = "camelCase")]
	FitNote {
		id: String,
		at: String,
		day: String,
		pick_id: String,
		fingerprint: String,
		note: String,
		voice: Vec<String>,
	},
	#[serde(rename_all = "camelCase")]
	ResumeReady {
		id: String,
		at: String,
		day: String,
		pick_id: String,
		fingerprint: String,
	},
	#[serde(rename_all = "camelCase")]
	ApplyOpened {
		id: String,
		at: String,
		day: String,
		pick_id: String,
		fingerprint: String,
	},
	/// A posting read through, with no verdict on it.
	#[serde(rename_all = "camelCase")]
	Read {
		id: String,
		at: String,
		day: String,
		pick_id: String,
		fingerprint: String,
	},
	/// How applying went. The phone sends `minutes` and `friction` as `null`
	/// when they went unsaid; one it leaves out reads back as `null` too.
	#[serde(rename_all = "camelCase")]
	Debrief {
		id: String,
		at: String,
		day: String,
		pick_id: String,
		fingerprint: String,
		minutes: Option<i64>,
		friction: Option<i64>,
		chips: Vec<Friction>,
		what: String,
		voice: Vec<String>,
		result: DebriefResult,
	},
	Outcome {
		id: String,
		at: String,
		fingerprint: String,
		event: Outcome,
		on: String,
		note: String,
		/// `mail` for one the owner's Jobs routine read in their mail, which
		/// only `file_host`'s mailbox poller writes (docs/identity.md
		/// invariant 16); absent, and so never written back, for one the
		/// owner recorded.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		source: Option<Source>,
	},
	/// An application the owner's Jobs routine read in their mail: a
	/// confirmation that they applied, through Indeed or anywhere, to a
	/// posting the phone may never have picked (paulgsc/some-ui#3789, the
	/// owner, 2026-12-09). No digest's pick is behind it, so it says the
	/// posting's company, title and place itself, and its fingerprint is
	/// theirs ([`fingerprint`]). Only `file_host`'s mailbox poller writes
	/// one (docs/identity.md invariant 16), so it always says `mail`.
	Applied {
		id: String,
		at: String,
		fingerprint: String,
		company: String,
		title: String,
		location: String,
		board: Board,
		on: String,
		note: String,
		source: Source,
	},
	/// A reply the owner's Jobs routine read in their mail that waits on
	/// them but matches no application the record holds: kept as itself,
	/// named by its company alone, so it still waits on them
	/// (paulgsc/some-ui#3789). An `answered` names it as it names an
	/// outcome. Only `file_host`'s mailbox poller writes one.
	MailWaiting {
		id: String,
		at: String,
		company: String,
		event: Waiting,
		on: String,
		note: String,
		source: Source,
	},
	/// What the Jobs routine's mail pass found of a next step the owner left
	/// owed past its day, named by the reply whose step it is (`outcomeId`):
	/// booked (`scheduled`, on the day `on` when the mail says, shown by a
	/// `booking` or an `invite`), `done` (shown by `completed`), or `lapsed`
	/// (nothing found). Its id is `step-<outcomeId>`: one step, one
	/// settlement. It carries no word of any email (paulgsc/some-ui#3789,
	/// JOBMAIL-ACT). What the owner answers on the phone stands over it, as
	/// the phone reads them. Only `file_host`'s mailbox poller writes one.
	#[serde(rename_all = "camelCase")]
	StepSettled {
		id: String,
		at: String,
		outcome_id: String,
		/// The day it fell due, in `America/Los_Angeles`.
		due: String,
		settled: Settled,
		/// Only with `scheduled`, and never needed.
		#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
		on: Option<String>,
		/// With `scheduled` and `done`, never with `lapsed`.
		#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
		evidence: Option<Evidence>,
		source: Source,
	},
	/// What one message says of an appointment an ask led to, named by the ask
	/// (`outcomeId`): `booked`, with the whole appointment, or `cancelled`
	/// (paulgsc/some-ui#4550). Its id is `booking-<outcomeId>-<message>`, one
	/// a message, so a move and a cancellation are events beside the first,
	/// never over it. `at` is when the message reached Gmail, to the second.
	/// The one with the latest `at` stands, of two the greater `id`: a rule
	/// for whoever shows one, and home, which serves them all, does not. Only
	/// `file_host`'s mailbox poller writes one.
	#[serde(rename_all = "camelCase")]
	StepBooking {
		id: String,
		at: String,
		outcome_id: String,
		says: Says,
		/// With `booked`, and only then.
		#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
		appointment: Option<Appointment>,
		source: Source,
	},
	/// News the Jobs routine read in the owner's mail that an application goes
	/// on, asking nothing of them (paulgsc/some-ui#4607): the application, by
	/// its fingerprint, and the day the message was sent. No outcome: it opens
	/// no ask and closes none, no answer names it, and it is in no count but
	/// that of all a record holds. Every one is kept, and the phone shows the
	/// newest as a dated fact (C3099). A later outcome never takes it down: a
	/// line that went away with nothing new shown would tell of a rejection.
	/// It carries no word of the email. Only `file_host`'s mailbox poller
	/// writes one.
	GoingOn {
		id: String,
		at: String,
		fingerprint: String,
		on: String,
		source: Source,
	},
	/// What ties one job email to others, as the Jobs routine read it
	/// (paulgsc/some-ui#4720): the job it names, and a code of each thing two
	/// emails may share, so the phone can tell which are one company's. No
	/// outcome, and nothing waits on it, answers it or counts it. Of the
	/// email it holds the job's name alone. Only `file_host`'s mailbox poller
	/// writes one.
	MailTies {
		id: String,
		at: String,
		on: String,
		/// The job the email names; always said, `null` with none.
		#[serde(deserialize_with = "said")]
		role: Option<String>,
		/// How each value was cleaned before its code was made.
		cleaned: u32,
		/// The sender's domain; always said, `null` when it is no company's own.
		#[serde(deserialize_with = "said")]
		sender: Option<TieSender>,
		ties: Vec<Tie>,
		source: Source,
	},
	/// An outcome I said and take back, named by the phone's id for it: it
	/// was a mistake, or it no longer stands. The outcome stays in the record.
	#[serde(rename_all = "camelCase")]
	OutcomeWithdrawn {
		id: String,
		at: String,
		outcome_id: String,
	},
	/// What the owner did about an outcome that waits on them, named by its
	/// id: they scheduled its next step (`scheduled`, on a day or none), did
	/// their part (`done`), or not this one and why (`no-go`); a retired `go`
	/// still reads. Or not now (`later`). The outcome must be one the record
	/// holds; it stays, and but for a `later` it waits no more.
	#[serde(rename_all = "camelCase")]
	Answered {
		id: String,
		at: String,
		outcome_id: String,
		answer: Answer,
		/// Why not: said with every `no-go`, and only with one.
		#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
		reason: Option<DeclineReason>,
		/// How ready: only with a retired `go`, and never needed.
		#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
		readiness: Option<Readiness>,
		/// The day a scheduled step is set for: only with `scheduled`, and
		/// never needed.
		#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
		on: Option<String>,
		/// The owner's own few words, if any; never with a `later`.
		#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
		note: Option<String>,
		/// Why not, said aloud: only with a `no-go`, and left out when there is
		/// none. The audio stays on the phone, as every event's does.
		#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
		voice: Option<Vec<String>>,
	},
	/// What the owner says of two entries of their record, each by its event's
	/// id: an application, or an outcome or a reply waiting on them. It changes neither;
	/// the phone groups what it shows by it, and the newest of a pair stands.
	Grouped {
		id: String,
		at: String,
		says: Grouping,
		entries: [String; 2],
	},
	Disagree {
		id: String,
		at: String,
		day: String,
		fingerprint: String,
		note: String,
	},
	Scout {
		id: String,
		at: String,
		scout: Scout,
		voice: Vec<String>,
	},
	Shared {
		id: String,
		at: String,
		kind: ShareKind,
		day: String,
		file: String,
		through: i64,
		voice: Vec<String>,
		/// The days whose digest's picks this decisions file told the routine
		/// were left untouched (paulgsc/some-ui#4395), as the owner's other
		/// phone reads it: none (`[]`), or, left out, not known, as in every
		/// one from before the member.
		#[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_list")]
		untouched: Option<Vec<String>>,
	},
	#[serde(rename_all = "camelCase")]
	Arrived {
		id: String,
		at: String,
		share_id: String,
	},
}

impl Event {
	/// The phone's id for it.
	#[must_use]
	pub fn id(&self) -> &str {
		match self {
			Self::Taken { id, .. }
			| Self::Archived { id, .. }
			| Self::Passed { id, .. }
			| Self::FitNote { id, .. }
			| Self::ResumeReady { id, .. }
			| Self::ApplyOpened { id, .. }
			| Self::Read { id, .. }
			| Self::Debrief { id, .. }
			| Self::Outcome { id, .. }
			| Self::Applied { id, .. }
			| Self::MailWaiting { id, .. }
			| Self::StepSettled { id, .. }
			| Self::StepBooking { id, .. }
			| Self::GoingOn { id, .. }
			| Self::MailTies { id, .. }
			| Self::OutcomeWithdrawn { id, .. }
			| Self::Answered { id, .. }
			| Self::Grouped { id, .. }
			| Self::Disagree { id, .. }
			| Self::Scout { id, .. }
			| Self::Shared { id, .. }
			| Self::Arrived { id, .. } => id,
		}
	}

	/// Its kind, when a phone that doesn't know the kind may pass it over and
	/// still have the whole record; `None` for any other
	/// (paulgsc/some-ui#4720, its call C3181).
	///
	/// A kind is quiet only when missing it can't hide a request or a day
	/// from the owner; a request may still be sorted otherwise. Every kind is named here, with no
	/// default, so a new one doesn't build until that is decided. That an
	/// application goes on isn't quiet: a phone without it may take the
	/// silence for an answer.
	#[must_use]
	pub const fn quiet_kind(&self) -> Option<&'static str> {
		match self {
			Self::MailTies { .. } => Some("mail-ties"),
			Self::Grouped { .. } => Some("grouped"),
			Self::Taken { .. }
			| Self::Archived { .. }
			| Self::Passed { .. }
			| Self::FitNote { .. }
			| Self::ResumeReady { .. }
			| Self::ApplyOpened { .. }
			| Self::Read { .. }
			| Self::Debrief { .. }
			| Self::Outcome { .. }
			| Self::Applied { .. }
			| Self::MailWaiting { .. }
			| Self::StepSettled { .. }
			| Self::StepBooking { .. }
			| Self::GoingOn { .. }
			| Self::OutcomeWithdrawn { .. }
			| Self::Answered { .. }
			| Self::Disagree { .. }
			| Self::Scout { .. }
			| Self::Shared { .. }
			| Self::Arrived { .. } => None,
		}
	}

	/// When the phone recorded it, as written.
	#[must_use]
	pub fn at(&self) -> &str {
		match self {
			Self::Taken { at, .. }
			| Self::Archived { at, .. }
			| Self::Passed { at, .. }
			| Self::FitNote { at, .. }
			| Self::ResumeReady { at, .. }
			| Self::ApplyOpened { at, .. }
			| Self::Read { at, .. }
			| Self::Debrief { at, .. }
			| Self::Outcome { at, .. }
			| Self::Applied { at, .. }
			| Self::MailWaiting { at, .. }
			| Self::StepSettled { at, .. }
			| Self::StepBooking { at, .. }
			| Self::GoingOn { at, .. }
			| Self::MailTies { at, .. }
			| Self::OutcomeWithdrawn { at, .. }
			| Self::Answered { at, .. }
			| Self::Grouped { at, .. }
			| Self::Disagree { at, .. }
			| Self::Scout { at, .. }
			| Self::Shared { at, .. }
			| Self::Arrived { at, .. } => at,
		}
	}
}

/// A field that is left out when it does not apply, never sent as `null`:
/// present, it must hold a value (`#[serde(default)]` reads it absent as
/// `None`).
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
	T::deserialize(deserializer).map(Some)
}

/// The phone's own ids (`crypto.randomUUID()` today): URL-safe, short.
fn is_event_id(text: &str) -> bool {
	!text.is_empty() && text.len() <= MAX_ID_CHARS && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// A digest's pick and scout ids (`IdSchema` in `@some-ui/job-desk`):
/// lowercase letters, digits and dashes, 3 to 41 of them, not starting with
/// a dash.
fn is_pick_id(text: &str) -> bool {
	let bytes = text.as_bytes();
	(3..=41).contains(&bytes.len()) && bytes[0] != b'-' && bytes.iter().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

/// `company|title|location` (`fingerprint()` in `@some-ui/job-desk`): three
/// non-empty parts.
fn is_fingerprint(text: &str) -> bool {
	!too_long(text, MAX_FINGERPRINT_CHARS) && text.split('|').count() == 3 && text.split('|').all(|part| !part.is_empty())
}

/// A calendar day that exists, written `YYYY-MM-DD`.
fn is_day(text: &str) -> bool {
	// Digits and dashes in place first: chrono alone takes " 2026-1-02".
	text.len() == 10
		&& text
			.bytes()
			.enumerate()
			.all(|(n, byte)| if n == 4 || n == 7 { byte == b'-' } else { byte.is_ascii_digit() })
		&& NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

/// A shared file's name: `decisions-<day>.json`, `scouts-<stamp>.json`.
fn is_file_name(text: &str) -> bool {
	!too_long(text, MAX_FILE_CHARS)
		&& std::path::Path::new(text).extension().is_some_and(|extension| extension == "json")
		&& text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn too_long(text: &str, chars: usize) -> bool {
	text.chars().count() > chars
}

/// `at` as ISO-8601 UTC to the millisecond, or `None` when it is not
/// RFC 3339: the column a read orders by.
#[must_use]
pub fn instant(at: &str) -> Option<String> {
	DateTime::parse_from_rfc3339(at)
		.ok()
		.map(|at| at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn has_duplicates<T: PartialEq>(items: &[T]) -> bool {
	items.iter().enumerate().any(|(i, item)| items[..i].contains(item))
}

/// Problems with a pick reference: the digest's day, the pick's id in it,
/// and the posting's fingerprint.
fn pick_ref(problems: &mut Vec<Problem>, day: &str, pick_id: &str, fingerprint: &str) {
	if !is_day(day) {
		problems.push(("day", "must be a calendar day, YYYY-MM-DD"));
	}
	if !is_pick_id(pick_id) {
		problems.push(("pickId", "must be a digest's pick id: 3 to 41 lowercase letters, digits and dashes"));
	}
	fingerprint_ok(problems, fingerprint);
}

fn fingerprint_ok(problems: &mut Vec<Problem>, fingerprint: &str) {
	if !is_fingerprint(fingerprint) {
		problems.push(("fingerprint", "must be company|title|location, at most 10802 characters"));
	}
}

fn note_ok(problems: &mut Vec<Problem>, field: &'static str, note: &str) {
	if too_long(note, MAX_NOTE_CHARS) {
		problems.push((field, "is at most 2000 characters"));
	}
}

fn voice_ok(problems: &mut Vec<Problem>, voice: &[String], most: usize) {
	if voice.len() > most || voice.iter().any(|id| !is_event_id(id)) || has_duplicates(voice) {
		problems.push(("voice", "names each voice note once, by the phone's id for it, and only so many"));
	}
}

fn scout_ok(problems: &mut Vec<Problem>, scout: &Scout) {
	if !is_pick_id(&scout.id) {
		problems.push(("scout.id", "must be 3 to 41 lowercase letters, digits and dashes"));
	}
	if !scout.url.starts_with("https://") || too_long(&scout.url, MAX_URL_CHARS) {
		problems.push(("scout.url", "must be an https link, at most 2048 characters"));
	}
	if scout.title.trim().is_empty() || too_long(&scout.title, MAX_TITLE_CHARS) {
		problems.push(("scout.title", "is 1 to 300 characters"));
	}
	note_ok(problems, "scout.why", &scout.why);
	if scout.posting_text.as_deref().is_some_and(|text| too_long(text, MAX_POSTING_CHARS)) {
		problems.push(("scout.postingText", "is at most 20000 characters"));
	}
	if scout
		.location
		.as_deref()
		.is_some_and(|place| place.trim().is_empty() || too_long(place, MAX_LOCATION_CHARS))
	{
		problems.push(("scout.location", "is 1 to 200 characters, or left out"));
	}
	if matches!(&scout.posted_on, PostedOn::On(day) if !is_day(day)) {
		problems.push(("scout.postedOn", "must be a calendar day, YYYY-MM-DD, null when the page shows none, or left out"));
	}
	if (scout.track == Track::Adjacent) != scout.family.is_some() {
		problems.push(("scout.family", "an adjacent scout names its family; a software scout has none"));
	}
}

/// Problems with a share: the day, the file it went out as, how far into the
/// log it reaches, and the voice notes it carried.
fn shared_ok(problems: &mut Vec<Problem>, event: &Event) {
	let Event::Shared {
		kind,
		day,
		file,
		through,
		voice,
		untouched,
		..
	} = event
	else {
		return;
	};
	if !is_day(day) {
		problems.push(("day", "must be a calendar day, YYYY-MM-DD"));
	}
	if !is_file_name(file) {
		problems.push(("file", "must be a .json file name, at most 128 characters"));
	}
	if *through < 0 {
		problems.push(("through", "is a count of events, 0 or more"));
	}
	voice_ok(problems, voice, MAX_SHARED_VOICE);
	if let Some(days) = untouched {
		untouched_ok(problems, *kind, days);
	}
}

/// Problems with the days a share says were left untouched.
fn untouched_ok(problems: &mut Vec<Problem>, kind: ShareKind, days: &[String]) {
	let once: BTreeSet<&String> = days.iter().collect();
	if kind != ShareKind::Decisions || days.len() > MAX_UNTOUCHED_DAYS || once.len() != days.len() || !days.iter().all(|day| is_day(day)) {
		problems.push(("untouched", "a decisions file's alone: at most 366 calendar days, YYYY-MM-DD, each once"));
	}
}

/// Problems with what the Jobs routine read in mail and the record names by
/// itself: an application, a reply waiting on the owner, how a step it asked
/// settled, what it says of an appointment, that an application goes on, or
/// what ties an email to others.
fn mail_read_ok(problems: &mut Vec<Problem>, event: &Event) {
	match event {
		Event::Applied {
			fingerprint,
			company,
			title,
			location,
			on,
			note,
			..
		} => applied_ok(problems, fingerprint, [company, title, location], on, note),
		Event::MailWaiting { company, on, note, .. } => {
			posting_part_ok(problems, "company", company);
			on_ok(problems, on);
			mail_note_ok(problems, note);
		}
		Event::StepSettled {
			id,
			outcome_id,
			due,
			settled,
			on,
			evidence,
			..
		} => step_settled_ok(problems, id, outcome_id, due, *settled, on.as_deref(), *evidence),
		Event::StepBooking {
			id,
			at,
			outcome_id,
			says,
			appointment,
			..
		} => step_booking_ok(problems, id, at, outcome_id, *says, appointment.as_ref()),
		Event::GoingOn { fingerprint, on, .. } => {
			fingerprint_ok(problems, fingerprint);
			on_ok(problems, on);
		}
		Event::MailTies {
			id,
			on,
			role,
			cleaned,
			sender,
			ties,
			..
		} => {
			on_ok(problems, on);
			mail_ties_ok(problems, id, role.as_deref(), *cleaned, sender.as_ref(), ties);
		}
		_ => {}
	}
}

/// Problems with how a step settled: its id, which is `step-` and its
/// reply's, the day it fell due, and the evidence and day each way it
/// settles carries (`JobStepSchema`'s members, exactly).
fn step_settled_ok(problems: &mut Vec<Problem>, id: &str, outcome_id: &str, due: &str, settled: Settled, on: Option<&str>, evidence: Option<Evidence>) {
	if !is_event_id(outcome_id) {
		problems.push(("outcomeId", "must be the id of the reply whose step it settles"));
	} else if id.strip_prefix("step-") != Some(outcome_id) {
		problems.push(("id", "must be step- and the reply's id"));
	}
	if !is_day(due) {
		problems.push(("due", "must be a calendar day, YYYY-MM-DD"));
	}
	let fits = match settled {
		Settled::Scheduled => matches!(evidence, Some(Evidence::Booking | Evidence::Invite)),
		Settled::Done => evidence == Some(Evidence::Completed),
		Settled::Lapsed => evidence.is_none(),
	};
	if !fits {
		problems.push(("evidence", "is a booking or an invite with scheduled, completed with done, and none with lapsed"));
	}
	if on.is_some() && settled != Settled::Scheduled {
		problems.push(("on", "is said only with a scheduled step"));
	}
	if on.is_some_and(|on| !is_day(on)) {
		problems.push(("on", "is a day, YYYY-MM-DD"));
	}
}

/// Whether `at` is an instant in UTC to the whole second, on a real calendar
/// day (`JobBookingSchema`'s `sent`): `YYYY-MM-DDTHH:MM:SSZ`, no leap second.
fn is_whole_second(at: &str) -> bool {
	at.len() == 20 && at.as_bytes()[17] < b'6' && instant(at).is_some_and(|read| read.strip_suffix(".000Z") == at.strip_suffix('Z'))
}

/// Problems with what a message says of an appointment: its id, which is
/// `booking-`, its ask's and the Gmail message's, when it was sent, and the
/// appointment, there with `booked` alone and each of its values one that
/// reads (`JobBookingSchema`'s members, exactly).
fn step_booking_ok(problems: &mut Vec<Problem>, id: &str, at: &str, outcome_id: &str, says: Says, appointment: Option<&Appointment>) {
	let message = id
		.strip_prefix("booking-")
		.and_then(|rest| rest.strip_prefix(outcome_id))
		.and_then(|rest| rest.strip_prefix('-'));
	if !is_event_id(outcome_id) {
		problems.push(("outcomeId", "must be the id of the ask whose appointment it is"));
	} else if !message.is_some_and(|message| !message.is_empty() && message.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))) {
		problems.push(("id", "must be booking-, the ask's id, - and the Gmail message's id"));
	}
	if !is_whole_second(at) {
		problems.push(("at", "must be an instant in UTC to the second, YYYY-MM-DDTHH:MM:SSZ"));
	}
	if (says == Says::Booked) != appointment.is_some() {
		problems.push(("appointment", "is said with every booked, and only with one"));
	}
	if appointment.is_some_and(|appointment| !appointment.is_ok()) {
		problems.push(("appointment", "holds a time, a link or a place that does not read as one"));
	}
}

/// The most ties one email gives (`MAX_TIES` in `@some-ui/job-desk`).
const MAX_TIES: usize = 12;

/// Whether `code` is the first 16 lower-case hex digits of a hash.
fn is_code(code: &str) -> bool {
	code.len() == 16 && is_hex(code)
}

/// Whether `text` is lower-case hex digits alone.
fn is_hex(text: &str) -> bool {
	text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Problems with what ties an email to others: its id, which is `ties-` and
/// the Gmail message's, the job it names, and each code (`JobTiesSchema`,
/// exactly).
fn mail_ties_ok(problems: &mut Vec<Problem>, id: &str, role: Option<&str>, cleaned: u32, sender: Option<&TieSender>, ties: &[Tie]) {
	if !id.strip_prefix("ties-").is_some_and(|message| (1..=32).contains(&message.len()) && is_hex(message)) {
		problems.push(("id", "must be ties- and the Gmail message's id"));
	}
	if let Some(role) = role {
		posting_part_ok(problems, "role", role);
	}
	if cleaned != 1 {
		problems.push(("cleaned", "must be 1, the one way home knows"));
	}
	if sender.is_some_and(|sender| !is_code(&sender.site)) {
		problems.push(("sender", "must be its domain's code"));
	}
	if ties.len() > MAX_TIES || !ties.iter().all(|tie| is_code(&tie.code)) {
		problems.push(("ties", "must be at most 12, each a kind and its code"));
	}
}

/// Problems with an application read in mail: its fingerprint, which must
/// be its company's, title's and place's, each of those, its day and its
/// note.
fn applied_ok(problems: &mut Vec<Problem>, fingerprint: &str, [company, title, location]: [&str; 3], on: &str, note: &str) {
	fingerprint_ok(problems, fingerprint);
	for (field, part) in [("company", company), ("title", title), ("location", location)] {
		posting_part_ok(problems, field, part);
	}
	if fingerprint != self::fingerprint(company, title, location) {
		problems.push(("fingerprint", "must be the fingerprint of its company, title and location"));
	}
	on_ok(problems, on);
	mail_note_ok(problems, note);
}

fn on_ok(problems: &mut Vec<Problem>, on: &str) {
	if !is_day(on) {
		problems.push(("on", "must be a calendar day, YYYY-MM-DD"));
	}
}

/// A company, title, place or role as the mail pass read it: 1 to 200
/// characters, as written, with no control character (U+0000 to U+001F,
/// U+007F to U+009F) and no white space at either end (Unicode
/// `White_Space`, as `str::trim` knows it: U+FEFF is not one). Refused, never
/// trimmed: the phone holds the same rule.
fn posting_part_ok(problems: &mut Vec<Problem>, field: &'static str, part: &str) {
	if part.is_empty() || part.trim() != part || part.chars().any(char::is_control) || too_long(part, MAX_POSTING_PART_CHARS) {
		problems.push((field, "is 1 to 200 characters, with no control character and nothing blank at either end"));
	}
}

fn mail_note_ok(problems: &mut Vec<Problem>, note: &str) {
	if too_long(note, MAX_MAIL_NOTE_CHARS) {
		problems.push(("note", "is at most 200 characters"));
	}
}

/// One part of a fingerprint, as `@some-ui/job-desk`'s `part()` makes it:
/// decomposed (NFKD) with its combining marks dropped, lower-cased, each run
/// of what is neither a letter nor a digit one space, trimmed, and `-` when
/// nothing is left.
fn fingerprint_part(value: &str) -> String {
	use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
	let bare: String = value.nfkd().filter(|c| !is_combining_mark(*c)).collect();
	let mut part = String::new();
	let mut gap = false;
	for c in bare.to_lowercase().chars() {
		if is_letter(c) || c.is_numeric() {
			if gap && !part.is_empty() {
				part.push(' ');
			}
			gap = false;
			part.push(c);
		} else {
			gap = true;
		}
	}
	if part.is_empty() {
		part.push('-');
	}
	part
}

/// Whether `c` is a letter (`\p{L}`), for a character already decomposed
/// with its marks dropped. Rust's `is_alphabetic` is `Alphabetic`, which is
/// `\p{L}`, `\p{Nl}` and `Other_Alphabetic`; past decomposition, the only
/// `Other_Alphabetic` characters left are the negative circled and squared
/// Latin capitals (read off every code point under Node 22), which are not
/// letters.
fn is_letter(c: char) -> bool {
	c.is_alphabetic() && !matches!(c, '\u{1F150}'..='\u{1F169}' | '\u{1F170}'..='\u{1F189}')
}

/// `company|title|location`, as `@some-ui/job-desk`'s `fingerprint()` makes
/// it: how a posting is known across boards.
#[must_use]
pub fn fingerprint(company: &str, title: &str, location: &str) -> String {
	[company, title, location].map(fingerprint_part).join("|")
}

/// Problems with an answer to an outcome: the outcome's id, and which of
/// `reason`, `readiness` and `on` go with the answer given.
fn answered_ok(problems: &mut Vec<Problem>, event: &Event) {
	let Event::Answered {
		outcome_id,
		answer,
		reason,
		readiness,
		on,
		note,
		voice,
		..
	} = event
	else {
		return;
	};
	let (answer, on) = (*answer, on.as_deref());
	if !is_event_id(outcome_id) {
		problems.push(("outcomeId", "must be the id of an outcome"));
	}
	if (answer == Answer::NoGo) != reason.is_some() {
		problems.push(("reason", "is said with every no-go, and only with one"));
	}
	if readiness.is_some() && answer != Answer::Go {
		problems.push(("readiness", "is said only with a go"));
	}
	if on.is_some() && answer != Answer::Scheduled {
		problems.push(("on", "is said only with a scheduled step"));
	}
	if on.is_some_and(|on| !is_day(on)) {
		problems.push(("on", "is a day, YYYY-MM-DD"));
	}
	if note.as_deref().is_some_and(|note| too_long(note, MAX_ANSWER_NOTE_CHARS)) {
		problems.push(("note", "is at most 500 characters"));
	}
	if note.is_some() && answer == Answer::Later {
		problems.push(("note", "is never said with a later"));
	}
	if let Some(voice) = voice {
		if answer == Answer::NoGo {
			voice_ok(problems, voice, MAX_VOICE);
		} else {
			problems.push(("voice", "is said only with a no-go"));
		}
	}
}

/// Problems with how applying went: the minutes and friction, when said,
/// the chips, the words and the voice notes.
fn debrief_ok(problems: &mut Vec<Problem>, minutes: Option<i64>, friction: Option<i64>, chips: &[Friction], what: &str, voice: &[String]) {
	if minutes.is_some_and(|minutes| !(1..=600).contains(&minutes)) {
		problems.push(("minutes", "is a whole number of minutes, 1 to 600, or unsaid"));
	}
	if friction.is_some_and(|friction| !(1..=5).contains(&friction)) {
		problems.push(("friction", "is 1 to 5, or unsaid"));
	}
	if has_duplicates(chips) {
		problems.push(("chips", "names each chip once"));
	}
	note_ok(problems, "what", what);
	voice_ok(problems, voice, MAX_VOICE);
}

/// The problems with one event's payload, by its type.
fn payload(event: &Event, problems: &mut Vec<Problem>) {
	match event {
		Event::Taken { day, pick_id, fingerprint, .. }
		| Event::Archived { day, pick_id, fingerprint, .. }
		| Event::ResumeReady { day, pick_id, fingerprint, .. }
		| Event::ApplyOpened { day, pick_id, fingerprint, .. }
		| Event::Read { day, pick_id, fingerprint, .. } => {
			pick_ref(problems, day, pick_id, fingerprint);
		}
		Event::Passed {
			day,
			pick_id,
			fingerprint,
			reasons,
			note,
			voice,
			..
		} => {
			pick_ref(problems, day, pick_id, fingerprint);
			if has_duplicates(reasons) {
				problems.push(("reasons", "names each reason once"));
			}
			note_ok(problems, "note", note);
			voice_ok(problems, voice, MAX_VOICE);
		}
		Event::FitNote {
			day,
			pick_id,
			fingerprint,
			note,
			voice,
			..
		} => {
			pick_ref(problems, day, pick_id, fingerprint);
			note_ok(problems, "note", note);
			voice_ok(problems, voice, MAX_VOICE);
			if note.trim().is_empty() && voice.is_empty() {
				problems.push(("note", "a fit note says why, in words or aloud"));
			}
		}
		Event::Debrief {
			day,
			pick_id,
			fingerprint,
			minutes,
			friction,
			chips,
			what,
			voice,
			..
		} => {
			pick_ref(problems, day, pick_id, fingerprint);
			debrief_ok(problems, *minutes, *friction, chips, what, voice);
		}
		Event::Outcome { fingerprint, on, note, .. } => {
			fingerprint_ok(problems, fingerprint);
			on_ok(problems, on);
			note_ok(problems, "note", note);
		}
		Event::Applied { .. } | Event::MailWaiting { .. } | Event::StepSettled { .. } | Event::StepBooking { .. } | Event::GoingOn { .. } | Event::MailTies { .. } => {
			mail_read_ok(problems, event);
		}
		Event::OutcomeWithdrawn { outcome_id, .. } => {
			if !is_event_id(outcome_id) {
				problems.push(("outcomeId", "must be the phone's id for an outcome"));
			}
		}
		Event::Answered { .. } => answered_ok(problems, event),
		Event::Grouped { entries: [one, other], .. } => {
			if one == other || !is_event_id(one) || !is_event_id(other) {
				problems.push(("entries", "must be the ids of two different events"));
			}
		}
		Event::Disagree { day, fingerprint, note, .. } => {
			if !is_day(day) {
				problems.push(("day", "must be a calendar day, YYYY-MM-DD"));
			}
			fingerprint_ok(problems, fingerprint);
			note_ok(problems, "note", note);
		}
		Event::Scout { scout, voice, .. } => {
			scout_ok(problems, scout);
			voice_ok(problems, voice, MAX_VOICE);
		}
		Event::Shared { .. } => shared_ok(problems, event),
		Event::Arrived { share_id, .. } => {
			if !is_event_id(share_id) {
				problems.push(("shareId", "must be the phone's id for a share"));
			}
		}
	}
}

/// The event in `body`, checked.
///
/// It must be the one `id` names, and hold every rule its type holds.
///
/// # Errors
/// Every problem found, as `(field, why)`.
pub fn parse_event(id: &str, body: &[u8]) -> Result<Event, Vec<Problem>> {
	if body.len() > EVENT_BODY_CEILING {
		return Err(vec![("body", "is over the size ceiling")]);
	}
	let event: Event = serde_json::from_slice(body).map_err(|_| vec![("body", "is not the shape this record holds")])?;
	let mut problems = Vec::new();
	if !is_event_id(id) {
		problems.push(("id", "must be the phone's id for the event: 1 to 64 letters, digits, `-` or `_`"));
	} else if event.id() != id {
		problems.push(("id", "must be the id the path names"));
	}
	if instant(event.at()).is_none() {
		problems.push(("at", "must be an RFC 3339 instant"));
	}
	payload(&event, &mut problems);
	if problems.is_empty() {
		Ok(event)
	} else {
		Err(problems)
	}
}

#[cfg(test)]
mod tests {
	use super::{instant, parse_event, Event, PostedOn};
	use chrono::NaiveDate;
	use serde_json::{json, Value};

	fn fields(id: &str, value: &Value) -> Vec<&'static str> {
		let mut fields: Vec<&str> = parse_event(id, value.to_string().as_bytes()).unwrap_err().iter().map(|(field, _)| *field).collect();
		fields.sort_unstable();
		fields
	}

	fn debrief() -> Value {
		json!({
			"id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "debrief",
			"day": "2026-10-18", "pickId": "blu-7f2a", "fingerprint": "bluesight|data analyst|remote",
			"minutes": 23, "friction": 3, "chips": ["company-ats"], "what": "Indeed sent me to Workday.",
			"voice": ["0b6f0f8e-1f2a-4c55-9d7e-3a1b2c3d4e5f"], "result": "submitted"
		})
	}

	#[test]
	fn every_phone_event_type_reads_and_writes_back_as_it_came() {
		let pick = json!({ "day": "2026-10-18", "pickId": "blu-7f2a", "fingerprint": "bluesight|data analyst|remote" });
		let with = |kind: &str, extra: Value| {
			let mut event = json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": kind });
			for (key, value) in extra.as_object().unwrap().iter().chain(pick.as_object().unwrap()) {
				event[key] = value.clone();
			}
			event
		};
		let mut unsaid = debrief();
		unsaid["minutes"] = Value::Null;
		unsaid["friction"] = Value::Null;
		unsaid["result"] = json!("gave-up");
		let events = [
			with("taken", json!({})),
			with("archived", json!({})),
			with("passed", json!({ "reasons": ["seniority", "customer-facing"], "note": "Clearance", "voice": [] })),
			with(
				"fit-note",
				json!({ "note": "I built the pipelines this team runs.", "voice": ["0b6f0f8e-1f2a-4c55-9d7e-3a1b2c3d4e5f"] }),
			),
			with("resume-ready", json!({})),
			with("apply-opened", json!({})),
			with("read", json!({})),
			debrief(),
			unsaid,
			json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "outcome", "fingerprint": "a|b|c", "event": "no-reply-30d", "on": "2026-11-17", "note": "" }),
			json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "outcome-withdrawn", "outcomeId": "e0" }),
			json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "grouped", "says": "apart", "entries": ["mail-1", "mail-2"] }),
			json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "disagree", "day": "2026-10-18", "fingerprint": "a|b|c", "note": "I'd take it" }),
			json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "scout", "voice": [], "scout": {
				"id": "sc-a1b2c3d4", "url": "https://www.indeed.com/viewjob?jk=0123", "title": "SDET · Second Dinner",
				"why": "Game testing", "postingText": null, "track": "adjacent", "family": "qa"
			} }),
			json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "shared", "kind": "decisions", "day": "2026-10-18", "file": "decisions-2026-10-18.json", "through": 7, "voice": [] }),
			json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "arrived", "shareId": "e0" }),
		];
		for event in events {
			let parsed = parse_event("e1", event.to_string().as_bytes()).unwrap_or_else(|problems| panic!("{event}: {problems:?}"));
			assert_eq!(serde_json::to_value(&parsed).unwrap(), event, "{event}");
		}
	}

	#[test]
	fn a_body_off_the_shape_is_refused_whole() {
		let mut extra = debrief();
		extra["mood"] = json!("tired");
		assert_eq!(fields("e1", &extra), ["body"], "no field the phone does not send");
		let mut unknown = debrief();
		unknown["type"] = json!("deleted");
		assert_eq!(fields("e1", &unknown), ["body"], "no type the phone does not record");
		let mut chip = debrief();
		chip["chips"] = json!(["recruiter-call"]);
		assert_eq!(fields("e1", &chip), ["body"], "chips come from the phone's list");
		let mut half = debrief();
		half["minutes"] = json!(12.5);
		assert_eq!(fields("e1", &half), ["body"], "minutes are whole");
		let big = json!({ "id": "e1", "padding": "x".repeat(super::EVENT_BODY_CEILING) });
		assert_eq!(fields("e1", &big), ["body"]);
	}

	#[test]
	fn the_largest_scout_the_phone_can_write_fits_under_the_ceiling() {
		// Each text at its limit, in the character JSON spends the most bytes on.
		let worst = |chars: usize| "\u{1f}".repeat(chars);
		let scout = json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "scout", "voice": [], "scout": {
			"id": "sc-a1b2c3", "url": "https://".to_owned() + &worst(2_040), "title": worst(300), "why": worst(2_000),
			"postingText": worst(20_000), "track": "adjacent", "family": "qa", "location": worst(200), "postedOn": "2026-10-15"
		} });
		let body = scout.to_string();
		assert!(body.len() > 140_000, "{} bytes: every text is escaped", body.len());
		assert!(parse_event("e1", body.as_bytes()).is_ok());
	}

	#[test]
	fn each_field_is_held_to_the_phones_rules() {
		let mut wrong = debrief();
		wrong["at"] = json!("yesterday");
		wrong["day"] = json!("2026-02-30");
		wrong["pickId"] = json!("Blu_7f2a");
		wrong["fingerprint"] = json!("bluesight|data analyst");
		wrong["minutes"] = json!(0);
		wrong["friction"] = json!(6);
		wrong["chips"] = json!(["assessment", "assessment"]);
		wrong["what"] = json!("x".repeat(2_001));
		wrong["voice"] = json!(["../audio.webm"]);
		assert_eq!(
			fields("e1", &wrong),
			["at", "chips", "day", "fingerprint", "friction", "minutes", "pickId", "voice", "what"]
		);
		let read = json!({ "id": "e1", "at": "2026-10-18T22:10:00Z", "type": "read",
			"day": "2026-10-18T00:00", "pickId": "-blu", "fingerprint": "a||c" });
		assert_eq!(fields("e1", &read), ["day", "fingerprint", "pickId"], "a read names a pick as apply-opened does");
		assert_eq!(fields("e2", &debrief()), ["id"], "the id the path names");
		assert_eq!(fields("e/1", &debrief()), ["id"], "a plain id");

		let scout = |track: &str, family: Value, url: &str| {
			json!({ "id": "e1", "at": "2026-10-18T22:10:00Z", "type": "scout", "voice": [], "scout": {
				"id": "SC-1", "url": url, "title": " ", "why": "", "postingText": "x".repeat(20_001),
				"track": track, "family": family
			} })
		};
		assert_eq!(
			fields("e1", &scout("software", json!("qa"), "http://indeed.com/x")),
			["scout.family", "scout.id", "scout.postingText", "scout.title", "scout.url"]
		);
		let silent = json!({ "id": "e1", "at": "2026-10-18T22:10:00Z", "type": "fit-note", "day": "2026-10-18",
			"pickId": "blu-7f2a", "fingerprint": "a|b|c", "note": "  ", "voice": [] });
		assert_eq!(fields("e1", &silent), ["note"], "a fit note says why");
		let mut aloud = silent;
		aloud["voice"] = json!(["0b6f0f8e-1f2a-4c55-9d7e-3a1b2c3d4e5f"]);
		assert!(parse_event("e1", aloud.to_string().as_bytes()).is_ok(), "or says it aloud");
		let shared =
			json!({ "id": "e1", "at": "2026-10-18T22:10:00Z", "type": "shared", "kind": "scouts", "day": "2026-10-18", "file": "../scouts.txt", "through": -1, "voice": [] });
		assert_eq!(fields("e1", &shared), ["file", "through"]);
	}

	/// paulgsc/some-ui#4395: the days a decisions file told were left
	/// untouched read back as sent, none apart from not said; anything else in
	/// the member refuses the event.
	#[test]
	fn a_share_says_which_days_were_left_untouched_or_does_not_say() {
		let share = |kind: &str, untouched: Option<Value>| {
			let mut event = json!({ "id": "e1", "at": "2026-10-20T15:05:00.000Z", "type": "shared", "kind": kind, "day": "2026-10-20",
				"file": "decisions-2026-10-20.json", "through": 7, "voice": [] });
			if let Some(untouched) = untouched {
				event["untouched"] = untouched;
			}
			event
		};
		let first = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
		let days = |count: usize| -> Value { first.iter_days().take(count).map(|day| day.to_string()).collect::<Vec<_>>().into() };
		for kept in [None, Some(json!([])), Some(json!(["2026-10-19", "2026-10-18"])), Some(days(366))] {
			let event = share("decisions", kept);
			let parsed = parse_event("e1", event.to_string().as_bytes()).unwrap();
			assert_eq!(serde_json::to_value(&parsed).unwrap(), event);
		}
		for (why, wrong) in [
			("not a day", json!(["2026-10-18", "2026-02-30"])),
			("not in its form", json!(["2026-1-2"])),
			("twice", json!(["2026-10-18", "2026-10-18"])),
			("too many", days(367)),
		] {
			assert_eq!(fields("e1", &share("decisions", Some(wrong))), ["untouched"], "{why}");
		}
		assert_eq!(fields("e1", &share("scouts", Some(json!([])))), ["untouched"], "a scouts file tells of no day");
		assert_eq!(fields("e1", &share("decisions", Some(Value::Null))), ["body"], "null is neither none nor unsaid");
	}

	#[test]
	fn a_withdrawal_names_an_outcome_by_its_id() {
		let withdrawn = json!({ "id": "e1", "at": "2026-10-18T22:10:00Z", "type": "outcome-withdrawn", "outcomeId": "../e0" });
		assert_eq!(fields("e1", &withdrawn), ["outcomeId"], "it names an outcome by the phone's id for it");
	}

	fn scout(extra: &Value) -> Value {
		let mut event = json!({ "id": "e1", "at": "2026-10-18T22:10:00.000Z", "type": "scout", "voice": [], "scout": {
			"id": "sc-a1b2c3d4", "url": "https://www.indeed.com/viewjob?jk=0123", "title": "SDET · Second Dinner",
			"why": "Game testing", "postingText": null, "track": "software", "family": null
		} });
		for (key, value) in extra.as_object().unwrap() {
			event["scout"][key] = value.clone();
		}
		event
	}

	fn scout_of(value: &Value) -> super::Scout {
		match parse_event("e1", value.to_string().as_bytes()) {
			Ok(Event::Scout { scout, .. }) => scout,
			Ok(other) => panic!("not a scout: {other:?}"),
			Err(problems) => panic!("{value}: {problems:?}"),
		}
	}

	#[test]
	fn a_scouts_place_and_posted_day_are_kept_as_the_phone_sent_them() {
		let cases = [
			(json!({}), None, PostedOn::Unsaid),
			(json!({ "postedOn": null }), None, PostedOn::Undated),
			(
				json!({ "location": "Remote (US)", "postedOn": "2026-10-15" }),
				Some("Remote (US)".to_owned()),
				PostedOn::On("2026-10-15".into()),
			),
			(json!({ "location": "x".repeat(200) }), Some("x".repeat(200)), PostedOn::Unsaid),
		];
		for (extra, location, posted_on) in cases {
			let event = scout(&extra);
			let held = scout_of(&event);
			assert_eq!((held.location, held.posted_on), (location, posted_on), "{event}");
			let parsed = parse_event("e1", event.to_string().as_bytes()).unwrap();
			assert_eq!(serde_json::to_value(&parsed).unwrap(), event, "written back as it came, a member left out still left out");
		}
		assert_ne!(
			scout_of(&scout(&json!({}))),
			scout_of(&scout(&json!({ "postedOn": null }))),
			"unsaid and undated are not the same scout"
		);
	}

	#[test]
	fn a_scouts_place_and_posted_day_are_held_to_the_phones_rules() {
		let place = "Somewhere the refusal never repeats";
		for (extra, field) in [
			(json!({ "postedOn": "2026-02-30" }), "scout.postedOn"),
			(json!({ "postedOn": "Oct 15" }), "scout.postedOn"),
			(json!({ "postedOn": "2026-10-15T00:00:00Z" }), "scout.postedOn"),
			(json!({ "location": place.repeat(6) }), "scout.location"),
			(json!({ "location": "  " }), "scout.location"),
		] {
			let event = scout(&extra);
			let problems = parse_event("e1", event.to_string().as_bytes()).unwrap_err();
			assert_eq!(problems.iter().map(|(field, _)| *field).collect::<Vec<_>>(), [field], "{event}");
			assert!(problems.iter().all(|(_, why)| !why.contains(place)), "a refusal names the field, never the value");
		}
		for extra in [json!({ "location": null }), json!({ "postedOn": 20_261_015 }), json!({ "location": ["Remote"] })] {
			assert_eq!(fields("e1", &scout(&extra)), ["body"], "{extra}: not a value the phone sends");
		}
	}

	#[test]
	fn minutes_and_friction_left_out_read_back_as_null() {
		let mut left_out = debrief();
		let body = left_out.as_object_mut().unwrap();
		body.remove("minutes");
		body.remove("friction");
		let mut unsaid = debrief();
		unsaid["minutes"] = Value::Null;
		unsaid["friction"] = Value::Null;
		let parsed = parse_event("e1", left_out.to_string().as_bytes()).unwrap();
		assert_eq!(parsed, parse_event("e1", unsaid.to_string().as_bytes()).unwrap(), "a resend either way is the same event");
		assert_eq!(serde_json::to_value(&parsed).unwrap(), unsaid);
	}

	#[test]
	fn the_order_a_read_serves_is_utc_to_the_millisecond() {
		assert_eq!(instant("2026-10-18T15:10:00-07:00").as_deref(), Some("2026-10-18T22:10:00.000Z"));
		assert_eq!(instant("2026-10-18T22:10:00.5Z").as_deref(), Some("2026-10-18T22:10:00.500Z"));
		assert_eq!(instant("2026-10-18"), None);
		let event: Event = parse_event("e1", debrief().to_string().as_bytes()).unwrap();
		assert_eq!((event.id(), event.at()), ("e1", "2026-10-18T22:10:00.000Z"));
	}

	/// An answer to an outcome names it, and says why with every `no-go`
	/// and only then; how ready only with a retired `go` (C1955); a day only
	/// with `scheduled`, and a real one (JOBMAIL-STEP). Each shape reads and
	/// writes back as it came.
	#[test]
	fn an_answer_says_why_with_a_no_go_and_how_ready_only_with_a_go() {
		let answer = |extra: Value| {
			let mut event = json!({ "id": "e2", "at": "2026-12-09T10:00:00.000Z", "type": "answered", "outcomeId": "mail-18c2a" });
			for (key, value) in extra.as_object().unwrap() {
				event[key] = value.clone();
			}
			event
		};
		for good in [
			answer(json!({ "answer": "scheduled" })),
			answer(json!({ "answer": "scheduled", "on": "2026-12-12", "note": "Booked the call" })),
			answer(json!({ "answer": "done" })),
			answer(json!({ "answer": "done", "note": "Sent the form back" })),
			answer(json!({ "answer": "go" })),
			answer(json!({ "answer": "go", "readiness": "not-ready", "note": "Need a week" })),
			answer(json!({ "answer": "no-go", "reason": "interview" })),
			answer(json!({ "answer": "no-go", "reason": "assessment", "note": "Timed coding" })),
		] {
			let parsed = match parse_event("e2", good.to_string().as_bytes()) {
				Ok(parsed) => parsed,
				Err(problems) => panic!("{good}: {problems:?}"),
			};
			assert_eq!(serde_json::to_value(&parsed).unwrap(), good, "{good}");
		}
		assert_eq!(fields("e2", &answer(json!({ "answer": "no-go" }))), ["reason"], "a no-go says why");
		assert_eq!(fields("e2", &answer(json!({ "answer": "done", "reason": "pay" }))), ["reason"], "only a no-go says why");
		assert_eq!(fields("e2", &answer(json!({ "answer": "go", "reason": "pay" }))), ["reason"]);
		assert_eq!(
			fields("e2", &answer(json!({ "answer": "no-go", "reason": "pay", "readiness": "ready" }))),
			["readiness"],
			"only a go says how ready"
		);
		assert_eq!(fields("e2", &answer(json!({ "answer": "done", "readiness": "unsure" }))), ["readiness"]);
		assert_eq!(fields("e2", &answer(json!({ "answer": "scheduled", "readiness": "ready" }))), ["readiness"]);
		assert_eq!(
			fields("e2", &answer(json!({ "answer": "done", "on": "2026-12-12" }))),
			["on"],
			"only a scheduled step has a day"
		);
		assert_eq!(fields("e2", &answer(json!({ "answer": "go", "on": "2026-12-12" }))), ["on"]);
		for day in ["2026-02-30", "2026-12-12T09:00:00Z", "Friday", "2026-1-2", " 2026-1-02", "2026- 1- 2", "+2026-1-02"] {
			assert_eq!(fields("e2", &answer(json!({ "answer": "scheduled", "on": day }))), ["on"], "{day}");
		}
		assert_eq!(fields("e2", &answer(json!({ "answer": "done", "note": "x".repeat(501) }))), ["note"]);
		let mut far = answer(json!({ "answer": "done" }));
		far["outcomeId"] = json!("../e0");
		assert_eq!(fields("e2", &far), ["outcomeId"]);
		for off in [
			json!({ "answer": "maybe" }),
			json!({ "answer": "no-go", "reason": "boring" }),
			json!({ "answer": "done", "mood": "tired" }),
			json!({ "answer": "done", "reason": null }),
			json!({ "answer": "go", "readiness": null }),
			json!({ "answer": "scheduled", "on": null }),
			json!({ "answer": "done", "note": null }),
		] {
			assert_eq!(fields("e2", &answer(off.clone())), ["body"], "{off}");
		}
	}

	/// An outcome the owner's Jobs routine read in their mail says so
	/// (`source`, paulgsc/some-ui#3789), and reads and writes back as it came;
	/// one the phone recorded says nothing, and writes back with no `source`.
	/// No other source is one.
	#[test]
	fn an_outcome_from_mail_says_so_and_no_other_source_is_one() {
		let mail = json!({
			"id": "mail-18c2a", "at": "2026-12-08T14:00:00Z", "type": "outcome", "fingerprint": "a|b|c",
			"event": "rejected", "on": "2026-12-08", "note": "", "source": "mail"
		});
		let event = parse_event("mail-18c2a", mail.to_string().as_bytes()).unwrap();
		assert_eq!(serde_json::to_value(&event).unwrap(), mail);
		let mut other = mail;
		other["source"] = json!("phone");
		assert_eq!(fields("mail-18c2a", &other), ["body"]);
	}

	/// An application read in mail (paulgsc/some-ui#3789, the owner,
	/// 2026-12-09) names its posting by fingerprint alone, reads and writes
	/// back as it came, and always says it came from mail.
	#[test]
	fn an_application_from_mail_names_its_posting_and_always_says_mail() {
		let applied = json!({
			"id": "mail-18c2b", "at": "2026-12-08T14:00:00Z", "type": "applied", "fingerprint": "a|b|c",
			"company": "A", "title": "B", "location": "C", "board": "indeed",
			"on": "2026-12-08", "note": "Applied, by email", "source": "mail"
		});
		let event = parse_event("mail-18c2b", applied.to_string().as_bytes()).unwrap();
		assert_eq!(serde_json::to_value(&event).unwrap(), applied);
		let mut unsaid = applied.clone();
		unsaid.as_object_mut().unwrap().remove("source");
		assert_eq!(fields("mail-18c2b", &unsaid), ["body"], "it always says where it came from");
		let mut picked = applied.clone();
		picked["pickId"] = json!("blu-7f2a");
		assert_eq!(fields("mail-18c2b", &picked), ["body"], "no pick is behind it");
		let mut wrong = applied.clone();
		wrong["fingerprint"] = json!("a|b");
		wrong["on"] = json!("2026-02-30");
		wrong["note"] = json!("x".repeat(201));
		wrong["company"] = json!(" A");
		wrong["title"] = json!("");
		wrong["location"] = json!("x".repeat(201));
		assert_eq!(fields("mail-18c2b", &wrong), ["company", "fingerprint", "fingerprint", "location", "note", "on", "title"]);
		let mut elsewhere = applied.clone();
		elsewhere["fingerprint"] = json!("a|b|d");
		assert_eq!(fields("mail-18c2b", &elsewhere), ["fingerprint"], "the fingerprint is its posting's");
		for (part, refused) in [
			("A\u{a0}", true),
			("\u{3000}A", true),
			("A\tB", true),
			("A\u{9f}B", true),
			("A\u{7f}", true),
			("\u{feff}A", false),
		] {
			let mut odd = applied.clone();
			odd["company"] = json!(part);
			odd["fingerprint"] = json!(super::fingerprint(part, "B", "C"));
			let found = match parse_event("mail-18c2b", odd.to_string().as_bytes()) {
				Ok(_) => Vec::new(),
				Err(problems) => problems,
			};
			assert_eq!(found.iter().any(|(field, _)| *field == "company"), refused, "{part:?}");
		}
		let mut longest = applied.clone();
		let (company, title, location) = ("\u{FDFA}".repeat(200), "a".repeat(200), "b".repeat(200));
		longest["company"] = json!(company);
		longest["title"] = json!(title);
		longest["location"] = json!(location);
		longest["fingerprint"] = json!(super::fingerprint(&company, &title, &location));
		assert!(
			parse_event("mail-18c2b", longest.to_string().as_bytes()).is_ok(),
			"the longest an application's parts can make"
		);
		let mut board = applied;
		board["board"] = json!("monster");
		assert_eq!(fields("mail-18c2b", &board), ["body"], "a board from the list");
	}

	/// The fingerprint `@some-ui/job-desk` makes, part for part: decomposed,
	/// marks dropped, lower-cased, each run of anything else one space, and
	/// `-` for nothing.
	#[test]
	fn a_fingerprint_is_made_as_the_job_desk_makes_it() {
		assert_eq!(super::fingerprint("Bluesight", "Data Analyst", "Remote"), "bluesight|data analyst|remote");
		assert_eq!(
			super::fingerprint("Café Société", "Sr. Engineer — II", "São Paulo, BR"),
			"cafe societe|sr engineer ii|sao paulo br"
		);
		assert_eq!(super::fingerprint("ＡＣＭＥ", "C++/Rust", "!!!"), "acme|c rust|-");
		assert_eq!(super::fingerprint("  Ⓐ  Co.  ", "Ünïcode", "Zürich"), "a co|unicode|zurich");
		assert_eq!(super::fingerprint("ΟΔΟΣ", "Δ", "東京"), "\u{3bf}\u{3b4}\u{3bf}\u{3c2}|\u{3b4}|東京", "a final sigma");
		// Each read off `part()` itself, run under Node 22.
		assert_eq!(super::fingerprint("ﬁnance ½", "İstanbul", "x²"), "finance 1 2|istanbul|x2");
		assert_eq!(super::fingerprint("ǅemal", "Ⅻ th", "-"), "dzemal|xii th|-");
		assert_eq!(
			super::fingerprint("\u{1F170}cme", "\u{1F150}A", "\u{1F189}"),
			"cme|a|-",
			"a negative squared or circled capital is no letter"
		);
		assert_eq!(super::fingerprint("\u{FDFA}", "x", "y").chars().count(), 22, "U+FDFA grows the most: eighteen");
	}

	/// A reply that waits on the owner and matches no application names its
	/// company, asks only what waits on them, and always says mail.
	#[test]
	fn a_reply_waiting_from_mail_asks_only_what_waits_on_the_owner() {
		let waiting = json!({
			"id": "mail-18c2c", "at": "2026-12-08T14:00:00Z", "type": "mail-waiting", "company": "Acme",
			"event": "screen", "on": "2026-12-08", "note": "A screen or an assessment by email that waits on you", "source": "mail"
		});
		let event = parse_event("mail-18c2c", waiting.to_string().as_bytes()).unwrap();
		assert_eq!(serde_json::to_value(&event).unwrap(), waiting);
		for (key, value) in [
			("event", json!("rejected")),
			("event", json!("viewed")),
			("source", Value::Null),
			("fingerprint", json!("a|b|c")),
		] {
			let mut off = waiting.clone();
			off[key] = value;
			assert_eq!(fields("mail-18c2c", &off), ["body"], "{key}");
		}
		let mut wrong = waiting;
		wrong["company"] = json!("Acme\u{85}");
		wrong["note"] = json!("x".repeat(201));
		wrong["on"] = json!("12/08/2026");
		assert_eq!(fields("mail-18c2c", &wrong), ["company", "note", "on"]);
	}

	/// paulgsc/some-ui#3789 (JOBMAIL-ACT): how a step settled reads and writes
	/// back as it came, each way it settles with exactly its own evidence and
	/// day (`JobStepSchema`'s members), under `step-` and its reply's id.
	#[test]
	fn a_step_settled_carries_exactly_what_its_way_carries() {
		let settled = |extra: Value| {
			let mut event = json!({
				"id": "step-mail-1", "at": "2026-12-13T18:00:00.000Z", "type": "step-settled",
				"outcomeId": "mail-1", "due": "2026-12-12", "source": "mail"
			});
			for (key, value) in extra.as_object().unwrap() {
				event[key] = value.clone();
			}
			event
		};
		for extra in [
			json!({ "settled": "scheduled", "on": "2026-12-15", "evidence": "invite" }),
			json!({ "settled": "scheduled", "evidence": "booking" }),
			json!({ "settled": "done", "evidence": "completed" }),
			json!({ "settled": "lapsed" }),
		] {
			let event = settled(extra);
			let read = parse_event("step-mail-1", event.to_string().as_bytes()).unwrap();
			assert!(matches!(read, Event::StepSettled { .. }));
			assert_eq!(serde_json::to_value(&read).unwrap(), event);
		}
		for (extra, field) in [
			(json!({ "settled": "lapsed", "evidence": "completed" }), "evidence"),
			(json!({ "settled": "done", "evidence": "booking" }), "evidence"),
			(json!({ "settled": "done" }), "evidence"),
			(json!({ "settled": "scheduled", "evidence": "completed" }), "evidence"),
			(json!({ "settled": "scheduled" }), "evidence"),
			(json!({ "settled": "lapsed", "on": "2026-12-15" }), "on"),
			(json!({ "settled": "scheduled", "on": "15/12/2026", "evidence": "invite" }), "on"),
			(json!({ "settled": "lapsed", "due": "2026-02-30" }), "due"),
			(json!({ "settled": "lapsed", "outcomeId": "mail-2" }), "id"),
			(json!({ "settled": "lapsed", "outcomeId": "mail 1" }), "outcomeId"),
		] {
			assert_eq!(fields("step-mail-1", &settled(extra.clone())), [field], "{extra}");
		}
		for (key, value) in [
			("settled", json!("declined")),
			("evidence", Value::Null),
			("on", Value::Null),
			("source", Value::Null),
			("note", json!("Nothing found")),
		] {
			let mut off = settled(json!({ "settled": "lapsed" }));
			off[key] = value;
			assert_eq!(fields("step-mail-1", &off), ["body"], "{key}");
		}
	}

	/// paulgsc/some-ui#4720: what ties an email to others reads and writes
	/// back as it came, and holds the job it names, codes, and nothing more.
	#[test]
	fn what_ties_an_email_is_its_job_and_codes_alone() {
		let event = json!({
			"id": "ties-18f3a", "at": "2027-01-20T18:04:11Z", "type": "mail-ties", "on": "2027-01-20",
			"role": "Analyst", "cleaned": 1, "sender": { "site": "4f2a9c01d7be3386", "isLikeName": true },
			"ties": [{ "is": "thread", "code": "0b7d52e19ac4f863" }], "source": "mail"
		});
		let read = parse_event("ties-18f3a", event.to_string().as_bytes()).unwrap();
		assert!(matches!(read, Event::MailTies { .. }));
		assert_eq!(serde_json::to_value(&read).unwrap(), event);
		for (key, value) in [("role", Value::Null), ("sender", Value::Null), ("ties", json!([]))] {
			let mut less = event.clone();
			less[key] = value;
			let read = parse_event("ties-18f3a", less.to_string().as_bytes()).unwrap();
			assert_eq!(serde_json::to_value(&read).unwrap(), less, "{key}");
		}
		let thirteen = vec![json!({ "is": "link", "code": "0b7d52e19ac4f863" }); 13];
		for (key, value, field) in [
			("on", json!("2027-02-30"), "on"),
			("role", json!("Data\nAnalyst"), "role"),
			("cleaned", json!(2), "cleaned"),
			("sender", json!({ "site": "acme.example", "isLikeName": true }), "sender"),
			("sender", json!({ "site": "4f2a9c01d7be3386" }), "body"),
			("sender", json!({ "site": "4f2a9c01d7be3386", "isLikeName": true, "from": "sam@acme.example" }), "body"),
			("ties", json!([{ "is": "link", "code": "https://cal.example/sam" }]), "ties"),
			("ties", json!([{ "is": "link", "code": "4F2A9C01D7BE3386" }]), "ties"),
			("ties", json!([{ "is": "subject", "code": "0b7d52e19ac4f863" }]), "body"),
			("ties", json!([{ "is": "link", "code": "0b7d52e19ac4f863", "url": "x.example" }]), "body"),
			("ties", json!(thirteen), "ties"),
			("company", json!("Acme"), "body"),
			("outcome", json!("rejected"), "body"),
			("source", Value::Null, "body"),
		] {
			let mut off = event.clone();
			off[key] = value;
			assert_eq!(fields("ties-18f3a", &off), [field], "{key}: {}", off[key]);
		}
		for key in ["on", "role", "cleaned", "sender", "ties", "source"] {
			let mut off = event.clone();
			off.as_object_mut().unwrap().remove(key).unwrap();
			assert_eq!(fields("ties-18f3a", &off), ["body"], "without {key}");
		}
		for id in ["ties-", "ties-18F3", "ties-18f3-a2", "mail-18f3", "ties-111111111111111111111111111111111"] {
			let mut off = event.clone();
			off["id"] = json!(id);
			assert_eq!(fields(id, &off), ["id"], "{id}");
		}
	}

	/// paulgsc/some-ui#4607: that an application goes on reads and writes back
	/// as it came, and says the application, the day and nothing more.
	#[test]
	fn a_going_on_says_its_application_and_its_day_alone() {
		let event = json!({
			"id": "mail-18f3-a2", "at": "2027-01-20T18:04:11Z", "type": "going-on",
			"fingerprint": "acme|analyst|remote", "on": "2027-01-20", "source": "mail"
		});
		let read = parse_event("mail-18f3-a2", event.to_string().as_bytes()).unwrap();
		assert!(matches!(read, Event::GoingOn { .. }));
		assert_eq!(serde_json::to_value(&read).unwrap(), event);
		for (key, value, field) in [
			("fingerprint", json!("acme"), "fingerprint"),
			("on", json!("2027-02-30"), "on"),
			("source", Value::Null, "body"),
			("note", json!("We'd like to move ahead"), "body"),
			("company", json!("Acme"), "body"),
			("event", json!("reply"), "body"),
		] {
			let mut off = event.clone();
			off[key] = value;
			assert_eq!(fields("mail-18f3-a2", &off), [field], "{key}");
		}
		for key in ["fingerprint", "on", "source"] {
			let mut off = event.clone();
			off.as_object_mut().unwrap().remove(key).unwrap();
			assert_eq!(fields("mail-18f3-a2", &off), ["body"], "without {key}");
		}
	}

	/// paulgsc/some-ui#4550: what a message says of an appointment reads and
	/// writes back as it came, a fact it doesn't give `null`; `booked` always
	/// with its appointment and `cancelled` never; under `booking-`, its ask's
	/// id and the message's; at a whole second in UTC.
	#[test]
	fn a_booking_carries_its_whole_appointment_or_none() {
		let id = "booking-mail-18f1-a2-18f2";
		let booking = |extra: Value| {
			let mut event = json!({ "id": id, "at": "2026-12-29T23:40:00Z", "type": "step-booking", "outcomeId": "mail-18f1-a2", "source": "mail" });
			for (key, value) in extra.as_object().unwrap() {
				event[key] = value.clone();
			}
			event
		};
		let appointment = |at: Value| json!({ "at": at, "mode": "video", "join": "https://meet.acme.example/x", "place": null });
		let booked = |at: Value| json!({ "says": "booked", "appointment": appointment(at) });
		for extra in [
			booked(json!({ "day": "2026-12-30", "time": "14:00", "until": null, "zone": "America/Los_Angeles" })),
			booked(Value::Null),
			json!({ "says": "booked", "appointment": { "at": null, "mode": null, "join": null, "place": null } }),
			json!({ "says": "cancelled" }),
		] {
			let event = booking(extra);
			let read = parse_event(id, event.to_string().as_bytes()).unwrap();
			assert!(matches!(read, Event::StepBooking { .. }));
			assert_eq!(serde_json::to_value(&read).unwrap(), event);
		}
		for (extra, field) in [
			(json!({ "says": "booked" }), "appointment"),
			(json!({ "says": "cancelled", "appointment": appointment(Value::Null) }), "appointment"),
			(booked(json!({ "day": "2026-12-30", "time": null, "until": null, "zone": "UTC" })), "appointment"),
			(json!({ "says": "cancelled", "at": "2026-12-29T23:40:00.000Z" }), "at"),
			(json!({ "says": "cancelled", "at": "2026-12-29T23:40:00+00:00" }), "at"),
			(json!({ "says": "cancelled", "at": "2026-12-29 23:40:00Z" }), "at"),
			(json!({ "says": "cancelled", "at": "2026-12-29T23:59:60Z" }), "at"),
			(json!({ "says": "cancelled", "outcomeId": "mail-18f1" }), "id"),
			(json!({ "says": "cancelled", "outcomeId": "mail-18f1-a2-18f2" }), "id"),
			(json!({ "says": "cancelled", "outcomeId": "mail 1" }), "outcomeId"),
			(
				json!({ "says": "booked", "appointment": { "at": null, "mode": null, "join": "http://meet.acme.example/x", "place": null } }),
				"appointment",
			),
			(
				json!({ "says": "booked", "appointment": { "at": null, "mode": null, "join": null, "place": " Davis" } }),
				"appointment",
			),
		] {
			assert_eq!(fields(id, &booking(extra.clone())), [field], "{extra}");
		}
		for (key, value) in [
			("says", json!("moved")),
			("appointment", Value::Null),
			("appointment", json!({ "at": null, "mode": null, "join": null })),
			("appointment", json!({ "at": null, "mode": null, "join": null, "place": null, "note": "Bring ID" })),
			(
				"appointment",
				json!({ "at": { "day": "2026-12-30", "time": null, "until": null, "zone": null, "note": "TBC" }, "mode": null, "join": null, "place": null }),
			),
			("source", Value::Null),
			("note", json!("See you")),
		] {
			let mut off = booking(json!({ "says": "cancelled" }));
			off[key] = value;
			assert_eq!(fields(id, &off), ["body"], "{key}");
		}
		// Named for a Gmail message, whose id is lower-case hex and never empty.
		for message in ["", "18G2", "18F2", "18f2-18f3"] {
			let id = String::from("booking-mail-18f1-a2-") + message;
			let mut off = booking(json!({ "says": "cancelled" }));
			off["id"] = json!(id);
			assert_eq!(fields(&id, &off), ["id"], "{id}");
		}
	}

	/// paulgsc/some-ui#4550: a `later` says nothing beside itself, and the
	/// notes said aloud go only with a `no-go`, each once and at most 20.
	#[test]
	fn a_later_says_nothing_more_and_only_a_no_go_is_said_aloud() {
		let answer = |extra: Value| {
			let mut event = json!({ "id": "e2", "at": "2026-12-09T10:00:00.000Z", "type": "answered", "outcomeId": "mail-18c2a" });
			for (key, value) in extra.as_object().unwrap() {
				event[key] = value.clone();
			}
			event
		};
		let names = |count: usize| (0..count).map(|n| String::from("n") + &n.to_string()).collect::<Vec<_>>();
		for good in [
			answer(json!({ "answer": "later" })),
			answer(json!({ "answer": "no-go", "reason": "pay", "voice": names(1) })),
			answer(json!({ "answer": "no-go", "reason": "pay", "voice": names(20), "note": "Too low" })),
		] {
			let parsed = parse_event("e2", good.to_string().as_bytes()).unwrap();
			assert_eq!(serde_json::to_value(&parsed).unwrap(), good, "{good}");
		}
		for (extra, field) in [
			(json!({ "answer": "later", "note": "Next week" }), "note"),
			(json!({ "answer": "later", "reason": "timing" }), "reason"),
			(json!({ "answer": "later", "readiness": "unsure" }), "readiness"),
			(json!({ "answer": "later", "on": "2026-12-12" }), "on"),
			(json!({ "answer": "later", "voice": names(1) }), "voice"),
			(json!({ "answer": "done", "voice": names(1) }), "voice"),
			(json!({ "answer": "go", "voice": names(1) }), "voice"),
			(json!({ "answer": "scheduled", "voice": [] }), "voice"),
			(json!({ "answer": "no-go", "reason": "pay", "voice": names(21) }), "voice"),
			(json!({ "answer": "no-go", "reason": "pay", "voice": ["n1", "n1"] }), "voice"),
			(json!({ "answer": "no-go", "reason": "pay", "voice": ["a note"] }), "voice"),
		] {
			assert_eq!(fields("e2", &answer(extra.clone())), [field], "{extra}");
		}
		assert_eq!(fields("e2", &answer(json!({ "answer": "no-go", "reason": "pay", "voice": null }))), ["body"]);
	}
}
