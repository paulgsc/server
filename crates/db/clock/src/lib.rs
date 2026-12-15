//! Clock's records (paulgsc/some-ui#3705, CLK2; epic paulgsc/some-ui#3703).
//!
//! `20261207000200_create_clock_record.up.sql` records the design; in short:
//!
//! - **One record per id, append-only.** [`put_record`] stores a record under
//!   its id, or nothing when that id already holds the same one; a different
//!   record under a held id is refused ([`ClockError::Rewritten`]), never
//!   stored. No row is updated (a trigger aborts an `UPDATE`) and nothing here
//!   deletes. Account deletion is the one delete.
//! - **The phone's shape, held here too.** A write passes [`parse`]: the
//!   record's own fields (exactly these), then its body by its [`Kind`], the
//!   closed set that selects the body's shape. Each shape is a closed type,
//!   checked as the phone's `isClockRecord` (paulgsc/some-ui
//!   `apps/www/src/lib/clock/record.ts`) checks it: field types, safe-integer
//!   minutes, spans that end after they start, a plan's runs making one day,
//!   a tune moving its parameter (`to` is not `from`), a mode's or a step's
//!   path a non-empty word, a step's mark done or skipped, an answer's
//!   counts within their bounds, an alarm's `phone` a non-empty word, its
//!   `next` not before its reading, its `off` exactly `true` and never with
//!   `next`, a usage stretch's `phone` a non-empty word and its apps fitting
//!   in it, an offer's window two instants, the first before the second, and
//!   its `because` one of two, a tree of modes' nodes each a node with its
//!   own id under its parent, every path a word.
//!   The vocabularies inside (what the owner was doing, a practice, a
//!   predictor) stay the phone's, which grow with its registry: home checks
//!   each is a word ([`Word`]), not which one (C1753). A body may carry
//!   fields the phone does not check, as the phone's rule allows; they are
//!   kept, except in an alarm, a usage stretch, an offer or a tree of
//!   modes, whose body (and each node of a tree) is exactly its fields.
//! - **Kept as sent, in one spelling.** The record is stored as canonical
//!   JSON (keys sorted, no space) and nothing in it is normalised: a read
//!   answers the same record the phone sent, which it compares canonically,
//!   and "the same record" is the same canonical text, whatever order the
//!   keys came in.
//! - **Read by days.** [`records`] answers a range of at most
//!   [`MAX_RANGE_DAYS`] days, in day, `recordedAt` and id order, through
//!   `clock_record_by_day`.
//! - **Per subject, and only per subject.** Every query takes the subject.
//! - **Never logged.** A record's notes and labels are the owner's own words.

pub mod heard;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Map, Value};
use sqlx::SqliteConnection;

/// A refused field and why, as `file_host` answers it in a `422`.
pub type Problem = (&'static str, &'static str);

/// The largest record a write takes, in bytes, as sent and as stored (the
/// table's `CHECK` holds the same).
pub const BODY_CEILING: usize = 64 * 1024;

/// The most UTF-16 units of the phone's id for a record (its `.length`).
pub const MAX_ID_UNITS: usize = 64;

/// The most days one read answers.
pub const MAX_RANGE_DAYS: i64 = 62;

/// The cells of one day's plan: a day of five-minute steps.
pub const STEPS: i64 = 288;

/// The most UTF-16 units of one vocabulary word ([`Word`]).
pub const MAX_WORD_UNITS: usize = 64;

/// The largest integer the phone's `Number.isSafeInteger` takes.
const SAFE: i64 = 9_007_199_254_740_991;

/// What a put did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
	/// Home did not hold it: it is stored now.
	Added,
	/// Home already holds this very record: nothing written.
	Unchanged,
}

impl Change {
	/// The wire name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Added => "added",
			Self::Unchanged => "unchanged",
		}
	}
}

/// Why a put or a read did nothing.
#[derive(Debug)]
pub enum ClockError {
	/// The record or the range breaks a rule; every problem, by field.
	Invalid(Vec<Problem>),
	/// The id already holds a different record, which is never replaced.
	Rewritten,
	/// A stored record no longer reads as JSON: the store is not what this
	/// module wrote.
	Stored(serde_json::Error),
	Storage(sqlx::Error),
}

impl std::fmt::Display for ClockError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Invalid(problems) => {
				f.write_str("not a Clock record home takes:")?;
				for (field, why) in problems {
					write!(f, " {field} {why};")?;
				}
				Ok(())
			}
			Self::Rewritten => f.write_str(REWRITTEN),
			Self::Stored(err) => write!(f, "a stored Clock record does not read: {err}"),
			Self::Storage(err) => write!(f, "database error: {err}"),
		}
	}
}

impl std::error::Error for ClockError {}

impl From<sqlx::Error> for ClockError {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err)
	}
}

/// What [`ClockError::Rewritten`] says.
pub const REWRITTEN: &str = "this Clock record id already holds a different record: the record is append-only";

/// What a record records: the table's `kind`, a closed set.
///
/// This type is what holds the set, not the table: `clock_record` names no
/// kinds (`20261212000100_hold_clock_record_kinds_in_the_type`, S14, #512;
/// #1451), so a new kind is a variant here and no migration. [`put_record`]
/// is the table's one production writer and writes only [`Kind::as_str`];
/// `file_host`'s `clock_record_has_one_production_writer_which_holds_its_kinds`
/// fails on any other.
///
/// Read from a string only ([`Kind::try_from`]): serde's own enum reading
/// would also take `{ "skip": null }`, which would then be stored as sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum Kind {
	CheckIn,
	Skip,
	Shift,
	Event,
	/// A guess a correction contradicted.
	Dropped,
	Plan,
	/// The owner's answer to a proposed move of one predictor's parameter
	/// (CLK11, paulgsc/some-ui#3714): the phone measures and proposes; home
	/// only keeps the decision.
	Tune,
	/// The mode the owner set on the phone's dial, from when and, once it
	/// ended, until when (paulgsc/some-ui#3845): the phone keeps the dial and
	/// its words; home only keeps what was set.
	Mode,
	/// One step of a routine run, marked done with no time of its own or
	/// skipped (paulgsc/some-ui#3845): the run it belongs to is the minute
	/// the routine started. A step done at a known time is a [`Kind::Mode`].
	Step,
	/// The owner's answer to a change the phone learned and proposed
	/// (paulgsc/some-ui#3845): a context made its own case (`split`) or a
	/// standing nudge on the dial (`remind`). The phone learns and proposes;
	/// home only keeps the decision.
	Answer,
	/// The next alarm a phone's clock will ring, as the phone read it
	/// (`AlarmManager.getNextAlarmClock`), that none is set, or that the
	/// owner turned the reading off (paulgsc/some-ui#3703): when the owner
	/// plans to wake. Each phone keeps a reading, under the random id its
	/// install made, only when it changes; home only keeps what was read. Its
	/// day is the day it was read, not the day the alarm rings: a reading
	/// taken at 23:00 for 06:00 the next day is filed the day before, so a
	/// reader of a day reads the days before it to see a cancel or a move.
	/// The phone owns that rule and home does not check it.
	Alarm,
	/// A stretch of phone use, by the minutes each app was in front, as the
	/// phone read it (`UsageStatsManager`; paulgsc/some-ui#3703): evidence of
	/// where the owner's time went. App names only, never package ids or
	/// anything done in an app. The phone keeps each closed stretch once. Its
	/// day is the Clock day of `from`: the phone owns that rule and home does
	/// not check it.
	Usage,
	/// A practice Clock offered for a window, as Clock made the offer
	/// (paulgsc/some-ui#3950, C2350): which practice, the window it fits, as
	/// two instants, and why it was offered. Kept so it can be judged after
	/// the window ends. The record takes its own id (the phone's
	/// `crypto.randomUUID()`, C2394), and that id is what an `entered`
	/// engagement event's `offer` names. Home only keeps what was made.
	Offer,
	/// One version of the owner's tree of modes, as saved in the phone's
	/// Settings (paulgsc/some-ui#3965, C2398): places, the modes under them
	/// and the tasks under those, each with its name, glyph and hue, plus
	/// `was`, the old paths each read as a task. The newest version holds on
	/// the phone, and no version is rewritten. Home holds its structure only
	/// ([`modes_is`]): which glyphs, hues and kinds a tree may use, and its
	/// rings' rules, are the phone's (C1753).
	Modes,
}

impl Kind {
	/// The stored and wire name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::CheckIn => "check-in",
			Self::Skip => "skip",
			Self::Shift => "shift",
			Self::Event => "event",
			Self::Dropped => "dropped",
			Self::Plan => "plan",
			Self::Tune => "tune",
			Self::Mode => "mode",
			Self::Step => "step",
			Self::Answer => "answer",
			Self::Alarm => "alarm",
			Self::Usage => "usage",
			Self::Offer => "offer",
			Self::Modes => "modes",
		}
	}
}

impl TryFrom<String> for Kind {
	type Error = &'static str;

	fn try_from(name: String) -> Result<Self, Self::Error> {
		[
			Self::CheckIn,
			Self::Skip,
			Self::Shift,
			Self::Event,
			Self::Dropped,
			Self::Plan,
			Self::Tune,
			Self::Mode,
			Self::Step,
			Self::Answer,
			Self::Alarm,
			Self::Usage,
			Self::Offer,
			Self::Modes,
		]
		.into_iter()
		.find(|kind| kind.as_str() == name)
		.ok_or("not a kind of Clock record")
	}
}

/// One word of a vocabulary the phone keeps (what the owner was doing, a
/// practice, a predictor, how a check-in was said, where a shift or a fact
/// came from, an event's kind): a string of at most [`MAX_WORD_UNITS`]
/// UTF-16 units. The sets themselves are the phone's, which grow with its
/// registry (C1753): home checks the shape, not the word.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Word;

impl TryFrom<String> for Word {
	type Error = &'static str;

	fn try_from(word: String) -> Result<Self, Self::Error> {
		if word.encode_utf16().count() <= MAX_WORD_UNITS {
			Ok(Self)
		} else {
			Err("a vocabulary word is at most 64 characters")
		}
	}
}

/// A check-in's body. `until`, `practice` and `note` may be absent, never
/// `null` ([`absent_or_set`]); `practice` is there exactly when `kind` is
/// `practice`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckIn {
	from: i64,
	until: Option<i64>,
	kind: String,
	#[serde(rename = "practice")]
	_practice: Option<Word>,
	#[serde(rename = "note")]
	_note: Option<String>,
	#[serde(rename = "via")]
	_via: Word,
	recorded_at: i64,
	seq: i64,
}

#[derive(Deserialize)]
struct Skip {
	hour: i64,
	#[serde(rename = "practice")]
	_practice: Word,
	#[serde(rename = "why")]
	_why: String,
}

#[derive(Deserialize)]
struct Worked {
	from: i64,
	until: i64,
	#[serde(rename = "source")]
	_source: Word,
}

#[derive(Deserialize)]
struct Event {
	#[serde(rename = "id")]
	_id: String,
	from: i64,
	until: i64,
	#[serde(rename = "kind")]
	_kind: Word,
	#[serde(rename = "note")]
	_note: String,
}

#[derive(Deserialize)]
struct Dropped {
	from: i64,
	until: i64,
	#[serde(rename = "predictor")]
	_predictor: Word,
}

/// One five-minute step of a plan: `null`, or one of these by its `k`, the
/// field that selects its shape.
#[derive(Deserialize)]
#[serde(tag = "k", rename_all = "lowercase")]
enum Cell {
	Fact {
		#[serde(rename = "kind")]
		_doing: Word,
		#[serde(rename = "label")]
		_label: String,
		#[serde(rename = "source")]
		_source: Word,
	},
	Guess {
		#[serde(rename = "kind")]
		_doing: Word,
		#[serde(rename = "label")]
		_label: String,
		#[serde(rename = "predictor")]
		_predictor: Word,
	},
	Planned {
		#[serde(rename = "practice")]
		_practice: Word,
	},
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plan {
	v: i64,
	made_at: i64,
	policy: i64,
	/// Runs of equal cells: `[count, cell]`.
	cells: Vec<(i64, Option<Cell>)>,
}

/// The weeks a predictor's bias must have held for a move to be proposed,
/// and the most a decision may name: ten years of them.
const TUNE_WEEKS: std::ops::RangeInclusive<i64> = 3..=520;

/// What the owner said to a proposed move: `"accepted"` or `"declined"`,
/// read from a string only, as [`Kind`] is.
#[derive(Deserialize)]
#[serde(try_from = "String")]
enum Decision {
	Accepted,
	Declined,
}

impl TryFrom<String> for Decision {
	type Error = &'static str;

	fn try_from(word: String) -> Result<Self, Self::Error> {
		match word.as_str() {
			"accepted" => Ok(Self::Accepted),
			"declined" => Ok(Self::Declined),
			_ => Err("a decision is accepted or declined"),
		}
	}
}

/// A tune's body: which predictor's parameter moved `from` one value `to`
/// another under policy version `policy`, after a bias of `bias` held for
/// `weeks` weeks, and whether the owner took it. No free text.
#[derive(Deserialize)]
struct Tune {
	#[serde(rename = "predictor")]
	_predictor: Word,
	#[serde(rename = "param")]
	_param: Word,
	from: i64,
	to: i64,
	policy: i64,
	weeks: i64,
	bias: i64,
	#[serde(rename = "decision")]
	_decision: Decision,
}

/// A mode's body: the dial's `path` (a word, `/`-separated on the phone;
/// home does not read its parts, C1753), set `from` a minute and, once it
/// ended, `until` one, how it was set (`via`), and the phone's own
/// `recordedAt` and `seq`, as a check-in carries them. `until` may be
/// absent, never `null` ([`absent_or_set`]).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mode {
	path: String,
	from: i64,
	until: Option<i64>,
	#[serde(rename = "via")]
	_via: Word,
	recorded_at: i64,
	seq: i64,
}

/// How a routine's step was marked: `"done"` or `"skipped"`, read from a
/// string only, as [`Kind`] is.
#[derive(Deserialize)]
#[serde(try_from = "String")]
enum Mark {
	Done,
	Skipped,
}

impl TryFrom<String> for Mark {
	type Error = &'static str;

	fn try_from(word: String) -> Result<Self, Self::Error> {
		match word.as_str() {
			"done" => Ok(Self::Done),
			"skipped" => Ok(Self::Skipped),
			_ => Err("a mark is done or skipped"),
		}
	}
}

/// A step's body: the step's mode `path` (a word, as a mode's is), the
/// `routine` run it belongs to (the minute that run started; the mark has no
/// time of its own), its `mark`, and, absent or a word, `why`; then the
/// phone's own `recordedAt` and `seq`, as a mode carries them. `why` may be
/// absent, never `null` ([`absent_or_set`]). No free text.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
	path: String,
	routine: i64,
	#[serde(rename = "mark")]
	_mark: Mark,
	#[serde(rename = "why")]
	_why: Option<Word>,
	recorded_at: i64,
	seq: i64,
}

/// An alarm's body: the minute the `next` alarm will ring, absent when none
/// is set; `off`, exactly `true` when the owner turned the reading off, and
/// then with no `next`; the `phone` that read it, a random id its install
/// made (a word, never the device's name); and the phone's own `recordedAt`
/// and `seq`. `next` and `off` are absent, never `null` ([`absent_or_set`]).
/// An alarm still to ring is not before the reading: `next` is not before
/// `recordedAt`. A field the phone does not send is refused, not kept.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Alarm {
	next: Option<i64>,
	off: Option<bool>,
	phone: String,
	recorded_at: i64,
	seq: i64,
}

/// The most apps one stretch of use names.
const USAGE_APPS: usize = 24;

/// A usage stretch's body: `from` and `until` a minute, a day at most (the
/// phone splits a stretch at local midnight), each app in front by name with
/// its whole minutes (`[name, minutes]`), the `phone` that read it (a
/// random id its install made, as an alarm names it), and the phone's own
/// `recordedAt` and `seq`. As in an alarm, a field the phone does not send
/// is refused, not kept: the body holds app names and nothing else of what
/// was on the phone. A body out of this shape (an entry not exactly a string
/// and an integer, say) is refused as `body`; one in it whose apps do not
/// fit the stretch, as `body.apps`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Usage {
	from: i64,
	until: i64,
	apps: Vec<(String, i64)>,
	phone: String,
	recorded_at: i64,
	seq: i64,
}

/// Whether `apps` is what one stretch of `minutes` holds: 1 to
/// [`USAGE_APPS`] entries, each a distinct non-empty word with 1 to
/// `minutes` minutes, and together no more than `minutes`, since two apps are
/// never in front at once and each count is floored.
fn apps_fit(apps: &[(String, i64)], minutes: i64) -> bool {
	let mut names = std::collections::BTreeSet::new();
	(1..=USAGE_APPS).contains(&apps.len())
		&& apps.iter().all(|(name, used)| is_word(name) && (1..=minutes).contains(used) && names.insert(name.as_str()))
		&& apps.iter().map(|(_, used)| *used).sum::<i64>() <= minutes
}

/// Why Clock made an offer: a practice hour in its plan (`planned-hour`), or
/// a stop the owner reported whose expected end leaves room
/// (`reported-stop`). Read from a string only, as [`Kind`] is.
#[derive(Deserialize)]
#[serde(try_from = "String")]
enum Because {
	PlannedHour,
	ReportedStop,
}

impl TryFrom<String> for Because {
	type Error = &'static str;

	fn try_from(word: String) -> Result<Self, Self::Error> {
		match word.as_str() {
			"planned-hour" => Ok(Self::PlannedHour),
			"reported-stop" => Ok(Self::ReportedStop),
			_ => Err("an offer is because of a planned-hour or a reported-stop"),
		}
	}
}

/// An offer's body: the `practice` offered (a word, as a check-in's is), the
/// window it fits `from` one instant `until` a later one, each as the
/// phone's `toISOString()` writes it, and `because`. As in an alarm, a field
/// the phone does not send is refused, not kept: no free text.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
	#[serde(rename = "practice")]
	_practice: Word,
	from: String,
	until: String,
	#[serde(rename = "because")]
	_because: Because,
}

/// What a split's `seen` of `ofDays` days and a nudge's `missed` of `ofRuns`
/// runs may be: at least one, and at most 520, the bound [`TUNE_WEEKS`] puts
/// on weeks, so no count the phone sends is unbounded.
const ANSWER_COUNTS: std::ops::RangeInclusive<i64> = 1..=520;

/// The minutes of one day: what a split's minutes may be at most.
const DAY_MINUTES: i64 = 1440;

/// What every answer carries, whatever it answers: the owner's `decision`,
/// the `policy` version that proposed the change, and the phone's own
/// `recordedAt` and `seq`, as a step carries them.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
	#[serde(rename = "decision")]
	_decision: Decision,
	policy: i64,
	recorded_at: i64,
	seq: i64,
}

/// What a split makes of its context: the case's `target` or its
/// `expectation`, read from a string only, as [`Kind`] is.
#[derive(Deserialize)]
#[serde(try_from = "String")]
enum SplitAs {
	Target,
	Expectation,
}

impl TryFrom<String> for SplitAs {
	type Error = &'static str;

	fn try_from(word: String) -> Result<Self, Self::Error> {
		match word.as_str() {
			"target" => Ok(Self::Target),
			"expectation" => Ok(Self::Expectation),
			_ => Err("a split is as target or expectation"),
		}
	}
}

/// What an answer answers, by its `of`, the field that selects its shape. A
/// later member is a new variant here, as a new kind is a [`Kind`] variant.
#[derive(Deserialize)]
#[serde(tag = "of", rename_all = "lowercase", rename_all_fields = "camelCase")]
enum Proposal {
	/// A `context` of the mode at `path` made its own case, as its `target`
	/// or its `expectation`: `minutes` where the path's `usual` holds
	/// `otherwise`, `seen` on that many of `ofDays` days. The context is a
	/// word home checks the shape of, not which one (C1753).
	Split {
		path: String,
		context: String,
		#[serde(rename = "as")]
		_as: SplitAs,
		minutes: i64,
		usual: i64,
		otherwise: i64,
		seen: i64,
		of_days: i64,
	},
	/// A standing nudge on the dial for the mode at `path`, missed on
	/// `missed` of `ofRuns` runs.
	Remind { path: String, missed: i64, of_runs: i64 },
}

/// Whether `text` is a non-empty word: 1 to [`MAX_WORD_UNITS`] UTF-16 units.
/// A [`Word`] may be empty; an answer's `path` and `context` may not.
fn is_word(text: &str) -> bool {
	!text.is_empty() && text.encode_utf16().count() <= MAX_WORD_UNITS
}

/// Whether `part` of `whole` counts are within [`ANSWER_COUNTS`], `part` at
/// most `whole`.
fn counts(part: i64, whole: i64) -> bool {
	ANSWER_COUNTS.contains(&part) && ANSWER_COUNTS.contains(&whole) && part <= whole
}

/// The record's own fields, as the phone sends them: exactly these.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Wire {
	id: String,
	kind: Kind,
	day: i64,
	recorded_at: String,
	body: Map<String, Value>,
}

/// A record checked: what is stored.
///
/// Only [`parse`] makes one, so whatever [`put_record`] stores passed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
	id: String,
	kind: Kind,
	day: i64,
	recorded_at: String,
	/// The whole record as canonical JSON: what is stored and answered.
	canonical: String,
}

impl Record {
	/// What it records.
	#[must_use]
	pub const fn kind(&self) -> Kind {
		self.kind
	}

	/// The whole record as canonical JSON: what is stored and answered.
	#[must_use]
	pub fn canonical(&self) -> &str {
		&self.canonical
	}
}

/// Whether `n` is an integer the phone's `Number.isSafeInteger` takes.
const fn safe(n: i64) -> bool {
	-SAFE <= n && n <= SAFE
}

/// The phone's id: 1 to [`MAX_ID_UNITS`] UTF-16 units, as its `.length`.
fn is_id(text: &str) -> bool {
	!text.is_empty() && text.encode_utf16().count() <= MAX_ID_UNITS
}

/// An offer record's id: what an `entered` app event's `offer` names, so held to
/// `app_event_repo`'s id rule (1 to 64 ASCII letters, digits, `-` or `_`)
/// as well as [`is_id`]'s.
fn is_offer_id(text: &str) -> bool {
	!text.is_empty() && text.len() <= MAX_ID_UNITS && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// An instant exactly as the phone's `toISOString()` writes it:
/// `YYYY-MM-DDTHH:MM:SS.sssZ`, which is also what makes text order time
/// order.
/// A leap second (`:60`) is no such instant: `Date.parse` refuses it.
fn is_instant(text: &str) -> bool {
	DateTime::parse_from_rfc3339(text).is_ok_and(|at| at.timestamp_subsec_nanos() < 1_000_000_000 && at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true) == text)
}

/// What a `serde_json` failure was, as a `422`'s reason: never its text,
/// which can quote what was sent.
fn shape(err: &serde_json::Error, what: &'static str) -> &'static str {
	match err.classify() {
		serde_json::error::Category::Syntax | serde_json::error::Category::Eof | serde_json::error::Category::Io => "is not JSON",
		serde_json::error::Category::Data => what,
	}
}

/// Every optional field in `names` is absent or set, never `null`: the
/// phone checks `=== undefined` or the value.
fn absent_or_set(body: &Map<String, Value>, names: &[&str]) -> bool {
	names.iter().all(|name| !matches!(body.get(*name), Some(Value::Null)))
}

/// A half-open span: integers, `until` after `from`.
const fn span(from: i64, until: i64) -> bool {
	safe(from) && safe(until) && until > from
}

/// An answer's body, checked by the phone's rule for it: its common fields,
/// then the proposal its `of` names.
fn answer_is(value: Value) -> Result<bool, Problem> {
	const NOT: &str = "is not what a record of its kind carries";
	let it: Answer = serde_json::from_value(value.clone()).map_err(|err| ("body", shape(&err, NOT)))?;
	let of: Proposal = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
	let proposal = match of {
		Proposal::Split {
			path,
			context,
			minutes,
			usual,
			otherwise,
			seen,
			of_days,
			..
		} => {
			is_word(&path)
				&& is_word(&context)
				&& (1..=DAY_MINUTES).contains(&minutes)
				&& (0..=DAY_MINUTES).contains(&usual)
				&& (0..=DAY_MINUTES).contains(&otherwise)
				&& counts(seen, of_days)
		}
		Proposal::Remind { path, missed, of_runs } => is_word(&path) && counts(missed, of_runs),
	};
	Ok(proposal && safe(it.policy) && it.policy >= 1 && safe(it.recorded_at) && safe(it.seq))
}

/// A usage stretch's body, checked by the phone's rule for it: its span,
/// its phone and its counts, then its apps fitting in it.
fn usage_is(value: Value) -> Result<bool, Problem> {
	const NOT: &str = "is not what a record of its kind carries";
	let it: Usage = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
	if !(span(it.from, it.until) && it.until - it.from <= DAY_MINUTES && is_word(&it.phone) && safe(it.recorded_at) && safe(it.seq)) {
		Ok(false)
	} else if apps_fit(&it.apps, it.until - it.from) {
		Ok(true)
	} else {
		// "1 to 24" is `USAGE_APPS`: change both together.
		Err((
			"body.apps",
			"1 to 24 [name, minutes], names distinct, each 1 to the stretch's minutes, together no more than it",
		))
	}
}

/// An offer's body, checked: its window two instants as `toISOString()`
/// writes them, `until` after `from`.
fn offer_is(value: Value) -> Result<bool, Problem> {
	const NOT: &str = "is not what a record of its kind carries";
	let it: Offer = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
	if !(is_instant(&it.from) && is_instant(&it.until)) {
		Ok(false)
	} else if it.until <= it.from {
		// Text order is time order: `is_instant` takes only the one spelling
		// `toISOString()` writes, a four-digit year included.
		Err(("body.until", "must be after from: an offer's window ends after it starts"))
	} else {
		Ok(true)
	}
}

/// The version of a tree of modes a body holds: the phone's schema `v`.
/// Another is a new shape, so home learns it first.
const MODES_V: i64 = 1;

/// The fields a node of a tree of modes may carry, and no other.
const NODE_FIELDS: [&str; 9] = ["id", "name", "glyph", "hue", "kind", "practice", "routine", "hidden", "cycle"];

/// Whether `ring` is a ring of a tree of modes under a path `prefix` UTF-16
/// units long, its `/` included (0 for the places): at least one node, each
/// a node ([`node_is`]), no two with one id, so no two paths are the same.
fn ring_is(ring: &[Value], prefix: usize) -> bool {
	let mut ids = std::collections::HashSet::new();
	!ring.is_empty() && ring.iter().all(|node| node_is(node, prefix) && ids.insert(node.get("id").and_then(Value::as_str)))
}

/// Whether `node` is a node of a tree of modes under a path `prefix` units
/// long ([`ring_is`]): only
/// [`NODE_FIELDS`]; an `id`, a non-empty word with no `/`, whose path
/// (the prefix and the id) is at most [`MAX_WORD_UNITS`] units, as a mode's
/// path is; a `name`, `glyph`
/// and `hue`, each a non-empty word; `routine` and `hidden` absent or `true`;
/// and either a `kind` (a leaf, maybe with a `practice`) or a `cycle`, a ring
/// under it (maybe a `routine`), never both. A path is at most
/// [`MAX_WORD_UNITS`] units, checked before each ring below is read, and each
/// level adds an id of at least one unit and a `/`, so a tree is at most 32
/// levels deep.
fn node_is(node: &Value, prefix: usize) -> bool {
	let Value::Object(fields) = node else {
		return false;
	};
	let Some(id) = fields.get("id").and_then(Value::as_str) else {
		return false;
	};
	let path = prefix + id.encode_utf16().count();
	let word = |name: &str| fields.get(name).and_then(Value::as_str).is_some_and(is_word);
	let maybe_word = |name: &str| fields.get(name).is_none_or(|it| it.as_str().is_some_and(is_word));
	let maybe_true = |name: &str| fields.get(name).is_none_or(|it| *it == Value::Bool(true));
	if !(fields.keys().all(|key| NODE_FIELDS.contains(&key.as_str()))
		&& !id.is_empty()
		&& !id.contains('/')
		&& path <= MAX_WORD_UNITS
		&& word("name")
		&& word("glyph")
		&& word("hue")
		&& maybe_word("kind")
		&& maybe_word("practice")
		&& maybe_true("routine")
		&& maybe_true("hidden"))
	{
		return false;
	}
	match fields.get("cycle") {
		None => fields.contains_key("kind") && !fields.contains_key("routine"),
		Some(Value::Array(ring)) => !fields.contains_key("kind") && !fields.contains_key("practice") && ring_is(ring, path + 1),
		Some(_) => false,
	}
}

/// A tree of modes' body, checked: exactly `v` ([`MODES_V`]), `places` (a
/// ring, [`ring_is`]) and `was` (each old path a word to a path, a word).
fn modes_is(body: &Map<String, Value>) -> Result<bool, Problem> {
	let (Some(Value::Array(places)), Some(Value::Object(was))) = (body.get("places"), body.get("was")) else {
		return Ok(false);
	};
	if body.len() != 3 || body.get("v") != Some(&Value::from(MODES_V)) {
		Ok(false)
	} else if !ring_is(places, 0) {
		Err((
			"body.places",
			"is a ring of nodes, each with its own id, a name, a glyph and a hue, and either a kind or a ring under it, every path at most 64 units",
		))
	} else if !was.iter().all(|(from, to)| is_word(from) && to.as_str().is_some_and(is_word)) {
		Err(("body.was", "maps each old path to the path it reads as, each a word"))
	} else {
		Ok(true)
	}
}

/// The body of a record of `kind`, checked by the phone's rule for it.
fn body_is(kind: Kind, body: &Map<String, Value>) -> Result<(), Problem> {
	const NOT: &str = "is not what a record of its kind carries";
	let value = Value::Object(body.clone());
	let ok = match kind {
		Kind::CheckIn => {
			let it: CheckIn = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
			absent_or_set(body, &["until", "practice", "note"])
				&& it.kind.encode_utf16().count() <= MAX_WORD_UNITS
				&& (it.kind == "practice") == body.contains_key("practice")
				&& safe(it.from)
				&& it.until.is_none_or(|until| span(it.from, until))
				&& safe(it.recorded_at)
				&& safe(it.seq)
		}
		Kind::Skip => {
			let it: Skip = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
			safe(it.hour)
		}
		Kind::Shift => {
			// A day off is exactly `{ off: true }`.
			if body.len() == 1 && body.get("off") == Some(&Value::Bool(true)) {
				true
			} else {
				let it: Worked = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
				span(it.from, it.until)
			}
		}
		Kind::Event => {
			let it: Event = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
			span(it.from, it.until)
		}
		Kind::Dropped => {
			let it: Dropped = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
			span(it.from, it.until)
		}
		Kind::Plan => {
			// A cell is `null` or an object: serde would also read a cell
			// written as an array, which the phone never reads back.
			let cells = body.get("cells").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
			if cells.iter().any(|run| run.get(1).is_some_and(|cell| !(cell.is_null() || cell.is_object()))) {
				return Err(("body", NOT));
			}
			let it: Plan = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
			if !(safe(it.v) && safe(it.made_at) && safe(it.policy)) {
				false
			} else if it.cells.iter().any(|(count, _)| *count <= 0 || *count > STEPS) {
				return Err(("body.cells", "each run is [count, cell] with count 1 to 288"));
			} else if it.cells.iter().map(|(count, _)| *count).sum::<i64>() != STEPS {
				return Err(("body.cells", "must make one day: 288 cells in all"));
			} else {
				true
			}
		}
		Kind::Tune => {
			let it: Tune = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
			if !(safe(it.from) && safe(it.to) && safe(it.bias) && safe(it.policy) && it.policy >= 1 && TUNE_WEEKS.contains(&it.weeks)) {
				false
			} else if it.from == it.to {
				return Err(("body.to", "must differ from from: a tune moves its parameter"));
			} else {
				true
			}
		}
		Kind::Mode => {
			let it: Mode = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
			absent_or_set(body, &["until"])
				&& !it.path.is_empty()
				&& it.path.encode_utf16().count() <= MAX_WORD_UNITS
				&& safe(it.from)
				&& it.until.is_none_or(|until| span(it.from, until))
				&& safe(it.recorded_at)
				&& safe(it.seq)
		}
		Kind::Step => {
			let it: Step = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
			absent_or_set(body, &["why"]) && !it.path.is_empty() && it.path.encode_utf16().count() <= MAX_WORD_UNITS && safe(it.routine) && safe(it.recorded_at) && safe(it.seq)
		}
		Kind::Answer => answer_is(value)?,
		Kind::Usage => usage_is(value)?,
		Kind::Offer => offer_is(value)?,
		Kind::Modes => modes_is(body)?,
		Kind::Alarm => {
			let it: Alarm = serde_json::from_value(value).map_err(|err| ("body", shape(&err, NOT)))?;
			if !(absent_or_set(body, &["next", "off"]) && is_word(&it.phone) && it.next.is_none_or(safe) && safe(it.recorded_at) && safe(it.seq)) {
				false
			} else if it.off == Some(false) || (it.off.is_some() && it.next.is_some()) {
				return Err(("body.off", "is true or absent, and never with next: a reading turned off reads no alarm"));
			} else if it.next.is_some_and(|next| next < it.recorded_at) {
				return Err(("body.next", "must not be before recordedAt: an alarm still to ring"));
			} else {
				true
			}
		}
	};
	if ok {
		Ok(())
	} else {
		Err(("body", NOT))
	}
}

/// The Clock record in `body`, checked: the one `id` names.
///
/// # Errors
/// Every problem found, as `(field, why)`.
pub fn parse(id: &str, body: &[u8]) -> Result<Record, Vec<Problem>> {
	if body.len() > BODY_CEILING {
		return Err(vec![("body", "is over the size ceiling")]);
	}
	// An object: serde would also read the record written as an array.
	let whole: Value = serde_json::from_slice(body).map_err(|err| vec![("record", shape(&err, "is not JSON"))])?;
	if !whole.is_object() {
		return Err(vec![("record", "is not { id, kind, day, recordedAt, body }")]);
	}
	// Straight from the bytes, so a key of the record written twice is
	// refused rather than read as its last copy. Inside the body the last
	// copy is what `Value` keeps; the phone writes each key once.
	let wire: Wire = serde_json::from_slice(body).map_err(|err| vec![("record", shape(&err, "is not { id, kind, day, recordedAt, body }"))])?;
	let mut problems = Vec::new();
	if !is_id(id) {
		problems.push(("id", "must be the phone's id: 1 to 64 characters"));
	} else if wire.id != id {
		problems.push(("id", "must be the id the path names"));
	}
	if matches!(wire.kind, Kind::Offer) && is_id(&wire.id) && !is_offer_id(&wire.id) {
		problems.push(("id", "an offer's id must be 1 to 64 letters, digits, `-` or `_`: an entered app event names it"));
	}
	if !safe(wire.day) {
		problems.push(("day", "must be a Clock day: a safe integer"));
	}
	if !is_instant(&wire.recorded_at) {
		problems.push(("recordedAt", "must be an instant as toISOString() writes it: YYYY-MM-DDTHH:MM:SS.sssZ"));
	}
	if let Err(problem) = body_is(wire.kind, &wire.body) {
		problems.push(problem);
	}
	if !problems.is_empty() {
		return Err(problems);
	}
	// Canonical: `Value`'s objects keep their keys sorted (no
	// `preserve_order`), and its `Display` writes no space.
	let canonical = whole.to_string();
	if canonical.len() > BODY_CEILING {
		return Err(vec![("body", "is over the size ceiling")]);
	}
	Ok(Record {
		id: wire.id,
		kind: wire.kind,
		day: wire.day,
		recorded_at: wire.recorded_at,
		canonical,
	})
}

/// Stores `record` ([`parse`]'s) for `subject`, as of `now`, and answers
/// what it did.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the read that decides and
/// the write see one snapshot; parse first, outside it, so the write lock is
/// held only for the read and the write.
///
/// # Errors
/// [`ClockError::Rewritten`] when the id already holds a different record,
/// and [`ClockError::Storage`] for any `sqlx` failure. A refusal is decided
/// before anything is written.
pub async fn put_record(conn: &mut SqliteConnection, subject: &str, record: Record, now: &str) -> Result<(Change, Record), ClockError> {
	let id = record.id.as_str();
	let held = sqlx::query_scalar!("SELECT body FROM clock_record WHERE subject_id = ?1 AND record_id = ?2", subject, id)
		.fetch_optional(&mut *conn)
		.await?;
	if let Some(held) = held {
		return if held == record.canonical {
			Ok((Change::Unchanged, record))
		} else {
			Err(ClockError::Rewritten)
		};
	}
	let kind = record.kind.as_str();
	sqlx::query!(
		"INSERT INTO clock_record (subject_id, record_id, kind, day, recorded_at, body, written_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
		subject,
		id,
		kind,
		record.day,
		record.recorded_at,
		record.canonical,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok((Change::Added, record))
}

/// The days `from` (inclusive) to `until` (exclusive), checked.
///
/// # Errors
/// Every problem found, as `(field, why)`.
pub fn range(from: i64, until: i64) -> Result<(i64, i64), Vec<Problem>> {
	let mut problems = Vec::new();
	if !safe(from) {
		problems.push(("from", "must be a Clock day: a safe integer"));
	}
	if !safe(until) {
		problems.push(("until", "must be a Clock day: a safe integer"));
	}
	if problems.is_empty() {
		let days = until - from;
		if days <= 0 {
			problems.push(("until", "must be after from: it is exclusive"));
		} else if days > MAX_RANGE_DAYS {
			problems.push(("until", "at most 62 days a read"));
		}
	}
	if problems.is_empty() {
		Ok((from, until))
	} else {
		Err(problems)
	}
}

/// `subject`'s records about the days `from` (inclusive) to `until`
/// (exclusive), in day, `recordedAt` and id order, each as stored.
///
/// # Errors
/// [`ClockError::Invalid`] for a range [`range`] refuses,
/// [`ClockError::Stored`] for a stored record that does not read, and
/// [`ClockError::Storage`] for any `sqlx` failure.
pub async fn records(conn: &mut SqliteConnection, subject: &str, from: i64, until: i64) -> Result<Vec<Value>, ClockError> {
	let (from, until) = range(from, until).map_err(ClockError::Invalid)?;
	let rows = sqlx::query_scalar!(
		"SELECT body FROM clock_record WHERE subject_id = ?1 AND day >= ?2 AND day < ?3 ORDER BY day, recorded_at, record_id",
		subject,
		from,
		until
	)
	.fetch_all(&mut *conn)
	.await?;
	rows.iter().map(|body| serde_json::from_str(body).map_err(ClockError::Stored)).collect()
}

#[cfg(test)]
mod tests;
