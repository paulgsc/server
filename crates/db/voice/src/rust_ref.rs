//! What a Rust Rounds note was said for, parsed once from its `ref`.
//!
//! [`RustRef`] is the one reading of an [`Of::RustRound`](crate::Of::RustRound)
//! note's `ref`: the store takes a note only when it parses, and every
//! reader reads it as this. A week's record ([`week_takes`](crate::week_takes))
//! and the take library ([`about`](crate::about)) match every form, so one
//! added here does not compile until both say what it is there; an ask
//! (`drama_prompt_repo::is_ask_ref`) names only the form its kind takes.

use crate::{instant, is_note_id};
use rust_round_repo::{
	round::is_slug,
	week::{is_ticket_key, is_week_id},
};

/// The second part of an opening answer's `ref`.
const OPENING: &str = "opening";
/// The second part of a pasted error's `ref`.
const PASTE: &str = "PASTE";
/// The second part of a focus take's `ref`.
const FOCUS: &str = "FOCUS";
/// The last part of a friction take's `ref`.
const FRICTION: &str = "friction";
/// The third part of a reflection's `ref`.
const READING: &str = "reading";

/// The steps of a ticket's flow friction may be said at (RR33): reading
/// it, its academy, and speaking to it. The phone's routine reads `step` as
/// this same closed set.
pub const FRICTION_STEPS: [&str; 3] = ["read", "academy", "voice"];

/// What a Rust Rounds `ref` names: a card of a round, or a ticket, point,
/// friction, reflection, paste, focus or opening question of a week.
///
/// A week is as a week has its id (`rust_round_repo::week::is_week_id`), a
/// ticket as it has its keys (`is_ticket_key`), and an `at` an instant in
/// UTC to the millisecond, the one form the phone writes. A ticket's key
/// holds a capital and a slug never does, and `PASTE` and `FOCUS` are
/// neither, so no `ref` reads as two of these. Every form also sits within
/// the rule every `ref` meets, which [`describe`](crate::describe) checks.
///
/// Shape only: whether the week has that ticket, point or reading is not
/// read here. Only a [`Self::Ticket`], a [`Self::Point`] and a
/// [`Self::Opening`] are answers: a send naming a take of any other is
/// refused (`rust_round_repo::sent::take_refs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RustRef<'a> {
	/// `<round>:<card>`, or `<round>:<card>:<note>` on a refine card, `note`
	/// the earlier note's id (which may itself hold `:`): a refine's new take
	/// names the note it refines, so the pair is home's record. The round
	/// and card are ids as a round has them
	/// (`rust_round_repo::round::is_slug`). A round named like a week with a
	/// card named `opening` is refused, so none reads as an opening answer.
	Card { round: &'a str, card: &'a str, note: Option<&'a str> },
	/// `<week>:<ticket>`, like `2026-w46:QM-311`: the whole ticket (RR13,
	/// paulgsc/some-ui#2688).
	Ticket { week: &'a str, ticket: &'a str },
	/// `<week>:<ticket>:<n>`, like `2026-w46:QM-311:2`: the ticket's second
	/// speak-to point (RR24, paulgsc/some-ui#3248), from 1 to 99 with no
	/// leading zero. Read from the `ref`, never from what was said; a week
	/// caps a ticket's points, which its send checks.
	Point { week: &'a str, ticket: &'a str, point: u8 },
	/// `<week>:<ticket>:<step>:friction`, like
	/// `2026-w46:QM-311:academy:friction`: what is in the way at that step of
	/// the ticket's flow, one of [`FRICTION_STEPS`] (RR33,
	/// paulgsc/some-ui#4055, C2551). Several takes may share one, each its own
	/// note.
	Friction { week: &'a str, ticket: &'a str, step: &'static str },
	/// `<week>:<ticket>:reading:<n>:<at>`, like
	/// `2027-w02:RR-101:reading:2:2027-01-12T17:04:00.000Z`: a reflection said
	/// on a reading (RR40, paulgsc/some-ui#4156), the reading's place in its
	/// ticket, counted as a point is, and when the take was started, which
	/// makes each reflection its own.
	Reflection { week: &'a str, ticket: &'a str, reading: u8, at: &'a str },
	/// `<week>:opening:<n>`, like `2026-w47:opening:2`, n from 1 to 3: an
	/// answer to a week's opening question, in the week it was said
	/// (paulgsc/some-ui#3269, C736).
	Opening { week: &'a str, question: u8 },
	/// `<week>:PASTE:<at>`, like `2026-w46:PASTE:2026-11-09T17:04:00.000Z`: an
	/// error pasted from the owner's own code, the week it was pasted in and
	/// when (RR13, paulgsc/some-ui#2504).
	Paste { week: &'a str, at: &'a str },
	/// `<week>:FOCUS:<at>`, like `2026-w46:FOCUS:2026-11-09T17:04:00.000Z`:
	/// what to focus on next, and the moment the phone names it by (RR34,
	/// paulgsc/some-ui#4056).
	Focus { week: &'a str, at: &'a str },
}

impl<'a> RustRef<'a> {
	/// What `of_ref` names, or `None` when it is no Rust Rounds `ref`.
	#[must_use]
	pub fn parse(of_ref: &'a str) -> Option<Self> {
		let (first, rest) = of_ref.split_once(':')?;
		let (second, rest) = rest.split_once(':').map_or((rest, None), |(second, rest)| (second, Some(rest)));
		let week = is_week_id(first).then_some(first);
		match (week, second, rest) {
			(Some(week), PASTE, Some(at)) => is_moment(at).then_some(Self::Paste { week, at }),
			(Some(week), FOCUS, Some(at)) => is_moment(at).then_some(Self::Focus { week, at }),
			(Some(week), OPENING, Some(n)) => number(n).filter(|n| *n <= 3).map(|question| Self::Opening { week, question }),
			(Some(_), PASTE | FOCUS | OPENING, None) => None,
			(Some(week), ticket, rest) if is_ticket_key(ticket) => Self::of_ticket(week, ticket, rest),
			(_, card, note) => (is_slug(first) && is_slug(card) && note.is_none_or(is_note_id)).then_some(Self::Card { round: first, card, note }),
		}
	}

	/// What `rest`, the part after `ticket`, names of it.
	fn of_ticket(week: &'a str, ticket: &'a str, rest: Option<&'a str>) -> Option<Self> {
		let Some(rest) = rest else {
			return Some(Self::Ticket { week, ticket });
		};
		match rest.split_once(':') {
			None => number(rest).map(|point| Self::Point { week, ticket, point }),
			Some((step, FRICTION)) => FRICTION_STEPS.into_iter().find(|known| *known == step).map(|step| Self::Friction { week, ticket, step }),
			Some((READING, said)) => {
				let (n, at) = said.split_once(':')?;
				let reading = number(n)?;
				is_moment(at).then_some(Self::Reflection { week, ticket, reading, at })
			}
			Some(_) => None,
		}
	}
}

/// Whether `at` is an instant in the one form a `ref` writes it.
fn is_moment(at: &str) -> bool {
	instant(at).as_deref() == Some(at)
}

/// A place counted from 1, as a `ref` writes it: 1 to 99, no leading zero.
fn number(part: &str) -> Option<u8> {
	if part.is_empty() || part.len() > 2 || part.starts_with('0') {
		return None;
	}
	part.bytes().try_fold(0_u8, |n, byte| byte.is_ascii_digit().then(|| n * 10 + (byte - b'0')))
}

#[cfg(test)]
mod tests {
	use super::RustRef;

	/// Each form reads as what it names, whole.
	#[test]
	fn a_ref_reads_as_what_it_names() {
		let (week, ticket, at) = ("2026-w46", "QM-311", "2026-11-09T17:04:00.000Z");
		let card = |round, card, note| RustRef::Card { round, card, note };
		for (of_ref, named) in [
			("indexing-01:a", card("indexing-01", "a", None)),
			("r:c:note:with:colons", card("r", "c", Some("note:with:colons"))),
			("2026-w46:about-you", card("2026-w46", "about-you", None)),
			("2026-w46:QM-311", RustRef::Ticket { week, ticket }),
			("2026-w46:QM-311:1", RustRef::Point { week, ticket, point: 1 }),
			("2026-w46:QM-311:99", RustRef::Point { week, ticket, point: 99 }),
			("2026-w46:QM-311:read:friction", RustRef::Friction { week, ticket, step: "read" }),
			("2026-w46:QM-311:academy:friction", RustRef::Friction { week, ticket, step: "academy" }),
			("2026-w46:QM-311:voice:friction", RustRef::Friction { week, ticket, step: "voice" }),
			("2026-w46:QM-311:reading:12:2026-11-09T17:04:00.000Z", RustRef::Reflection { week, ticket, reading: 12, at }),
			("2026-w46:opening:3", RustRef::Opening { week, question: 3 }),
			("2026-w46:PASTE:2026-11-09T17:04:00.000Z", RustRef::Paste { week, at }),
			("2026-w46:FOCUS:2026-11-09T17:04:00.000Z", RustRef::Focus { week, at }),
		] {
			assert_eq!(RustRef::parse(of_ref), Some(named), "{of_ref}");
		}
	}
}
