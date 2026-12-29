//! What home reads of a week of Rust Rounds: the least it needs to keep it
//! and to record its Rust programs (paulgsc/some-ui#2687, RR12; `/2`: #3249
//! RR25, #3257 RR29).
//!
//! The format is paulgsc/some-ui's `some-ui.rust-week/1` and `/2`
//! (`packages/ui/rust-rounds/src/lib/formats/week.ts`, RR11), and the
//! routine holds a week to all of it (`readWeek`) before it puts one in the
//! mailbox, as `rust-week-<id>.json` in `brief` ([`MAILBOX_PREFIX`]), and a
//! revision of it as `rust-week-<id>-r<N>.json` ([`parse_name`], RR34). Home
//! checks only:
//!
//! - its size ([`WEEK_CEILING`] for `/1`, [`WEEK_V2_CEILING`] for `/2`), its
//!   encoding and that it is one JSON object;
//! - its `schema` tag, [`WEEK_SCHEMA`] or [`WEEK_SCHEMA_V2`];
//! - its `id`, the ISO week it opens (`2026-w46`), which names it for good;
//! - its tickets' ids and every ticket's `program`, the bytes it records when
//!   they are Rust;
//! - in a `/2` week, the `language` of a ticket's `program` and of an
//!   exercise's `starter` ([`Language`], paulgsc/some-ui#4475): Rust when it
//!   says none. A program in another language is still required, kept and
//!   served, and home never records it;
//! - how many speak-to points each ticket has (RR24, paulgsc/some-ui#3248),
//!   so a take of one point can be checked against them: `speakTo`'s length
//!   in a `/1` week, `forks`' in a `/2` week, where fork n is point n
//!   ([`points_field`]). The points' words are never read here;
//! - in a `/2` week, each ticket's `academy`: 1 to [`ACADEMY_MAX`] items,
//!   each item's `kind` ([`AcademyKind`], RR38 paulgsc/some-ui#4060, C2551),
//!   and each exercise's `starter`, which it records too when it is Rust,
//!   under [`academy_key`] (`TB-101/academy/1`), by the item's place among
//!   all the academy's items;
//! - its `opening`, when it carries one (paulgsc/some-ui#3269, C736): the
//!   standing set's `version` and how many questions it asks, 1 to
//!   [`OPENING_MOST`], so a take of an answer can be checked against them
//!   and the week's record can name the newest take of each. The questions'
//!   and answers' words are never read here;
//! - its `opens` and `due`, when they are RFC 3339 instants, for the week's
//!   record (RR14, paulgsc/some-ui#2689). A week without them is still kept
//!   and recorded, and has no record.
//!
//! Anything else (the company, the story, the speak-to points' words or
//! forks, an exercise's prose and `expect`, the tutor's guess) is kept as it
//! came and never read here. A `/1` week reads exactly as it did before `/2`:
//! an `academy` or a `language` on one of its tickets is not read.

use crate::round::Problem;
use serde_json::Value;

/// The first format's tag.
pub const WEEK_SCHEMA: &str = "some-ui.rust-week/1";

/// The format with forks and an academy (RR25, RR29).
pub const WEEK_SCHEMA_V2: &str = "some-ui.rust-week/2";

/// The most bytes a `/1` week may hold: a round's ceiling.
///
/// A week is two to four tickets, each program at most 25 lines of 40
/// columns, and their prose: a few KiB, so each program fits the runner's
/// request with room.
pub const WEEK_CEILING: usize = crate::round::ROUND_CEILING;

/// The most bytes a `/2` week may hold: 128 KiB.
///
/// The most a `/2` week can need, as the format bounds it: 4 tickets of 8
/// exercises is 32 starters, each a whole `main.rs` of about 1.5 KB, so
/// 32 × 1.5 KB = 48 KB, about 56 KB once JSON escapes its newlines and
/// quotes (≈ +15%). Each exercise's prose (title, why, tries, clarity,
/// keywords, tests, expect) is about 1 KB more: 32 KB. Each ticket's forks
/// (up to 6 questions of 2 to 6 options, each a decision, its case and the
/// model it rests on), program and spec are about 4 KB: 16 KB. A TypeScript
/// ticket's `ran` (paulgsc/some-ui#4475) is up to 4 KiB of output, and its
/// diagnostics: about 16 KB for four, before the diagnostics. The week's own
/// prose (company, story, SLA, references) is about 2 KB. In all
/// 56 + 32 + 16 + 16 + 2 = 122 KB and those diagnostics, against 128 KiB;
/// some-ui refuses a week past it before putting one in the mailbox. The
/// sample `/2` week, Tallowbrook (3 tickets, 5 exercises), is 11.5 KB.
///
/// A week revised to fold a focus in (RR34, [`parse_name`]) may hold up to 6
/// tickets, a cap on their count, not a promise that 6 full tickets fit:
/// 6 tickets of 8 exercises is about 84 + 48 + 24 + 24 + 2 = 182 KB, past this
/// ceiling, which stays (the coordinator, 2026-12-21; raising it is the
/// owner's call). The routine's `fold` refuses to put a revision past it
/// (paulgsc/some-ui C700) and says the week is full. One that reaches home
/// anyway does not read, so it is kept and the week stands as the revision
/// before it (`mailbox_repo::current_revisions`).
///
/// Each Rust program a week holds still goes to the runner alone, one request
/// each, under the runner's own `REQUEST_CEILING` (64 KiB,
/// `rust_rounds_wire::protocol`), which this does not change: a starter
/// past it is kept, and recorded as `refused`, `too-large`, as any program
/// is. The mailbox takes up to 1 MiB a file (`MAILBOX_BODY_CEILING`).
pub const WEEK_V2_CEILING: usize = 128 * 1024;

/// The most items a ticket's academy holds, as the format bounds it.
pub const ACADEMY_MAX: usize = 8;

/// What an academy item is, by its `kind` (RR38, paulgsc/some-ui#4060,
/// C2551 item 5): one family of items, of which only an exercise holds a
/// program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcademyKind {
	/// An exercise, with no `kind` (as every item was before RR38) or
	/// `"starter"`: it must hold its `starter`, which home records when it
	/// is Rust ([`Language`]).
	Starter,
	/// `"tour"` or `"whatIf"`: prose and a patch the phone shows. It holds
	/// no starter, and home records nothing of it.
	Shown,
}

impl AcademyKind {
	/// The kind `item` says it is, or `None` for any `kind` but those.
	fn of(item: &Value) -> Option<Self> {
		match item.get("kind") {
			None => Some(Self::Starter),
			Some(Value::String(kind)) => match kind.as_str() {
				"starter" => Some(Self::Starter),
				"tour" | "whatIf" => Some(Self::Shown),
				_ => None,
			},
			Some(_) => None,
		}
	}
}

/// What a ticket's `program` or an exercise's `starter` is written in, by the
/// `language` beside it in a `/2` week (paulgsc/some-ui#4475).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
	/// No `language` (as every program was before) or `"rust"`: home records it.
	Rust,
	/// `"typescript"`: kept and served as the week holds it, never recorded.
	TypeScript,
}

impl Language {
	/// The language `holder` (a ticket or an academy item) says its program
	/// is in, or `None` for any `language` but those.
	fn of(holder: &Value) -> Option<Self> {
		match holder.get("language") {
			None => Some(Self::Rust),
			Some(Value::String(language)) => match language.as_str() {
				"rust" => Some(Self::Rust),
				// Keep this arm spelled as it is, in this file: paulgsc/some-ui's
				// Monday run looks for its text at the commit home runs to learn
				// that home takes TypeScript, and writes Rust weeks without it.
				"typescript" => Some(Self::TypeScript),
				_ => None,
			},
			Some(_) => None,
		}
	}

	/// Whether home queues a program in this language for the recorder, and
	/// so may hold runs of it: only Rust, the one language the runner takes.
	#[must_use]
	pub const fn is_recorded(self) -> bool {
		match self {
			Self::Rust => true,
			Self::TypeScript => false,
		}
	}
}

/// The most questions a week's opening asks (paulgsc/some-ui
/// `CONVERSATION_MOST`, C738).
pub const OPENING_MOST: u8 = 3;

/// What home reads of a week's opening (paulgsc/some-ui#3269): the standing
/// set's version and how many questions it asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpeningSet {
	/// The set's version, from 1: a take recorded under one version answers
	/// that version's words, and plays only in a week of the same version.
	pub version: u32,
	/// How many questions it asks, 1 to [`OPENING_MOST`].
	pub questions: u8,
}

/// One ticket's program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketProgram {
	/// The ticket's key, like `QM-311`.
	pub ticket: String,
	/// What `source` is written in.
	pub language: Language,
	/// The program (`main.rs`, for Rust), exactly.
	pub source: String,
	/// How many speak-to points the ticket has; 0 when it lists none, so no
	/// take of a point can name one of its points.
	pub points: usize,
}

/// One exercise's starter, in a `/2` week's academy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Starter {
	/// Its key, [`academy_key`]: `TB-101/academy/1`. Never a ticket's key.
	pub key: String,
	/// The ticket whose academy holds it, `TB-101`.
	pub ticket: String,
	/// Its place in that academy, from 1.
	pub exercise: usize,
	/// What `source` is written in.
	pub language: Language,
	/// The starter (`main.rs`, for Rust), exactly.
	pub source: String,
}

/// A week home can keep: its id, its tickets' programs in ticket order, and
/// (for `/2`) its academies' starters, ticket by ticket in exercise order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Week {
	pub id: String,
	pub programs: Vec<TicketProgram>,
	/// Empty for a `/1` week.
	pub academy: Vec<Starter>,
	/// When the week opens and its deadline, when both are RFC 3339
	/// instants and the deadline comes after the opening; `None` otherwise.
	pub window: Option<Window>,
	/// The week's opening conversation, when it carries one
	/// (paulgsc/some-ui#3269); `None` otherwise.
	pub opening: Option<OpeningSet>,
}

/// When a week opens and when its deadline passes, as the week writes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
	/// Monday 00:00, the owner's time.
	pub opens: String,
	/// Sunday 23:59, the owner's time. A take not sent by then doesn't count.
	pub due: String,
}

/// What a week's name in the mailbox starts with.
///
/// A week rides the `brief` folder (paulgsc/some-ui `apps/mailbox`, `also`),
/// which home lists on every pass anyway, so it adds no request to a pass
/// with nothing to do (MI6).
pub const MAILBOX_PREFIX: &str = "rust-week-";

/// The mailbox name a week is first put under: `rust-week-<id>.json`.
#[must_use]
pub fn mailbox_name(id: &str) -> String {
	crate::revision::name(MAILBOX_PREFIX, id, 1)
}

/// The mailbox name revision `revision` of week `id` is put under:
/// [`mailbox_name`] for 1, `rust-week-<id>-r<N>.json` for any other (RR34,
/// paulgsc/some-ui#4056, C2564).
#[must_use]
pub fn revision_name(id: &str, revision: u32) -> String {
	crate::revision::name(MAILBOX_PREFIX, id, revision)
}

/// The week and revision a name in the mailbox gives a week of Rust Rounds.
///
/// `rust-week-<id>.json` is revision 1. A week revised to fold a focus in is
/// `rust-week-<id>-r<N>.json`, revision N, with N from 2 and no leading zero
/// (RR34, paulgsc/some-ui#4056, C2564). Its body carries the same `id`, and
/// every ticket the owner had started is the same as before: that check is
/// the routine's. Every revision is kept, and the newest is the week's
/// current body ([`crate::revision`], the family an essay's correction is in
/// too). `None` for any other name.
#[must_use]
pub fn parse_name(name: &str) -> Option<(String, u32)> {
	crate::revision::parse(MAILBOX_PREFIX, name, is_week_id)
}

/// Whether `after` follows `before` as a revision of the same week does
/// (C2565, RR34 paulgsc/some-ui#4056).
///
/// A revision folds a focus into the week, and the owner may have started on
/// any ticket already, so it equals the copy before it but in `sla` and
/// `tickets`. In those two, every entry before stays deep-equal and in its
/// place, new entries come only at the end, and `tickets` gains at least one.
/// Both are read as JSON only for this: whether either is a week is
/// [`read`]'s. `false` when either is not a JSON object.
///
/// Home checks it, as the routine does before it puts a revision and the
/// phone before it takes one, so home serves and records the very revision
/// the phone holds: one that does not follow leaves the week as it stood.
#[must_use]
pub fn follows(before: &[u8], after: &[u8]) -> bool {
	let (Ok(Value::Object(mut before)), Ok(Value::Object(mut after))) = (serde_json::from_slice::<Value>(before), serde_json::from_slice::<Value>(after)) else {
		return false;
	};
	// Each of the two lists: the entries before are the first entries after,
	// and `tickets` gains one. A list a copy leaves out holds nothing.
	for (field, gains) in [("sla", false), ("tickets", true)] {
		let list = |value: Option<Value>| match value {
			None => Some(Vec::new()),
			Some(Value::Array(list)) => Some(list),
			Some(_) => None,
		};
		let extends = match (list(before.remove(field)), list(after.remove(field))) {
			(Some(was), Some(now)) => now.starts_with(&was) && (!gains || now.len() > was.len()),
			_ => false,
		};
		if !extends {
			return false;
		}
	}
	before == after
}

/// The key an academy's exercise is recorded under: `<ticket>/academy/<n>`,
/// `n` from 1, as `TB-101/academy/1`.
///
/// It holds a `/`, which no ticket's key can ([`is_ticket_key`]), so a
/// starter's key never names a ticket.
#[must_use]
pub fn academy_key(ticket: &str, exercise: usize) -> String {
	String::from(ticket) + "/academy/" + &exercise.to_string()
}

/// What is wrong with a `language` [`Language`] does not read.
const LANGUAGE_WHY: &str = "must be rust or typescript";

/// Which format a week says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Schema {
	V1,
	V2,
}

/// The array whose length is a ticket's speak-to points: `speakTo` in a
/// `/1` week, `forks` in a `/2` week (RR29 replaced the one with the other,
/// and the phone's `upgradeWeek` turns `speakTo[i]` into `forks[i]`, so a
/// take's point means the same in both).
fn points_field(schema: Option<Schema>) -> &'static str {
	if schema == Some(Schema::V2) {
		"forks"
	} else {
		"speakTo"
	}
}

/// Read `body` as a week, or say every problem found.
///
/// # Errors
/// Each [`Problem`]: a body past [`WEEK_V2_CEILING`], or a `/1` (or
/// unknown) week past [`WEEK_CEILING`]; not UTF-8 or not one JSON object; a
/// missing or other `schema`; an `id` that is not an ISO week; no
/// `tickets`; a ticket whose id is not a key or is used twice, or that has
/// no `program`; in a `/2` week, a ticket or an exercise whose `language` is
/// not one [`Language`] reads, a ticket whose `academy` does not hold 1 to
/// [`ACADEMY_MAX`] items, an item whose `kind` is not one [`AcademyKind`]
/// reads, or an exercise with no `starter`; an `opening`
/// whose `version` is not a whole number from 1 or whose `exchanges` do not
/// hold 1 to [`OPENING_MOST`] questions.
pub fn read(body: &[u8]) -> Result<Week, Vec<Problem>> {
	let problem = |field: &str, why| vec![(field.to_owned(), why)];
	if body.len() > WEEK_V2_CEILING {
		return Err(problem("body", "is larger than 128 KiB"));
	}
	let Ok(text) = std::str::from_utf8(body) else {
		return Err(problem("body", "is not UTF-8"));
	};
	let Ok(Value::Object(week)) = serde_json::from_str::<Value>(text) else {
		return Err(problem("body", "is not one JSON object"));
	};
	let schema = match week.get("schema").and_then(Value::as_str) {
		Some(WEEK_SCHEMA) => Some(Schema::V1),
		Some(WEEK_SCHEMA_V2) => Some(Schema::V2),
		_ => None,
	};
	// Only a `/2` week may be larger than a `/1`'s ceiling.
	if schema != Some(Schema::V2) && body.len() > WEEK_CEILING {
		return Err(problem("body", "is larger than 32 KiB"));
	}
	let mut problems = Vec::new();
	if schema.is_none() {
		problems.push((String::from("schema"), "must be \"some-ui.rust-week/1\" or \"some-ui.rust-week/2\""));
	}
	let id = week.get("id").and_then(Value::as_str).filter(|id| is_week_id(id));
	if id.is_none() {
		problems.push((String::from("id"), "must be an ISO year and week, like 2026-w46"));
	}
	let mut programs = Vec::new();
	let mut academy = Vec::new();
	match week.get("tickets").and_then(Value::as_array) {
		Some(tickets) if !tickets.is_empty() => {
			for (index, ticket) in tickets.iter().enumerate() {
				let at = |field: &str| String::from("tickets[") + &index.to_string() + "]" + field;
				let key = ticket.get("id").and_then(Value::as_str).filter(|key| is_ticket_key(key));
				let Some(key) = key else {
					problems.push((at(".id"), "must be a key like QM-311"));
					continue;
				};
				if programs.iter().any(|held: &TicketProgram| held.ticket == key) {
					problems.push((at(".id"), "is used by an earlier ticket"));
					continue;
				}
				// A `/1` week has no `language`: every program is Rust.
				let language = if schema == Some(Schema::V2) { Language::of(ticket) } else { Some(Language::Rust) };
				let Some(language) = language else {
					problems.push((at(".language"), LANGUAGE_WHY));
					continue;
				};
				let Some(source) = ticket.get("program").and_then(Value::as_str) else {
					problems.push((at(".program"), "must be the program, as text"));
					continue;
				};
				programs.push(TicketProgram {
					ticket: key.to_owned(),
					language,
					source: source.to_owned(),
					points: ticket.get(points_field(schema)).and_then(Value::as_array).map_or(0, Vec::len),
				});
				if schema == Some(Schema::V2) {
					read_academy(ticket, key, &at, &mut academy, &mut problems);
				}
			}
		}
		_ => problems.push((String::from("tickets"), "must hold at least one ticket")),
	}
	let instant = |field: &str| {
		week
			.get(field)
			.and_then(Value::as_str)
			.filter(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok())
			.map(str::to_owned)
	};
	let window = match (instant("opens"), instant("due")) {
		(Some(opens), Some(due)) if crate::instant_order(&opens, &due) == Some(std::cmp::Ordering::Less) => Some(Window { opens, due }),
		_ => None,
	};
	let opening = week.get("opening").and_then(|opening| read_opening(opening, &mut problems));
	match id {
		Some(id) if problems.is_empty() => Ok(Week {
			id: id.to_owned(),
			programs,
			academy,
			window,
			opening,
		}),
		_ => Err(problems),
	}
}

/// A week's `opening` as home reads it ([`OpeningSet`]), or the problems
/// with it onto `problems`.
fn read_opening(opening: &Value, problems: &mut Vec<Problem>) -> Option<OpeningSet> {
	let version = opening
		.get("version")
		.and_then(Value::as_u64)
		.and_then(|version| u32::try_from(version).ok())
		.filter(|version| *version >= 1);
	if version.is_none() {
		problems.push((String::from("opening.version"), "must be the opening's version, a whole number from 1"));
	}
	let questions = opening
		.get("exchanges")
		.and_then(Value::as_array)
		.and_then(|exchanges| u8::try_from(exchanges.len()).ok())
		.filter(|questions| (1..=OPENING_MOST).contains(questions));
	if questions.is_none() {
		problems.push((String::from("opening.exchanges"), "must hold 1 to 3 questions"));
	}
	Some(OpeningSet {
		version: version?,
		questions: questions?,
	})
}

/// Each starter of `ticket`'s academy (`key`), onto `academy`, or the
/// problems with it onto `problems`.
fn read_academy(ticket: &Value, key: &str, at: &impl Fn(&str) -> String, academy: &mut Vec<Starter>, problems: &mut Vec<Problem>) {
	let exercises = ticket
		.get("academy")
		.and_then(Value::as_array)
		.filter(|exercises| (1..=ACADEMY_MAX).contains(&exercises.len()));
	let Some(exercises) = exercises else {
		problems.push((at(".academy"), "must hold 1 to 8 items"));
		return;
	};
	// A starter keeps its key by its place among all the items, so one after
	// a tour or a what-if is not renumbered.
	for (index, exercise) in exercises.iter().enumerate() {
		match AcademyKind::of(exercise) {
			Some(AcademyKind::Starter) => {}
			Some(AcademyKind::Shown) => continue,
			None => {
				problems.push((at(&(String::from(".academy[") + &index.to_string() + "].kind")), "must be starter, tour or whatIf"));
				continue;
			}
		}
		let Some(language) = Language::of(exercise) else {
			problems.push((at(&(String::from(".academy[") + &index.to_string() + "].language")), LANGUAGE_WHY));
			continue;
		};
		let Some(source) = exercise.get("starter").and_then(Value::as_str) else {
			problems.push((at(&(String::from(".academy[") + &index.to_string() + "].starter")), "must be the starter, as text"));
			continue;
		};
		academy.push(Starter {
			key: academy_key(key, index + 1),
			ticket: key.to_owned(),
			exercise: index + 1,
			language,
			source: source.to_owned(),
		});
	}
}

/// `YYYY-wNN`, the week 01 to 53.
#[must_use]
pub fn is_week_id(id: &str) -> bool {
	let Some((year, week)) = id.split_once("-w") else {
		return false;
	};
	year.len() == 4
		&& year.bytes().all(|byte| byte.is_ascii_digit())
		&& week.len() == 2
		&& week.bytes().all(|byte| byte.is_ascii_digit())
		&& week.parse::<u8>().is_ok_and(|week| (1..=53).contains(&week))
}

/// A ticket's key, as the format writes one: `QM-311`.
///
/// A capital, up to five more capitals or digits, a hyphen, and one to six
/// digits. Never a slug, so a note's ref naming a ticket can't be read as one
/// naming a card.
#[must_use]
pub fn is_ticket_key(key: &str) -> bool {
	let Some((project, number)) = key.split_once('-') else {
		return false;
	};
	let mut project = project.bytes();
	project.next().is_some_and(|first| first.is_ascii_uppercase())
		&& project.len() <= 5
		&& project.all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
		&& (1..=6).contains(&number.len())
		&& number.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
	use super::{
		academy_key, follows, is_ticket_key, is_week_id, mailbox_name, parse_name, read, revision_name, Language, OpeningSet, Starter, TicketProgram, WEEK_CEILING,
		WEEK_V2_CEILING,
	};
	use serde_json::{json, Value};

	/// A week's revision (RR34, C2564) is `-r<N>` with N from 2, the name
	/// paulgsc/some-ui's mailbox takes: the plain name is revision 1, and no
	/// other name reads as a week.
	#[test]
	fn a_week_is_named_by_its_id_and_revision() {
		assert_eq!(parse_name(&mailbox_name("2026-w46")), Some((String::from("2026-w46"), 1)));
		assert_eq!(parse_name(&revision_name("2026-w46", 2)), Some((String::from("2026-w46"), 2)));
		assert_eq!(revision_name("2026-w46", 2), "rust-week-2026-w46-r2.json");
		assert_eq!(revision_name("2026-w46", 1), mailbox_name("2026-w46"));
		for not in [
			"rust-week-2026-w46-r1.json",
			"rust-week-2026-w46-r02.json",
			"rust-week-2026-w46-r2-r3.json",
			"rust-week-2026-w00-r2.json",
			"rust-essay-2026-w46-r2.json",
			"interview-week-2026-w46.json",
		] {
			assert_eq!(parse_name(not), None, "{not}");
		}
	}

	/// C2565: a revision equals the copy before it but in `sla` and
	/// `tickets`, where it only adds at the end, and `tickets` gains one.
	#[test]
	fn a_revision_follows_only_by_adding_tickets_at_the_end() {
		let week = json!({ "schema": "some-ui.rust-week/2", "id": "2026-w46", "sla": [{ "s": 1 }], "tickets": [{ "id": "A-1" }, { "id": "A-2" }] });
		let with = |edit: &dyn Fn(&mut Value)| {
			let mut after = week.clone();
			edit(&mut after);
			after.to_string().into_bytes()
		};
		let before = week.to_string().into_bytes();
		let added = with(&|w| w["tickets"].as_array_mut().unwrap().push(json!({ "id": "A-3" })));
		assert!(follows(&before, &added));
		let sla_too = with(&|w| {
			w["tickets"].as_array_mut().unwrap().push(json!({ "id": "A-3" }));
			w["sla"].as_array_mut().unwrap().push(json!({ "s": 2 }));
		});
		assert!(follows(&before, &sla_too));
		let mut bare = week.clone();
		bare.as_object_mut().unwrap().remove("sla");
		assert!(follows(&bare.to_string().into_bytes(), &sla_too), "a copy that leaves `sla` out holds none");
		assert!(follows(
			&added,
			&with(&|w| {
				w["tickets"].as_array_mut().unwrap().extend([json!({ "id": "A-3" }), json!({ "id": "A-4" })]);
			})
		));
		for (why, after) in [
			("no ticket added", before.clone()),
			("only an SLA row added", with(&|w| w["sla"].as_array_mut().unwrap().push(json!({ "s": 2 })))),
			(
				"a started ticket rewritten",
				with(&|w| {
					w["tickets"][0]["id"] = json!("A-9");
					w["tickets"].as_array_mut().unwrap().push(json!({ "id": "A-3" }));
				}),
			),
			("a ticket put first", with(&|w| w["tickets"].as_array_mut().unwrap().insert(0, json!({ "id": "A-3" })))),
			(
				"a ticket dropped",
				with(&|w| {
					w["tickets"].as_array_mut().unwrap().remove(1);
					w["tickets"].as_array_mut().unwrap().push(json!({ "id": "A-3" }));
				}),
			),
			(
				"an SLA row rewritten",
				with(&|w| {
					w["sla"][0] = json!({ "s": 9 });
					w["tickets"].as_array_mut().unwrap().push(json!({ "id": "A-3" }));
				}),
			),
			(
				"another field changed",
				with(&|w| {
					w["company"] = json!("x");
					w["tickets"].as_array_mut().unwrap().push(json!({ "id": "A-3" }));
				}),
			),
			("not JSON", b"{".to_vec()),
		] {
			assert!(!follows(&before, &after), "{why}");
		}
	}

	/// paulgsc/some-ui's sample `/2` week, Tallowbrook
	/// (`packages/ui/rust-rounds/src/lib/sample-week/tallowbrook.ts`), as JSON.
	const TALLOWBROOK: &str = include_str!("../testdata/rust-week-2026-w47.json");

	fn tallowbrook() -> Value {
		serde_json::from_str(TALLOWBROOK).unwrap()
	}

	/// `week` grown to `size` + 1 bytes by its company's prose, which home
	/// never reads.
	fn grown(mut week: Value, size: usize) -> Vec<u8> {
		week["company"]["about"] = json!("");
		let short = week.to_string().len();
		week["company"]["about"] = json!("x".repeat(size + 1 - short));
		let body = week.to_string().into_bytes();
		assert_eq!(body.len(), size + 1);
		body
	}

	fn week(tickets: &serde_json::Value) -> Vec<u8> {
		json!({ "schema": "some-ui.rust-week/1", "id": "2026-w46", "company": { "name": "Quillmoss" }, "tickets": tickets })
			.to_string()
			.into_bytes()
	}

	#[test]
	fn a_week_gives_each_tickets_program_in_order() {
		let body = week(&json!([
			{ "id": "QM-311", "program": "fn main() {}\n", "speakTo": ["a", "b"] },
			{ "id": "QM-312", "program": "fn main() { x }\n" },
		]));
		let read = read(&body).unwrap();
		assert_eq!(read.id, "2026-w46");
		assert_eq!(
			read.programs,
			vec![
				TicketProgram {
					ticket: String::from("QM-311"),
					language: Language::Rust,
					source: String::from("fn main() {}\n"),
					points: 2,
				},
				TicketProgram {
					ticket: String::from("QM-312"),
					language: Language::Rust,
					source: String::from("fn main() { x }\n"),
					points: 0,
				},
			]
		);
		assert_eq!(mailbox_name(&read.id), "rust-week-2026-w46.json");
	}

	#[test]
	fn a_week_home_cannot_record_says_every_problem() {
		let body = json!({ "schema": "some-ui.rust-round/2", "id": "week-46", "tickets": [
			{ "id": "qm-311", "program": "fn main() {}\n" },
			{ "id": "QM-312" },
			{ "id": "QM-313", "program": "a" },
			{ "id": "QM-313", "program": "b" },
		] })
		.to_string();
		let fields: Vec<String> = read(body.as_bytes()).unwrap_err().into_iter().map(|(field, _)| field).collect();
		assert_eq!(fields, ["schema", "id", "tickets[0].id", "tickets[1].program", "tickets[3].id"]);
	}

	#[test]
	fn a_week_with_no_tickets_or_too_large_is_refused() {
		assert_eq!(read(&week(&json!([]))).unwrap_err()[0].0, "tickets");
		assert_eq!(read(&vec![b' '; super::WEEK_CEILING + 1]).unwrap_err()[0].0, "body");
		assert_eq!(read(b"[1]").unwrap_err()[0].0, "body");
	}

	/// A `/2` week gives each ticket's program, as `/1` does, and each
	/// exercise's starter under its key, ticket by ticket in exercise order.
	#[test]
	fn a_v2_week_gives_each_tickets_program_and_its_academys_starters() {
		let file = tallowbrook();
		let read = read(TALLOWBROOK.as_bytes()).unwrap();
		assert_eq!(read.id, "2026-w47");
		let tickets: Vec<&str> = read.programs.iter().map(|program| program.ticket.as_str()).collect();
		assert_eq!(tickets, ["TB-101", "TB-102", "TB-103"]);
		assert_eq!(read.programs[0].source, file["tickets"][0]["program"].as_str().unwrap());
		let keys: Vec<&str> = read.academy.iter().map(|starter| starter.key.as_str()).collect();
		assert_eq!(keys, ["TB-101/academy/1", "TB-101/academy/2", "TB-101/academy/3", "TB-102/academy/1", "TB-103/academy/1"]);
		assert_eq!(
			read.academy[2],
			Starter {
				key: String::from("TB-101/academy/3"),
				ticket: String::from("TB-101"),
				exercise: 3,
				language: Language::Rust,
				source: file["tickets"][0]["academy"][2]["starter"].as_str().unwrap().to_owned(),
			}
		);
		assert!(read.window.is_some());
	}

	/// A `/1` week reads as it always did: an academy on one of its tickets
	/// is not read, and it holds no starters.
	#[test]
	fn a_v1_week_reads_no_academy() {
		let body = week(&json!([{ "id": "QM-311", "program": "fn main() {}\n", "academy": [{ "starter": "fn main() {}\n" }] }]));
		assert!(read(&body).unwrap().academy.is_empty());
		let body = week(&json!([{ "id": "QM-311", "program": "fn main() {}\n", "academy": "anything" }]));
		assert!(read(&body).is_ok());
	}

	/// A `/2` ticket's academy holds 1 to 8 exercises, each with a starter.
	#[test]
	fn a_v2_week_home_cannot_record_says_every_problem() {
		let mut file = tallowbrook();
		file["tickets"][0]["academy"] = json!([]);
		file["tickets"][1]["academy"][0].as_object_mut().unwrap().remove("starter");
		file["tickets"][2]["academy"] = json!(vec![json!({ "starter": "fn main() {}\n" }); 9]);
		let fields: Vec<String> = read(file.to_string().as_bytes()).unwrap_err().into_iter().map(|(field, _)| field).collect();
		assert_eq!(fields, ["tickets[0].academy", "tickets[1].academy[0].starter", "tickets[2].academy"]);

		let mut file = tallowbrook();
		file["tickets"][0].as_object_mut().unwrap().remove("academy");
		file["tickets"][1]["academy"] = json!(vec![json!({ "starter": "fn main() {}\n" }); 8]);
		let fields: Vec<String> = read(file.to_string().as_bytes()).unwrap_err().into_iter().map(|(field, _)| field).collect();
		assert_eq!(fields, ["tickets[0].academy"], "eight is the most, and allowed");
	}

	/// RR38 (C2551 item 5): an academy item is an exercise (no `kind`, or
	/// `starter`), whose starter is recorded under its place among all the
	/// items, or a tour or a what-if, which holds no starter and is neither
	/// recorded nor refused. Any other `kind` is refused.
	#[test]
	fn an_academy_holds_tours_and_what_ifs_beside_its_exercises() {
		let mut file = tallowbrook();
		let starter = file["tickets"][0]["academy"][0]["starter"].clone();
		file["tickets"][0]["academy"] = json!([
			{ "kind": "tour", "title": "t", "starter": "fn main() { 91; }\n" },
			{ "kind": "whatIf", "title": "w", "patch": "-a\n+b\n", "starter": "fn main() { 92; }\n" },
			{ "kind": "starter", "starter": starter },
			{ "starter": "fn main() { 4; }\n" },
		]);
		file["tickets"][1]["academy"] = json!([{ "kind": "tour" }]);
		// A tour or a what-if that carries a `starter` anyway has none recorded.
		let read = read(file.to_string().as_bytes()).unwrap();
		let keys: Vec<(&str, usize)> = read.academy.iter().map(|starter| (starter.key.as_str(), starter.exercise)).collect();
		assert_eq!(
			keys,
			[("TB-101/academy/3", 3), ("TB-101/academy/4", 4), ("TB-103/academy/1", 1)],
			"a starter keeps its place"
		);
		assert_eq!(read.academy[0].source, starter.as_str().unwrap());

		let mut file = tallowbrook();
		file["tickets"][0]["academy"][1]["kind"] = json!("quiz");
		file["tickets"][1]["academy"][0]["kind"] = json!(7);
		file["tickets"][2]["academy"] = json!([{ "kind": "starter" }]);
		let fields: Vec<String> = super::read(file.to_string().as_bytes()).unwrap_err().into_iter().map(|(field, _)| field).collect();
		assert_eq!(fields, ["tickets[0].academy[1].kind", "tickets[1].academy[0].kind", "tickets[2].academy[0].starter"]);
	}

	/// paulgsc/some-ui#4475: a ticket's program and an exercise's starter are
	/// Rust unless their `language` says TypeScript, each by its own field,
	/// and a starter keeps its key by its place whatever its language.
	#[test]
	fn a_program_is_rust_unless_its_language_says_otherwise() {
		let mut file = tallowbrook();
		file["tickets"][0]["language"] = json!("rust");
		file["tickets"][0]["academy"][1]["language"] = json!("typescript");
		file["tickets"][1]["language"] = json!("typescript");
		let read = read(file.to_string().as_bytes()).unwrap();
		let tickets: Vec<(&str, Language, usize)> = read.programs.iter().map(|program| (program.ticket.as_str(), program.language, program.points)).collect();
		assert_eq!(tickets, [("TB-101", Language::Rust, 2), ("TB-102", Language::TypeScript, 1), ("TB-103", Language::Rust, 1)]);
		assert_eq!(read.programs[1].source, file["tickets"][1]["program"].as_str().unwrap(), "read as it came");
		let starters: Vec<(&str, Language)> = read.academy.iter().map(|starter| (starter.key.as_str(), starter.language)).collect();
		assert_eq!(
			starters,
			[
				("TB-101/academy/1", Language::Rust),
				("TB-101/academy/2", Language::TypeScript),
				("TB-101/academy/3", Language::Rust),
				("TB-102/academy/1", Language::Rust),
				("TB-103/academy/1", Language::Rust),
			],
			"a starter's language is its own, not its ticket's"
		);
	}

	/// Any other `language` is refused at its field, and a TypeScript program
	/// or starter must still be there. A tour's `language` is not read.
	#[test]
	fn an_unknown_language_is_refused_at_its_field() {
		let fields = |file: &Value| -> Vec<String> { read(file.to_string().as_bytes()).unwrap_err().into_iter().map(|(field, _)| field).collect() };
		for unknown in [json!("python"), json!("TypeScript"), json!(""), json!(null), json!(7)] {
			let mut file = tallowbrook();
			file["tickets"][1]["language"] = unknown.clone();
			file["tickets"][0]["academy"][2]["language"] = unknown.clone();
			assert_eq!(fields(&file), ["tickets[0].academy[2].language", "tickets[1].language"], "{unknown}");
		}
		let mut file = tallowbrook();
		file["tickets"][0]["academy"][0] = json!({ "kind": "starter", "language": "typescript" });
		file["tickets"][1]["language"] = json!("typescript");
		file["tickets"][1].as_object_mut().unwrap().remove("program");
		assert_eq!(fields(&file), ["tickets[0].academy[0].starter", "tickets[1].program"]);
		let mut file = tallowbrook();
		file["tickets"][0]["academy"][0] = json!({ "kind": "tour", "language": "python" });
		assert!(read(file.to_string().as_bytes()).is_ok());
	}

	/// The text paulgsc/some-ui's Monday run looks for in this file, at the
	/// commit home runs, to learn that home takes TypeScript
	/// (paulgsc/some-ui#4475). Without it, weeks go back to Rust. Split
	/// here so that only the arm itself can match.
	#[test]
	fn the_typescript_arm_is_spelled_as_the_monday_run_looks_for_it() {
		let arm = ["\"typescript\"", " =>"].concat();
		assert_eq!(include_str!("week.rs").matches(&arm).count(), 1);
	}

	/// A `/1` week has no `language`: one it carries is not read, and its
	/// programs are Rust.
	#[test]
	fn a_v1_week_reads_no_language() {
		for language in ["typescript", "python"] {
			let body = week(&json!([{ "id": "QM-311", "program": "fn main() {}\n", "language": language }]));
			assert_eq!(read(&body).unwrap().programs[0].language, Language::Rust, "{language}");
		}
	}

	/// A `/2` ticket's points are its forks (fork n is point n); a `speakTo`
	/// it does not carry is not counted.
	#[test]
	fn a_v2_tickets_points_are_its_forks() {
		let read_week = read(TALLOWBROOK.as_bytes()).unwrap();
		let points: Vec<(&str, usize)> = read_week.programs.iter().map(|program| (program.ticket.as_str(), program.points)).collect();
		assert_eq!(points, [("TB-101", 2), ("TB-102", 1), ("TB-103", 1)]);

		let mut file = tallowbrook();
		file["tickets"][0]["forks"] = json!(vec![json!({ "question": "q" }); 6]);
		file["tickets"][1]["speakTo"] = json!(["a", "b", "c"]);
		let read_week = read(file.to_string().as_bytes()).unwrap();
		assert_eq!(read_week.programs[0].points, 6, "six forks, six points");
		assert_eq!(read_week.programs[1].points, 1, "a /2 ticket's speakTo is not read");
	}

	/// A `/2` week may be larger than a `/1` week's ceiling, up to its own;
	/// a `/1` week, or one of no known schema, may not.
	#[test]
	fn a_v2_week_has_its_own_ceiling() {
		let v2 = grown(tallowbrook(), WEEK_CEILING);
		assert!(read(&v2).is_ok(), "a /2 week past 32 KiB and under 128 KiB is kept");
		let at_most = grown(tallowbrook(), WEEK_V2_CEILING - 1);
		assert_eq!(at_most.len(), WEEK_V2_CEILING);
		assert!(read(&at_most).is_ok(), "128 KiB exactly is kept");
		assert_eq!(
			read(&grown(tallowbrook(), WEEK_V2_CEILING)).unwrap_err(),
			[(String::from("body"), "is larger than 128 KiB")]
		);

		let mut v1 = tallowbrook();
		v1["schema"] = json!("some-ui.rust-week/1");
		assert_eq!(read(&grown(v1, WEEK_CEILING)).unwrap_err(), [(String::from("body"), "is larger than 32 KiB")]);
		let mut unknown = tallowbrook();
		unknown["schema"] = json!("some-ui.rust-week/3");
		assert_eq!(read(&grown(unknown, WEEK_CEILING)).unwrap_err()[0].0, "body");
	}

	/// paulgsc/some-ui#3269: a week's opening is its version and how many
	/// questions it asks; its words are never read, and a week without one
	/// reads as before.
	#[test]
	fn a_weeks_opening_is_its_version_and_how_many_questions_it_asks() {
		assert_eq!(read(TALLOWBROOK.as_bytes()).unwrap().opening, None);
		let mut week = tallowbrook();
		week["opening"] = json!({ "version": 2, "exchanges": [
			{ "ask": "Why Rust Rounds?", "script": "paulgsc here." },
			{ "ask": "And then?", "script": "Then this." },
		] });
		assert_eq!(read(week.to_string().as_bytes()).unwrap().opening, Some(OpeningSet { version: 2, questions: 2 }));
		let refused = |opening: Value| -> Vec<String> {
			let mut week = tallowbrook();
			week["opening"] = opening;
			read(week.to_string().as_bytes()).unwrap_err().into_iter().map(|(field, _)| field).collect()
		};
		let one = json!({ "ask": "Why?", "script": "Because." });
		assert_eq!(refused(json!({ "version": 0, "exchanges": [one] })), ["opening.version"]);
		assert_eq!(refused(json!({ "version": 1.5, "exchanges": [one] })), ["opening.version"]);
		assert_eq!(refused(json!({ "version": 1, "exchanges": [] })), ["opening.exchanges"]);
		assert_eq!(refused(json!({ "version": 1, "exchanges": [one, one, one, one] })), ["opening.exchanges"]);
		assert_eq!(refused(json!("paulgsc here")), ["opening.version", "opening.exchanges"]);
	}

	/// No starter's key is ever a ticket's, whatever ticket or exercise.
	#[test]
	fn a_starter_key_is_never_a_ticket_key() {
		for ticket in ["TB-101", "Q2RUST-1", "A-123456", "QM-311"] {
			assert!(is_ticket_key(ticket));
			for exercise in 1..=super::ACADEMY_MAX {
				let key = academy_key(ticket, exercise);
				assert!(!is_ticket_key(&key), "{key}");
				assert!(key.starts_with(ticket) && key.contains('/'), "{key}");
			}
		}
		assert_eq!(academy_key("TB-101", 1), "TB-101/academy/1");
	}

	#[test]
	fn ids_and_keys() {
		assert!(is_week_id("2026-w46") && is_week_id("2026-w01") && is_week_id("2026-w53"));
		assert!(!is_week_id("2026-w00") && !is_week_id("2026-w54") && !is_week_id("26-w46") && !is_week_id("2026-46"));
		assert!(is_ticket_key("QM-311") && is_ticket_key("Q2RUST-1") && is_ticket_key("A-123456"));
		assert!(!is_ticket_key("qm-311") && !is_ticket_key("QM311") && !is_ticket_key("QM-") && !is_ticket_key("TOOLONG-1") && !is_ticket_key("QM-1234567"));
	}
}
