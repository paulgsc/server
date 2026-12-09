//! What the Jobs brief routine writes for a job that waits on the owner.
//!
//! A brief or a prep plan (`some-ui.job-brief/1`, paulgsc/some-ui
//! `packages/job-desk` `brief.ts`, JOBMAIL-BRIEF, paulgsc/some-ui#3789).
//! Pure: no database.
//!
//! Home keeps each file the routine puts in the mailbox's `brief` folder as
//! `job-brief-<outcomeId>.json` or `job-prep-<outcomeId>.json` (`-r<n>` on
//! from 2 for a correction), verbatim, and serves it to the phone; it reads
//! one only to refuse what is not one. This mirrors `JobBriefSchema` by hand,
//! as the mailbox Worker does: every object strict, every list and text held
//! to the schema's bounds, each text counted in code points as zod 4 counts
//! them. A point is at most 240 (`MAX_POINT`, C1972, one bound since
//! paulgsc/some-ui#3809).
//!
//! The routine's own findings (`briefFindings`: words per point, sources
//! cited, a prep naming no company) are its checks before it puts a file,
//! not the schema's, and home does not repeat them.

use serde::{Deserialize, Deserializer};

/// What a brief or a prep plan is put as.
pub const BRIEF_SCHEMA: &str = "some-ui.job-brief/1";

/// What a brief's file name starts with.
pub const BRIEF_PREFIX: &str = "job-brief-";

/// What a prep plan's file name starts with.
pub const PREP_PREFIX: &str = "job-prep-";

const MAX_APPLIED_PART: usize = 200;
const MAX_POINTS: usize = 3;
const MAX_POINT: usize = 240;
const MAX_SOURCES: usize = 12;
const MAX_SOURCE_TITLE: usize = 120;
const MAX_EVIDENCE: usize = 120;
const MAX_STEP_TITLE: usize = 80;
const MAX_URL: usize = 2_048;
const MIN_STEPS: usize = 3;
const STEP_MINUTES: std::ops::RangeInclusive<f64> = 5.0..=240.0;

/// A text as `AppliedPartSchema` takes one: 1 to `most` code points, no
/// control character (U+0000 to U+001F, U+007F to U+009F), and no white
/// space at either end (Unicode `White_Space`, as `str::trim` knows it).
fn is_line(text: &str, most: usize) -> bool {
	!text.is_empty() && text.trim() == text && !text.chars().any(char::is_control) && text.chars().count() <= most
}

/// The phone's id for an event (`EventIdSchema`).
fn is_event_id(text: &str) -> bool {
	!text.is_empty() && text.len() <= 64 && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// `company|title|location` as `FingerprintSchema` takes it: three parts,
/// none empty, no bar in any.
fn is_fingerprint(text: &str) -> bool {
	text.split('|').count() == 3 && text.split('|').all(|part| !part.is_empty())
}

/// A source's id, as a point cites it: `s1` to `s12`.
fn is_source_id(text: &str) -> bool {
	text
		.strip_prefix('s')
		.is_some_and(|n| !n.starts_with('0') && n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)))
}

/// An `https` link, at most [`MAX_URL`] characters, as `z.url({ protocol:
/// /^https$/ })` takes one: trimmed, its scheme `https` in any case, and
/// something after it. Home checks no more than that, so it never refuses a
/// link the phone's URL parse would take; the phone parses the rest.
fn is_https(text: &str) -> bool {
	let link = text.trim();
	text.chars().count() <= MAX_URL && link.len() > 6 && link.get(..6).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https:"))
}

/// An instant as `z.iso.datetime()` takes one: UTC (`Z`), to the minute or
/// finer, on a real calendar day.
fn is_written(text: &str) -> bool {
	let Some(bare) = text.strip_suffix('Z') else {
		return false;
	};
	// To the minute alone: `YYYY-MM-DDTHH:MM`.
	let full = if bare.len() == 16 { String::from(bare) + ":00" } else { String::from(bare) };
	let shape = full.len() >= 19
		&& full.bytes().enumerate().all(|(n, byte)| match n {
			4 | 7 => byte == b'-',
			10 => byte == b'T',
			13 | 16 => byte == b':',
			19 => byte == b'.',
			_ => byte.is_ascii_digit(),
		}) && full.len() != 20;
	shape && chrono::NaiveDateTime::parse_from_str(&full, "%Y-%m-%dT%H:%M:%S%.f").is_ok()
}

/// A field that may be `null` but must be there (zod's `.nullable()`).
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
	Option::<T>::deserialize(deserializer)
}

/// What a file is (`kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
	Brief,
	Prep,
}

impl Kind {
	/// What its file name starts with.
	#[must_use]
	pub const fn prefix(self) -> &'static str {
		match self {
			Self::Brief => BRIEF_PREFIX,
			Self::Prep => PREP_PREFIX,
		}
	}
}

/// The next step the file is for (`WAITING_OUTCOMES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Step {
	Reply,
	Screen,
	Interview,
	Offer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Readiness {
	Ready,
	Unsure,
	NotReady,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Call {
	Go,
	NoGo,
}

/// A card's name, in the order a brief holds them (`BRIEF_CARDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum CardName {
	About,
	Highlights,
	Lowlights,
	FitFor,
	FitAgainst,
	Verdict,
}

const CARDS: [CardName; 6] = [
	CardName::About,
	CardName::Highlights,
	CardName::Lowlights,
	CardName::FitFor,
	CardName::FitAgainst,
	CardName::Verdict,
];

/// What a prep step prepares for (`PREP_PARTS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Part {
	PhoneScreen,
	Assessment,
	Interview,
	Offer,
	Reply,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
	id: String,
	url: String,
	title: String,
}

/// Where a point came from: a web source, or the résumé evidence a fit
/// restates; exactly one.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Cite {
	Source(SourceCite),
	Evidence(EvidenceCite),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceCite {
	source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceCite {
	evidence: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Point {
	text: String,
	cites: Vec<Cite>,
}

/// A card; only the verdict makes a call.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Card {
	#[serde(rename = "card")]
	name: CardName,
	#[serde(default, deserialize_with = "present")]
	call: Option<Call>,
	points: Vec<Point>,
}

/// A field left out when it does not apply: present, it holds a value.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
	T::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrepStep {
	/// Held to its list by its type alone.
	#[serde(rename = "part")]
	_part: Part,
	title: String,
	/// A whole number, as `z.int()` takes one: `30` or `30.0` alike.
	minutes: f64,
	points: Vec<Point>,
}

/// The file, by its kind.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum File {
	#[serde(rename_all = "camelCase")]
	Brief {
		schema: String,
		outcome_id: String,
		#[serde(deserialize_with = "nullable")]
		fingerprint: Option<String>,
		/// Held to its list by its type alone.
		#[serde(rename = "step")]
		_step: Step,
		written: String,
		sources: Vec<Source>,
		company: String,
		#[serde(deserialize_with = "nullable")]
		role: Option<String>,
		cards: Vec<Card>,
	},
	#[serde(rename_all = "camelCase")]
	Prep {
		schema: String,
		outcome_id: String,
		#[serde(deserialize_with = "nullable")]
		fingerprint: Option<String>,
		/// Held to its list by its type alone.
		#[serde(rename = "step")]
		_step: Step,
		written: String,
		sources: Vec<Source>,
		/// Held to its list, or `null`, by its type alone.
		#[serde(rename = "readiness", deserialize_with = "nullable")]
		_readiness: Option<Readiness>,
		steps: Vec<PrepStep>,
	},
}

fn points_ok(points: &[Point]) -> bool {
	(1..=MAX_POINTS).contains(&points.len())
		&& points.iter().all(|point| {
			is_line(&point.text, MAX_POINT)
				&& !point.cites.is_empty()
				&& point.cites.iter().all(|cite| match cite {
					Cite::Source(cite) => is_source_id(&cite.source),
					Cite::Evidence(cite) => is_line(&cite.evidence, MAX_EVIDENCE),
				})
		})
}

fn common_ok(schema: &str, outcome_id: &str, fingerprint: Option<&str>, written: &str, sources: &[Source]) -> bool {
	schema == BRIEF_SCHEMA
		&& is_event_id(outcome_id)
		&& fingerprint.is_none_or(is_fingerprint)
		&& is_written(written)
		&& sources.len() <= MAX_SOURCES
		&& sources
			.iter()
			.all(|source| is_source_id(&source.id) && is_https(&source.url) && is_line(&source.title, MAX_SOURCE_TITLE))
}

fn cards_ok(cards: &[Card]) -> bool {
	cards.len() == CARDS.len()
		&& cards
			.iter()
			.zip(CARDS)
			.all(|(card, name)| card.name == name && (card.call.is_some() == (name == CardName::Verdict)) && points_ok(&card.points))
}

fn steps_ok(steps: &[PrepStep]) -> bool {
	steps.len() >= MIN_STEPS
		&& steps
			.iter()
			.all(|step| is_line(&step.title, MAX_STEP_TITLE) && step.minutes.fract() == 0.0 && STEP_MINUTES.contains(&step.minutes) && points_ok(&step.points))
}

/// Whether `name` is the file of `kind` for `outcome_id`.
///
/// Its first version, or a correction (`-r2` and on), as `isBriefFileFor`
/// reads one. Read for one id, never parsed from the name alone: an id may
/// itself end in `-r2`.
#[must_use]
pub fn is_file_for(name: &str, kind: Kind, outcome_id: &str) -> bool {
	let stem = String::from(kind.prefix()) + outcome_id;
	let Some(rest) = name.strip_prefix(stem.as_str()) else {
		return false;
	};
	if rest == ".json" {
		return true;
	}
	rest
		.strip_prefix("-r")
		.and_then(|rest| rest.strip_suffix(".json"))
		.is_some_and(|n| !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()) && n != "1")
}

/// Whether `name` is one a brief or a prep plan is put under: what home
/// reads as one, and refuses if it is not.
#[must_use]
pub fn is_brief_name(name: &str) -> bool {
	name.starts_with(BRIEF_PREFIX) || name.starts_with(PREP_PREFIX)
}

/// Whether `bytes`, put as `name`, is a brief or a prep plan under its own
/// name: the schema `JobBriefSchema` holds, strictly, named for the outcome
/// it answers.
#[must_use]
pub fn reads(name: &str, bytes: &[u8]) -> bool {
	let Ok(file) = serde_json::from_slice::<File>(bytes) else {
		return false;
	};
	match file {
		File::Brief {
			schema,
			outcome_id,
			fingerprint,
			written,
			sources,
			company,
			role,
			cards,
			..
		} => {
			common_ok(&schema, &outcome_id, fingerprint.as_deref(), &written, &sources)
				&& is_line(&company, MAX_APPLIED_PART)
				&& role.as_deref().is_none_or(|role| is_line(role, MAX_APPLIED_PART))
				&& cards_ok(&cards)
				&& is_file_for(name, Kind::Brief, &outcome_id)
		}
		File::Prep {
			schema,
			outcome_id,
			fingerprint,
			written,
			sources,
			steps,
			..
		} => common_ok(&schema, &outcome_id, fingerprint.as_deref(), &written, &sources) && steps_ok(&steps) && is_file_for(name, Kind::Prep, &outcome_id),
	}
}

#[cfg(test)]
mod tests {
	use super::{is_file_for, reads, Kind};
	use serde_json::{json, Value};

	const BRIEF: &str = include_str!("../testdata/sample.brief.json");
	const PREP: &str = include_str!("../testdata/sample.prep.json");
	const ID: &str = "mail-18c2f0a9b3d4e5f7";

	fn brief() -> Value {
		serde_json::from_str(BRIEF).unwrap()
	}

	fn prep() -> Value {
		serde_json::from_str(PREP).unwrap()
	}

	fn named(kind: &str) -> String {
		String::from("job-") + kind + "-" + ID + ".json"
	}

	fn takes(name: &str, value: &Value) -> bool {
		reads(name, value.to_string().as_bytes())
	}

	/// The samples `@some-ui/job-desk` ships read, under their own names and
	/// their corrections', and under no other.
	#[test]
	fn the_job_desks_samples_read_under_their_own_names() {
		assert!(reads(&named("brief"), BRIEF.as_bytes()));
		assert!(reads(&named("prep"), PREP.as_bytes()));
		assert!(reads(&(String::from("job-brief-") + ID + "-r2.json"), BRIEF.as_bytes()));
		assert!(reads(&(String::from("job-prep-") + ID + "-r12.json"), PREP.as_bytes()));
		for name in [
			named("prep"),
			String::from("job-brief-mail-other.json"),
			String::from("job-brief-") + ID + "-r1.json",
			String::from("job-brief-") + ID + "-r02.json",
			String::from("job-brief-") + ID + "-r.json",
			String::from("job-brief-") + ID,
		] {
			assert!(!reads(&name, BRIEF.as_bytes()), "{name}");
		}
	}

	/// An id may itself end in `-r2`: a name is read for one id.
	#[test]
	fn a_name_is_read_for_one_id() {
		assert!(is_file_for("job-brief-mail-r2.json", Kind::Brief, "mail-r2"));
		assert!(is_file_for("job-brief-mail-r2.json", Kind::Brief, "mail"));
		assert!(is_file_for("job-brief-mail-r2-r3.json", Kind::Brief, "mail-r2"));
		assert!(!is_file_for("job-prep-mail.json", Kind::Brief, "mail"));
	}

	/// Every object is strict and every bound the schema's: a key beyond it,
	/// another schema or kind, a card out of order or missing, a call off the
	/// verdict, a text blank at an end, or too few steps is refused.
	#[test]
	fn a_file_off_the_schema_is_refused() {
		let name = named("brief");
		let mut off: Vec<(&str, Value)> = Vec::new();
		let mut extra = brief();
		extra["mood"] = json!("tired");
		off.push(("a key beyond the schema", extra));
		let mut schema = brief();
		schema["schema"] = json!("some-ui.job-brief/2");
		off.push(("another schema", schema));
		let mut kind = brief();
		kind["kind"] = json!("memo");
		off.push(("another kind", kind));
		let mut swapped = brief();
		swapped["cards"].as_array_mut().unwrap().swap(0, 1);
		off.push(("cards out of order", swapped));
		let mut five = brief();
		five["cards"].as_array_mut().unwrap().pop();
		off.push(("a card missing", five));
		let mut call = brief();
		call["cards"][0]["call"] = json!("go");
		off.push(("a call off the verdict", call));
		let mut silent = brief();
		silent["cards"][5].as_object_mut().unwrap().remove("call");
		off.push(("a verdict with no call", silent));
		let mut blank = brief();
		blank["company"] = json!("Acme ");
		off.push(("a company blank at its end", blank));
		let mut uncited = brief();
		uncited["cards"][0]["points"][0]["cites"] = json!([]);
		off.push(("a point citing nothing", uncited));
		let mut both = brief();
		both["cards"][0]["points"][0]["cites"] = json!([{ "source": "s1", "evidence": "resume" }]);
		off.push(("a cite naming both", both));
		let mut far = brief();
		far["cards"][0]["points"][0]["cites"] = json!([{ "source": "s13" }]);
		off.push(("a source past s12", far));
		let mut long = brief();
		long["cards"][0]["points"][0]["text"] = json!("a".repeat(241));
		off.push(("a point past 240 code points", long));
		let mut four = brief();
		let point = four["cards"][1]["points"][0].clone();
		four["cards"][1]["points"] = json!([point.clone(), point.clone(), point.clone(), point]);
		off.push(("four points on a card", four));
		let mut plain = brief();
		plain["sources"][0]["url"] = json!("http://acme.example/about");
		off.push(("a link that is not https", plain));
		let mut written = brief();
		written["written"] = json!("2026-12-09T16:05:00+00:00");
		off.push(("an instant not in UTC", written));
		let mut absent = brief();
		absent.as_object_mut().unwrap().remove("role");
		off.push(("a role left out, not null", absent));
		for (why, value) in off {
			assert!(!takes(&name, &value), "{why}");
		}

		let name = named("prep");
		let mut short = prep();
		short["steps"].as_array_mut().unwrap().truncate(2);
		assert!(!takes(&name, &short), "too few steps");
		let mut long = prep();
		long["steps"][0]["minutes"] = json!(241);
		assert!(!takes(&name, &long), "a step past four hours");
		let mut part = prep();
		part["steps"][0]["minutes"] = json!(30.5);
		assert!(!takes(&name, &part), "a step of part of a minute");
		let mut plain = prep();
		plain["sources"][0]["url"] = json!("ftp://guides.example/sql-screen");
		assert!(!takes(&name, &plain), "a link that is not https");
		let mut cards = prep();
		cards["cards"] = brief()["cards"].clone();
		assert!(!takes(&name, &cards), "a prep holds no cards");
	}

	/// What the schema leaves open reads: a fingerprint, a role or a
	/// readiness of `null`, an instant to the minute, and a point of 240 code
	/// points (`MAX_POINT`, C1972), however many bytes they take.
	#[test]
	fn what_the_schema_leaves_open_reads() {
		let mut longest = brief();
		longest["cards"][0]["points"][0]["text"] = json!("\u{1F600}".repeat(240));
		assert!(takes(&named("brief"), &longest), "240 code points");
		let mut open = brief();
		open["fingerprint"] = Value::Null;
		open["role"] = Value::Null;
		open["written"] = json!("2026-12-09T16:05Z");
		assert!(takes(&named("brief"), &open));
		let mut loud = brief();
		loud["sources"][0]["url"] = json!(" HTTPS://acme.example/about ");
		assert!(takes(&named("brief"), &loud), "a link the phone's URL parse takes");
		let mut unsaid = prep();
		unsaid["steps"][0]["minutes"] = json!(15.0);
		unsaid["readiness"] = Value::Null;
		unsaid["written"] = json!("2026-12-09T16:05:00.123456Z");
		assert!(takes(&named("prep"), &unsaid));
	}
}
