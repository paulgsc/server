//! What an app event is in its home form, and the checks a write passes
//! before it is stored. Pure: no database.
//!
//! The wire form is the one paulgsc/some-ui CK2 (#2381) sends: a plain JSON
//! object whose `family` says which shape the rest has. Every text field is
//! an id from the app's own code (a process family, a screen, an ending), so
//! nothing typed or said fits in one (the owner's C3, paulgsc/some-ui#2369).
//! An outcome's optional field the phone leaves out reads back as `null`, as
//! one it sends as `null` does, so a resend either way compares equal; an
//! engagement event's extras are left out when absent, as the phone sends.

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{de::DeserializeOwned, Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

/// `(field, why)`: one reason a write was refused.
pub type Problem = (&'static str, &'static str);

/// The most bytes one event's body may hold.
///
/// An outcome is about 250 bytes. Every field is bounded on its own, so this
/// only stops a body from being read whole before it is refused.
pub const BODY_CEILING: usize = 4 * 1024;

const MAX_ID_CHARS: usize = 64;

/// The longest time an outcome may say a step took: a day. A take is capped
/// at minutes; anything longer is a clock that jumped, not a take.
pub const MAX_MS: u32 = 86_400_000;

/// How long a step took, in milliseconds, as the phone's clock gave it.
///
/// `performance.now()` gives fractions (`5231.4`), so one is kept and
/// answered as sent: the phone lets an event go only once home's answer is
/// what it sent. A whole number is written as one (`412`, never `412.0`), as
/// a build that read only whole numbers wrote and reads it.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct Ms(f64);

impl Ms {
	/// Not below 0, nor over [`MAX_MS`]. JSON has no `NaN` and no infinity.
	fn is_a_time(self) -> bool {
		(0.0..=f64::from(MAX_MS)).contains(&self.0)
	}

	/// To the nearest whole millisecond, for a figure that adds up many.
	#[must_use]
	#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to a day, checked before it is kept
	pub const fn rounded(self) -> u32 {
		self.0.round() as u32
	}
}

impl Serialize for Ms {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		if self.is_a_time() && self.0.fract() == 0.0 {
			serializer.serialize_u32(self.rounded())
		} else {
			serializer.serialize_f64(self.0)
		}
	}
}

/// How an ending reads, as the phone's own table for its process says: it
/// worked, it failed, or the person stopped it (a take too short to keep, a
/// take let go).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Went {
	Worked,
	Failed,
	Stopped,
}

impl Went {
	/// The wire name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Worked => "worked",
			Self::Failed => "failed",
			Self::Stopped => "stopped",
		}
	}
}

/// One obligation the app ran to an ending (CK2): a take, a listening, a
/// spoken line, a note sent home.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Outcome {
	/// The phone's id for the event: what makes a retried send store nothing.
	pub id: String,
	/// When the obligation started, as RFC 3339 UTC.
	pub at: String,
	/// The build that ran it (its commit), when the build knows it.
	#[serde(default)]
	pub build: Option<String>,
	/// The process family, by the registry's id (`phone-recording`).
	pub process: String,
	/// The screen it came from, by the code's name for it (`jobs.pass`).
	pub screen: String,
	/// How it ended, from the process's closed union (`kept`, `blocked-denied`).
	pub ending: String,
	pub went: Went,
	/// From the ask to the microphone (or recognizer) being ready.
	#[serde(default)]
	pub ready_ms: Option<Ms>,
	/// How long it ran once ready: a take's length.
	#[serde(default)]
	pub duration_ms: Option<Ms>,
	/// The loudest measured level, 0 to 1, for a take.
	#[serde(default)]
	pub peak: Option<f64>,
}

/// Which of the vocabulary's six events an engagement event is
/// (paulgsc/some-ui `packages/engagement`, ENG1; `entered`, #3950).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
	/// An affordance was put in front of the owner.
	Offered,
	/// It was started.
	Taken,
	/// It was offered, and the visit ended without it (`ending` says how).
	PassedOver,
	/// It was started and stopped (`place` says where).
	Left,
	/// A friction answer the owner gave (`answer`, one of the affordance's).
	Said,
	/// One way into a practice (paulgsc/some-ui#3950, the owner's answer on
	/// #3951, C2390): its `entry` id, the `route` that led there, whether the
	/// app was already open (`launch`), and the Clock `offer` it came from
	/// when it did. The practice's own `taken` and `left` name the `entry`.
	Entered,
}

/// The route an `entered` came by: Clock's suggestion, a reminder, straight
/// to the practice, another way, or one the phone can't say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Route {
	ClockOffer,
	Reminder,
	Direct,
	Other,
	Unknown,
}

/// Whether the app started for an `entered` (`cold`), was already open
/// (`warm`), or the phone can't say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Launch {
	Cold,
	Warm,
	Unknown,
}

/// How a visit ended for an offer it did not take: ENG1's closed list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VisitEnding {
	PutAway,
	TookAnother,
	OfferChanged,
	MovedOn,
	LeftTheApp,
}

/// Where an affordance is: the Android app, or the desktop web.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
	Apk,
	Web,
}

/// Whether the owner used something the app offered (paulgsc/some-ui ENGAGE,
/// ENG2 #2535): one of ENG1's five events or an `entered`, naming the
/// pipeline and affordance by the registry's ids, the surface, and when.
///
/// Which optional fields an event carries is its kind's: `offeredAt` and
/// `ending` for `passed-over`, `startedAt` and `place` for `left` (and
/// `next` when the phone knows it), `answer` for `said`, `entry`, `route`
/// and `launch` for `entered` (and `offer` when its route is `clock-offer`),
/// none for `offered`. A `taken` or `left` may name the `entry` it began
/// under; absent, that is unknown, never direct. They are left out of the body
/// when absent, so each kind is stored as exactly its own fields. Which ids
/// the registry lists is the phone's to check (`checkEvent`); home holds
/// that each is a name from the app's code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Engagement {
	/// The phone's id for the event.
	pub id: String,
	/// When it happened, as RFC 3339 UTC.
	pub at: String,
	/// The build that sent it (its commit), when the build knows it.
	#[serde(default)]
	pub build: Option<String>,
	pub kind: Kind,
	/// The pipeline, by the registry's id (`topik`).
	pub pipeline: String,
	/// The affordance, by the registry's id in its pipeline (`routine-lens`).
	pub affordance: String,
	pub surface: Surface,
	/// When it was offered: a `passed-over`'s visit start.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub offered_at: Option<String>,
	/// How the visit ended, for a `passed-over`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub ending: Option<VisitEnding>,
	/// When it was taken, for a `left`; `at` less this is how long it lasted.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub started_at: Option<String>,
	/// Where a `left` stopped: one of the affordance's places.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub place: Option<String>,
	/// A `said`'s answer: one of the affordance's answers.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub answer: Option<String>,
	/// The screen a `left` went to (paulgsc/some-ui#3367, the owner's
	/// answer): another of the affordance's places, `<affordance>.<place>` of
	/// its pipeline, or `elsewhere` for a screen the phone can't name. Left
	/// out only when the app went to the back, or by a build before the field.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub next: Option<String>,
	/// The phone's id for one way into a practice: an `entered`'s own, or,
	/// on a `taken` or `left`, the entry that sitting began under
	/// (paulgsc/some-ui#3950). Left out of a `taken` or `left` when unknown.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub entry: Option<String>,
	/// How an `entered` came.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub route: Option<Route>,
	/// Whether the app was already open for an `entered`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub launch: Option<Launch>,
	/// The id of the Clock offer (its `clock_record` id) an `entered` came
	/// from: only with `route: clock-offer`, and left out when the phone
	/// doesn't know it.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub offer: Option<String>,
}

/// An app event: its family, and the shape that family has.
///
/// A family is a variant here and nowhere else: the table has no column per
/// family.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "family", rename_all = "snake_case")]
pub enum Event {
	Outcome(Outcome),
	Engagement(Engagement),
}

impl Event {
	/// The wire name of the family, which the `family` column holds.
	#[must_use]
	pub const fn family(&self) -> &'static str {
		match self {
			Self::Outcome(_) => "outcome",
			Self::Engagement(_) => "engagement",
		}
	}

	/// The phone's id for it.
	#[must_use]
	pub fn id(&self) -> &str {
		match self {
			Self::Outcome(outcome) => &outcome.id,
			Self::Engagement(engagement) => &engagement.id,
		}
	}

	/// When it started, as sent.
	#[must_use]
	pub fn at(&self) -> &str {
		match self {
			Self::Outcome(outcome) => &outcome.at,
			Self::Engagement(engagement) => &engagement.at,
		}
	}
}

/// The phone's own ids (`crypto.randomUUID()` today): URL-safe, short.
fn is_id(text: &str) -> bool {
	!text.is_empty() && text.len() <= MAX_ID_CHARS && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// A name from the app's code: lowercase letters, digits, `-` and `.`, at
/// most 64. Room for `jobs.pass` or `blocked-denied`, none for a sentence.
#[must_use]
pub fn is_name(text: &str) -> bool {
	!text.is_empty() && text.len() <= MAX_ID_CHARS && text.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'.'))
}

/// `at` as ISO-8601 UTC to the millisecond: the column a window reads by.
///
/// `None` when it is not an RFC 3339 instant in UTC (`Z`, as the phone's
/// `toISOString()` writes).
#[must_use]
pub fn instant(at: &str) -> Option<String> {
	if !at.ends_with('Z') {
		return None;
	}
	DateTime::parse_from_rfc3339(at)
		.ok()
		.map(|at| at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn build_problems(build: Option<&str>, problems: &mut Vec<Problem>) {
	if build.is_some_and(|build| !is_id(build)) {
		problems.push(("build", "must be the build's commit: 1 to 64 letters, digits, `-` or `_`, or none"));
	}
}

const NAME: &str = "must be a name from the app's code: 1 to 64 lowercase letters, digits, `-` or `.`";

fn outcome_problems(outcome: &Outcome, problems: &mut Vec<Problem>) {
	build_problems(outcome.build.as_deref(), problems);
	for (field, value) in [("process", &outcome.process), ("screen", &outcome.screen), ("ending", &outcome.ending)] {
		if !is_name(value) {
			problems.push((field, NAME));
		}
	}
	for (field, value) in [("readyMs", outcome.ready_ms), ("durationMs", outcome.duration_ms)] {
		if value.is_some_and(|ms| !ms.is_a_time()) {
			problems.push((field, "must be a time in milliseconds from 0 to a day, or none"));
		}
	}
	if outcome.peak.is_some_and(|peak| !(0.0..=1.0).contains(&peak)) {
		problems.push(("peak", "must be a level from 0 to 1, or none"));
	}
}

/// An earlier instant of a `passed-over` or `left`: in UTC, and not after
/// the event's own `at`.
fn earlier_problems(field: &'static str, earlier: &str, at: &str, problems: &mut Vec<Problem>) {
	match (instant(earlier), instant(at)) {
		(None, _) => problems.push((field, "must be an RFC 3339 instant in UTC, ending `Z`")),
		(Some(earlier), Some(at)) if earlier > at => problems.push((field, "must come before `at`")),
		_ => {}
	}
}

fn engagement_problems(event: &Engagement, problems: &mut Vec<Problem>) {
	build_problems(event.build.as_deref(), problems);
	for (field, value) in [("pipeline", &event.pipeline), ("affordance", &event.affordance)] {
		if !is_name(value) {
			problems.push((field, NAME));
		}
	}
	let own: &[&str] = match event.kind {
		Kind::Offered | Kind::Taken => &[],
		Kind::PassedOver => &["offeredAt", "ending"],
		Kind::Left => &["startedAt", "place"],
		Kind::Said => &["answer"],
		Kind::Entered => &["entry", "route", "launch"],
	};
	// What a kind may carry besides its own: a `left`'s `next`, which a build
	// before it, or a move it can't see the end of, leaves out; the `entry` a
	// `taken` or `left` began under, which a build before it, or a sitting
	// whose way in the phone didn't see, leaves out; an `entered`'s `offer`.
	let may: &[&str] = match event.kind {
		Kind::Left => &["next", "entry"],
		Kind::Taken => &["entry"],
		Kind::Entered => &["offer"],
		Kind::Offered | Kind::PassedOver | Kind::Said => &[],
	};
	for (field, present) in [
		("offeredAt", event.offered_at.is_some()),
		("ending", event.ending.is_some()),
		("startedAt", event.started_at.is_some()),
		("place", event.place.is_some()),
		("answer", event.answer.is_some()),
		("next", event.next.is_some()),
		("entry", event.entry.is_some()),
		("route", event.route.is_some()),
		("launch", event.launch.is_some()),
		("offer", event.offer.is_some()),
	] {
		match (own.contains(&field), may.contains(&field), present) {
			(true, _, false) => problems.push((field, "is what this kind of event carries")),
			(false, false, true) => problems.push((field, "is not a field this kind of event carries")),
			_ => {}
		}
	}
	for (field, earlier) in [("offeredAt", &event.offered_at), ("startedAt", &event.started_at)] {
		if let Some(earlier) = earlier {
			earlier_problems(field, earlier, &event.at, problems);
		}
	}
	for (field, name) in [("place", &event.place), ("answer", &event.answer), ("next", &event.next)] {
		if name.as_deref().is_some_and(|name| !is_name(name)) {
			problems.push((field, NAME));
		}
	}
	for (field, id) in [("entry", &event.entry), ("offer", &event.offer)] {
		if id.as_deref().is_some_and(|id| !is_id(id)) {
			problems.push((field, "must be the phone's id: 1 to 64 letters, digits, `-` or `_`"));
		}
	}
	if event.offer.is_some() && event.kind == Kind::Entered && event.route != Some(Route::ClockOffer) {
		problems.push(("offer", "is only for an entry from a Clock offer: `route: clock-offer`"));
	}
}

/// Every field an outcome has, and every one an engagement event may, as
/// the phone writes them: what a refusal may name.
const OUTCOME_FIELDS: &[&str] = &["id", "at", "build", "process", "screen", "ending", "went", "readyMs", "durationMs", "peak"];
const ENGAGEMENT_FIELDS: &[&str] = &[
	"id",
	"at",
	"build",
	"kind",
	"pipeline",
	"affordance",
	"surface",
	"offeredAt",
	"ending",
	"startedAt",
	"place",
	"answer",
	"next",
	"entry",
	"route",
	"launch",
	"offer",
];

/// What a body that is no event, for no one field's fault, is told.
const OFF_SHAPE: Problem = ("body", "is not the shape an app event has");

/// Why `body`, which does not read as an event, is refused.
///
/// It names the field at fault by home's own name for it. Never a value,
/// and never a field home doesn't list: either could be the owner's words.
fn off_shape(body: &[u8]) -> Problem {
	let Ok(Value::Object(mut event)) = serde_json::from_slice(body) else {
		return OFF_SHAPE;
	};
	match event.remove("family").as_ref().and_then(Value::as_str) {
		Some("outcome") => stopped_at::<Outcome>(event, OUTCOME_FIELDS),
		Some("engagement") => stopped_at::<Engagement>(event, ENGAGEMENT_FIELDS),
		_ => ("family", "is not one home knows"),
	}
}

/// Where `event` stops reading as a `T`, whose fields are `fields`.
fn stopped_at<T: DeserializeOwned>(event: Map<String, Value>, fields: &[&'static str]) -> Problem {
	if event.keys().any(|key| !fields.contains(&key.as_str())) {
		return ("body", "has a field its family does not");
	}
	let Err(err) = serde_path_to_error::deserialize::<_, T>(Value::Object(event)) else {
		// A key written twice: a map holds only one of them.
		return OFF_SHAPE;
	};
	// A fault inside a field's own value is that field's.
	let path = err.path().to_string();
	let at = path.split(['.', '[']).next();
	let why = err.inner().to_string();
	let missing = |field: &&&str| why.starts_with(&(String::from("missing field `") + field + "`"));
	let kind = fields.iter().find(|field| at == Some(**field)).map(|field| (*field, "is not the kind of value it holds"));
	kind.or_else(|| fields.iter().find(missing).map(|field| (*field, "is missing"))).unwrap_or(OFF_SHAPE)
}

/// The event in `body`, checked.
///
/// It must be the one `id` names, and hold every rule above.
///
/// # Errors
/// Every problem found, as `(field, why)`.
pub fn parse_event(id: &str, body: &[u8]) -> Result<Event, Vec<Problem>> {
	if body.len() > BODY_CEILING {
		return Err(vec![("body", "is over the size ceiling")]);
	}
	// Straight from the bytes, so a key written twice is refused rather than
	// read as its last copy.
	let Ok(event) = serde_json::from_slice::<Event>(body) else {
		return Err(vec![off_shape(body)]);
	};
	let mut problems = Vec::new();
	if !is_id(id) {
		problems.push(("id", "must be the phone's id: 1 to 64 letters, digits, `-` or `_`"));
	} else if event.id() != id {
		problems.push(("id", "must be the id the path names"));
	}
	if instant(event.at()).is_none() {
		problems.push(("at", "must be an RFC 3339 instant in UTC, ending `Z`"));
	}
	match &event {
		Event::Outcome(outcome) => outcome_problems(outcome, &mut problems),
		Event::Engagement(engagement) => engagement_problems(engagement, &mut problems),
	}
	if problems.is_empty() {
		Ok(event)
	} else {
		Err(problems)
	}
}

#[cfg(test)]
mod tests {
	use super::{instant, parse_event, BODY_CEILING, MAX_MS};
	use serde_json::{json, Value};

	fn outcome() -> Value {
		json!({
			"family": "outcome",
			"id": "e1",
			"at": "2026-11-03T09:15:00.000Z",
			"build": "42a72b958",
			"process": "phone-recording",
			"screen": "jobs.pass",
			"ending": "kept",
			"went": "worked",
			"readyMs": 412,
			"durationMs": 5_231,
			"peak": 0.62
		})
	}

	fn fields(id: &str, value: &Value) -> Vec<&'static str> {
		let mut fields: Vec<&'static str> = parse_event(id, value.to_string().as_bytes()).unwrap_err().iter().map(|(field, _)| *field).collect();
		fields.sort_unstable();
		fields
	}

	#[test]
	fn an_outcome_reads_and_writes_back_as_it_came() {
		for went in ["worked", "failed", "stopped"] {
			let mut sent = outcome();
			sent["went"] = json!(went);
			let parsed = parse_event("e1", sent.to_string().as_bytes()).unwrap_or_else(|problems| panic!("{sent}: {problems:?}"));
			assert_eq!(serde_json::to_value(&parsed).unwrap(), sent);
			assert_eq!(parsed.family(), "outcome");
		}
		let mut bare = outcome();
		for key in ["build", "readyMs", "durationMs", "peak"] {
			bare.as_object_mut().unwrap().remove(key);
		}
		let mut nulls = bare.clone();
		for key in ["build", "readyMs", "durationMs", "peak"] {
			nulls[key] = Value::Null;
		}
		assert_eq!(
			serde_json::to_value(parse_event("e1", bare.to_string().as_bytes()).unwrap()).unwrap(),
			nulls,
			"an optional field left out reads back as null"
		);
	}

	/// The phone times a take by `performance.now()`, whose fractions home
	/// refused (paulgsc/some-ui#2381). The phone lets an event go only once
	/// home's answer is what it sent, digit for digit.
	#[test]
	fn a_fraction_of_a_millisecond_reads_and_writes_back_as_it_came() {
		// Without `float_roundtrip`, about one long fraction in nine reads
		// back a different last digit.
		let mut times: Vec<String> = ["0", "412", "0.1", "5231.4", "86400000", "5231.399999999907", "123456.79999999981"]
			.map(String::from)
			.to_vec();
		times.extend((1..500).map(|n| f64::from(n).mul_add(173.3, 1.0 / f64::from(n)).to_string()));
		for ms in times {
			let sent = outcome().to_string().replace("5231", "412").replace("412", &ms);
			let parsed = parse_event("e1", sent.as_bytes()).unwrap();
			let kept = serde_json::to_value(&parsed).unwrap().to_string();
			for field in ["readyMs", "durationMs"] {
				let written = String::from("\"") + field + "\":" + &ms + ",";
				assert!(kept.contains(&written), "{ms}: {kept}");
			}
			assert_eq!(serde_json::from_str::<super::Event>(&kept).unwrap(), parsed, "{ms}");
		}
		let whole = outcome().to_string();
		let pointed = whole.replace("412", "412.0");
		assert_eq!(parse_event("e1", whole.as_bytes()).unwrap(), parse_event("e1", pointed.as_bytes()).unwrap());
		for off in ["-0.5", "-0.4", "86400000.4", "86400000.5"] {
			assert_eq!(parse_event("e1", whole.replace("412", off).as_bytes()).unwrap_err()[0].0, "readyMs", "{off}");
		}
	}

	/// A refusal says which field was at fault, and nothing that was sent.
	#[test]
	fn an_event_that_does_not_read_is_told_which_field_and_never_what_it_held() {
		const SAID: &str = "the quick brown fox";
		let told = |event: &Value| {
			let problems = parse_event(event["id"].as_str().unwrap_or("e1"), event.to_string().as_bytes()).unwrap_err();
			assert!(problems.iter().all(|(field, why)| !field.contains("fox") && !why.contains("fox")), "{problems:?}");
			problems
		};
		for (mut event, fields) in [(outcome(), super::OUTCOME_FIELDS), (engagement("offered"), super::ENGAGEMENT_FIELDS)] {
			for field in fields {
				let was = event[*field].take();
				event[*field] = json!({ SAID: SAID });
				assert_eq!(told(&event), [(*field, "is not the kind of value it holds")]);
				event[*field] = was;
				if event[*field].is_null() {
					event.as_object_mut().unwrap().remove(*field);
				}
			}
			event[SAID] = json!(1);
			assert_eq!(told(&event), [("body", "has a field its family does not")]);
		}
		let mut nested = outcome();
		nested["went"] = json!({ "worked": SAID });
		assert_eq!(told(&nested), [("went", "is not the kind of value it holds")]);
		let mut bare = outcome();
		bare.as_object_mut().unwrap().remove("went");
		assert_eq!(told(&bare), [("went", "is missing")]);
	}

	#[test]
	fn every_rule_names_its_field() {
		let mut wrong = outcome();
		wrong["at"] = json!("2026-11-03T09:15:00+01:00");
		wrong["build"] = json!("a b");
		wrong["process"] = json!("Phone recording");
		wrong["screen"] = json!("");
		wrong["ending"] = json!("kept, I think");
		wrong["readyMs"] = json!(MAX_MS + 1);
		wrong["durationMs"] = json!(MAX_MS + 1);
		wrong["peak"] = json!(1.5);
		assert_eq!(fields("e1", &wrong), ["at", "build", "durationMs", "ending", "peak", "process", "readyMs", "screen"]);
		assert_eq!(fields("e2", &outcome()), ["id"], "the id the path names");
		assert_eq!(fields("a/b", &outcome()), ["id"]);
	}

	/// C3: nothing outside the family's own fields, and no family the
	/// server does not know, so free text has nowhere to go.
	#[test]
	fn an_unknown_field_or_family_is_off_shape() {
		let mut said = outcome();
		said["words"] = json!("the quick brown fox");
		assert_eq!(fields("e1", &said), ["body"]);
		let mut other = outcome();
		other["family"] = json!("diary");
		assert_eq!(fields("e1", &other), ["family"]);
		let mut negative = outcome();
		negative["readyMs"] = json!(-1);
		assert_eq!(fields("e1", &negative), ["readyMs"]);
		assert_eq!(fields("e1", &json!("outcome")), ["body"]);
		let twice = outcome().to_string().replacen("\"went\":\"worked\"", "\"went\":\"worked\",\"went\":\"failed\"", 1);
		assert!(parse_event("e1", twice.as_bytes()).is_err(), "a key written twice is refused");
		let big = json!({ "family": "outcome", "id": "e1", "pad": "x".repeat(BODY_CEILING) });
		assert_eq!(fields("e1", &big), ["body"]);
	}

	fn engagement(kind: &str) -> Value {
		let mut event = json!({
			"family": "engagement", "id": "g1", "at": "2026-11-03T09:15:00.000Z", "build": "42a72b958",
			"kind": kind, "pipeline": "topik", "affordance": "routine-lens", "surface": "apk"
		});
		let extra = match kind {
			"passed-over" => json!({ "offeredAt": "2026-11-03T09:10:00.000Z", "ending": "took-another" }),
			"left" => json!({ "startedAt": "2026-11-03T09:00:00.000Z", "place": "quiz" }),
			"said" => json!({ "answer": "too-many-repeats" }),
			"entered" => json!({ "entry": "n1", "route": "direct", "launch": "warm" }),
			_ => json!({}),
		};
		event.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
		event
	}

	#[test]
	fn each_engagement_kind_reads_and_writes_back_as_it_came() {
		for kind in ["offered", "taken", "passed-over", "left", "said", "entered"] {
			let sent = engagement(kind);
			let parsed = parse_event("g1", sent.to_string().as_bytes()).unwrap_or_else(|problems| panic!("{sent}: {problems:?}"));
			assert_eq!(serde_json::to_value(&parsed).unwrap(), sent, "{kind} is stored as exactly its own fields");
		}
	}

	/// paulgsc/some-ui#3367: a `left` may say the screen it went to, by id,
	/// and stores it as sent; no other kind carries it, and a sentence is no id.
	#[test]
	fn a_left_may_name_the_screen_it_went_to() {
		let mut onward = engagement("left");
		onward["next"] = json!("decide");
		let parsed = parse_event("g1", onward.to_string().as_bytes()).unwrap_or_else(|problems| panic!("{problems:?}"));
		assert_eq!(serde_json::to_value(&parsed).unwrap(), onward, "stored as sent");
		let mut taken = engagement("taken");
		taken["next"] = json!("decide");
		assert_eq!(fields("g1", &taken), ["next"]);
		onward["next"] = json!("went back to Today");
		assert_eq!(fields("g1", &onward), ["next"]);
	}

	/// paulgsc/some-ui#3950 (the owner's answer on #3951, C2390): an
	/// `entered` says how a practice was reached by ids and closed names
	/// only, and names the Clock offer only when it came from one.
	#[test]
	fn an_entry_carries_its_route_launch_and_offer_and_no_others() {
		for route in ["clock-offer", "reminder", "direct", "other", "unknown"] {
			for launch in ["cold", "warm", "unknown"] {
				let mut sent = engagement("entered");
				sent["route"] = json!(route);
				sent["launch"] = json!(launch);
				let parsed = parse_event("g1", sent.to_string().as_bytes()).unwrap();
				assert_eq!(serde_json::to_value(&parsed).unwrap(), sent, "stored as sent");
			}
		}
		let mut offered = engagement("entered");
		offered["route"] = json!("clock-offer");
		offered["offer"] = json!("0f8e2c1a-5b7d-4e3f-9a60-2d1c4b8e7f90");
		let parsed = parse_event("g1", offered.to_string().as_bytes()).unwrap();
		assert_eq!(serde_json::to_value(&parsed).unwrap(), offered, "an entry from an offer names it, stored as sent");
		for route in ["reminder", "direct", "other", "unknown"] {
			let mut stray = offered.clone();
			stray["route"] = json!(route);
			assert_eq!(fields("g1", &stray), ["offer"], "no offer on a {route} entry");
		}
		for key in ["entry", "route", "launch"] {
			let mut missing = engagement("entered");
			missing.as_object_mut().unwrap().remove(key);
			assert_eq!(fields("g1", &missing), [key], "an entered carries its {key}");
		}
		let mut borrowed = engagement("entered");
		borrowed["place"] = json!("quiz");
		borrowed["next"] = json!("decide");
		assert_eq!(fields("g1", &borrowed), ["next", "place"]);
		let mut wrong = offered.clone();
		wrong["entry"] = json!("an entry");
		wrong["offer"] = json!("x".repeat(65));
		assert_eq!(fields("g1", &wrong), ["entry", "offer"], "each is the phone's id");
		let mut null = engagement("entered");
		null["route"] = json!(null);
		assert_eq!(fields("g1", &null), ["route"], "a null reads as left out");
		for (key, value) in [("route", json!("notification")), ("launch", json!("hot")), ("launch", json!(7))] {
			let mut off = engagement("entered");
			off[key] = value;
			assert_eq!(fields("g1", &off), [key], "{key} is one of its closed names");
		}
	}

	/// paulgsc/some-ui#3950: a `taken` or `left` may name the entry the
	/// sitting began under; no other kind carries one but an `entered`, and
	/// none carries a route, a launch or an offer.
	#[test]
	fn a_taken_or_left_may_name_the_entry_it_began_under() {
		for kind in ["taken", "left"] {
			let mut sent = engagement(kind);
			sent["entry"] = json!("n1");
			let parsed = parse_event("g1", sent.to_string().as_bytes()).unwrap();
			assert_eq!(serde_json::to_value(&parsed).unwrap(), sent, "{kind} stored as sent");
			for (key, value) in [("route", json!("direct")), ("launch", json!("cold")), ("offer", json!("o1"))] {
				let mut borrowed = engagement(kind);
				borrowed[key] = value;
				assert_eq!(fields("g1", &borrowed), [key], "{kind} carries no {key}");
			}
			sent["entry"] = json!("n 1");
			assert_eq!(fields("g1", &sent), ["entry"]);
		}
		for kind in ["offered", "passed-over", "said"] {
			let mut borrowed = engagement(kind);
			borrowed["entry"] = json!("n1");
			assert_eq!(fields("g1", &borrowed), ["entry"], "{kind} carries no entry");
		}
	}

	#[test]
	fn an_engagement_carries_its_kinds_fields_and_no_others() {
		let mut missing = engagement("passed-over");
		missing.as_object_mut().unwrap().remove("ending");
		assert_eq!(fields("g1", &missing), ["ending"]);
		let mut borrowed = engagement("taken");
		borrowed["place"] = json!("quiz");
		borrowed["answer"] = json!("rough");
		assert_eq!(fields("g1", &borrowed), ["answer", "place"]);
		let mut late = engagement("left");
		late["startedAt"] = json!("2026-11-03T10:00:00.000Z");
		assert_eq!(fields("g1", &late), ["startedAt"], "taken after it was left");
		late["startedAt"] = json!("2026-11-03T09:00:00+01:00");
		assert_eq!(fields("g1", &late), ["startedAt"], "not in UTC");
		let mut wrong = engagement("said");
		wrong["pipeline"] = json!("TOPIK");
		wrong["affordance"] = json!("the lens");
		wrong["answer"] = json!("it was too long and I gave up");
		wrong["build"] = json!("a b");
		assert_eq!(fields("g1", &wrong), ["affordance", "answer", "build", "pipeline"]);
		for (key, value, named) in [
			("surface", json!("ios"), "surface"),
			("kind", json!("came-back"), "kind"),
			("words", json!("hello"), "body"),
		] {
			let mut off = engagement("offered");
			off[key] = value;
			assert_eq!(fields("g1", &off), [named], "{key}");
		}
		let mut free = engagement("passed-over");
		free["ending"] = json!("i-was-too-tired-today");
		assert_eq!(fields("g1", &free), ["ending"], "an ending is one of the five");
	}

	#[test]
	fn instants_are_utc_to_the_millisecond() {
		assert_eq!(instant("2026-11-03T09:15:00Z").as_deref(), Some("2026-11-03T09:15:00.000Z"));
		assert_eq!(instant("2026-11-03T09:15:00+00:00"), None);
	}
}
