//! What the mail pass writes when a reply asks the owner for a next step.
//!
//! The deck (`some-ui.job-brief/3`, and `/2` before it; paulgsc/some-ui
//! `packages/job-desk` `brief.ts`, JOBMAIL-ACT and JOBMAIL-STEP,
//! paulgsc/some-ui#3789): the step itself as facts (its kind, by when, how
//! long, and how "Do it" does it), then the job, the company, what speaks
//! for and against the company and the role (`/3` only), why the owner fits,
//! why they might not, and a suggestion. `/3`'s step says how it is done as
//! `act`: the employer's page, or a reply ready in the owner's mail app;
//! `/2`'s as `portal`, the page alone. Both read for good: the mail pass
//! writes `/2` until its step switch is on, and every `/2` deck kept before
//! stays. Pure: no database.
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

/// What a deck is put as once the mail pass's step switch is on: eight
/// cards, the step's `act`.
pub const BRIEF_SCHEMA: &str = "some-ui.job-brief/3";

/// What a deck is put as before then, and every deck kept before: six
/// cards, the step's `portal`. Read for good.
pub const BRIEF_SCHEMA_2: &str = "some-ui.job-brief/2";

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
/// The longest address a ready reply goes to (`z.email().max(254)`).
const MAX_EMAIL: usize = 254;
/// The longest subject a ready reply carries (`MAX_REPLY_SUBJECT`).
const MAX_REPLY_SUBJECT: usize = 200;
/// The longest body a ready reply carries (`MAX_REPLY_BODY`).
const MAX_REPLY_BODY: usize = 1_500;

/// A text as `AppliedPartSchema` takes one: 1 to `most` code points, no
/// control character (U+0000 to U+001F, U+007F to U+009F), and no white
/// space at either end (Unicode `White_Space`, as `str::trim` knows it).
fn is_line(text: &str, most: usize) -> bool {
	!text.is_empty() && text.trim() == text && !text.chars().any(char::is_control) && text.chars().count() <= most
}

/// A ready reply's body as `StepActSchema` takes one: 1 to
/// [`MAX_REPLY_BODY`] code points, no control character but a tab and line
/// breaks (LF or CR), as a mail body holds them. White space at either end
/// is the body's own.
fn is_reply_body(text: &str) -> bool {
	!text.is_empty() && !text.chars().any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r')) && text.chars().count() <= MAX_REPLY_BODY
}

/// An address as zod 4's `z.email()` takes one (its `regexes.email`, zod
/// 4.6.6, which `@some-ui/job-desk` locks), at most [`MAX_EMAIL`] code
/// points:
/// `^(?:[A-Za-z0-9_'+\-]+\.)*[A-Za-z0-9_'+\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$`.
/// So the part before the one `@` is dot-separated runs of letters, digits
/// and `_'+-`, none empty, the last not ending in `'`; the part after is two
/// labels or more, each of letters, digits and `-` and starting with a letter
/// or digit, the last two letters or more. Exactly that, so home never
/// refuses an address the phone takes.
fn is_email(text: &str) -> bool {
	let local_char = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'\'' | b'+' | b'-');
	let Some((local, domain)) = text.split_once('@') else {
		return false;
	};
	let local_ok = local.split('.').all(|run| !run.is_empty() && run.bytes().all(local_char)) && !local.ends_with('\'');
	let labels: Vec<&str> = domain.split('.').collect();
	let domain_ok = labels.len() >= 2
		&& labels.split_last().is_some_and(|(last, rest)| {
			last.len() >= 2
				&& last.bytes().all(|c| c.is_ascii_alphabetic())
				&& rest
					.iter()
					.all(|label| label.bytes().next().is_some_and(|c| c.is_ascii_alphanumeric()) && label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
		});
	text.chars().count() <= MAX_EMAIL && local_ok && domain_ok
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

/// A `.nullable()` field one version has and the other has not.
#[derive(Debug, Default)]
enum Said<T> {
	/// Left out.
	#[default]
	Not,
	/// There, `null` or a value.
	As(Option<T>),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Said<T> {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		Option::<T>::deserialize(deserializer).map(Self::As)
	}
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

/// How "Do it" does a `/3` step (`StepActSchema`): the employer's page, or
/// a reply ready in the owner's mail app. Home holds a reply only as the
/// file it keeps, verbatim: it is the owner's own mail.
#[derive(Debug, Deserialize)]
#[serde(tag = "via", rename_all = "kebab-case", deny_unknown_fields)]
enum Act {
	Link { url: String },
	Reply { to: String, subject: String, body: String },
}

impl Act {
	fn is_ok(&self) -> bool {
		match self {
			Self::Link { url } => is_https(url),
			Self::Reply { to, subject, body } => is_email(to) && is_line(subject, MAX_REPLY_SUBJECT) && is_reply_body(body),
		}
	}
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
	/// `/3`'s step says `act` and no `portal`; `/2`'s says `portal` and no
	/// `act` ([`cards_ok`]): each, when said, may be `null`.
	Step {
		/// Held to its list by its type alone.
		#[serde(rename = "kind")]
		_kind: StepKind,
		#[serde(deserialize_with = "nullable")]
		by: Option<String>,
		/// A whole number, as `z.int()` takes one: `30` or `30.0` alike.
		#[serde(deserialize_with = "nullable")]
		minutes: Option<f64>,
		#[serde(default)]
		act: Said<Act>,
		#[serde(default)]
		portal: Said<String>,
	},
	Job {
		points: Vec<Point>,
	},
	Company {
		points: Vec<Point>,
	},
	Highlights {
		points: Vec<Point>,
	},
	Lowlights {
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

/// The step's day and minutes, as either version holds them.
fn step_facts_ok(by: Option<&str>, minutes: Option<f64>) -> bool {
	by.is_none_or(is_day) && minutes.is_none_or(|minutes| minutes.fract() == 0.0 && STEP_MINUTES.contains(&minutes))
}

/// The cards of a deck put as `schema`, each in its place: `/3`'s eight
/// (`BRIEF_CARDS`: the step, the job, the company, the highlights, the
/// lowlights, the fit for, the fit against, the suggestion), its step's
/// `act`; or `/2`'s six, every one but the highlights and lowlights, its
/// step's `portal`.
fn cards_ok(schema: &str, cards: &[Card]) -> bool {
	match (schema, cards) {
		(
			BRIEF_SCHEMA,
			[Card::Step {
				by,
				minutes,
				act: Said::As(act),
				portal: Said::Not,
				..
			}, Card::Job { points: job }, Card::Company { points: company }, Card::Highlights { points: highlights }, Card::Lowlights { points: lowlights }, Card::FitFor { points: fit_for }, Card::FitAgainst { points: fit_against }, Card::Suggestion { points: suggestion, .. }],
		) => {
			step_facts_ok(by.as_deref(), *minutes)
				&& act.as_ref().is_none_or(Act::is_ok)
				&& [job, company, highlights, lowlights, fit_for, fit_against, suggestion]
					.into_iter()
					.all(|points| points_ok(points))
		}
		(
			BRIEF_SCHEMA_2,
			[Card::Step {
				by,
				minutes,
				act: Said::Not,
				portal: Said::As(portal),
				..
			}, Card::Job { points: job }, Card::Company { points: company }, Card::FitFor { points: fit_for }, Card::FitAgainst { points: fit_against }, Card::Suggestion { points: suggestion, .. }],
		) => {
			step_facts_ok(by.as_deref(), *minutes)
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
/// `JobBriefSchema` holds, strictly, in either version, named for the reply
/// it answers.
#[must_use]
pub fn reads(name: &str, bytes: &[u8]) -> bool {
	let Ok(file) = serde_json::from_slice::<File>(bytes) else {
		return false;
	};
	is_event_id(&file.outcome_id)
		&& file.fingerprint.as_deref().is_none_or(is_fingerprint)
		&& is_written(&file.written)
		&& file.sources.len() <= MAX_SOURCES
		&& file
			.sources
			.iter()
			.all(|source| is_source_id(&source.id) && is_https(&source.url) && is_line(&source.title, MAX_SOURCE_TITLE))
		&& is_line(&file.company, MAX_APPLIED_PART)
		&& file.role.as_deref().is_none_or(|role| is_line(role, MAX_APPLIED_PART))
		&& cards_ok(&file.schema, &file.cards)
		&& is_file_for(name, &file.outcome_id)
}

#[cfg(test)]
mod tests {
	use super::{is_email, is_file_for, reads};
	use serde_json::{json, Value};

	/// `@some-ui/job-desk`'s `src/sample.brief.json`, copied: a `/3` deck.
	const BRIEF: &str = include_str!("../testdata/sample.brief.json");
	/// The same sample as `/2` wrote it (JOBMAIL-STEP), copied before `/3`.
	const BRIEF_2: &str = include_str!("../testdata/sample.brief.2.json");
	const ID: &str = "mail-18c2f0a9b3d4e5f7";

	fn brief() -> Value {
		serde_json::from_str(BRIEF).unwrap()
	}

	fn brief_2() -> Value {
		serde_json::from_str(BRIEF_2).unwrap()
	}

	fn named() -> String {
		String::from("job-brief-") + ID + ".json"
	}

	fn takes(name: &str, value: &Value) -> bool {
		reads(name, value.to_string().as_bytes())
	}

	fn reply() -> Value {
		json!({ "via": "reply", "to": "jo.recruiter+jobs@acme.example", "subject": "Re: Next steps", "body": "Hi Jo,\n\nThursday at 10 works.\r\n\tThanks" })
	}

	/// The samples `@some-ui/job-desk` ships, `/3` and `/2`, read, under
	/// their own name and their corrections', and under no other: never a
	/// retired prep plan's.
	#[test]
	fn the_job_desks_sample_reads_under_its_own_names() {
		for sample in [BRIEF, BRIEF_2] {
			assert!(reads(&named(), sample.as_bytes()));
			assert!(reads(&(String::from("job-brief-") + ID + "-r2.json"), sample.as_bytes()));
			assert!(reads(&(String::from("job-brief-") + ID + "-r12.json"), sample.as_bytes()));
			for name in [
				String::from("job-prep-") + ID + ".json",
				String::from("job-brief-mail-other.json"),
				String::from("job-brief-") + ID + "-r1.json",
				String::from("job-brief-") + ID + "-r02.json",
				String::from("job-brief-") + ID + "-r.json",
				String::from("job-brief-") + ID,
			] {
				assert!(!reads(&name, sample.as_bytes()), "{name}");
			}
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
		let mut lights = brief();
		lights["cards"].as_array_mut().unwrap().swap(3, 4);
		off.push(("lowlights before highlights", lights));
		let mut seven = brief();
		seven["cards"].as_array_mut().unwrap().pop();
		off.push(("a card missing", seven));
		let mut nine = brief();
		let job = nine["cards"][1].clone();
		nine["cards"].as_array_mut().unwrap().push(job);
		off.push(("a ninth card", nine));
		let mut call = brief();
		call["cards"][1]["call"] = json!("go");
		off.push(("a call off the suggestion", call));
		let mut silent = brief();
		silent["cards"][7].as_object_mut().unwrap().remove("call");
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
		let mut no_light = brief();
		no_light["cards"][3]["points"] = json!([]);
		off.push(("highlights with no point", no_light));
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

	/// A `/3` step says how "Do it" does it as `act`, a `/2` step as
	/// `portal`, each never the other's; and each version's cards are its
	/// own: `/3`'s eight, `/2`'s six.
	#[test]
	fn each_version_holds_its_own_step_and_cards() {
		let name = named();
		let mut off: Vec<(&str, Value)> = Vec::new();
		let mut absent = brief();
		absent["cards"][0].as_object_mut().unwrap().remove("act");
		off.push(("a /3 act left out, not null", absent));
		let mut portal = brief();
		portal["cards"][0].as_object_mut().unwrap().remove("act");
		portal["cards"][0]["portal"] = json!("https://assess.example/acme");
		off.push(("a /3 step with /2's portal", portal));
		let mut both = brief();
		both["cards"][0]["portal"] = Value::Null;
		off.push(("a /3 step with a portal beside its act", both));
		let mut six = brief_2();
		six["schema"] = json!("some-ui.job-brief/3");
		off.push(("/2's six cards put as /3", six));
		let mut eight = brief();
		eight["schema"] = json!("some-ui.job-brief/2");
		off.push(("/3's eight cards put as /2", eight));
		let mut absent_2 = brief_2();
		absent_2["cards"][0].as_object_mut().unwrap().remove("portal");
		off.push(("a /2 portal left out, not null", absent_2));
		let mut act_2 = brief_2();
		act_2["cards"][0]["act"] = Value::Null;
		off.push(("a /2 step with an act beside its portal", act_2));
		let mut plain = brief_2();
		plain["cards"][0]["portal"] = json!("http://assess.example/acme");
		off.push(("a /2 portal that is not https", plain));
		let mut plain_link = brief();
		plain_link["cards"][0]["act"]["url"] = json!("http://assess.example/acme");
		off.push(("a link that is not https", plain_link));
		let mut lights = brief_2();
		let cards = lights["cards"].as_array_mut().unwrap();
		cards.insert(3, brief()["cards"][3].clone());
		cards.insert(4, brief()["cards"][4].clone());
		off.push(("/2 with highlights and lowlights", lights));
		let acts = [
			("an act of no way the phone knows", json!({ "via": "call", "url": "https://assess.example/acme" })),
			(
				"a link with a key beyond it",
				json!({ "via": "link", "url": "https://assess.example/acme", "to": "jo@acme.example" }),
			),
			("a link with no url", json!({ "via": "link" })),
			("a reply with no body", json!({ "via": "reply", "to": "jo@acme.example", "subject": "Re: Next steps" })),
			("a bare page, not an act", json!("https://assess.example/acme")),
		];
		for (why, act) in acts {
			let mut file = brief();
			file["cards"][0]["act"] = act;
			off.push((why, file));
		}
		let replies = [
			("to", json!("jo"), "an address with no domain"),
			("to", json!("jo@acme"), "a domain of one label"),
			("to", json!("jo@acme.c0m"), "a top label that is not letters"),
			("to", json!("jo..smith@acme.example"), "two dots in a row"),
			("to", json!(".jo@acme.example"), "a dot first"),
			("to", json!("jo.@acme.example"), "a dot last before the @"),
			("to", json!("jo'@acme.example"), "a quote last before the @"),
			("to", json!("jo@-acme.example"), "a label starting with a dash"),
			("to", json!("jo@acme..example"), "an empty label"),
			("to", json!("jo@@acme.example"), "two @s"),
			("to", json!(" jo@acme.example"), "an address blank at its start"),
			("to", json!(String::from("j") + &"o".repeat(241) + "@acme.example"), "an address past 254"),
			("subject", json!("Re: Next steps "), "a subject blank at its end"),
			("subject", json!(""), "an empty subject"),
			("subject", json!("a".repeat(201)), "a subject past 200"),
			("subject", json!("Re:\tNext"), "a tab in a subject"),
			("body", json!(""), "an empty body"),
			("body", json!("Thanks\u{0}"), "a NUL in a body"),
			("body", json!("Thanks\u{b}"), "a vertical tab in a body"),
			("body", json!("Thanks\u{85}"), "a C1 control in a body"),
			("body", json!("a".repeat(1_501)), "a body past 1,500"),
		];
		for (field, value, why) in replies {
			let mut file = brief();
			let mut act = reply();
			act[field] = value;
			file["cards"][0]["act"] = act;
			off.push((why, file));
		}
		for (why, value) in off {
			assert!(!takes(&name, &value), "{why}");
		}
	}

	/// What the schema leaves open reads: a fingerprint, a role and every
	/// fact of the step `null`, an instant to the minute, a whole number of
	/// minutes written `30.0`, a link the phone's URL parse takes, a reply
	/// ready to send, and a point of 240 code points (`MAX_POINT`, C1972),
	/// however many bytes.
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
		open["cards"][0]["act"] = Value::Null;
		assert!(takes(&named(), &open));
		let mut open_2 = brief_2();
		open_2["cards"][0]["portal"] = Value::Null;
		assert!(takes(&named(), &open_2), "a /2 deck with no page");
		let mut loud = brief();
		loud["cards"][0]["act"]["url"] = json!(" HTTPS://assess.example/acme ");
		loud["cards"][0]["minutes"] = json!(30.0);
		assert!(takes(&named(), &loud), "a link the phone's URL parse takes");
		let mut ready = brief();
		ready["cards"][0]["act"] = reply();
		assert!(takes(&named(), &ready), "a reply ready to send");
		let mut longest_reply = brief();
		let mut act = reply();
		act["subject"] = json!("\u{1F600}".repeat(200));
		act["body"] = json!(String::from(" ") + &"\u{1F600}".repeat(1_498) + "\n");
		longest_reply["cards"][0]["act"] = act;
		assert!(takes(&named(), &longest_reply), "a reply at its bounds, its body's ends its own");
		for kind in ["phone-screen", "assessment", "interview", "form", "offer", "reply"] {
			let mut any = brief();
			any["cards"][0]["kind"] = json!(kind);
			assert!(takes(&named(), &any), "{kind}");
		}
	}

	/// Addresses zod 4's `z.email()` takes, which home must take too.
	#[test]
	fn an_address_zod_takes_reads() {
		for to in [
			"jo@acme.example",
			"jo.smith@mail.acme.example",
			"jo+jobs@acme.io",
			"o'brien@acme.example",
			"_-+@a-1.b2.co",
			"JO@ACME.EXAMPLE",
			"jo@1acme.example",
			"jo@acme-.example",
		] {
			assert!(is_email(to), "{to}");
		}
	}
}
