//! What the owner did with a week of Rust Rounds (RR14).
//!
//! paulgsc/some-ui#2689: the week as Send kept it on the phone, and the errors pasted in it.
//! `migrations/20261109000100_create_rust_week_record.up.sql` records the
//! design; in short:
//!
//! - **The phone's `WeekSent`, checked against its week** ([`read_sent`]):
//!   every ticket of the week once, answered with a take or passed over, at
//!   least one answered, sent no later than the week's `due` and no earlier
//!   than it `opens`, and reaching home no later than `due` either. A take not sent by the deadline doesn't count (owner,
//!   2026-11-07), so a later `at` is refused, not kept as late. A send may
//!   also name the takes of the week's opening said that week
//!   (paulgsc/some-ui#3269, C736), which answer no ticket.
//! - **A draft until the deadline, final at it** (RR22,
//!   paulgsc/some-ui#2832; `migrations/20261110000100_create_rust_week_draft_final.up.sql`):
//!   before the week's `due`, each send replaces the last as the week's draft
//!   ([`put_draft`]). A send is named by its `at`, compared as an instant: the
//!   same value again changes nothing, another body at the draft's moment is
//!   refused ([`DraftError::Rewritten`]), and an older one leaves the draft
//!   as it is; one that says which draft it was joined over ([`Over`]) is
//!   refused when another stands. Once home's clock is past `due` no send is taken
//!   ([`read_sent`]), so the draft standing then is final whenever it is
//!   written: [`finalize`] writes it to `rust_week_final` and drops the
//!   draft, in one transaction. No final is ever updated or, while the
//!   account stands, deleted (the migration's triggers).
//! - **RR14's `rust_week_sent` is an archive**: its rows were copied as their
//!   weeks' drafts, and nothing writes it now.
//! - **A take is named by its voice note's id, never held here.** Its
//!   audio is a voice note (docs/identity.md invariant 23), which may reach
//!   home before or after the week it answers.
//! - **A paste is the owner's own code's error, as pasted** ([`read_paste`],
//!   [`put_paste`]): kept once per week and moment, and never refused for
//!   the deadline: a paste is not a take.
//! - **The opening's takes carry over** (C736): a week's record plays, for
//!   each of its opening's questions, the newest take of its answer that
//!   any send of that week or an earlier one names under the week's opening
//!   version ([`opening_takes`]); a week with no new take reuses the last.
//! - **Per subject.** Every query takes the subject and filters on it.

use crate::draft::{self, Kind, Stored, WeekSend};
use crate::round::Problem;
use crate::week::{OpeningSet, Week, Window};
use crate::{instant_order, Change, RoundError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqliteConnection;
use std::cmp::Ordering;

pub use crate::draft::{DraftChange, DraftError, Over};

/// The most bytes a week sent may hold: four tickets' answers are well
/// under a KiB.
pub const SENT_CEILING: usize = 16 * 1024;

/// The longest paste, in characters: the phone's `PASTE_MAX`, which counts
/// UTF-16 units, so every paste it keeps is at most this many characters.
pub const PASTE_MAX_CHARS: usize = 20_000;

/// The most bytes a paste's body may hold: its text at four bytes a
/// character, and room for the rest.
pub const PASTE_CEILING: usize = PASTE_MAX_CHARS * 4 + 1024;

/// How far ahead of home's clock a phone's moment may be: its clock may run
/// a little fast, never a day.
pub(crate) const SKEW_MINUTES: i64 = 5;

/// [`DraftError::Rewritten`]'s words, for the `409`.
pub const SENT_TWICE: &str = "home holds another send of this week at this moment; a send is named by its moment, and the phone never reuses one";

/// [`DraftError::Moved`]'s words, for the `412`.
pub const SENT_OVER_ANOTHER: &str = "the draft this send was joined over is not what home holds; `sent` is the draft that stands, or null when home holds none";

/// [`RoundError::Rewritten`]'s words for a paste, for the `409`.
pub const PASTED_TWICE: &str = "home holds another paste at this moment of this week; a paste is kept as it was";

/// One ticket, or one of its speak-to points, answered, as Send kept it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Answer {
	/// The ticket's key, `QM-311`.
	pub ticket: String,
	/// The speak-to point the take answers, from 1 (RR24,
	/// paulgsc/some-ui#3248), as the take's `ref` names it
	/// (`<week>:<ticket>:<n>`); none for a take of the whole ticket, which
	/// answers every point. A phone from before RR24 never sends it.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub point: Option<u8>,
	/// The take's voice-note id.
	pub take: String,
	/// When the take was recorded.
	pub recorded_at: String,
}

/// The owner's decision at a fork of a `/2` week.
///
/// RR29 (paulgsc/some-ui#3257; the owner's call C693): a listed option, by
/// id; their own, which the fork's take says; or, for a fork left alone, the
/// recommended one by default, kept apart from a pick of it. The essay's
/// `DecisionSchema` (paulgsc/some-ui `packages/video-render/src/essay.ts`),
/// less an own option's words, which are the fork's take.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Decision {
	/// A listed option, by its id, a capital `A` to `F`.
	Option { option: String },
	/// The owner's own option, said in the fork's take. Braced, as the next,
	/// so `deny_unknown_fields` refuses a key it doesn't take (serde lets a
	/// unit variant of a tagged enum through with any).
	Own {},
	/// A fork the owner left alone: the recommended option, by default.
	RecommendedByDefault {},
}

/// One fork's decision as sent, named by its `ref`,
/// `<week>:<ticket>:<n>:verdict`, beside the fork's take,
/// `<week>:<ticket>:<n>` (RR24), whose words say why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verdict {
	#[serde(rename = "ref")]
	pub of_ref: String,
	pub decision: Decision,
}

/// What a verdict's `ref` names: its ticket and fork, from 1.
#[must_use]
pub fn verdict_of(week: &str, of_ref: &str) -> Option<(String, u8)> {
	let rest = of_ref.strip_prefix(week)?.strip_prefix(':')?.strip_suffix(":verdict")?;
	let (ticket, fork) = rest.rsplit_once(':')?;
	let fork: u8 = fork.parse().ok()?;
	(!ticket.is_empty() && !ticket.contains(':') && fork >= 1 && fork.to_string() == rest[ticket.len() + 1..]).then(|| (ticket.to_owned(), fork))
}

/// A take of the answer to one of the week's opening questions, as Send
/// kept it (paulgsc/some-ui#3269, C736): its take's `ref` is
/// `<week>:opening:<n>` ([`opening_ref`]), the week it was said in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpeningTake {
	/// The question it answers, from 1.
	pub n: u8,
	/// The take's voice-note id.
	pub take: String,
	/// When the take was recorded.
	pub recorded_at: String,
	/// The opening's version it was read under: it plays only in a week of
	/// the same version.
	pub version: u32,
	/// How long the take runs, in whole milliseconds, as the phone measured
	/// it; absent when it didn't.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub ms: Option<u64>,
}

/// Why a step was handed off (RR35, paulgsc/some-ui#4057): to work it
/// through with a partner model. The only purpose so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HandOffPurpose {
	Partner,
}

/// The model a hand-off came back with, or `none` when the owner came back
/// without one's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CameBackWith {
	Claude,
	Chatgpt,
	Gemini,
	Other,
	None,
}

/// A hand-off's return: what it came back with, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameBack {
	pub with: CameBackWith,
	pub at: String,
}

/// One ticket handed off to work it through with a model.
///
/// Kept as how the owner worked (RR35, paulgsc/some-ui#4057; calls C2551,
/// C2581). It is never an answer: a ticket handed off and not said is
/// unanswered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandOff {
	/// The ticket's key, one of the week's.
	pub ticket: String,
	pub purpose: HandOffPurpose,
	/// When it was handed off.
	pub at: String,
	/// Its return, once it came back.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub came_back: Option<CameBack>,
}

/// A week's answers as sent: the phone's `WeekSent`
/// (paulgsc/some-ui `packages/ui/rust-rounds/src/lib/week-play/spec.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
	/// The week's id.
	pub week: String,
	/// When Send was pressed.
	pub at: String,
	/// Each ticket, or point of one, said, in the week's order.
	pub answers: Vec<Answer>,
	/// The tickets not said, in the week's order.
	pub passed: Vec<String>,
	/// The decision at each fork with options (RR29, contract epoch 24). A
	/// phone from before it sends none, and the phone sends none for a `/1`
	/// week, whose forks offer no options; [`read_sent`] checks each against
	/// the ticket's points, not the week's format, which home doesn't hold.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub verdicts: Vec<Verdict>,
	/// The takes of the week's opening said this week (paulgsc/some-ui#3269,
	/// contract epoch 25): every take of each question said this week, kept
	/// (the owner's call C783: no take is lost). They answer no ticket,
	/// so they never count as one answered. A phone from before it sends
	/// none, and a send without them is kept without the key.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub opening: Vec<OpeningTake>,
	/// Every hand-off of a ticket this week, each with its return (RR35,
	/// contract epoch 43). None counts as an answer. A phone from before it
	/// sends none, and a send without them is kept without the key.
	#[serde(default, rename = "handOffs", skip_serializing_if = "Vec::is_empty")]
	pub hand_offs: Vec<HandOff>,
}

impl WeekSend for Sent {
	const KIND: Kind = Kind::RustRounds;

	fn week(&self) -> &str {
		&self.week
	}

	fn at(&self) -> &str {
		&self.at
	}
}

/// A week sent, as stored: its draft or its final.
pub type StoredSent = Stored<Sent>;

/// An error pasted in a week, as the phone keeps it (its `KeptPaste`, less
/// the week, which the route names).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Paste {
	/// When the paste was opened: names it within its week.
	pub at: String,
	/// The error, as pasted.
	pub text: String,
	/// The voice note said on it, by id.
	pub note: Option<String>,
}

/// A paste, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPaste {
	pub at: String,
	pub text: String,
	pub note: Option<String>,
	pub received_at: String,
}

/// A voice note's id as home names one (`voice_repo::is_note_id`): 1 to 64
/// letters, digits, `.`, `_`, `:` or `-`.
#[must_use]
pub fn is_note_id(id: &str) -> bool {
	(1..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

pub(crate) fn is_instant(at: &str) -> bool {
	chrono::DateTime::parse_from_rfc3339(at).is_ok()
}

/// Whether `at` is more than a few minutes past `now`.
pub(crate) fn is_ahead(at: &str, now: &str) -> bool {
	let (Ok(at), Ok(now)) = (chrono::DateTime::parse_from_rfc3339(at), chrono::DateTime::parse_from_rfc3339(now)) else {
		return false;
	};
	at > now + chrono::Duration::minutes(SKEW_MINUTES)
}

pub(crate) fn json_object(body: &[u8], ceiling: usize, ceiling_words: &'static str) -> Result<Value, Vec<Problem>> {
	let problem = |field: &str, why| vec![(field.to_owned(), why)];
	if body.len() > ceiling {
		return Err(problem("body", ceiling_words));
	}
	match serde_json::from_slice::<Value>(body) {
		Ok(value @ Value::Object(_)) => Ok(value),
		_ => Err(problem("body", "is not one JSON object")),
	}
}

/// The problems with a send pressed at `at`, of a week open over `window`,
/// reaching home at `now`, whatever kind of week it is: `at` not an instant,
/// before the week opens, after its deadline or ahead of `now`; a week with
/// no deadline; or home's clock past the deadline (the week is final).
pub(crate) fn sent_in_window(at: &str, window: Option<&Window>, now: &str, problems: &mut Vec<Problem>) {
	match window {
		_ if !is_instant(at) => problems.push((String::from("at"), "must be an RFC 3339 instant")),
		Some(window) if instant_order(at, &window.due) == Some(Ordering::Greater) => {
			problems.push((String::from("at"), "is after the week's deadline: a take not sent by then doesn't count"));
		}
		Some(window) if instant_order(at, &window.opens) == Some(Ordering::Less) => {
			problems.push((String::from("at"), "is before the week opens"));
		}
		None => problems.push((String::from("week"), "has no deadline home can read")),
		Some(_) if is_ahead(at, now) => problems.push((String::from("at"), "is ahead of home's clock")),
		Some(_) => {}
	}
	if window.is_some_and(|window| instant_order(now, &window.due) == Some(Ordering::Greater)) {
		problems.push((String::from("week"), "is final: its deadline has passed, and what stood then is the record"));
	}
}

/// Read `body` as `week`'s answers, sent at a moment home's clock reads as
/// `now`, or say every problem found.
///
/// # Errors
/// Each [`Problem`]: a body past [`SENT_CEILING`], not one JSON object, or
/// not the format's shape (an unknown key included); a `week` that is not
/// `week`'s id, or is final (`now` is past its deadline); an `at` that is not an instant, is before the week opens,
/// after its deadline or ahead of `now`; no answer; a ticket the week
/// does not name, or named in both the answers and `passed`, twice in
/// `passed`, or not at all; a ticket answered whole twice, or a point
/// answered twice or that its ticket does not have (RR24: a ticket is
/// answered whole, point by point, or both, at most once each); a take that
/// is not a note id; a `recordedAt` that is not an instant or is after `at`;
/// a decision (RR29) whose `ref` doesn't name a fork of the week's tickets,
/// names one an earlier decision does, or picks an option id that isn't a
/// capital `A` to `F`. Which options a fork lists home doesn't hold: the
/// phone picks only among them. And of the opening's takes
/// (paulgsc/some-ui#3269): one in a week whose opening asks nothing, one of
/// a question the week's opening doesn't ask, one read under another
/// version than the week's, and the same two of its
/// take and `recordedAt` as an answer's. The opening is no answer: a send of
/// it alone, every ticket passed, has none. And of the hand-offs (RR35): a
/// ticket the week does not name, an `at` that is not an instant or is after
/// the send's, two of one ticket at one moment, and a `cameBack.at` that is
/// not an instant, before its hand-off or after the send. A hand-off is no
/// answer either.
pub fn read_sent(body: &[u8], week: &Week, now: &str) -> Result<Sent, Vec<Problem>> {
	let value = json_object(body, SENT_CEILING, "is larger than 16 KiB")?;
	let sent: Sent = serde_json::from_value(value).map_err(|_| {
		vec![(
			String::from("body"),
			"must be a week sent: week, at, answers, passed, verdicts, opening and handOffs, and nothing else",
		)]
	})?;
	let mut problems: Vec<Problem> = Vec::new();
	if sent.week != week.id {
		problems.push((String::from("week"), "must be the week in the path"));
	}
	sent_in_window(&sent.at, week.window.as_ref(), now, &mut problems);
	if sent.answers.is_empty() {
		problems.push((String::from("answers"), "must hold at least one ticket answered"));
	}
	let tickets: Vec<&str> = week.programs.iter().map(|program| program.ticket.as_str()).collect();
	if sent
		.answers
		.iter()
		.map(|answer| answer.ticket.as_str())
		.chain(sent.passed.iter().map(String::as_str))
		.any(|ticket| !tickets.contains(&ticket))
	{
		problems.push((String::from("answers"), "names a ticket the week does not have"));
	}
	// Each ticket is named once: passed, or answered (whole, by points, or
	// both). An answer per point is one entry, so a ticket counts once.
	let named_once = |ticket: &&str| {
		let answered = sent.answers.iter().any(|answer| answer.ticket == *ticket);
		let passed = sent.passed.iter().filter(|each| each.as_str() == *ticket).count();
		usize::from(answered) + passed == 1
	};
	if !tickets.iter().all(named_once) {
		problems.push((String::from("passed"), "with the answers, must name each of the week's tickets once"));
	}
	for (index, answer) in sent.answers.iter().enumerate() {
		let at = String::from("answers[") + &index.to_string() + "]";
		let earlier = sent.answers[..index].iter().any(|each| each.ticket == answer.ticket && each.point == answer.point);
		if earlier {
			problems.push((at.clone(), "answers a ticket, or a point of one, that an earlier answer does"));
		}
		let points = week.programs.iter().find(|program| program.ticket == answer.ticket).map_or(0, |program| program.points);
		if answer.point.is_some_and(|point| point == 0 || usize::from(point) > points) {
			problems.push((at + ".point", "must be one of the ticket's speak-to points, counted from 1"));
		}
	}
	for (index, verdict) in sent.verdicts.iter().enumerate() {
		let at = |field: &str| String::from("verdicts[") + &index.to_string() + "]." + field;
		match verdict_of(&sent.week, &verdict.of_ref) {
			None => problems.push((at("ref"), "must name a fork of this week: <week>:<ticket>:<n>:verdict")),
			Some((ticket, fork)) => {
				let points = week.programs.iter().find(|program| program.ticket == ticket).map(|program| program.points);
				if points.is_none_or(|points| usize::from(fork) > points) {
					problems.push((at("ref"), "must name one of a ticket's forks, counted from 1"));
				}
				if sent.verdicts[..index].iter().any(|each| each.of_ref == verdict.of_ref) {
					problems.push((at("ref"), "names a fork an earlier decision does"));
				}
			}
		}
		if let Decision::Option { option } = &verdict.decision {
			if !(option.len() == 1 && option.bytes().all(|byte| byte.is_ascii_uppercase() && byte <= b'F')) {
				problems.push((at("decision.option"), "must be an option's id, a capital A to F"));
			}
		}
	}
	for (index, answer) in sent.answers.iter().enumerate() {
		let at = |field: &str| String::from("answers[") + &index.to_string() + "]." + field;
		if !is_note_id(&answer.take) {
			problems.push((at("take"), "must be a voice note's id"));
		}
		if !is_instant(&answer.recorded_at) {
			problems.push((at("recordedAt"), "must be an RFC 3339 instant"));
		} else if instant_order(&answer.recorded_at, &sent.at) == Some(Ordering::Greater) {
			problems.push((at("recordedAt"), "must not be after the week was sent"));
		}
	}
	opening_problems(&sent, week.opening, &mut problems);
	hand_off_problems(&sent, &tickets, &mut problems);
	if problems.is_empty() {
		Ok(sent)
	} else {
		Err(problems)
	}
}

/// The problems with `sent`'s opening takes, of a week whose opening is
/// `opening`, onto `problems` ([`read_sent`]).
fn opening_problems(sent: &Sent, opening: Option<OpeningSet>, problems: &mut Vec<Problem>) {
	for (index, take) in sent.opening.iter().enumerate() {
		let at = |field: &str| String::from("opening[") + &index.to_string() + "]." + field;
		match opening {
			None => problems.push((at("n"), "answers an opening this week doesn't have")),
			Some(asked) => {
				if take.n == 0 || take.n > asked.questions {
					problems.push((at("n"), "must be one of the week's opening questions, counted from 1"));
				}
				if take.version != asked.version {
					problems.push((at("version"), "must be the week's opening version"));
				}
			}
		}
		if !is_note_id(&take.take) {
			problems.push((at("take"), "must be a voice note's id"));
		}
		if !is_instant(&take.recorded_at) {
			problems.push((at("recordedAt"), "must be an RFC 3339 instant"));
		} else if instant_order(&take.recorded_at, &sent.at) == Some(Ordering::Greater) {
			problems.push((at("recordedAt"), "must not be after the week was sent"));
		}
	}
}

/// The problems with `sent`'s hand-offs (RR35), of a week whose tickets are
/// `tickets`, onto `problems` ([`read_sent`]).
fn hand_off_problems(sent: &Sent, tickets: &[&str], problems: &mut Vec<Problem>) {
	for (index, hand_off) in sent.hand_offs.iter().enumerate() {
		let at = |field: &str| String::from("handOffs[") + &index.to_string() + "]." + field;
		if !tickets.contains(&hand_off.ticket.as_str()) {
			problems.push((at("ticket"), "must be one of the week's tickets"));
		}
		let handed = is_instant(&hand_off.at);
		if !handed {
			problems.push((at("at"), "must be an RFC 3339 instant"));
		} else if instant_order(&hand_off.at, &sent.at) == Some(Ordering::Greater) {
			problems.push((at("at"), "must not be after the week was sent"));
		}
		let twice = sent.hand_offs[..index]
			.iter()
			.any(|each| each.ticket == hand_off.ticket && (each.at == hand_off.at || instant_order(&each.at, &hand_off.at) == Some(Ordering::Equal)));
		if twice {
			problems.push((at("at"), "hands off a ticket at a moment an earlier hand-off does"));
		}
		if let Some(came_back) = &hand_off.came_back {
			if !is_instant(&came_back.at) {
				problems.push((at("cameBack.at"), "must be an RFC 3339 instant"));
			} else if handed && instant_order(&came_back.at, &hand_off.at) == Some(Ordering::Less) {
				problems.push((at("cameBack.at"), "must not be before it was handed off"));
			} else if instant_order(&came_back.at, &sent.at) == Some(Ordering::Greater) {
				problems.push((at("cameBack.at"), "must not be after the week was sent"));
			}
		}
	}
}

/// What [`take_refs`] says of an answer whose take is said for another
/// ticket or point, for the `422`.
pub const TAKE_ELSEWHERE: &str = "is a take said for another ticket, or another point of one, than the answer names";

/// What [`take_refs`] says of an opening take said for anything but its
/// question of this week's opening, for the `422`.
pub const OPENING_ELSEWHERE: &str = "is a take said for something other than this question of this week's opening: <week>:opening:<n>";

/// The `ref` of a take of the answer to `week`'s opening question `n`
/// (paulgsc/some-ui#3269, C736): `<week>:opening:<n>`, such as
/// `2026-w47:opening:2`.
#[must_use]
pub fn opening_ref(week: &str, n: u8) -> String {
	String::from(week) + ":opening:" + &n.to_string()
}

/// Each answer of `sent` whose take home holds as said for another ticket,
/// or point, than the answer names (RR24, paulgsc/some-ui#3248).
///
/// A take of the whole ticket's `ref` is `<week>:<ticket>`, a point's
/// `<week>:<ticket>:<n>`, so an answer's `ticket` and `point` must be what
/// its take's own `ref` says, never something the phone could get out of step.
/// Likewise each opening take's question: its `ref` is this week's
/// [`opening_ref`] (paulgsc/some-ui#3269).
///
/// `held` gives, for each take home holds, its id and its `ref` when it is a
/// Rust Rounds note, `None` when it is another kind's. A take home does not
/// hold yet is not refused: a note and the week's send reach home on their
/// own, as before RR24.
#[must_use]
pub fn take_refs(sent: &Sent, held: &[(&str, Option<&str>)]) -> Vec<Problem> {
	let mut problems = Vec::new();
	for (index, answer) in sent.answers.iter().enumerate() {
		let Some((_, of_ref)) = held.iter().find(|(take, _)| *take == answer.take) else {
			continue;
		};
		let names = answer.point.map_or_else(
			|| sent.week.clone() + ":" + &answer.ticket,
			|point| sent.week.clone() + ":" + &answer.ticket + ":" + &point.to_string(),
		);
		if *of_ref != Some(names.as_str()) {
			problems.push((String::from("answers[") + &index.to_string() + "].take", TAKE_ELSEWHERE));
		}
	}
	for (index, opening) in sent.opening.iter().enumerate() {
		let Some((_, of_ref)) = held.iter().find(|(take, _)| *take == opening.take) else {
			continue;
		};
		if *of_ref != Some(opening_ref(&sent.week, opening.n).as_str()) {
			problems.push((String::from("opening[") + &index.to_string() + "].take", OPENING_ELSEWHERE));
		}
	}
	problems
}

/// An opening take a send names, with the week whose send names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpeningCandidate {
	/// The week it was said in, as its `ref` names it.
	pub week: String,
	pub take: OpeningTake,
}

/// Every opening take `subject`'s sends of `week` and earlier weeks name
/// under `version` (paulgsc/some-ui#3269, C736), newest first.
///
/// Newest by `recordedAt` as an instant, then the later week, then the
/// take's id, so the order never depends on how rows come back. Whether each is still kept is the caller's to ask
/// (`voice_repo::delete::receipt`), since a deleted take gives way to the
/// next older one. Each send standing is read, its final or else its draft,
/// as [`standing`] reads one: a row per week, by the tables' key.
///
/// A stored send that no longer reads offers none, so it never breaks a
/// later week's record.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn opening_takes(conn: &mut SqliteConnection, subject: &str, week: &str, version: u32) -> Result<Vec<OpeningCandidate>, sqlx::Error> {
	let bodies = sqlx::query!(
		r#"SELECT week_id AS "week!", body AS "body!" FROM rust_week_final WHERE subject_id = ?1 AND week_id <= ?2
		   UNION ALL
		   SELECT week_id AS "week!", body AS "body!" FROM rust_week_draft AS draft WHERE subject_id = ?1 AND week_id <= ?2
		     AND NOT EXISTS (SELECT 1 FROM rust_week_final AS final WHERE final.subject_id = draft.subject_id AND final.week_id = draft.week_id)"#,
		subject,
		week
	)
	.fetch_all(&mut *conn)
	.await?;
	let mut takes = Vec::new();
	for row in bodies {
		// A send that no longer reads fails only its own week's record, as
		// before; here it offers no take, so later weeks still read.
		let Ok(sent) = serde_json::from_str::<Sent>(&row.body) else {
			continue;
		};
		takes.extend(
			sent
				.opening
				.into_iter()
				.filter(|take| take.version == version)
				.map(|take| OpeningCandidate { week: row.week.clone(), take }),
		);
	}
	takes.sort_by(|a, b| {
		instant_order(&b.take.recorded_at, &a.take.recorded_at)
			.unwrap_or(Ordering::Equal)
			.then_with(|| b.week.cmp(&a.week))
			.then_with(|| b.take.take.cmp(&a.take.take))
	});
	Ok(takes)
}

/// Keep `sent` as `subject`'s draft of its week ([`draft::put_draft`]).
///
/// `sent` is read by [`read_sent`] with home's clock no later than the
/// week's deadline. It says what was done, and the draft that stands after
/// it, by the rules every kind of week shares.
///
/// # Errors
/// As [`draft::put_draft`].
pub async fn put_draft(conn: &mut SqliteConnection, subject: &str, sent: &Sent, over: Option<Over>, now: &str) -> Result<(DraftChange, Sent), DraftError<Sent>> {
	draft::put_draft(conn, subject, sent, over, now).await
}

/// Whether `week` is final for `subject` ([`draft::is_final`]).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn is_final(conn: &mut SqliteConnection, subject: &str, week: &str) -> Result<bool, sqlx::Error> {
	draft::is_final(conn, Kind::RustRounds, subject, week).await
}

/// `subject`'s send of `week` that stands: its final once it has one, else
/// its draft ([`draft::standing`]).
///
/// # Errors
/// Any `sqlx` failure, or a stored body that no longer reads as one.
pub async fn standing(conn: &mut SqliteConnection, subject: &str, week: &str) -> Result<Option<StoredSent>, sqlx::Error> {
	draft::standing(conn, subject, week).await
}

/// The weeks `subject` holds a draft of ([`draft::drafted_weeks`]).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn drafted_weeks(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<String>, sqlx::Error> {
	draft::drafted_weeks(conn, Kind::RustRounds, subject).await
}

/// Make `week`'s standing draft its final once home's clock is past `due`;
/// whether it wrote one ([`draft::finalize`]).
///
/// # Errors
/// Any `sqlx` failure. Run it in a `BEGIN IMMEDIATE` transaction.
pub async fn finalize(conn: &mut SqliteConnection, subject: &str, week: &str, due: &str, now: &str) -> Result<bool, sqlx::Error> {
	draft::finalize(conn, Kind::RustRounds, subject, week, due, now).await
}

/// Read `body` as a paste made at `at`, the path's moment, with home's
/// clock at `now`, or say every problem found.
///
/// # Errors
/// Each [`Problem`]: a body past [`PASTE_CEILING`], not one JSON object or
/// not the format's shape; an `at` that is not an instant, not the path's,
/// or ahead of `now`; empty text or text past [`PASTE_MAX_CHARS`]; a note
/// that is not a note id.
pub fn read_paste(body: &[u8], at: &str, now: &str) -> Result<Paste, Vec<Problem>> {
	let value = json_object(body, PASTE_CEILING, "is larger than a paste may be")?;
	let paste: Paste = serde_json::from_value(value).map_err(|_| vec![(String::from("body"), "must be a paste: at, text and note, and nothing else")])?;
	let mut problems: Vec<Problem> = Vec::new();
	if !is_instant(&paste.at) {
		problems.push((String::from("at"), "must be an RFC 3339 instant"));
	} else if paste.at != at {
		problems.push((String::from("at"), "must be the moment in the path"));
	} else if is_ahead(&paste.at, now) {
		problems.push((String::from("at"), "is ahead of home's clock"));
	}
	if paste.text.is_empty() {
		problems.push((String::from("text"), "must hold the error pasted"));
	} else if paste.text.chars().count() > PASTE_MAX_CHARS {
		problems.push((String::from("text"), "is longer than 20,000 characters"));
	}
	if paste.note.as_deref().is_some_and(|note| !is_note_id(note)) {
		problems.push((String::from("note"), "must be a voice note's id, or null"));
	}
	if problems.is_empty() {
		Ok(paste)
	} else {
		Err(problems)
	}
}

/// Store `paste`, made in `week`, for `subject`, or nothing when the same is
/// held.
///
/// # Errors
/// [`RoundError::Rewritten`] for another paste at the same moment of the
/// week, which writes nothing; [`RoundError::Storage`] for any `sqlx`
/// failure.
pub async fn put_paste(conn: &mut SqliteConnection, subject: &str, week: &str, paste: &Paste, now: &str) -> Result<Change, RoundError> {
	let held = sqlx::query!(
		"SELECT text, note_id FROM rust_week_paste WHERE subject_id = ?1 AND week_id = ?2 AND at = ?3",
		subject,
		week,
		paste.at
	)
	.fetch_optional(&mut *conn)
	.await?;
	match held {
		Some(held) if (held.text.as_str(), held.note_id.as_deref()) == (paste.text.as_str(), paste.note.as_deref()) => Ok(Change::Unchanged),
		Some(_) => Err(RoundError::Rewritten),
		None => {
			sqlx::query!(
				"INSERT INTO rust_week_paste (subject_id, week_id, at, text, note_id, received_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
				subject,
				week,
				paste.at,
				paste.text,
				paste.note,
				now
			)
			.execute(&mut *conn)
			.await?;
			Ok(Change::Added)
		}
	}
}

/// `subject`'s pastes in `week`, in the order they were made: by the instant
/// each `at` names, whatever its offset, so read and sorted here rather than
/// by the stored text. A week's pastes are a handful.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn pastes(conn: &mut SqliteConnection, subject: &str, week: &str) -> Result<Vec<StoredPaste>, sqlx::Error> {
	let mut pastes = sqlx::query_as!(
		StoredPaste,
		"SELECT at, text, note_id AS note, received_at FROM rust_week_paste WHERE subject_id = ?1 AND week_id = ?2",
		subject,
		week
	)
	.fetch_all(&mut *conn)
	.await?;
	pastes.sort_by(|a, b| (crate::time_order_key(&a.at), &a.at).cmp(&(crate::time_order_key(&b.at), &b.at)));
	Ok(pastes)
}

#[cfg(test)]
mod tests {
	use super::{
		finalize, is_final, opening_takes, pastes, put_draft, put_paste, read_paste, read_sent, standing, take_refs, verdict_of, Decision, DraftChange, DraftError, Over, Sent,
	};
	use crate::week::read;
	use crate::{Change, RoundError};
	use serde_json::{json, Value};
	use sqlx::sqlite::SqlitePoolOptions;
	use sqlx::SqlitePool;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const B: &str = "subject-b";
	const NOW: &str = "2026-11-16T09:00:00.000Z";
	/// Home's clock at the week's deadline, 23:59 Pacific: the last moment
	/// a send is taken.
	const OPEN: &str = "2026-11-16T07:59:00.000Z";
	const DUE: &str = "2026-11-15T23:59:00-08:00";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		for subject in [A, B] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
		}
		pool
	}

	fn week() -> crate::week::Week {
		let ticket = |id: &str| json!({ "id": id, "program": "fn main() {}\n", "speakTo": ["why", "what if", "when"] });
		let body = json!({
			"schema": "some-ui.rust-week/1", "id": "2026-w46",
			"opens": "2026-11-09T00:00:00-08:00", "due": "2026-11-15T23:59:00-08:00",
			"tickets": [ticket("QM-311"), ticket("QM-312"), ticket("QM-313")],
		});
		read(body.to_string().as_bytes()).unwrap()
	}

	/// [`week`] with an opening of `questions` questions at `version`
	/// (paulgsc/some-ui#3269), as `id`.
	fn opening_week(id: &str, version: u32, questions: usize) -> crate::week::Week {
		let ticket = |id: &str| json!({ "id": id, "program": "fn main() {}\n", "speakTo": ["why", "what if", "when"] });
		let exchange = json!({ "ask": "Why?", "script": "paulgsc here." });
		let body = json!({
			"schema": "some-ui.rust-week/1", "id": id,
			"opens": "2026-11-09T00:00:00-08:00", "due": "2026-11-15T23:59:00-08:00",
			"opening": { "version": version, "exchanges": vec![exchange; questions] },
			"tickets": [ticket("QM-311"), ticket("QM-312"), ticket("QM-313")],
		});
		read(body.to_string().as_bytes()).unwrap()
	}

	fn sent_body(at: &str) -> Value {
		json!({
			"week": "2026-w46", "at": at,
			"answers": [
				{ "ticket": "QM-311", "take": "take-1", "recordedAt": "2026-11-12T20:00:00.000Z" },
				{ "ticket": "QM-313", "take": "take-3", "recordedAt": "2026-11-12T20:05:00.000Z" },
			],
			"passed": ["QM-312"],
		})
	}

	fn fields(problems: &[(String, &'static str)]) -> Vec<String> {
		let mut fields: Vec<String> = problems.iter().map(|(field, _)| field.clone()).collect();
		fields.sort();
		fields.dedup();
		fields
	}

	/// RR29 (paulgsc/some-ui#3257): a send may carry the decision at each
	/// fork, named `<week>:<ticket>:<n>:verdict`, an option by id, the
	/// owner's own, or the recommended by default; a phone from before it
	/// sends none, and reads as before.
	#[test]
	fn a_send_carries_each_forks_decision() {
		let week = week();
		let mut body = sent_body("2026-11-16T07:58:00.000Z");
		body["verdicts"] = json!([
			{ "ref": "2026-w46:QM-311:1:verdict", "decision": { "kind": "option", "option": "B" } },
			{ "ref": "2026-w46:QM-312:3:verdict", "decision": { "kind": "own" } },
			{ "ref": "2026-w46:QM-313:2:verdict", "decision": { "kind": "recommended-by-default" } },
		]);
		let sent = read_sent(body.to_string().as_bytes(), &week, OPEN).unwrap();
		assert_eq!(
			sent.verdicts.iter().map(|each| each.decision.clone()).collect::<Vec<_>>(),
			vec![Decision::Option { option: String::from("B") }, Decision::Own {}, Decision::RecommendedByDefault {}]
		);
		// Kept as sent, and read back the same.
		assert_eq!(serde_json::to_value(&sent).unwrap()["verdicts"], body["verdicts"]);
		let without = read_sent(sent_body("2026-11-16T07:58:00.000Z").to_string().as_bytes(), &week, OPEN).unwrap();
		assert!(without.verdicts.is_empty());
		assert!(serde_json::to_value(&without).unwrap().get("verdicts").is_none(), "none sent, none written");
	}

	/// Each refusal of a decision: a ref that names no fork of this week, one
	/// named twice, an option id that isn't a capital A to F, and a decision
	/// of no kind the phone makes.
	#[test]
	fn a_decision_names_a_fork_of_the_week_once() {
		let week = week();
		let refused = |verdicts: Value| {
			let mut body = sent_body("2026-11-16T07:58:00.000Z");
			body["verdicts"] = verdicts;
			read_sent(body.to_string().as_bytes(), &week, OPEN).map_err(|problems| fields(&problems))
		};
		let rbd = json!({ "kind": "recommended-by-default" });
		for of_ref in [
			"2026-w45:QM-311:1:verdict",
			"2026-w46:QM-999:1:verdict",
			"2026-w46:QM-311:0:verdict",
			"2026-w46:QM-311:4:verdict",
			"2026-w46:QM-311:01:verdict",
			"2026-w46:QM-311:1",
			"2026-w46:QM-311:verdict",
		] {
			assert_eq!(refused(json!([{ "ref": of_ref, "decision": rbd }])), Err(vec![String::from("verdicts[0].ref")]), "{of_ref}");
		}
		let twice = json!({ "ref": "2026-w46:QM-311:1:verdict", "decision": rbd });
		assert_eq!(refused(json!([twice, twice])), Err(vec![String::from("verdicts[1].ref")]));
		for option in ["G", "a", "AB", ""] {
			let picked = json!([{ "ref": "2026-w46:QM-311:1:verdict", "decision": { "kind": "option", "option": option } }]);
			assert_eq!(refused(picked), Err(vec![String::from("verdicts[0].decision.option")]), "{option}");
		}
		for decision in [json!({ "kind": "verdict" }), json!({ "kind": "own", "decision": "mine" }), json!({ "kind": "option" })] {
			assert_eq!(
				refused(json!([{ "ref": "2026-w46:QM-311:1:verdict", "decision": decision }])),
				Err(vec![String::from("body")])
			);
		}
		assert_eq!(verdict_of("2026-w46", "2026-w46:QM-311:2:verdict"), Some((String::from("QM-311"), 2)));
	}

	/// RR35 (paulgsc/some-ui#4057): a send keeps every hand-off of a
	/// ticket, each with its return, as sent; none counts as an answer, and
	/// a phone from before it sends none.
	#[test]
	fn a_send_keeps_every_hand_off() {
		let week = week();
		let mut body = sent_body("2026-11-16T07:58:00.000Z");
		body["handOffs"] = json!([
			{ "ticket": "QM-312", "purpose": "partner", "at": "2026-11-12T19:00:00.000Z",
				"cameBack": { "with": "chatgpt", "at": "2026-11-12T19:20:00.000Z" } },
			{ "ticket": "QM-312", "purpose": "partner", "at": "2026-11-12T19:30:00.000Z" },
			{ "ticket": "QM-311", "purpose": "partner", "at": "2026-11-12T19:00:00.000Z",
				"cameBack": { "with": "none", "at": "2026-11-16T07:58:00.000Z" } },
		]);
		let sent = read_sent(body.to_string().as_bytes(), &week, OPEN).unwrap();
		assert_eq!(sent.hand_offs.len(), 3);
		assert_eq!(serde_json::to_value(&sent).unwrap()["handOffs"], body["handOffs"], "kept as sent");
		let without = read_sent(sent_body("2026-11-16T07:58:00.000Z").to_string().as_bytes(), &week, OPEN).unwrap();
		assert!(serde_json::to_value(&without).unwrap().get("handOffs").is_none(), "none sent, none written");
		// A hand-off alone is no answer: a send of only hand-offs, every
		// ticket passed, is refused for having none.
		let mut alone = json!({ "week": "2026-w46", "at": "2026-11-16T07:58:00.000Z", "answers": [], "passed": ["QM-311", "QM-312", "QM-313"] });
		alone["handOffs"] = json!([{ "ticket": "QM-311", "purpose": "partner", "at": "2026-11-12T19:00:00.000Z" }]);
		assert_eq!(
			read_sent(alone.to_string().as_bytes(), &week, OPEN).map_err(|problems| fields(&problems)),
			Err(vec![String::from("answers")])
		);
	}

	/// Each refusal of a hand-off, by its field.
	#[test]
	fn a_hand_off_is_of_the_week_and_before_its_send() {
		let week = week();
		let refused = |hand_offs: Value| {
			let mut body = sent_body("2026-11-16T07:58:00.000Z");
			body["handOffs"] = hand_offs;
			read_sent(body.to_string().as_bytes(), &week, OPEN).map(|_| ()).map_err(|problems| fields(&problems))
		};
		let one = |ticket: &str, at: &str, came_back: Option<Value>| {
			let mut each = json!({ "ticket": ticket, "purpose": "partner", "at": at });
			if let Some(came_back) = came_back {
				each["cameBack"] = came_back;
			}
			each
		};
		let field = |name: &str| Err(vec![String::from(name)]);
		assert_eq!(refused(json!([one("QM-999", "2026-11-12T19:00:00.000Z", None)])), field("handOffs[0].ticket"));
		assert_eq!(refused(json!([one("QM-311", "yesterday", None)])), field("handOffs[0].at"));
		assert_eq!(refused(json!([one("QM-311", "2026-11-16T07:59:00.000Z", None)])), field("handOffs[0].at"), "after the send");
		// Twice at one moment, as an instant, whatever its offset.
		let first = one("QM-311", "2026-11-12T19:00:00.000Z", None);
		assert_eq!(refused(json!([first, one("QM-311", "2026-11-12T11:00:00-08:00", None)])), field("handOffs[1].at"));
		assert_eq!(refused(json!([first, one("QM-312", "2026-11-12T19:00:00.000Z", None)])), Ok(()), "another ticket");
		let back = |at: &str| Some(json!({ "with": "claude", "at": at }));
		assert_eq!(refused(json!([one("QM-311", "2026-11-12T19:00:00.000Z", back("soon"))])), field("handOffs[0].cameBack.at"));
		assert_eq!(
			refused(json!([one("QM-311", "2026-11-12T19:00:00.000Z", back("2026-11-12T18:59:00.000Z"))])),
			field("handOffs[0].cameBack.at"),
			"before it was handed off"
		);
		assert_eq!(
			refused(json!([one("QM-311", "2026-11-12T19:00:00.000Z", back("2026-11-16T07:59:00.000Z"))])),
			field("handOffs[0].cameBack.at"),
			"after the send"
		);
		assert_eq!(
			refused(json!([one("QM-311", "2026-11-12T19:00:00.000Z", back("2026-11-12T19:00:00.000Z"))])),
			Ok(()),
			"back at once"
		);
		for shape in [
			json!([{ "ticket": "QM-311", "purpose": "tutor", "at": "2026-11-12T19:00:00.000Z" }]),
			json!([{ "ticket": "QM-311", "at": "2026-11-12T19:00:00.000Z" }]),
			json!([{ "ticket": "QM-311", "purpose": "partner", "at": "2026-11-12T19:00:00.000Z", "model": "x" }]),
			json!([one(
				"QM-311",
				"2026-11-12T19:00:00.000Z",
				Some(json!({ "with": "copilot", "at": "2026-11-12T19:10:00.000Z" }))
			)]),
			json!([one(
				"QM-311",
				"2026-11-12T19:00:00.000Z",
				Some(json!({ "with": "claude", "at": "2026-11-12T19:10:00.000Z", "why": "x" }))
			)]),
		] {
			assert_eq!(refused(shape.clone()), field("body"), "{shape}");
		}
	}

	/// The deadline is the week's, offset and all: a Send a minute before it
	/// counts, a minute after does not, and one before the week opens or
	/// ahead of home's clock is no Send.
	#[test]
	fn a_week_is_sent_between_its_opening_and_its_deadline() {
		let week = week();
		assert!(
			read_sent(sent_body("2026-11-16T07:58:00.000Z").to_string().as_bytes(), &week, OPEN).is_ok(),
			"23:58 Pacific"
		);
		for at in ["2026-11-16T08:00:00.000Z", "2026-11-09T07:59:00.000Z", "2026-11-15T23:59:00-08:01"] {
			let mut body = sent_body(at);
			for answer in body["answers"].as_array_mut().unwrap() {
				answer["recordedAt"] = json!("2026-11-01T00:00:00.000Z");
			}
			let refused = read_sent(body.to_string().as_bytes(), &week, OPEN).unwrap_err();
			assert_eq!(fields(&refused), ["at"], "{at}");
		}
		let final_now = read_sent(sent_body("2026-11-15T20:00:00.000Z").to_string().as_bytes(), &week, NOW).unwrap_err();
		assert_eq!(fields(&final_now), ["week"], "home's clock past the deadline: the week is final, whenever it was pressed");
		let early_now = "2026-11-12T21:00:00.000Z";
		let refused = read_sent(sent_body("2026-11-12T21:10:00.000Z").to_string().as_bytes(), &week, early_now).unwrap_err();
		assert_eq!(fields(&refused), ["at"], "ahead of home's clock");
		assert!(
			read_sent(sent_body("2026-11-12T21:04:00.000Z").to_string().as_bytes(), &week, early_now).is_ok(),
			"a few minutes fast is fine"
		);
	}

	/// Every ticket of the week is answered or passed, once; at least one is
	/// answered; a take is a note id said before Send; nothing else is kept.
	#[test]
	fn a_week_sent_names_each_ticket_once_and_nothing_else() {
		let week = week();
		let at = "2026-11-15T20:00:00.000Z";
		let refused = |body: Value| fields(&read_sent(body.to_string().as_bytes(), &week, OPEN).unwrap_err());
		let mut missing = sent_body(at);
		missing["passed"] = json!([]);
		assert_eq!(refused(missing), ["passed"]);
		let mut twice = sent_body(at);
		twice["passed"] = json!(["QM-312", "QM-311"]);
		assert_eq!(refused(twice), ["passed"]);
		let mut stranger = sent_body(at);
		stranger["passed"] = json!(["QM-312", "QM-999"]);
		assert_eq!(refused(stranger), ["answers"]);
		let none = json!({ "week": "2026-w46", "at": at, "answers": [], "passed": ["QM-311", "QM-312", "QM-313"] });
		assert_eq!(refused(none), ["answers"]);
		let mut bad_take = sent_body(at);
		bad_take["answers"][0]["take"] = json!("a take/with a slash");
		bad_take["answers"][1]["recordedAt"] = json!("2026-11-15T21:00:00.000Z");
		assert_eq!(refused(bad_take), ["answers[0].take", "answers[1].recordedAt"]);
		let mut other_week = sent_body(at);
		other_week["week"] = json!("2026-w47");
		assert_eq!(refused(other_week), ["week"]);
		let mut extra = sent_body(at);
		extra["score"] = json!(3);
		assert_eq!(refused(extra), ["body"]);
		let mut extra_in_answer = sent_body(at);
		extra_in_answer["answers"][0]["words"] = json!("what I said");
		assert_eq!(refused(extra_in_answer), ["body"]);
	}

	/// paulgsc/some-ui#3269: a send may name the takes of the week's opening
	/// said that week, every take of a question (C783), under the week's
	/// opening version;
	/// they answer no ticket, and a send without them reads and keeps as it
	/// always did.
	#[test]
	fn a_send_names_its_weeks_opening_takes_under_the_weeks_version() {
		let (plain, week) = (week(), opening_week("2026-w46", 2, 2));
		let at = "2026-11-15T20:00:00.000Z";
		let take = |n: u8, version: u32| json!({ "n": n, "take": "take-opening", "recordedAt": "2026-11-12T19:00:00.000Z", "version": version, "ms": 24_000 });
		let old = read_sent(sent_body(at).to_string().as_bytes(), &week, OPEN).unwrap();
		assert!(old.opening.is_empty());
		assert_eq!(serde_json::to_value(&old).unwrap().get("opening"), None, "none sent, none written");
		let mut with_opening = sent_body(at);
		with_opening["opening"] = json!([take(2, 2)]);
		let kept = read_sent(with_opening.to_string().as_bytes(), &week, OPEN).unwrap();
		assert_eq!((kept.opening[0].n, kept.opening[0].version, kept.opening[0].ms), (2, 2, Some(24_000)));
		assert_eq!(serde_json::to_value(&kept).unwrap()["opening"], with_opening["opening"], "kept as sent");
		let mut no_ms = take(1, 2);
		no_ms.as_object_mut().unwrap().remove("ms");
		with_opening["opening"] = json!([no_ms]);
		assert_eq!(
			read_sent(with_opening.to_string().as_bytes(), &week, OPEN).unwrap().opening[0].ms,
			None,
			"a length the phone didn't measure"
		);

		let refused = |week: &crate::week::Week, opening: Value| {
			let mut body = sent_body(at);
			body["opening"] = opening;
			fields(&read_sent(body.to_string().as_bytes(), week, OPEN).unwrap_err())
		};
		assert_eq!(refused(&plain, json!([take(1, 2)])), ["opening[0].n"], "a week with no opening");
		assert_eq!(refused(&week, json!([take(3, 2)])), ["opening[0].n"], "a question the opening doesn't ask");
		assert_eq!(refused(&week, json!([take(0, 2)])), ["opening[0].n"]);
		let mut twice = sent_body(at);
		let mut later = take(1, 2);
		later["take"] = json!("take-opening-again");
		later["recordedAt"] = json!("2026-11-13T19:00:00.000Z");
		twice["opening"] = json!([take(1, 2), later]);
		assert_eq!(
			read_sent(twice.to_string().as_bytes(), &week, OPEN).unwrap().opening.len(),
			2,
			"every take of a question said this week is kept (C783)"
		);
		assert_eq!(refused(&week, json!([take(1, 1)])), ["opening[0].version"], "read under another version");
		let mut bad = take(1, 2);
		bad["take"] = json!("a take/with a slash");
		bad["recordedAt"] = json!("2026-11-15T21:00:00.000Z");
		assert_eq!(refused(&week, json!([bad])), ["opening[0].recordedAt", "opening[0].take"]);
		let mut extra = take(1, 2);
		extra["script"] = json!("hello");
		assert_eq!(refused(&week, json!([extra])), ["body"]);
		let mut fractional = take(1, 2);
		fractional["ms"] = json!(1.5);
		assert_eq!(refused(&week, json!([fractional])), ["body"], "whole milliseconds");
		let alone = json!({ "week": "2026-w46", "at": at, "answers": [], "passed": ["QM-311", "QM-312", "QM-313"], "opening": [take(1, 2)] });
		assert_eq!(
			fields(&read_sent(alone.to_string().as_bytes(), &week, OPEN).unwrap_err()),
			["answers"],
			"the opening answers no ticket"
		);
	}

	/// paulgsc/some-ui#3269, C736: an opening take's question is its `ref`'s,
	/// this week's `<week>:opening:<n>`, and one home does not hold yet is not
	/// refused.
	#[test]
	fn an_opening_take_names_what_it_was_said_for() {
		let week = opening_week("2026-w46", 1, 3);
		let mut body = sent_body("2026-11-15T20:00:00.000Z");
		body["opening"] = json!([
			{ "n": 2, "take": "second", "recordedAt": "2026-11-12T19:00:00.000Z", "version": 1 },
			{ "n": 3, "take": "later", "recordedAt": "2026-11-12T19:00:00.000Z", "version": 1 },
		]);
		let sent = read_sent(body.to_string().as_bytes(), &week, OPEN).unwrap();
		let fields = |held: &[(&str, Option<&str>)]| -> Vec<String> { take_refs(&sent, held).into_iter().map(|(field, _)| field).collect() };
		assert!(fields(&[("second", Some("2026-w46:opening:2"))]).is_empty(), "`later` not held yet");
		for of_ref in [
			Some("2026-w46:opening:1"),
			Some("2026-w45:opening:2"),
			Some("2026-w46:opening"),
			Some("2026-w46:QM-311"),
			None,
		] {
			assert_eq!(fields(&[("second", of_ref)]), ["opening[0].take"], "{of_ref:?}");
		}
	}

	/// paulgsc/some-ui#3269, C736: the takes a week's opening may play are
	/// those the sends of that week and every earlier one name under its
	/// version, newest first, each week's send read once, its final over a
	/// draft; a later week's, another version's and another subject's are
	/// not among them.
	#[tokio::test]
	async fn a_weeks_opening_takes_are_this_and_earlier_weeks_newest_first() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		let send = |id: &str, opening: Value| -> String {
			let mut body = sent_body("2026-11-01T00:00:00.000Z");
			body["week"] = json!(id);
			body["opening"] = opening;
			serde_json::from_value::<Sent>(body.clone()).unwrap();
			body.to_string()
		};
		let take = |n: u8, take: &str, recorded: &str, version: u32| json!({ "n": n, "take": take, "recordedAt": recorded, "version": version });
		for (subject, id, opening) in [
			(
				A,
				"2026-w44",
				json!([take(1, "w44-1", "2026-10-28T10:00:00.000Z", 1), take(2, "w44-2", "2026-10-28T10:05:00.000Z", 1)]),
			),
			(
				A,
				"2026-w45",
				// Recorded again the same week: both kept, the newer first (C783).
				json!([
					take(1, "w45-1", "2026-11-04T10:00:00.000Z", 1),
					take(2, "w45-2-v2", "2026-11-04T10:05:00.000Z", 2),
					take(1, "w45-1-again", "2026-11-04T10:10:00.000Z", 1)
				]),
			),
			(A, "2026-w47", json!([take(1, "w47-1", "2026-11-18T10:00:00.000Z", 1)])),
			(B, "2026-w46", json!([take(1, "b-1", "2026-11-12T10:00:00.000Z", 1)])),
		] {
			let table = if id == "2026-w44" { "rust_week_final" } else { "rust_week_draft" };
			// Safe: `table` is one of the two above.
			sqlx::query(sqlx::AssertSqlSafe(
				String::from("INSERT INTO ") + table + " (subject_id, week_id, sent_at, body, received_at) VALUES (?1, ?2, 'then', ?3, 'then')",
			))
			.bind(subject)
			.bind(id)
			.bind(send(id, opening))
			.execute(&mut *conn)
			.await
			.unwrap();
		}
		// w44 is final, and a draft beside it, were one ever there, is not read.
		sqlx::query("INSERT INTO rust_week_draft (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w44', 'then', ?2, 'then')")
			.bind(A)
			.bind(send("2026-w44", json!([take(1, "stray", "2026-11-14T10:00:00.000Z", 1)])))
			.execute(&mut *conn)
			.await
			.unwrap();
		let names = |takes: Vec<super::OpeningCandidate>| -> Vec<(String, String)> { takes.into_iter().map(|each| (each.week, each.take.take)).collect() };
		assert_eq!(
			names(opening_takes(&mut conn, A, "2026-w46", 1).await.unwrap()),
			[
				(String::from("2026-w45"), String::from("w45-1-again")),
				(String::from("2026-w45"), String::from("w45-1")),
				(String::from("2026-w44"), String::from("w44-2")),
				(String::from("2026-w44"), String::from("w44-1")),
			]
		);
		assert_eq!(
			names(opening_takes(&mut conn, A, "2026-w46", 2).await.unwrap()),
			[(String::from("2026-w45"), String::from("w45-2-v2"))]
		);
		assert_eq!(names(opening_takes(&mut conn, A, "2026-w44", 1).await.unwrap()).len(), 2, "a week's own send counts");
		assert!(opening_takes(&mut conn, A, "2026-w43", 1).await.unwrap().is_empty());
		// A send that no longer reads offers no take, and never breaks a later week.
		sqlx::query("INSERT INTO rust_week_final (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w43', 'then', '{\"old\": true}', 'then')")
			.bind(A)
			.execute(&mut *conn)
			.await
			.unwrap();
		assert_eq!(opening_takes(&mut conn, A, "2026-w46", 1).await.unwrap().len(), 4);
		assert_eq!(
			names(opening_takes(&mut conn, B, "2026-w47", 1).await.unwrap()),
			[(String::from("2026-w46"), String::from("b-1"))]
		);
	}

	/// RR24 (paulgsc/some-ui#3248): a ticket is answered whole, point by point
	/// or both, each at most once, and a point is one of the ticket's own,
	/// counted from 1. A send from before RR24, with no points, reads as it
	/// always did, and a point is kept as sent.
	#[test]
	fn a_ticket_is_answered_whole_or_point_by_point() {
		let week = week();
		let at = "2026-11-15T20:00:00.000Z";
		let answer = |ticket: &str, point: Option<u8>, take: &str| {
			let mut answer = json!({ "ticket": ticket, "take": take, "recordedAt": "2026-11-12T20:00:00.000Z" });
			if let Some(point) = point {
				answer["point"] = json!(point);
			}
			answer
		};
		let body = |answers: Vec<Value>, passed: &[&str]| json!({ "week": "2026-w46", "at": at, "answers": answers, "passed": passed });
		let read = |body: Value| read_sent(body.to_string().as_bytes(), &week, OPEN);
		let mixed = read(body(
			vec![
				answer("QM-311", None, "whole-1"),
				answer("QM-311", Some(2), "point-1-2"),
				answer("QM-313", Some(1), "point-3-1"),
				answer("QM-313", Some(3), "point-3-3"),
			],
			&["QM-312"],
		))
		.unwrap();
		assert_eq!(
			mixed.answers.iter().map(|each| (each.ticket.as_str(), each.point)).collect::<Vec<_>>(),
			[("QM-311", None), ("QM-311", Some(2)), ("QM-313", Some(1)), ("QM-313", Some(3)),]
		);
		let kept = serde_json::to_value(&mixed).unwrap();
		assert_eq!(kept["answers"][0].get("point"), None, "a take of the whole ticket keeps the old shape");
		assert_eq!(kept["answers"][1]["point"], json!(2));
		let refused = |body: Value| fields(&read(body).unwrap_err());
		assert_eq!(
			refused(body(vec![answer("QM-311", Some(2), "a"), answer("QM-311", Some(2), "b")], &["QM-312", "QM-313"])),
			["answers[1]"],
			"one take per point"
		);
		assert_eq!(
			refused(body(vec![answer("QM-311", None, "a"), answer("QM-311", None, "b")], &["QM-312", "QM-313"])),
			["answers[1]"],
			"one take for the whole ticket"
		);
		for point in [0, 4] {
			assert_eq!(
				refused(body(vec![answer("QM-311", Some(point), "a")], &["QM-312", "QM-313"])),
				["answers[0].point"],
				"point {point} of three"
			);
		}
		assert_eq!(
			refused(body(vec![answer("QM-311", Some(1), "a")], &["QM-311", "QM-312", "QM-313"])),
			["passed"],
			"answered and passed"
		);
	}

	/// RR24: an answer's ticket and point are its take's own `ref`; a take
	/// said for another ticket, another point, the whole ticket or another
	/// kind is refused, and one home does not hold yet is not.
	#[test]
	fn an_answer_names_what_its_take_was_said_for() {
		let week = week();
		let answer = |ticket: &str, point: Option<u8>, take: &str| {
			let mut answer = json!({ "ticket": ticket, "take": take, "recordedAt": "2026-11-12T20:00:00.000Z" });
			if let Some(point) = point {
				answer["point"] = json!(point);
			}
			answer
		};
		let sent = read_sent(
			json!({
				"week": "2026-w46", "at": "2026-11-15T20:00:00.000Z",
				"answers": [answer("QM-311", None, "whole"), answer("QM-312", Some(2), "point"), answer("QM-313", Some(1), "later")],
				"passed": [],
			})
			.to_string()
			.as_bytes(),
			&week,
			OPEN,
		)
		.unwrap();
		let fields = |held: &[(&str, Option<&str>)]| -> Vec<String> { take_refs(&sent, held).into_iter().map(|(field, _)| field).collect() };
		let matching = [("whole", Some("2026-w46:QM-311")), ("point", Some("2026-w46:QM-312:2"))];
		assert!(fields(&matching).is_empty(), "each take said for what its answer names; `later` not held yet");
		for (whole, point) in [
			(Some("2026-w46:QM-311:1"), Some("2026-w46:QM-312")),
			(Some("2026-w46:QM-312"), Some("2026-w46:QM-312:3")),
			(Some("2026-w45:QM-311"), Some("2026-w46:QM-311:2")),
			(None, None),
		] {
			assert_eq!(fields(&[("whole", whole), ("point", point)]), ["answers[0].take", "answers[1].take"], "{whole:?} {point:?}");
		}
	}

	/// Before the deadline a send replaces the draft when it is later, leaves
	/// it when it is earlier, and is the same send at the draft's moment only
	/// as the same value; each subject drafts its own.
	#[tokio::test]
	async fn a_later_send_replaces_the_draft() {
		let pool = pool().await;
		let week = week();
		let read = |at: &str| -> Sent { read_sent(sent_body(at).to_string().as_bytes(), &week, OPEN).unwrap() };
		let (first, later) = (read("2026-11-15T20:00:00.000Z"), read("2026-11-15T21:00:00.000Z"));
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(put_draft(&mut conn, A, &first, None, OPEN).await.unwrap(), (DraftChange::Added, first.clone()));
		assert_eq!(put_draft(&mut conn, A, &first, None, OPEN).await.unwrap(), (DraftChange::Unchanged, first.clone()));
		let reordered = r#"{ "passed": ["QM-312"],
			"answers": [ { "recordedAt": "2026-11-12T20:00:00.000Z", "take": "take-1", "ticket": "QM-311" },
			             { "take": "take-3", "ticket": "QM-313", "recordedAt": "2026-11-12T20:05:00.000Z" } ],
			"at": "2026-11-15T12:00:00.000-08:00", "week": "2026-w46" }"#;
		let respelled = read_sent(reordered.as_bytes(), &week, OPEN).unwrap();
		assert!(
			matches!(put_draft(&mut conn, A, &respelled, None, OPEN).await, Err(DraftError::Rewritten)),
			"the same instant written otherwise is another body at the draft's moment"
		);
		let reordered = reordered.replace("2026-11-15T12:00:00.000-08:00", "2026-11-15T20:00:00.000Z");
		let same = read_sent(reordered.as_bytes(), &week, OPEN).unwrap();
		assert_eq!(
			put_draft(&mut conn, A, &same, None, OPEN).await.unwrap().0,
			DraftChange::Unchanged,
			"the same value, not the same bytes"
		);
		let mut changed = first.clone();
		changed.answers[0].take = String::from("take-1-redo");
		assert!(matches!(put_draft(&mut conn, A, &changed, None, OPEN).await, Err(DraftError::Rewritten)));
		assert_eq!(put_draft(&mut conn, A, &later, None, OPEN).await.unwrap(), (DraftChange::Replaced, later.clone()));
		assert_eq!(
			put_draft(&mut conn, A, &first, None, OPEN).await.unwrap(),
			(DraftChange::Superseded, later.clone()),
			"a late retry"
		);
		let held = standing(&mut conn, A, "2026-w46").await.unwrap().unwrap();
		assert_eq!((held.sent, held.draft), (later.clone(), true));
		assert!(standing(&mut conn, B, "2026-w46").await.unwrap().is_none(), "another subject's draft is not there");
		assert_eq!(put_draft(&mut conn, B, &first, None, OPEN).await.unwrap().0, DraftChange::Added, "nor in the way");
	}

	/// A send that says which draft it was joined over replaces only that
	/// one, compared as an instant: over any other, or over none beside a
	/// draft, nothing is written and the draft that stands is answered whole
	/// (paulgsc/server#1653). The draft being this very send already is
	/// `unchanged`, whichever draft it was joined over.
	#[tokio::test]
	async fn a_send_joined_over_another_draft_writes_nothing() {
		let pool = pool().await;
		let week = week();
		let read = |at: &str| -> Sent { read_sent(sent_body(at).to_string().as_bytes(), &week, OPEN).unwrap() };
		let over = |text: &str| -> Option<Over> { Some(Over::named(text).unwrap()) };
		let (first, second, third) = (read("2026-11-15T20:00:00.000Z"), read("2026-11-15T21:00:00.000Z"), read("2026-11-15T22:00:00.000Z"));
		let mut conn = pool.acquire().await.unwrap();
		assert!(
			matches!(put_draft(&mut conn, A, &first, over(&second.at), OPEN).await, Err(DraftError::Moved(None))),
			"over a draft home does not hold"
		);
		assert!(standing(&mut conn, A, "2026-w46").await.unwrap().is_none(), "nothing was written");
		assert_eq!(put_draft(&mut conn, A, &first, over("none"), OPEN).await.unwrap(), (DraftChange::Added, first.clone()));
		assert_eq!(
			put_draft(&mut conn, A, &first, over("none"), OPEN).await.unwrap(),
			(DraftChange::Unchanged, first.clone()),
			"its first answer was lost"
		);
		assert_eq!(
			put_draft(&mut conn, A, &second, over("2026-11-15T12:00:00-08:00"), OPEN).await.unwrap(),
			(DraftChange::Replaced, second.clone()),
			"the first draft's moment, written otherwise"
		);
		let mut other = second.clone();
		other.answers[0].take = String::from("take-1-redo");
		let moved = [(&third, "none"), (&third, first.at.as_str()), (&first, first.at.as_str()), (&other, first.at.as_str())];
		for (sent, joined) in moved {
			let refused = put_draft(&mut conn, A, sent, over(joined), OPEN).await;
			assert!(
				matches!(&refused, Err(DraftError::Moved(Some(stands))) if **stands == second),
				"{} over {joined}: {refused:?}",
				sent.at
			);
			let held = standing(&mut conn, A, "2026-w46").await.unwrap().unwrap();
			assert_eq!((held.sent, held.draft), (second.clone(), true), "nothing was written");
		}
		assert!(
			matches!(put_draft(&mut conn, A, &other, over(&second.at), OPEN).await, Err(DraftError::Rewritten)),
			"over the draft that stands, the rules are as without it"
		);
		assert_eq!(
			put_draft(&mut conn, A, &first, over(&second.at), OPEN).await.unwrap(),
			(DraftChange::Superseded, second.clone())
		);
		assert_eq!(put_draft(&mut conn, A, &third, over(&second.at), OPEN).await.unwrap().0, DraftChange::Replaced);
		assert_eq!(
			put_draft(&mut conn, B, &first, over("none"), OPEN).await.unwrap().0,
			DraftChange::Added,
			"B's drafts are B's"
		);
		for unread in ["", "None", "2026-11-15", "null"] {
			assert!(Over::named(unread).is_err(), "{unread}");
		}
	}

	/// The draft standing at the deadline is the final, written once and the
	/// same whenever home first reads the week after it; before the deadline
	/// nothing is final, and a week with no draft has no final.
	#[tokio::test]
	async fn the_draft_standing_at_the_deadline_is_final() {
		let pool = pool().await;
		let week = week();
		let mut conn = pool.acquire().await.unwrap();
		let sent = read_sent(sent_body("2026-11-15T21:00:00.000Z").to_string().as_bytes(), &week, OPEN).unwrap();
		put_draft(&mut conn, A, &sent, None, OPEN).await.unwrap();
		assert!(!finalize(&mut conn, A, "2026-w46", DUE, OPEN).await.unwrap(), "not before the deadline");
		assert!(!is_final(&mut conn, A, "2026-w46").await.unwrap());
		assert!(standing(&mut conn, A, "2026-w46").await.unwrap().unwrap().draft);
		assert!(finalize(&mut conn, A, "2026-w46", DUE, NOW).await.unwrap());
		let held = standing(&mut conn, A, "2026-w46").await.unwrap().unwrap();
		assert_eq!((&held.sent, held.draft), (&sent, false));
		assert!(is_final(&mut conn, A, "2026-w46").await.unwrap());
		assert!(!is_final(&mut conn, B, "2026-w46").await.unwrap(), "another subject's week is its own");
		let drafts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rust_week_draft").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(drafts, 0, "the draft went with the transaction that made it final");
		// Were a draft ever beside the final, the final is what stands.
		let other = read_sent(sent_body("2026-11-15T22:00:00.000Z").to_string().as_bytes(), &week, OPEN).unwrap();
		put_draft(&mut conn, A, &other, None, OPEN).await.unwrap();
		assert_eq!(standing(&mut conn, A, "2026-w46").await.unwrap().unwrap(), held);
		sqlx::query("DELETE FROM rust_week_draft").execute(&mut *conn).await.unwrap();
		assert!(!finalize(&mut conn, A, "2026-w46", DUE, "2026-12-01T00:00:00Z").await.unwrap(), "once");
		assert_eq!(standing(&mut conn, A, "2026-w46").await.unwrap().unwrap(), held);
		assert!(!finalize(&mut conn, B, "2026-w46", DUE, NOW).await.unwrap(), "nothing sent: no final");
		assert!(standing(&mut conn, B, "2026-w46").await.unwrap().is_none());
	}

	/// RR14's rows are left as they were, and each is its week's standing
	/// draft after the migration: a later send replaces the copy, never the
	/// row.
	#[tokio::test]
	async fn a_week_rr14_kept_is_its_first_draft_and_stays_as_it_was() {
		const RR22: i64 = 20_261_110_000_100;
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		let ups = || MIGRATOR.iter().filter(|migration| migration.migration_type.is_up_migration());
		for migration in ups().filter(|migration| migration.version < RR22) {
			sqlx::raw_sql(migration.sql.clone()).execute(&pool).await.unwrap();
		}
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		// As RR14's put_sent stored it: the struct's own order, no spaces.
		let held = r#"{"week":"2026-w46","at":"2026-11-15T20:00:00.000Z","answers":[{"ticket":"QM-311","take":"take-1","recordedAt":"2026-11-12T20:00:00.000Z"},{"ticket":"QM-313","take":"take-3","recordedAt":"2026-11-12T20:05:00.000Z"}],"passed":["QM-312"]}"#;
		sqlx::query(
			"INSERT INTO rust_week_sent (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w46', '2026-11-15T20:00:00.000Z', ?2, '2026-11-15T20:00:01.000Z')",
		)
		.bind(A)
		.bind(held)
		.execute(&pool)
		.await
		.unwrap();
		for migration in ups().filter(|migration| migration.version >= RR22) {
			sqlx::raw_sql(migration.sql.clone()).execute(&pool).await.unwrap();
		}
		let week = week();
		let mut conn = pool.acquire().await.unwrap();
		let draft = standing(&mut conn, A, "2026-w46").await.unwrap().unwrap();
		assert_eq!((draft.text.as_str(), draft.draft, draft.received_at.as_str()), (held, true, "2026-11-15T20:00:01.000Z"));
		let again = read_sent(serde_json::from_str::<Value>(held).unwrap().to_string().as_bytes(), &week, OPEN).unwrap();
		assert_eq!(
			put_draft(&mut conn, A, &again, None, OPEN).await.unwrap().0,
			DraftChange::Unchanged,
			"the phone re-sending it"
		);
		let later = read_sent(sent_body("2026-11-15T21:00:00.000Z").to_string().as_bytes(), &week, OPEN).unwrap();
		assert_eq!(put_draft(&mut conn, A, &later, None, OPEN).await.unwrap().0, DraftChange::Replaced);
		let archive: (String, String) = sqlx::query_as("SELECT sent_at, body FROM rust_week_sent WHERE subject_id = ?1")
			.bind(A)
			.fetch_one(&mut *conn)
			.await
			.unwrap();
		assert_eq!(archive, (String::from("2026-11-15T20:00:00.000Z"), String::from(held)), "RR14's row as it was");
	}

	/// A paste is kept once per moment of its week, for any moment; a
	/// different one at the same moment is refused.
	#[tokio::test]
	async fn a_paste_is_kept_once_and_read_back_in_order() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		let body = |at: &str, text: &str| json!({ "at": at, "text": text, "note": null }).to_string();
		let late = read_paste(body("2026-11-16T08:30:00.000Z", "error[E0502]").as_bytes(), "2026-11-16T08:30:00.000Z", NOW).unwrap();
		let early = read_paste(body("2026-11-10T08:30:00.000Z", "error[E0499]").as_bytes(), "2026-11-10T08:30:00.000Z", NOW).unwrap();
		assert_eq!(
			put_paste(&mut conn, A, "2026-w46", &late, NOW).await.unwrap(),
			Change::Added,
			"a paste after the deadline is kept"
		);
		assert_eq!(put_paste(&mut conn, A, "2026-w46", &early, NOW).await.unwrap(), Change::Added);
		assert_eq!(put_paste(&mut conn, A, "2026-w46", &early, NOW).await.unwrap(), Change::Unchanged);
		let mut changed = early.clone();
		changed.note = Some(String::from("2026-w46:PASTE:2026-11-10T08:30:00.000Z"));
		assert!(matches!(put_paste(&mut conn, A, "2026-w46", &changed, NOW).await, Err(RoundError::Rewritten)));
		let held: Vec<String> = pastes(&mut conn, A, "2026-w46").await.unwrap().into_iter().map(|paste| paste.text).collect();
		assert_eq!(held, ["error[E0499]", "error[E0502]"]);
		// 10:00 at +02:00 is 08:00 UTC: before 09:00Z, though its text sorts after.
		let offset = read_paste(body("2026-11-11T10:00:00+02:00", "east").as_bytes(), "2026-11-11T10:00:00+02:00", NOW).unwrap();
		let utc = read_paste(body("2026-11-11T09:00:00Z", "utc").as_bytes(), "2026-11-11T09:00:00Z", NOW).unwrap();
		put_paste(&mut conn, B, "2026-w47", &utc, NOW).await.unwrap();
		put_paste(&mut conn, B, "2026-w47", &offset, NOW).await.unwrap();
		let held: Vec<String> = pastes(&mut conn, B, "2026-w47").await.unwrap().into_iter().map(|paste| paste.text).collect();
		assert_eq!(held, ["east", "utc"], "in time, not by text");
		assert!(pastes(&mut conn, B, "2026-w46").await.unwrap().is_empty());
	}

	#[test]
	fn a_paste_names_its_moment_and_holds_text() {
		let check = |body: Value, at: &str| read_paste(body.to_string().as_bytes(), at, NOW).map_err(|problems| fields(&problems));
		let at = "2026-11-10T08:30:00.000Z";
		assert_eq!(check(json!({ "at": at, "text": "", "note": null }), at).unwrap_err(), ["text"]);
		assert_eq!(check(json!({ "at": at, "text": "x".repeat(20_001), "note": null }), at).unwrap_err(), ["text"]);
		assert!(check(json!({ "at": at, "text": "é".repeat(20_000), "note": null }), at).is_ok(), "counted in characters");
		assert_eq!(check(json!({ "at": at, "text": "e", "note": "no spaces allowed" }), at).unwrap_err(), ["note"]);
		assert_eq!(check(json!({ "at": at, "text": "e", "note": null }), "2026-11-10T08:31:00.000Z").unwrap_err(), ["at"]);
		assert_eq!(check(json!({ "at": at, "text": "e", "note": null, "week": "2026-w46" }), at).unwrap_err(), ["body"]);
	}

	/// No row is ever updated, and none deleted while its account stands;
	/// the account takes them all.
	#[tokio::test]
	async fn the_record_refuses_an_update_and_a_delete_and_leaves_with_the_account() {
		let pool = pool().await;
		let week = week();
		let mut conn = pool.acquire().await.unwrap();
		let first = read_sent(sent_body("2026-11-15T20:00:00.000Z").to_string().as_bytes(), &week, OPEN).unwrap();
		put_draft(&mut conn, A, &first, None, OPEN).await.unwrap();
		assert!(finalize(&mut conn, A, "2026-w46", DUE, NOW).await.unwrap());
		let other = read_sent(sent_body("2026-11-15T20:00:00.000Z").to_string().as_bytes(), &week, OPEN).unwrap();
		// A draft beside the final, as no send could make one: a row to see
		// leave with the account.
		put_draft(&mut conn, A, &other, None, OPEN).await.unwrap();
		sqlx::query("INSERT INTO rust_week_sent (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w45', 'then', '{}', 'then')")
			.bind(A)
			.execute(&mut *conn)
			.await
			.unwrap();
		let paste = read_paste(json!({ "at": NOW, "text": "e", "note": null }).to_string().as_bytes(), NOW, NOW).unwrap();
		put_paste(&mut conn, A, "2026-w46", &paste, NOW).await.unwrap();
		for statement in [
			"UPDATE rust_week_sent SET sent_at = 'x'",
			"DELETE FROM rust_week_sent",
			"UPDATE rust_week_final SET sent_at = 'x'",
			"DELETE FROM rust_week_final",
			"UPDATE rust_week_paste SET text = 'x'",
			"DELETE FROM rust_week_paste",
		] {
			assert!(sqlx::query(statement).execute(&mut *conn).await.is_err(), "{statement}");
		}
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&mut *conn).await.unwrap();
		for table in ["rust_week_sent", "rust_week_draft", "rust_week_final", "rust_week_paste"] {
			// Safe: `table` is from the list above.
			let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(String::from("SELECT COUNT(*) FROM ") + table))
				.fetch_one(&mut *conn)
				.await
				.unwrap();
			assert_eq!(left, 0, "{table}");
		}
	}
}
