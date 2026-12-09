//! What the mail pass writes when a reply asks the owner for a next step.
//!
//! The deck (`some-ui.job-brief/2`, paulgsc/some-ui `packages/job-desk`
//! `brief.ts`, JOBMAIL-STEP, paulgsc/some-ui#3789): the step itself as
//! facts (its kind, by when, how long, and the employer's page), then the
//! job, the company, why the owner fits, why they might not, and a
//! suggestion. Pure: no database.
//!
//! Home keeps each file the mail pass puts in the mailbox's `brief` folder
//! as `job-brief-<outcomeId>.json` (`-r<n>` on from 2 for a correction),
//! verbatim, and serves it to the phone; it reads one only to refuse what is
//! not one. This mirrors `JobBriefSchema` by hand, as the mailbox Worker
//! does: every object strict, every list and text held to the schema's
//! bounds, each text counted in code points as zod 4 counts them, and never
//! stricter than the phone's parse (C1956). A point is at most 240
//! (`MAX_POINT`, C1972).
//!
//! `/1` (a six-card company brief, or a `job-prep-` plan) is retired whole:
//! its pass never ran, so home holds none. A `job-prep-` name is still read
//! as a brief's, so one that arrived would be refused, never kept unread.
//!
//! The mail pass's own findings (`briefFindings`: words per point, sources
//! cited, a step's kind that fits its outcome) are its checks before it puts
//! a file, not the schema's, and home does not repeat them.

use serde::{Deserialize, Deserializer};

/// What a deck is put as.
pub const BRIEF_SCHEMA: &str = "some-ui.job-brief/2";

/// What a deck's file name starts with.
pub const BRIEF_PREFIX: &str = "job-brief-";

/// What the retired prep plan's file name started with: refused if put.
const PREP_PREFIX: &str = "job-prep-";

const MAX_APPLIED_PART: usize = 200;
const MAX_POINTS: usize = 3;
const MAX_POINT: usize = 240;
const MAX_SOURCES: usize = 12;
const MAX_SOURCE_TITLE: usize = 120;
const MAX_EVIDENCE: usize = 120;
const MAX_URL: usize = 2_048;
/// How long a step may say it takes, in minutes (`MAX_STEP_MINUTES`).
const STEP_MINUTES: std::ops::RangeInclusive<f64> = 1.0..=480.0;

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
	link.chars().count() <= MAX_URL && link.len() > 6 && link.get(..6).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https:"))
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

/// A day as `z.iso.date()` takes one: `YYYY-MM-DD`, a real calendar day.
fn is_day(text: &str) -> bool {
	text.len() == 10
		&& text
			.bytes()
			.enumerate()
			.all(|(n, byte)| if n == 4 || n == 7 { byte == b'-' } else { byte.is_ascii_digit() })
		&& chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

/// What the mail pass read the reply as (`WAITING_OUTCOMES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Outcome {
	Reply,
	Screen,
	Interview,
	Offer,
}

/// What the reply asks the owner to do next (`NEXT_STEP_KINDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum StepKind {
	PhoneScreen,
	Assessment,
	Interview,
	Form,
	Offer,
	Reply,
}

/// The suggestion on going through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Call {
	Go,
	NoGo,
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

/// One card, by its name: the step's facts, or one to three points (and,
/// on the suggestion, a call).
#[derive(Debug, Deserialize)]
#[serde(tag = "card", rename_all = "kebab-case", deny_unknown_fields)]
enum Card {
	Step {
		/// Held to its list by its type alone.
		#[serde(rename = "kind")]
		_kind: StepKind,
		#[serde(deserialize_with = "nullable")]
		by: Option<String>,
		/// A whole number, as `z.int()` takes one: `30` or `30.0` alike.
		#[serde(deserialize_with = "nullable")]
		minutes: Option<f64>,
		#[serde(deserialize_with = "nullable")]
		portal: Option<String>,
	},
	Job {
		points: Vec<Point>,
	},
	Company {
		points: Vec<Point>,
	},
	FitFor {
		points: Vec<Point>,
	},
	FitAgainst {
		points: Vec<Point>,
	},
	Suggestion {
		/// Held to its list by its type alone.
		#[serde(rename = "call")]
		_call: Call,
		points: Vec<Point>,
	},
}

/// The deck.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct File {
	schema: String,
	outcome_id: String,
	#[serde(deserialize_with = "nullable")]
	fingerprint: Option<String>,
	/// Held to its list by its type alone.
	#[serde(rename = "outcome")]
	_outcome: Outcome,
	written: String,
	sources: Vec<Source>,
	company: String,
	#[serde(deserialize_with = "nullable")]
	role: Option<String>,
	cards: Vec<Card>,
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

/// The six cards, each in its place (`BRIEF_CARDS`): the step, the job, the
/// company, the fit for, the fit against, the suggestion.
fn cards_ok(cards: &[Card]) -> bool {
	match cards {
		[Card::Step { by, minutes, portal, .. }, Card::Job { points: job }, Card::Company { points: company }, Card::FitFor { points: fit_for }, Card::FitAgainst { points: fit_against }, Card::Suggestion { points: suggestion, .. }] => {
			by.as_deref().is_none_or(is_day)
				&& minutes.is_none_or(|minutes| minutes.fract() == 0.0 && STEP_MINUTES.contains(&minutes))
				&& portal.as_deref().is_none_or(is_https)
				&& [job, company, fit_for, fit_against, suggestion].into_iter().all(|points| points_ok(points))
		}
		_ => false,
	}
}

/// Whether `name` is the deck for `outcome_id`.
///
/// Its first version, or a correction (`-r2` and on), as `isBriefFileFor`
/// reads one. Read for one id, never parsed from the name alone: an id may
/// itself end in `-r2`.
#[must_use]
pub fn is_file_for(name: &str, outcome_id: &str) -> bool {
	let stem = String::from(BRIEF_PREFIX) + outcome_id;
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

/// Whether `name` is one a deck is put under, or the retired prep plan was:
/// what home reads as a brief, and refuses if it is not one.
#[must_use]
pub fn is_brief_name(name: &str) -> bool {
	name.starts_with(BRIEF_PREFIX) || name.starts_with(PREP_PREFIX)
}

/// Whether `bytes`, put as `name`, is a deck under its own name: the schema
/// `JobBriefSchema` holds, strictly, named for the reply it answers.
#[must_use]
pub fn reads(name: &str, bytes: &[u8]) -> bool {
	let Ok(file) = serde_json::from_slice::<File>(bytes) else {
		return false;
	};
	file.schema == BRIEF_SCHEMA
		&& is_event_id(&file.outcome_id)
		&& file.fingerprint.as_deref().is_none_or(is_fingerprint)
		&& is_written(&file.written)
		&& file.sources.len() <= MAX_SOURCES
		&& file
			.sources
			.iter()
			.all(|source| is_source_id(&source.id) && is_https(&source.url) && is_line(&source.title, MAX_SOURCE_TITLE))
		&& is_line(&file.company, MAX_APPLIED_PART)
		&& file.role.as_deref().is_none_or(|role| is_line(role, MAX_APPLIED_PART))
		&& cards_ok(&file.cards)
		&& is_file_for(name, &file.outcome_id)
}

#[cfg(test)]
mod tests {
	use super::{is_file_for, reads};
	use serde_json::{json, Value};

	/// `@some-ui/job-desk`'s `src/sample.brief.json`, copied.
	const BRIEF: &str = include_str!("../testdata/sample.brief.json");
	const ID: &str = "mail-18c2f0a9b3d4e5f7";

	fn brief() -> Value {
		serde_json::from_str(BRIEF).unwrap()
	}

	fn named() -> String {
		String::from("job-brief-") + ID + ".json"
	}

	fn takes(name: &str, value: &Value) -> bool {
		reads(name, value.to_string().as_bytes())
	}

	/// The sample `@some-ui/job-desk` ships reads, under its own name and its
	/// corrections', and under no other: never a retired prep plan's.
	#[test]
	fn the_job_desks_sample_reads_under_its_own_names() {
		assert!(reads(&named(), BRIEF.as_bytes()));
		assert!(reads(&(String::from("job-brief-") + ID + "-r2.json"), BRIEF.as_bytes()));
		assert!(reads(&(String::from("job-brief-") + ID + "-r12.json"), BRIEF.as_bytes()));
		for name in [
			String::from("job-prep-") + ID + ".json",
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
		assert!(is_file_for("job-brief-mail-r2.json", "mail-r2"));
		assert!(is_file_for("job-brief-mail-r2.json", "mail"));
		assert!(is_file_for("job-brief-mail-r2-r3.json", "mail-r2"));
		assert!(!is_file_for("job-prep-mail.json", "mail"));
	}

	/// Every object is strict and every bound the schema's: a key beyond it,
	/// another schema, a card out of order or missing, a call off the
	/// suggestion, a step's fact off its shape, a text blank at an end.
	#[test]
	fn a_file_off_the_schema_is_refused() {
		let name = named();
		let mut off: Vec<(&str, Value)> = Vec::new();
		let mut extra = brief();
		extra["mood"] = json!("tired");
		off.push(("a key beyond the schema", extra));
		let mut retired = brief();
		retired["schema"] = json!("some-ui.job-brief/1");
		off.push(("the retired /1", retired));
		let mut kind = brief();
		kind["kind"] = json!("brief");
		off.push(("a /1 kind", kind));
		let mut outcome = brief();
		outcome["outcome"] = json!("rejected");
		off.push(("an outcome that asks nothing", outcome));
		let mut swapped = brief();
		swapped["cards"].as_array_mut().unwrap().swap(1, 2);
		off.push(("cards out of order", swapped));
		let mut five = brief();
		five["cards"].as_array_mut().unwrap().pop();
		off.push(("a card missing", five));
		let mut seven = brief();
		let job = seven["cards"][1].clone();
		seven["cards"].as_array_mut().unwrap().push(job);
		off.push(("a seventh card", seven));
		let mut call = brief();
		call["cards"][1]["call"] = json!("go");
		off.push(("a call off the suggestion", call));
		let mut silent = brief();
		silent["cards"][5].as_object_mut().unwrap().remove("call");
		off.push(("a suggestion with no call", silent));
		let mut step_kind = brief();
		step_kind["cards"][0]["kind"] = json!("chat");
		off.push(("a step of no kind the phone knows", step_kind));
		let mut words = brief();
		words["cards"][0]["asks"] = json!("Book a time");
		off.push(("a step in words", words));
		let mut points = brief();
		points["cards"][0]["points"] = brief()["cards"][1]["points"].clone();
		off.push(("points on the step", points));
		let mut dated = brief();
		dated["cards"][0]["by"] = json!("2026-12-12T09:00:00Z");
		off.push(("a day with a time", dated));
		for (day, why) in [("2026-02-30", "a day not on the calendar"), (" 2026-1-02", "a day chrono alone would read")] {
			let mut no_day = brief();
			no_day["cards"][0]["by"] = json!(day);
			off.push((why, no_day));
		}
		let mut absent = brief();
		absent["cards"][0].as_object_mut().unwrap().remove("portal");
		off.push(("a portal left out, not null", absent));
		let mut plain = brief();
		plain["cards"][0]["portal"] = json!("http://assess.example/acme");
		off.push(("a portal that is not https", plain));
		for (minutes, why) in [(json!(0), "no minutes"), (json!(481), "past a working day"), (json!(30.5), "part of a minute")] {
			let mut long = brief();
			long["cards"][0]["minutes"] = minutes;
			off.push((why, long));
		}
		let mut blank = brief();
		blank["company"] = json!("Acme ");
		off.push(("a company blank at its end", blank));
		let mut uncited = brief();
		uncited["cards"][1]["points"][0]["cites"] = json!([]);
		off.push(("a point citing nothing", uncited));
		let mut both = brief();
		both["cards"][1]["points"][0]["cites"] = json!([{ "source": "s1", "evidence": "resume" }]);
		off.push(("a cite naming both", both));
		let mut far = brief();
		far["cards"][1]["points"][0]["cites"] = json!([{ "source": "s13" }]);
		off.push(("a source past s12", far));
		let mut long = brief();
		long["cards"][1]["points"][0]["text"] = json!("a".repeat(241));
		off.push(("a point past 240 code points", long));
		let mut four = brief();
		let point = four["cards"][1]["points"][0].clone();
		four["cards"][1]["points"] = json!([point.clone(), point.clone(), point.clone(), point]);
		off.push(("four points on a card", four));
		let mut source = brief();
		source["sources"][0]["url"] = json!("http://acme.example/about");
		off.push(("a source that is not https", source));
		let mut written = brief();
		written["written"] = json!("2026-12-09T16:05:00+00:00");
		off.push(("an instant not in UTC", written));
		let mut role = brief();
		role.as_object_mut().unwrap().remove("role");
		off.push(("a role left out, not null", role));
		for (why, value) in off {
			assert!(!takes(&name, &value), "{why}");
		}
	}

	/// What the schema leaves open reads: a fingerprint, a role and every
	/// fact of the step `null`, an instant to the minute, a whole number of
	/// minutes written `30.0`, a portal the phone's URL parse takes, and a
	/// point of 240 code points (`MAX_POINT`, C1972), however many bytes.
	#[test]
	fn what_the_schema_leaves_open_reads() {
		let mut longest = brief();
		longest["cards"][1]["points"][0]["text"] = json!("\u{1F600}".repeat(240));
		assert!(takes(&named(), &longest), "240 code points");
		let mut open = brief();
		open["fingerprint"] = Value::Null;
		open["role"] = Value::Null;
		open["written"] = json!("2026-12-09T16:05Z");
		open["cards"][0]["by"] = Value::Null;
		open["cards"][0]["minutes"] = Value::Null;
		open["cards"][0]["portal"] = Value::Null;
		assert!(takes(&named(), &open));
		let mut loud = brief();
		loud["cards"][0]["portal"] = json!(" HTTPS://assess.example/acme ");
		loud["cards"][0]["minutes"] = json!(30.0);
		assert!(takes(&named(), &loud), "a link the phone's URL parse takes");
		for kind in ["phone-screen", "assessment", "interview", "form", "offer", "reply"] {
			let mut any = brief();
			any["cards"][0]["kind"] = json!(kind);
			assert!(takes(&named(), &any), "{kind}");
		}
	}
}
