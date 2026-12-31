//! Quickfire on home (paulgsc/some-ui#4472, epic #4469): a topic's set of
//! multiple-choice cards for a week, and what the owner picked.
//!
//! Three things exist, and home holds two of them:
//!
//! - **The set**, `some-ui.quickfire-set/1`: the routine's questions and
//!   choices, put in the mailbox as `quickfire-set-<id>.json` in `brief`
//!   ([`MAILBOX_PREFIX`]), as a week of mock interview is
//!   (`crate::interview`). A topic has one a week, then another round once
//!   the last is answered (paulgsc/some-ui#4696), each a set of its own that
//!   opens and is due with its week.
//! - **The pick**: the owner's, sent by the phone and kept in
//!   `quickfire_pick` ([`put_pick`], [`picks`]).
//! - **The key**, which says which choice is right. It is in a mailbox folder
//!   home never reads; `file_host` only archives it, long after the set was
//!   due, and no route serves it.
//!
//! **A set that says more than the format does is refused, not kept**
//! ([`read`]): unlike the other weeks, which home keeps with what it does not
//! read, an extra field here could be an answer, and home would serve it to
//! the phone before the owner picks. So every object of it is read whole.
//! The refusal logs each field and why, in home's own words. A refused set was
//! not kept, so a corrected one may still come under its name, if the mailbox
//! takes one. One a home from before Quickfire kept as a plain file stays as
//! it is (`mailbox_item` is append-only): it is never served, and that topic
//! has no set that week.
//!
//! **Nothing here says whether a pick was right**, since nothing here knows.
//!
//! **A pick is named by its moment, compared as an instant.** The latest one
//! stands and earlier ones are kept; the same pick again changes nothing, and
//! another choice at one moment is refused ([`RoundError::Rewritten`]). A
//! pick after the set's `due` is kept too: it is still what the owner picked.

use crate::round::Problem;
use crate::sent::{is_ahead, is_instant, json_object};
use crate::week::{is_week_id, Window};
use crate::{instant_order, time_order_key, Change, RoundError};
use chrono::{DateTime, Days, NaiveDate, NaiveTime, TimeZone, Weekday};
use chrono_tz::{America::Los_Angeles, Tz};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqliteConnection;
use std::cmp::Ordering;

/// The set's format.
pub const SET_SCHEMA: &str = "some-ui.quickfire-set/1";

/// What a set's name in the mailbox starts with.
pub const MAILBOX_PREFIX: &str = "quickfire-set-";

/// The most bytes a set may hold: twelve short cards are well under it.
pub const SET_CEILING: usize = 64 * 1024;

/// The most cards a set may hold.
pub const MAX_CARDS: usize = 12;

/// Every topic a set can be on.
pub const TOPICS: [&str; 5] = ["rust", "typescript", "react", "nextjs", "decisions"];

/// The letters a card's choices are named by, in order.
const LETTERS: [&str; 6] = ["A", "B", "C", "D", "E", "F"];

/// The most bytes a pick's body may hold: one letter under one key.
const PICK_CEILING: usize = 1024;

/// [`RoundError::Rewritten`]'s words for a pick, for the `409`.
pub const PICKED_TWICE: &str = "home holds another choice picked on this card at this moment; a pick is never rewritten, so send it at its own moment";

/// The numbers a week's later rounds on a topic have, one a day at most; the first has none.
const LATER_ROUNDS: [&str; 6] = ["2", "3", "4", "5", "6", "7"];

/// Whether `id` names a set: `<week>-<topic>`, like `2027-w02-react`, then
/// its round where it is not the week's first, like `2027-w02-react-2`.
///
/// It holds no `:`, so it is the whole first part of a take's ref
/// ([`parse_ref`]), and it is safe in a mailbox name.
#[must_use]
pub fn is_set_id(id: &str) -> bool {
	parts(id).is_some()
}

/// The week and the topic of a set's id.
fn parts(id: &str) -> Option<(&str, &str)> {
	let first = match id.rsplit_once('-') {
		Some((first, round)) if LATER_ROUNDS.contains(&round) => first,
		_ => id,
	};
	let (week, topic) = first.rsplit_once('-')?;
	(is_week_id(week) && TOPICS.contains(&topic)).then_some((week, topic))
}

/// The set and the card a spoken reason's `ref` names, `<set>:<card>`
/// (`2027-w02-react:q1`), if it reads as one.
#[must_use]
pub fn parse_ref(of_ref: &str) -> Option<(&str, &str)> {
	let (set, card) = of_ref.split_once(':')?;
	(is_set_id(set) && (0..MAX_CARDS).any(|at| card == card_id(at))).then_some((set, card))
}

/// The id of a set's card at `at`, from 0: `q1`, `q2`, ….
fn card_id(at: usize) -> String {
	String::from("q") + &(at + 1).to_string()
}

/// The mailbox name a set is put under: `quickfire-set-<id>.json`.
#[must_use]
pub fn mailbox_name(id: &str) -> String {
	String::from(MAILBOX_PREFIX) + id + ".json"
}

/// What a card tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
	/// A fact of the language or the framework.
	Knowledge,
	/// A judgement between ways of doing it. Home takes no pick of one yet.
	Decision,
}

/// The set as the format writes it, every field of it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
	schema: String,
	id: String,
	topic: String,
	by: String,
	opens: String,
	due: String,
	cards: Vec<WrittenCard>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenCard {
	kind: Kind,
	id: String,
	question: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	code: Option<Code>,
	choices: Vec<Choice>,
	#[serde(skip_serializing_if = "Option::is_none")]
	subject: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	level: Option<Level>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Code {
	language: Language,
	text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Language {
	Rust,
	Typescript,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
	id: String,
	text: String,
}

/// How often the owner would meet what a knowledge card asks.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Level {
	Everyday,
	Sometimes,
	Seldom,
}

/// A set home can keep picks of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Set {
	pub id: String,
	/// When it opens and when it is due, as it writes them.
	pub window: Window,
	/// Its cards, in its order.
	pub cards: Vec<Card>,
}

/// One card of a [`Set`]: what a pick is checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
	/// `q1`, `q2`, ….
	pub id: String,
	pub kind: Kind,
	/// How many choices it offers, named `A` on.
	choices: usize,
}

impl Card {
	/// Whether `choice` is one it offers.
	fn offers(&self, choice: &str) -> bool {
		LETTERS.iter().take(self.choices).any(|letter| *letter == choice)
	}
}

/// Monday 00:00 and Sunday 23:59 of the ISO week `week` ([`is_week_id`]), the owner's time.
fn week_window(week: &str) -> Option<(DateTime<Tz>, DateTime<Tz>)> {
	let (year, number) = week.split_once("-w")?;
	// Digits alone, as `is_week_id` holds them: four and two, so no sum overflows.
	let year = year.bytes().fold(0_i32, |n, digit| n * 10 + i32::from(digit - b'0'));
	let number = number.bytes().fold(0_u32, |n, digit| n * 10 + u32::from(digit - b'0'));
	let monday = NaiveDate::from_isoywd_opt(year, number, Weekday::Mon)?;
	let sunday = monday.checked_add_days(Days::new(6))?;
	let at = |day: NaiveDate, time: NaiveTime| Los_Angeles.from_local_datetime(&day.and_time(time)).single();
	Some((at(monday, NaiveTime::MIN)?, at(sunday, NaiveTime::from_hms_opt(23, 59, 0)?)?))
}

/// The problems with the card at `at` of a set on `topic`.
fn card_problems(at: usize, card: &WrittenCard, topic: &str, problems: &mut Vec<Problem>) {
	let field = |name: &str| String::from("cards[") + &at.to_string() + "]." + name;
	if card.id != card_id(at) {
		problems.push((field("id"), "must be q and the card's place, from q1"));
	}
	if card.question.is_empty() {
		problems.push((field("question"), "must not be empty"));
	}
	if !(2..=LETTERS.len()).contains(&card.choices.len()) {
		problems.push((field("choices"), "must be 2 to 6"));
	} else if card.choices.iter().zip(LETTERS).any(|(choice, letter)| choice.id != letter) {
		problems.push((field("choices"), "must be named A, B and on, in order"));
	}
	if card.choices.iter().any(|choice| choice.text.is_empty()) {
		problems.push((field("choices"), "must each say something"));
	}
	match card.kind {
		Kind::Knowledge => {
			if card.subject.as_deref() != Some(topic) || topic == "decisions" {
				problems.push((field("subject"), "must be the set's topic, one of rust, typescript, react and nextjs"));
			}
			if card.level.is_none() {
				problems.push((field("level"), "must be everyday, sometimes or seldom"));
			}
		}
		Kind::Decision => {
			if card.subject.is_some() || card.level.is_some() {
				problems.push((field("kind"), "is a decision, which has no subject and no level"));
			}
		}
	}
}

/// Read `body` as a set, or say every problem found.
///
/// # Errors
/// Each [`Problem`]: a body past [`SET_CEILING`]; anything but the format's
/// objects and fields, each once and each of its type (an unknown field, a
/// `null` and a list in place of an object included), in one problem that
/// quotes none of it; another `schema`; an `id` that is no set's or is not
/// its `topic`'s; no `by`; an `opens` or a `due` that is not its week's
/// Monday 00:00 and Sunday 23:59 in the owner's time; no card or more than
/// [`MAX_CARDS`]; and what [`card_problems`] says of each.
pub fn read(body: &[u8]) -> Result<Set, Vec<Problem>> {
	let problem = |field: &str, why| vec![(field.to_owned(), why)];
	if body.len() > SET_CEILING {
		return Err(problem("body", "is larger than 64 KiB"));
	}
	let shape = || problem("body", "must be a set with every field of the format, each once, and nothing else");
	// Read from the bytes, which refuses an unknown field and one given
	// twice, then held to what was read: a list serde takes for an object, or
	// a `null` it takes for a field left out, is not what the format writes.
	// serde's own words can quote the body, so they are not passed on.
	let set: Written = match serde_json::from_slice(body) {
		Ok(set) => set,
		Err(_quotes_the_body) => return Err(shape()),
	};
	let whole = serde_json::from_slice::<Value>(body).is_ok_and(|value| serde_json::to_value(&set).is_ok_and(|read| read == value));
	if !whole {
		return Err(shape());
	}
	let mut problems = Vec::new();
	if set.schema != SET_SCHEMA {
		problems.push((String::from("schema"), "must be \"some-ui.quickfire-set/1\""));
	}
	let named = parts(&set.id);
	if named.is_none_or(|(_, topic)| topic != set.topic) {
		problems.push((
			String::from("id"),
			"must be an ISO year and week and the set's topic (rust, typescript, react, nextjs or decisions), like 2027-w02-react, then -2 to -7 for a later round",
		));
	}
	if set.by.is_empty() {
		problems.push((String::from("by"), "must not be empty"));
	}
	if let Some((week, _)) = named {
		let window = week_window(week);
		let is = |at: &str, wanted: Option<DateTime<Tz>>| wanted.is_some_and(|wanted| DateTime::parse_from_rfc3339(at).is_ok_and(|at| at == wanted));
		if !is(&set.opens, window.map(|(opens, _)| opens)) {
			problems.push((String::from("opens"), "must be the week's Monday 00:00, Pacific time"));
		}
		if !is(&set.due, window.map(|(_, due)| due)) {
			problems.push((String::from("due"), "must be the week's Sunday 23:59, Pacific time"));
		}
	}
	if !(1..=MAX_CARDS).contains(&set.cards.len()) {
		problems.push((String::from("cards"), "must be 1 to 12"));
	}
	for (at, card) in set.cards.iter().enumerate() {
		card_problems(at, card, &set.topic, &mut problems);
	}
	if !problems.is_empty() {
		return Err(problems);
	}
	Ok(Set {
		id: set.id,
		window: Window { opens: set.opens, due: set.due },
		cards: set
			.cards
			.into_iter()
			.map(|card| Card {
				id: card.id,
				kind: card.kind,
				choices: card.choices.len(),
			})
			.collect(),
	})
}

/// A pick as the phone sends it, checked against its set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
	/// The card's id.
	pub card: String,
	/// The choice's letter.
	pub choice: String,
	/// When the owner picked, as the phone wrote it.
	pub at: String,
}

/// A pick as home keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPick {
	#[serde(skip)]
	pub card: String,
	pub choice: String,
	pub at: String,
	/// When it reached home.
	pub received_at: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chosen {
	choice: String,
}

/// Read `body` as the choice picked on `set`'s `card` at `at`.
///
/// With home's clock at `now`, or say every problem found. What it says is of the set and
/// the clock alone: home does not know which choice is right.
///
/// # Errors
/// Each [`Problem`]: a body that is not one JSON object holding a `choice`
/// and nothing else; a card the set does not have, or a decision, whose picks
/// home does not take; a choice the card does not offer; an `at` that is not
/// an RFC 3339 instant or is ahead of `now`.
pub fn read_pick(body: &[u8], set: &Set, (card, at): (&str, &str), now: &str) -> Result<Pick, Vec<Problem>> {
	json_object(body, PICK_CEILING, "is larger than a pick may be")?;
	// From the bytes, so a `choice` given twice is refused.
	let choice = match serde_json::from_slice(body) {
		Ok(Chosen { choice }) => choice,
		Err(_quotes_the_body) => return Err(vec![(String::from("body"), "must be a pick: choice, and nothing else")]),
	};
	let mut problems: Vec<Problem> = Vec::new();
	match set.cards.iter().find(|each| each.id == card) {
		None => problems.push((String::from("card"), "is not one the set has")),
		Some(held) if held.kind == Kind::Decision => problems.push((String::from("card"), "is a decision, whose picks home does not take")),
		Some(held) if !held.offers(&choice) => problems.push((String::from("choice"), "is not one the card offers")),
		Some(_) => {}
	}
	if !is_instant(at) {
		problems.push((String::from("at"), "must be an RFC 3339 instant"));
	} else if is_ahead(at, now) {
		problems.push((String::from("at"), "is ahead of home's clock"));
	}
	if problems.is_empty() {
		Ok(Pick {
			card: card.to_owned(),
			choice,
			at: at.to_owned(),
		})
	} else {
		Err(problems)
	}
}

/// Store `pick`, made on `set`, for `subject`, or nothing when it is held.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the read that decides and
/// the write see one snapshot.
///
/// # Errors
/// [`RoundError::Rewritten`] for another choice on the card at the same
/// moment, which writes nothing; [`RoundError::Storage`] for any `sqlx`
/// failure.
pub async fn put_pick(conn: &mut SqliteConnection, subject: &str, set: &str, pick: &Pick, now: &str) -> Result<Change, RoundError> {
	let held = picks(&mut *conn, subject, set).await?;
	let same = held
		.iter()
		.find(|held| held.card == pick.card && instant_order(&held.at, &pick.at) == Some(Ordering::Equal));
	match same {
		Some(held) if held.choice == pick.choice => return Ok(Change::Unchanged),
		Some(_) => return Err(RoundError::Rewritten),
		None => {}
	}
	sqlx::query!(
		"INSERT INTO quickfire_pick (subject_id, set_id, card, at, choice, received_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
		subject,
		set,
		pick.card,
		pick.at,
		pick.choice,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(Change::Added)
}

/// Every pick `subject` made on `set`, in the order they were made, by the
/// instant each `at` names: a card's last is the one that stands. A set's
/// picks are a few a card, so they are sorted here.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn picks(conn: &mut SqliteConnection, subject: &str, set: &str) -> Result<Vec<StoredPick>, sqlx::Error> {
	let mut picks = sqlx::query_as!(
		StoredPick,
		"SELECT card, choice, at, received_at FROM quickfire_pick WHERE subject_id = ?1 AND set_id = ?2",
		subject,
		set
	)
	.fetch_all(&mut *conn)
	.await?;
	picks.sort_by_key(|pick| time_order_key(&pick.at));
	Ok(picks)
}

#[cfg(test)]
mod tests {
	use super::{is_set_id, mailbox_name, parse_ref, picks, put_pick, read, read_pick, Kind, Pick, Set, SET_CEILING};
	use crate::{Change, RoundError};
	use serde_json::{json, Value};
	use sqlx::sqlite::SqlitePoolOptions;

	/// The schema, built once: an inline `migrate!` is a local array that grows with every migration.
	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

	const NOW: &str = "2027-01-12T18:00:00.000Z";
	const SET: &str = "2027-w02-react";

	/// The spec's own example, with a second knowledge card and a decision.
	fn body() -> Value {
		json!({
			"schema": "some-ui.quickfire-set/1", "id": "2027-w02-react", "topic": "react", "by": "claude-routine",
			"opens": "2027-01-11T00:00:00-08:00", "due": "2027-01-17T23:59:00-08:00",
			"cards": [
				{
					"kind": "knowledge", "id": "q1",
					"question": "A component must remember a value between renders, and changing it must not render again. Which hook?",
					"choices": [{ "id": "A", "text": "useMemo" }, { "id": "B", "text": "useRef" }, { "id": "C", "text": "useState" }, { "id": "D", "text": "useEffect" }],
					"subject": "react", "level": "everyday",
				},
				{
					"kind": "knowledge", "id": "q2", "question": "What does this log?", "code": { "language": "typescript", "text": "console.log(1)" },
					"choices": [{ "id": "A", "text": "1" }, { "id": "B", "text": "2" }], "subject": "react", "level": "seldom",
				},
				{ "kind": "decision", "id": "q3", "question": "Where does this state live?", "choices": [{ "id": "A", "text": "The URL" }, { "id": "B", "text": "A store" }] },
			],
		})
	}

	fn set() -> Set {
		read(body().to_string().as_bytes()).unwrap()
	}

	/// The fields `change` makes the set refused for.
	fn refused(change: impl FnOnce(&mut Value)) -> Vec<String> {
		let mut body = body();
		change(&mut body);
		read(body.to_string().as_bytes()).unwrap_err().into_iter().map(|(field, _)| field).collect()
	}

	#[test]
	fn a_set_gives_its_cards_and_window() {
		let set = set();
		assert_eq!((set.id.as_str(), set.window.due.as_str()), ("2027-w02-react", "2027-01-17T23:59:00-08:00"));
		let cards: Vec<(&str, Kind)> = set.cards.iter().map(|card| (card.id.as_str(), card.kind)).collect();
		assert_eq!(cards, [("q1", Kind::Knowledge), ("q2", Kind::Knowledge), ("q3", Kind::Decision)]);
		assert_eq!(mailbox_name(&set.id), "quickfire-set-2027-w02-react.json");
	}

	/// The set never says an answer: a field the format does not have is
	/// refused at every depth, however it is written.
	#[test]
	fn a_set_with_anything_the_format_lacks_is_refused() {
		assert_eq!(refused(|set| set["answers"] = json!({ "q1": "B" })), ["body"]);
		assert_eq!(refused(|set| set["cards"][0]["answer"] = json!("B")), ["body"]);
		assert_eq!(refused(|set| set["cards"][0]["choices"][1]["right"] = json!(true)), ["body"]);
		assert_eq!(refused(|set| set["cards"][1]["code"]["note"] = json!("B")), ["body"]);
		assert_eq!(refused(|set| set["cards"][0]["code"] = json!(null)), ["body"], "left out, never null");
		assert_eq!(refused(|set| set["cards"][0]["choices"][0] = json!(["A", "useMemo"])), ["body"], "a list is no object");
		let twice = body().to_string().replacen("\"by\":", "\"by\":\"the answer is B\",\"by\":", 1);
		assert!(read(twice.as_bytes()).is_err(), "a field given twice");
		assert_eq!(refused(|set| drop(set.as_object_mut().unwrap().remove("by"))), ["body"]);
		assert!(read(&vec![b' '; SET_CEILING + 1]).is_err());
	}

	#[test]
	fn a_set_that_breaks_the_format_says_every_problem() {
		assert_eq!(refused(|set| set["schema"] = json!("some-ui.quickfire-set/2")), ["schema"]);
		assert_eq!(refused(|set| set["id"] = json!("2027-w02-rust")), ["id"], "another topic's");
		assert_eq!(refused(|set| set["id"] = json!("2027-w03-react")), ["opens", "due"], "another week's");
		assert_eq!(refused(|set| set["opens"] = json!("2027-01-11T00:00:00Z")), ["opens"], "not the owner's Monday");
		assert_eq!(refused(|set| set["by"] = json!("")), ["by"]);
		assert_eq!(refused(|set| set["cards"] = json!([])), ["cards"]);
		assert_eq!(refused(|set| set["cards"][1]["id"] = json!("q3")), ["cards[1].id"]);
		assert_eq!(refused(|set| set["cards"][0]["question"] = json!("")), ["cards[0].question"]);
		assert_eq!(refused(|set| set["cards"][0]["choices"][1]["id"] = json!("C")), ["cards[0].choices"]);
		assert_eq!(refused(|set| set["cards"][0]["choices"] = json!([{ "id": "A", "text": "one" }])), ["cards[0].choices"]);
		assert_eq!(refused(|set| set["cards"][0]["subject"] = json!("rust")), ["cards[0].subject"]);
		assert_eq!(refused(|set| drop(set["cards"][0].as_object_mut().unwrap().remove("level"))), ["cards[0].level"]);
		assert_eq!(refused(|set| set["cards"][2]["level"] = json!("everyday")), ["cards[2].kind"]);
		assert_eq!(refused(|set| set["cards"][0]["level"] = json!("often")), ["body"]);
		let mut thirteen = body();
		let card = thirteen["cards"][0].clone();
		thirteen["cards"] = (0..13)
			.map(|n| {
				let mut card = card.clone();
				card["id"] = json!(super::card_id(n));
				card
			})
			.collect();
		assert_eq!(read(thirteen.to_string().as_bytes()).unwrap_err()[0].0, "cards");
	}

	/// Summer's Pacific offset is another: the week's window is the owner's
	/// clock's, not a fixed offset's.
	#[test]
	fn a_summer_weeks_window_is_in_summer_time() {
		let mut summer = body();
		summer["id"] = json!("2027-w27-react");
		summer["opens"] = json!("2027-07-05T00:00:00-07:00");
		summer["due"] = json!("2027-07-11T23:59:00-07:00");
		assert!(read(summer.to_string().as_bytes()).is_ok());
		summer["due"] = json!("2027-07-11T23:59:00-08:00");
		assert!(read(summer.to_string().as_bytes()).is_err());
	}

	#[test]
	fn a_ref_names_a_set_and_a_card_a_set_can_have() {
		assert_eq!(parse_ref("2027-w02-react:q1"), Some(("2027-w02-react", "q1")));
		assert_eq!(parse_ref("2027-w02-decisions:q12"), Some(("2027-w02-decisions", "q12")));
		assert_eq!(parse_ref("2027-w02-react-2:q1"), Some(("2027-w02-react-2", "q1")));
		for not in [
			"2027-w02-react",
			"2027-w02:q1",
			"2027-w02-go:q1",
			"2027-w02-react:q0",
			"2027-w02-react:q01",
			"2027-w02-react:q13",
			"2027-w02-react:q1:B",
		] {
			assert_eq!(parse_ref(not), None, "{not}");
		}
		assert!(!is_set_id("2027-w54-react") && !is_set_id("react"));
	}

	/// A week's later rounds are numbered 2 to 7, each its own set in the same
	/// window; the first keeps the id without a number.
	#[test]
	fn a_later_round_is_a_set_of_its_week() {
		for id in ["2027-w02-react-2", "2027-w02-react-7"] {
			let mut round = body();
			round["id"] = json!(id);
			let set = read(round.to_string().as_bytes()).unwrap();
			assert_eq!((set.id.as_str(), set.window.opens.as_str()), (id, "2027-01-11T00:00:00-08:00"));
			round["opens"] = json!("2027-01-13T00:00:00-08:00");
			assert!(read(round.to_string().as_bytes()).is_err(), "{id} opens with its week");
		}
		for not in ["1", "8", "0", "02", "10", "r2", ""] {
			assert_eq!(refused(|set| set["id"] = json!(String::from("2027-w02-react-") + not)), ["id"], "{not}");
		}
		assert_eq!(refused(|set| set["id"] = json!("2027-w02-react-2-2")), ["id"]);
		assert_eq!(refused(|set| set["id"] = json!("2027-w02-rust-2")), ["id"], "another topic's");
	}

	/// What a pick is refused for is the set's and the clock's: every choice a
	/// card offers is taken alike.
	#[test]
	fn a_pick_is_checked_against_its_set() {
		let set = set();
		let at = "2027-01-12T10:00:00-08:00";
		let fields = |body: &str, card: &str, at: &str| -> Vec<String> {
			read_pick(body.as_bytes(), &set, (card, at), NOW).map_or_else(|problems| problems.into_iter().map(|(field, _)| field).collect(), |_| Vec::new())
		};
		for choice in ["A", "B", "C", "D"] {
			let body = json!({ "choice": choice }).to_string();
			assert_eq!(read_pick(body.as_bytes(), &set, ("q1", at), NOW).unwrap().choice, choice);
		}
		assert_eq!(fields(r#"{"choice":"E"}"#, "q1", at), ["choice"], "q1 offers four");
		assert_eq!(fields(r#"{"choice":"C"}"#, "q2", at), ["choice"], "q2 offers two");
		assert_eq!(fields(r#"{"choice":"b"}"#, "q1", at), ["choice"]);
		assert_eq!(fields(r#"{"choice":"A"}"#, "q9", "soon"), ["card", "at"]);
		assert_eq!(fields(r#"{"choice":"A"}"#, "q3", at), ["card"], "a decision");
		assert_eq!(fields(r#"{"choice":"A"}"#, "q1", "2027-01-13T10:00:00Z"), ["at"], "ahead of home's clock");
		assert_eq!(fields(r#"{"choice":"A","right":true}"#, "q1", at), ["body"]);
		assert_eq!(fields(r#"{"choice":"A","choice":"B"}"#, "q1", at), ["body"], "a choice given twice");
		assert_eq!(fields(r#"["A"]"#, "q1", at), ["body"]);
	}

	/// Every pick is kept, in the order they were made whatever order they
	/// came in, and only the subject reads theirs.
	#[tokio::test]
	async fn every_pick_is_kept_and_the_latest_is_last() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		let pick = |choice: &str, at: &str| Pick {
			card: String::from("q1"),
			choice: choice.to_owned(),
			at: at.to_owned(),
		};
		// 19:00 and 18:00 UTC: as text, the later one sorts first.
		let (late, early) = (pick("B", "2027-01-12T11:00:00-08:00"), pick("A", "2027-01-12T18:00:00Z"));
		assert_eq!(put_pick(&mut conn, "a", SET, &late, NOW).await.unwrap(), Change::Added);
		assert_eq!(put_pick(&mut conn, "a", SET, &early, NOW).await.unwrap(), Change::Added);
		assert_eq!(put_pick(&mut conn, "a", SET, &late, NOW).await.unwrap(), Change::Unchanged);
		let same_moment = pick("B", "2027-01-12T19:00:00Z");
		assert_eq!(
			put_pick(&mut conn, "a", SET, &same_moment, NOW).await.unwrap(),
			Change::Unchanged,
			"one instant, two offsets"
		);
		let other = pick("C", "2027-01-12T19:00:00Z");
		assert!(matches!(put_pick(&mut conn, "a", SET, &other, NOW).await, Err(RoundError::Rewritten)));
		let elsewhere = Pick {
			card: String::from("q2"),
			..other
		};
		assert_eq!(
			put_pick(&mut conn, "a", SET, &elsewhere, NOW).await.unwrap(),
			Change::Added,
			"another card's moment is its own"
		);
		let held: Vec<(String, String)> = picks(&mut conn, "a", SET).await.unwrap().into_iter().map(|pick| (pick.card, pick.choice)).collect();
		assert_eq!(
			held.iter().filter(|(card, _)| card == "q1").map(|(_, choice)| choice.as_str()).collect::<Vec<_>>(),
			["A", "B"]
		);
		assert!(picks(&mut conn, "b", SET).await.unwrap().is_empty());
		assert!(picks(&mut conn, "a", "2027-w02-rust").await.unwrap().is_empty());
	}

	#[tokio::test]
	async fn a_pick_is_never_rewritten_and_leaves_with_its_account() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		for statement in [
			"INSERT INTO account (subject_id, user_handle) VALUES ('a', 'a')",
			"INSERT INTO quickfire_pick (subject_id, set_id, card, at, choice, received_at) VALUES ('a', '2027-w02-react', 'q1', 'then', 'A', 'now')",
		] {
			sqlx::query(statement).execute(&pool).await.unwrap();
		}
		for statement in ["UPDATE quickfire_pick SET choice = 'B'", "DELETE FROM quickfire_pick"] {
			assert!(sqlx::query(statement).execute(&pool).await.is_err(), "{statement}");
		}
		sqlx::query("DELETE FROM account").execute(&pool).await.unwrap();
		let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM quickfire_pick").fetch_one(&pool).await.unwrap();
		assert_eq!(left, 0);
	}
}
