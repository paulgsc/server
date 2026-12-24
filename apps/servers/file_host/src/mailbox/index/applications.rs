//! The Jobs index's `applications` (paulgsc/some-ui#4295): what the owner
//! applied to lately and how each went, worked out here so that no routine
//! needs a decisions file the mailbox has archived.
//!
//! The mail pass, the morning run and the interview week used to read every
//! decisions file ever shared. The mailbox holds those for a while and home
//! holds them for good, so home works out what they were read for and sends
//! only that:
//!
//! - **The last [`WINDOW_DAYS`] days** of picks taken, outcomes recorded and
//!   next steps answered (`since` is the first of them). The mail pass matches
//!   replies to applications of the last 120 days and joins a confirmation to
//!   a record up to 30 days older. (It spares a promotion from any company
//!   ever applied to, whatever its age, by the index's own `picked` and the
//!   mailbox's `applied-` files.)
//!   A reply read from mail stays in the mailbox for longer than that, so a
//!   reader leaves out one sent before `since`: what the owner said of it may
//!   no longer be listed (some-ui's C2961).
//! - **Every outcome read from mail that the owner took back**, by its id and
//!   for good: the pass finishes trashing any kept outcome's message, however
//!   old, unless it was taken back.
//! - **Counts, never a row per job, of how the odds did** (`calibration`),
//!   from everything home holds.
//!
//! None of the owner's words: no note, no debrief's words, no reason for a
//! no. The mailbox refuses the whole index over one entry it does not know
//! (some-ui `apps/mailbox/src/index-shapes.ts`), so each is held here to what
//! that holds it to; a decisions file with one that fails, shared within the
//! window, is named in `unread`, and a reader stops on it rather than miss an
//! application.

use chrono::{DateTime, Days, NaiveDate};
use mailbox_repo::{HeldFile, JobsInputs};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{digest_of, is_day, stands_over, DECISIONS};

/// How many days back the lists go: some-ui `packages/job-desk/MAIL.md`'s
/// 120 days of applications, and the 30 within which two records are one.
const WINDOW_DAYS: u64 = 150;

const RESULTS: [&str; 3] = ["submitted", "gave-up", "closed"];
const ANSWERS: [&str; 4] = ["scheduled", "done", "no-go", "go"];
/// `OUTCOMES` in some-ui's `packages/job-desk/src/decisions.ts`.
const EVENTS: [&str; 7] = ["viewed", "reply", "screen", "interview", "offer", "rejected", "no-reply-30d"];
/// What an outcome read from mail is known by, unlike one the phone recorded.
const FROM_MAIL: &str = "mail-";

// ---------------------------------------------------------------------------
// What is read of each file.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct Debrief {
	result: String,
}

#[derive(Deserialize)]
struct Entry {
	day: String,
	#[serde(rename = "pickId")]
	pick_id: String,
	fingerprint: String,
	decision: String,
	debrief: Option<Debrief>,
}

#[derive(Deserialize)]
struct Withdrawal {
	outcome: String,
}

/// A decisions file's four lists, each entry whole.
struct Shared {
	at: String,
	entries: Vec<Entry>,
	outcomes: Vec<Happened>,
	withdrawals: Vec<Withdrawal>,
	answers: Vec<StepAnswer>,
}

/// A file of the mail pass's: an outcome (`outcome`), or an application a
/// board's confirmation recorded (none).
#[derive(Deserialize)]
struct FromMail {
	id: String,
	fingerprint: String,
	#[serde(default)]
	outcome: Option<String>,
}

#[derive(Deserialize)]
struct Posting {
	title: String,
	company: String,
	location: String,
}

#[derive(Deserialize)]
struct Scores {
	fit: f64,
	odds: f64,
}

/// What a digest says of a pick; either part is `None` when it does not read.
struct Picked {
	fingerprint: String,
	track: String,
	posting: Option<Posting>,
	scores: Option<Scores>,
}

// ---------------------------------------------------------------------------
// What is sent. Field order is the bytes' order.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Job {
	company: String,
	title: String,
	location: String,
}

/// A pick some file took, whatever a later one decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct TakenPick {
	day: String,
	#[serde(rename = "pickId")]
	pick_id: String,
	fingerprint: String,
	/// The decision that stands (JD1).
	decision: String,
	/// What the newest debrief said came of applying, or `None` with none.
	result: Option<String>,
	/// As its digest names it, or `None` when home cannot read that.
	posting: Option<Job>,
}

/// An outcome the owner recorded on the phone.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Happened {
	id: String,
	fingerprint: String,
	event: String,
	on: String,
}

/// The owner's answer to a next step. Its note and its reason are not fields
/// here, so neither is read or sent.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
struct StepAnswer {
	id: String,
	#[serde(rename = "outcomeId")]
	outcome_id: String,
	at: String,
	answer: String,
	#[serde(default)]
	on: Option<String>,
}

/// How the applications one score put in one tenth went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Band {
	track: String,
	score: &'static str,
	/// The score's tenth: 3 is from 0.3 up to 0.4, and 9 takes 1 too.
	tenth: usize,
	/// How many were sent.
	sent: usize,
	/// How many of them had each outcome, those none had left out.
	heard: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Applications {
	/// The first day the lists cover.
	since: String,
	/// Decisions files for a day from `since` not wholly counted here, by name.
	unread: Vec<String>,
	/// By digest day, then pick id.
	picks: Vec<TakenPick>,
	/// Less those taken back, oldest share first: of two on one day, the later stands.
	outcomes: Vec<Happened>,
	/// The answer that stands for each next step, by its outcome's id.
	answers: Vec<StepAnswer>,
	/// Every outcome read from mail that was taken back, by id.
	#[serde(rename = "takenBack")]
	taken_back: Vec<String>,
	/// By track, score and tenth.
	calibration: Vec<Band>,
}

/// An event's id: some-ui's `EventIdSchema`.
fn is_id(text: &str) -> bool {
	(1..=64).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// A pick's id within its digest: some-ui's `IdSchema`.
fn is_pick_id(text: &str) -> bool {
	(3..=41).contains(&text.len()) && !text.starts_with('-') && text.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Whether `text` holds nothing the mailbox's scan of the whole body reads as
/// audio or a Drive link: that refuses the index wherever it stands.
fn passes_scan(text: &str) -> bool {
	let plain = text.to_ascii_lowercase();
	!["data:", "drive.google.com", "docs.google.com"].iter().any(|carried| plain.contains(carried)) && text.split_whitespace().all(|word| word.len() < 256)
}

/// Most characters of a posting's company, title or place the mailbox takes.
const POSTING_PART_MAX: usize = 300;

/// A posting's part the mailbox takes: one line, trimmed.
fn is_posting_part(text: &str) -> bool {
	!text.is_empty()
		&& text.trim() == text
		&& text.chars().count() <= POSTING_PART_MAX
		&& !text.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
		&& passes_scan(text)
}

/// A posting's fingerprint the mailbox takes: its three parts, each held as
/// the posting's own are.
fn is_fingerprint(text: &str) -> bool {
	text.split('|').count() == 3 && text.split('|').all(is_posting_part)
}

/// An instant as the mailbox reads one: RFC 3339 with a `T`, to at most
/// nine places, and no leap second.
fn is_instant(text: &str) -> bool {
	let places = text.split_once('.').map_or(0, |(_, rest)| rest.bytes().take_while(u8::is_ascii_digit).count());
	text.is_ascii()
		&& text.as_bytes().get(10) == Some(&b'T')
		&& !text.contains('z')
		&& text.get(17..19) != Some("60")
		&& places <= 9
		&& DateTime::parse_from_rfc3339(text).is_ok()
}

/// `value` as a `T`, or `None` when there is none or it does not read as one.
fn read_as<T: DeserializeOwned>(value: Option<&Value>) -> Option<T> {
	let Ok(read) = T::deserialize(value?) else {
		return None;
	};
	Some(read)
}

/// `file`'s body as JSON, `Null` when it is not.
fn body_of(file: &HeldFile) -> Value {
	let Ok(body) = serde_json::from_slice(&file.body) else {
		return Value::Null;
	};
	body
}

/// The entries of `file`'s list `key` that read as `T` and `holds`; one that
/// does not makes `whole` false. A list a file never had is empty.
fn entries<T: DeserializeOwned>(file: &Value, key: &str, holds: impl Fn(&T) -> bool, whole: &mut bool) -> Vec<T> {
	let Some(list) = file.get(key) else {
		return Vec::new();
	};
	let Some(list) = list.as_array() else {
		*whole = false;
		return Vec::new();
	};
	let mut read = Vec::with_capacity(list.len());
	for entry in list {
		match T::deserialize(entry) {
			Ok(entry) if holds(&entry) => read.push(entry),
			_ => *whole = false,
		}
	}
	read
}

/// What `file` shares, and whether all of it was read; `None` for one that is
/// no decisions file.
fn shared_of(file: &HeldFile) -> Option<(Shared, bool)> {
	let body = body_of(file);
	if body.get("schema")?.as_str()? != "some-ui.job-decisions/1" {
		return None;
	}
	let at = body.get("sharedAt")?.as_str()?.to_owned();
	let mut whole = true;
	let shared = Shared {
		at,
		entries: entries(
			&body,
			"picks",
			|entry: &Entry| {
				is_day(&entry.day)
					&& is_pick_id(&entry.pick_id)
					&& is_fingerprint(&entry.fingerprint)
					&& DECISIONS.contains(&entry.decision.as_str())
					&& entry.debrief.as_ref().is_none_or(|debrief| RESULTS.contains(&debrief.result.as_str()))
			},
			&mut whole,
		),
		outcomes: entries(
			&body,
			"outcomes",
			|outcome: &Happened| is_id(&outcome.id) && is_fingerprint(&outcome.fingerprint) && EVENTS.contains(&outcome.event.as_str()) && is_day(&outcome.on),
			&mut whole,
		),
		withdrawals: entries(&body, "withdrawals", |withdrawal: &Withdrawal| is_id(&withdrawal.outcome), &mut whole),
		answers: entries(
			&body,
			"nextSteps",
			|step: &StepAnswer| {
				is_id(&step.id) && is_id(&step.outcome_id) && is_instant(&step.at) && ANSWERS.contains(&step.answer.as_str()) && step.on.as_deref().is_none_or(is_day)
			},
			&mut whole,
		),
	};
	Some((shared, whole))
}

/// Every pick of `digests`, by digest day and pick id.
fn picked_in(digests: &[HeldFile]) -> BTreeMap<(String, String), Picked> {
	let mut picked = BTreeMap::new();
	for file in digests {
		// A digest the rest of the index skips is skipped here too.
		let Some(digest) = digest_of(file) else {
			continue;
		};
		let body = body_of(file);
		for (index, pick) in digest.picks.into_iter().enumerate() {
			let part = |key: &str| body.get("picks").and_then(|picks| picks.get(index)).and_then(|pick| pick.get(key));
			let posting = read_as::<Posting>(part("posting")).filter(|posting| [&posting.company, &posting.title, &posting.location].iter().all(|text| is_posting_part(text)));
			let known = |score: f64| (0.0..=1.0).contains(&score);
			let scores = read_as::<Scores>(part("scores")).filter(|scores| known(scores.fit) && known(scores.odds));
			picked.insert(
				(digest.day.clone(), pick.id),
				Picked {
					fingerprint: pick.fingerprint,
					track: pick.track,
					posting,
					scores,
				},
			);
		}
	}
	picked
}

/// The tenth `score` falls in, 0 to 9.
fn tenth_of(score: f64) -> usize {
	(1..=9_u8).filter(|edge| score >= f64::from(*edge) / 10.0).count()
}

/// What one band has counted so far.
#[derive(Default)]
struct Tally {
	sent: usize,
	heard: BTreeMap<String, usize>,
}

/// How the odds did: each posting a digest scored that was sent (its debrief
/// says so, a board confirmed it, or something came of it), counted once under
/// its newest digest's scores, with each kind of outcome counted once.
fn calibration_of(picked: &BTreeMap<(String, String), Picked>, sent: &HashSet<&str>, heard: &HashMap<&str, BTreeSet<&str>>) -> Vec<Band> {
	// In order of digest day, so the newest stands.
	let newest: BTreeMap<&str, (&str, &Scores)> = picked
		.values()
		.filter_map(|pick| Some((pick.fingerprint.as_str(), (pick.track.as_str(), pick.scores.as_ref()?))))
		.collect();
	let mut bands: BTreeMap<(&str, &'static str, usize), Tally> = BTreeMap::new();
	for (fingerprint, (track, scores)) in newest {
		let events = heard.get(fingerprint);
		if events.is_none() && !sent.contains(fingerprint) {
			continue;
		}
		for (score, value) in [("fit", scores.fit), ("odds", scores.odds)] {
			let tally = bands.entry((track, score, tenth_of(value))).or_default();
			tally.sent = tally.sent.saturating_add(1);
			for event in events.into_iter().flatten() {
				let held = tally.heard.entry(String::from(*event)).or_default();
				*held = held.saturating_add(1);
			}
		}
	}
	bands
		.into_iter()
		.map(|((track, score, tenth), Tally { sent, heard })| Band {
			track: String::from(track),
			score,
			tenth,
			sent,
			heard,
		})
		.collect()
}

/// The first day a list computed on `day` covers.
fn since(day: &str) -> String {
	let Ok(date) = NaiveDate::parse_from_str(day, "%Y-%m-%d") else {
		return String::from(day);
	};
	date
		.checked_sub_days(Days::new(WINDOW_DAYS))
		.map_or_else(|| String::from(day), |first| first.format("%Y-%m-%d").to_string())
}

/// `applications` on `day`, from every decisions file of `inputs`, by name,
/// the digests, and the files the mail pass left.
pub(super) fn applications_of(inputs: &JobsInputs, day: &str) -> Applications {
	let since = since(day);
	let mut unread = Vec::new();
	let mut files = Vec::new();
	for file in &inputs.decisions {
		let (shared, whole) = shared_of(file).map_or((None, false), |(shared, whole)| (Some(shared), whole));
		files.extend(shared);
		// Naming one for an earlier day would stop its readers for good, for
		// what the days listed have none of. The cost, taken (some-ui's C2933):
		// what it says of the whole record is missed unsaid, a mail outcome it
		// took back above all.
		let within = file.name.strip_prefix("decisions-").and_then(|rest| rest.get(..10)).is_none_or(|day| day >= since.as_str());
		if !whole && within {
			unread.push(file.name.clone());
		}
	}
	// Oldest share first; files shared at one moment keep their names' order.
	files.sort_by(|a, b| a.at.cmp(&b.at));

	let picked = picked_in(&inputs.digests);
	let taken_back: BTreeSet<&str> = files.iter().flat_map(|file| &file.withdrawals).map(|withdrawal| withdrawal.outcome.as_str()).collect();
	let mail: Vec<FromMail> = inputs.mail.iter().filter_map(|file| read_as(Some(&body_of(file)))).collect();

	let mut standing: BTreeMap<(&str, &str), &Entry> = BTreeMap::new();
	let mut results: HashMap<(&str, &str), &str> = HashMap::new();
	let mut taken: HashSet<(&str, &str)> = HashSet::new();
	for entry in files.iter().flat_map(|file| &file.entries) {
		let key = (entry.day.as_str(), entry.pick_id.as_str());
		if standing.get(&key).is_none_or(|held| stands_over(&entry.decision, &held.decision)) {
			standing.insert(key, entry);
		}
		if let Some(debrief) = &entry.debrief {
			results.insert(key, &debrief.result);
		}
		if entry.decision == "taken" {
			taken.insert(key);
		}
	}

	let mut seen = HashSet::new();
	let outcomes: Vec<&Happened> = files
		.iter()
		.flat_map(|file| &file.outcomes)
		.filter(|outcome| !taken_back.contains(outcome.id.as_str()) && seen.insert(outcome.id.as_str()))
		.collect();

	let mut answers: BTreeMap<&str, &StepAnswer> = BTreeMap::new();
	for step in files.iter().flat_map(|file| &file.answers) {
		// `standingAnswers` in some-ui's `next-step.ts`: the newest by `at`, then `id`.
		if answers.get(step.outcome_id.as_str()).is_none_or(|held| (&step.at, &step.id) > (&held.at, &held.id)) {
			answers.insert(&step.outcome_id, step);
		}
	}

	let mut heard: HashMap<&str, BTreeSet<&str>> = HashMap::new();
	let from_mail = mail
		.iter()
		.filter(|item| !taken_back.contains(item.id.as_str()))
		.filter_map(|item| Some((item.fingerprint.as_str(), item.outcome.as_deref()?)))
		.filter(|(_, event)| EVENTS.contains(event));
	for (fingerprint, event) in outcomes.iter().map(|outcome| (outcome.fingerprint.as_str(), outcome.event.as_str())).chain(from_mail) {
		heard.entry(fingerprint).or_default().insert(event);
	}
	let sent: HashSet<&str> = standing
		.iter()
		.filter(|(key, _)| results.get(*key) == Some(&"submitted"))
		.map(|(_, entry)| entry.fingerprint.as_str())
		.chain(mail.iter().filter(|item| item.outcome.is_none()).map(|item| item.fingerprint.as_str()))
		.collect();

	let picks = standing
		.iter()
		.filter(|((day, _), _)| *day >= since.as_str())
		.filter(|(key, _)| taken.contains(*key))
		.map(|(key, entry)| TakenPick {
			day: entry.day.clone(),
			pick_id: entry.pick_id.clone(),
			fingerprint: entry.fingerprint.clone(),
			decision: entry.decision.clone(),
			result: results.get(key).map(|result| String::from(*result)),
			posting: picked
				.get(&(entry.day.clone(), entry.pick_id.clone()))
				.and_then(|pick| pick.posting.as_ref())
				.map(|posting| Job {
					company: posting.company.clone(),
					title: posting.title.clone(),
					location: posting.location.clone(),
				}),
		})
		.collect();
	Applications {
		unread,
		picks,
		outcomes: outcomes.into_iter().filter(|outcome| outcome.on >= since).cloned().collect(),
		answers: answers.into_values().filter(|step| step.at >= since).cloned().collect(),
		taken_back: taken_back.iter().filter(|id| id.starts_with(FROM_MAIL)).map(|id| String::from(*id)).collect(),
		calibration: calibration_of(&picked, &sent, &heard),
		since,
	}
}

#[cfg(test)]
mod tests {
	use super::{applications_of, is_instant, tenth_of};
	use mailbox_repo::{HeldFile, JobsInputs};
	use serde_json::{json, Value};

	const DAY: &str = "2026-12-23";
	/// `DAY` less 150 days, and the day before.
	const FIRST: &str = "2026-07-26";
	const TOO_OLD: &str = "2026-07-25";

	fn held(name: &str, body: &Value) -> HeldFile {
		HeldFile {
			name: String::from(name),
			body: body.to_string().into_bytes(),
		}
	}

	fn fingerprint(id: &str) -> String {
		String::from("acme|") + id + "|remote"
	}

	fn digest(day: &str, picks: &[(&str, f64, f64)]) -> HeldFile {
		let picks: Vec<Value> = picks
			.iter()
			.map(|(id, fit, odds)| {
				json!({
					"id": id, "fingerprint": fingerprint(id), "track": "software",
					"posting": { "title": String::from("Role ") + id, "company": "Acme", "location": "Remote", "applyUrl": "https://jobs.example.com/1" },
					"scores": { "fit": fit, "odds": odds, "fitWhy": "Secret", "oddsWhy": "Secret" }
				})
			})
			.collect();
		let name = String::from("digest-") + day + ".json";
		held(&name, &json!({ "schema": "some-ui.job-digest/1", "day": day, "picks": picks, "read": [] }))
	}

	fn entry(day: &str, id: &str, decision: &str, result: Option<&str>) -> Value {
		json!({
			"day": day, "pickId": id, "fingerprint": fingerprint(id), "id": "ev", "decision": decision, "reasons": [], "note": "Secret", "voice": [],
			"debrief": result.map(|result| json!({ "id": "ev-d", "what": "Secret", "voice": [], "result": result }))
		})
	}

	fn shared(at: &str, picks: &[Value]) -> Value {
		json!({ "schema": "some-ui.job-decisions/1", "sharedAt": at, "picks": picks, "disagreements": [], "outcomes": [] })
	}

	fn outcome(id: &str, of: &str, event: &str, on: &str) -> Value {
		json!({ "id": id, "fingerprint": fingerprint(of), "event": event, "on": on, "note": "Secret" })
	}

	fn answer(id: &str, outcome: &str, at: &str, said: &str) -> Value {
		json!({ "id": id, "outcomeId": outcome, "at": at, "answer": said, "reason": "pay", "note": "Secret" })
	}

	fn mailed(kind: &str, id: &str, of: &str, event: Option<&str>) -> HeldFile {
		let mut body = json!({ "id": id, "fingerprint": fingerprint(of), "note": "Secret" });
		if let Some(event) = event {
			body["outcome"] = json!(event);
		}
		held(&(String::from(kind) + "-" + id + ".json"), &body)
	}

	fn of(inputs: &JobsInputs) -> Value {
		serde_json::to_value(applications_of(inputs, DAY)).unwrap()
	}

	fn from(digests: Vec<HeldFile>, decisions: &[(&str, Value)]) -> JobsInputs {
		JobsInputs {
			digests,
			decisions: decisions.iter().map(|(name, body)| held(name, body)).collect(),
			..JobsInputs::default()
		}
	}

	#[test]
	fn a_pick_any_file_took_is_listed_with_the_decision_that_stands_and_its_newest_result() {
		let first = shared(
			"2026-12-01T10:00:00Z",
			&[
				entry("2026-12-01", "aaa", "taken", Some("gave-up")),
				entry("2026-12-01", "bbb", "taken", None),
				entry("2026-12-01", "ccc", "passed", None),
			],
		);
		let second = shared(
			"2026-12-02T10:00:00Z",
			&[entry("2026-12-01", "aaa", "taken", Some("submitted")), entry("2026-12-01", "bbb", "passed", None)],
		);
		// A phone that lost its record: no decision, and no debrief (JD1).
		let third = shared("2026-12-03T10:00:00Z", &[entry("2026-12-01", "aaa", "untouched", None)]);
		let digests = vec![digest("2026-12-01", &[("aaa", 0.8, 0.3), ("bbb", 0.8, 0.3), ("ccc", 0.8, 0.3)])];
		// Home reads files by name, so the newest share comes first here.
		let value = of(&from(
			digests,
			&[
				("decisions-2026-12-01.json", third),
				("decisions-2026-12-02.json", second),
				("decisions-2026-12-03.json", first),
			],
		));
		let posting = |id: &str| json!({ "company": "Acme", "title": String::from("Role ") + id, "location": "Remote" });
		assert_eq!(
			value["picks"],
			json!([
				{ "day": "2026-12-01", "pickId": "aaa", "fingerprint": "acme|aaa|remote", "decision": "taken", "result": "submitted", "posting": posting("aaa") },
				{ "day": "2026-12-01", "pickId": "bbb", "fingerprint": "acme|bbb|remote", "decision": "passed", "result": null, "posting": posting("bbb") }
			])
		);
		assert_eq!(value["unread"], json!([]));
	}

	#[test]
	fn the_lists_go_back_a_hundred_and_fifty_days_and_no_further() {
		let mut file = shared(
			"2026-07-26T10:00:00Z",
			&[entry(TOO_OLD, "old", "taken", Some("submitted")), entry(FIRST, "new", "taken", Some("submitted"))],
		);
		file["outcomes"] = json!([outcome("o-old", "old", "rejected", TOO_OLD), outcome("o-new", "new", "reply", FIRST)]);
		file["nextSteps"] = json!([
			answer("a-old", "mail-1", "2026-07-25T23:59:59Z", "done"),
			answer("a-new", "mail-2", "2026-07-26T00:00:00Z", "done")
		]);
		let value = of(&from(Vec::new(), &[("decisions-2026-12-01.json", file)]));
		assert_eq!(value["since"], FIRST);
		let ids = |list: &str, key: &str| value[list].as_array().unwrap().iter().map(|entry| entry[key].clone()).collect::<Vec<_>>();
		assert_eq!(ids("picks", "pickId"), ["new"]);
		assert_eq!(value["picks"][0]["posting"], Value::Null, "home lacks its digest");
		assert_eq!(ids("outcomes", "id"), ["o-new"]);
		assert_eq!(ids("answers", "id"), ["a-new"]);
	}

	#[test]
	fn an_outcome_is_listed_once_oldest_share_first_and_not_once_taken_back() {
		let mut first = shared("2026-12-01T10:00:00Z", &[]);
		first["outcomes"] = json!([outcome("o-2", "aaa", "screen", "2026-12-01"), outcome("o-3", "aaa", "offer", "2026-12-01")]);
		let mut second = shared("2026-12-02T10:00:00Z", &[]);
		second["outcomes"] = json!([outcome("o-1", "aaa", "rejected", "2026-12-01"), outcome("o-2", "aaa", "screen", "2026-12-01")]);
		second["withdrawals"] = json!([{ "id": "w-1", "outcome": "o-3" }]);
		let value = of(&from(Vec::new(), &[("decisions-2026-12-01.json", second), ("decisions-2026-12-02.json", first)]));
		assert_eq!(
			value["outcomes"],
			json!([
				{ "id": "o-2", "fingerprint": "acme|aaa|remote", "event": "screen", "on": "2026-12-01" },
				{ "id": "o-1", "fingerprint": "acme|aaa|remote", "event": "rejected", "on": "2026-12-01" }
			])
		);
		assert_eq!(value["takenBack"], json!([]), "the phone's own is just not listed");
	}

	#[test]
	fn a_mail_outcome_taken_back_is_named_for_good() {
		let mut file = shared("2024-01-01T10:00:00Z", &[]);
		file["withdrawals"] = json!([{ "id": "w-1", "outcome": "mail-9" }, { "id": "w-2", "outcome": "mail-1" }]);
		assert_eq!(of(&from(Vec::new(), &[("decisions-2026-12-01.json", file)]))["takenBack"], json!(["mail-1", "mail-9"]));
	}

	#[test]
	fn the_newest_answer_stands_by_when_it_was_given_then_its_id() {
		let mut first = shared("2026-12-01T10:00:00Z", &[]);
		first["nextSteps"] = json!([
			answer("a-1", "mail-1", "2026-12-01T09:00:00Z", "no-go"),
			answer("a-9", "mail-2", "2026-12-01T09:00:00Z", "done")
		]);
		let mut second = shared("2026-12-02T10:00:00Z", &[]);
		let mut earlier = answer("a-2", "mail-1", "2026-11-30T09:00:00Z", "scheduled");
		earlier["on"] = json!("2026-12-05");
		second["nextSteps"] = json!([earlier, answer("a-8", "mail-2", "2026-12-01T09:00:00Z", "no-go")]);
		let value = of(&from(Vec::new(), &[("decisions-2026-12-01.json", first), ("decisions-2026-12-02.json", second)]));
		assert_eq!(
			value["answers"],
			json!([
				{ "id": "a-1", "outcomeId": "mail-1", "at": "2026-12-01T09:00:00Z", "answer": "no-go", "on": null },
				{ "id": "a-9", "outcomeId": "mail-2", "at": "2026-12-01T09:00:00Z", "answer": "done", "on": null }
			])
		);
	}

	#[test]
	fn calibration_counts_what_was_sent_under_its_newest_scores_whatever_its_age() {
		let digests = vec![
			digest("2025-01-01", &[("old", 0.95, 0.3), ("again", 0.1, 0.1)]),
			digest(
				"2026-12-01",
				&[
					("again", 1.0, 0.39),
					("quiet", 0.95, 0.3),
					("board", 0.95, 0.2),
					("unsent", 0.95, 0.3),
					("undone", 0.95, 0.3),
				],
			),
		];
		let mut file = shared(
			"2026-12-02T10:00:00Z",
			&[
				entry("2025-01-01", "old", "taken", Some("submitted")),
				entry("2026-12-01", "quiet", "taken", Some("submitted")),
				entry("2026-12-01", "unsent", "taken", Some("gave-up")),
			],
		);
		file["outcomes"] = json!([
			outcome("o-1", "old", "rejected", "2025-02-01"),
			outcome("o-2", "again", "screen", "2026-12-02"),
			outcome("o-3", "undone", "offer", "2026-12-02")
		]);
		file["withdrawals"] = json!([{ "id": "w-1", "outcome": "mail-3" }, { "id": "w-2", "outcome": "o-3" }]);
		let mut inputs = from(digests, &[("decisions-2026-12-01.json", file)]);
		inputs.mail = vec![
			// Two emails about one job are one rejection.
			mailed("outcome", "mail-1", "old", Some("rejected")),
			mailed("outcome", "mail-2", "old", Some("rejected")),
			mailed("outcome", "mail-3", "undone", Some("offer")),
			mailed("outcome", "mail-4", "never-picked", Some("offer")),
			mailed("applied", "mail-5", "board", None),
		];
		assert_eq!(
			of(&inputs)["calibration"],
			json!([
				{ "track": "software", "score": "fit", "tenth": 9, "sent": 4, "heard": { "rejected": 1, "screen": 1 } },
				{ "track": "software", "score": "odds", "tenth": 2, "sent": 1, "heard": {} },
				{ "track": "software", "score": "odds", "tenth": 3, "sent": 3, "heard": { "rejected": 1, "screen": 1 } }
			])
		);
	}

	#[test]
	fn a_score_falls_in_its_own_tenth() {
		for tenth in 0..10_u8 {
			let edge = f64::from(tenth) / 10.0;
			assert_eq!((tenth_of(edge), tenth_of(edge + 0.09)), (usize::from(tenth), usize::from(tenth)));
		}
		assert_eq!(tenth_of(1.0), 9);
	}

	#[test]
	fn none_of_the_owners_words_are_sent_nor_why_they_said_no() {
		let mut file = shared("2026-12-02T10:00:00Z", &[entry("2026-12-01", "aaa", "taken", Some("submitted"))]);
		file["outcomes"] = json!([outcome("o-1", "aaa", "screen", "2026-12-02")]);
		file["nextSteps"] = json!([answer("a-1", "o-1", "2026-12-02T09:00:00Z", "no-go")]);
		let mut inputs = from(vec![digest("2026-12-01", &[("aaa", 0.8, 0.3)])], &[("decisions-2026-12-01.json", file)]);
		inputs.mail = vec![mailed("outcome", "mail-1", "aaa", Some("reply"))];
		let text = of(&inputs).to_string();
		assert!(text.contains("no-go") && text.contains("Role aaa"), "{text}");
		for word in ["Secret", "\"pay\"", "reason", "\"note\"", "https"] {
			assert!(!text.contains(word), "{word} in {text}");
		}
	}

	/// The mailbox refuses the whole index over one entry it does not know:
	/// such an entry is left out, the rest of its file counts, and the file is
	/// named.
	#[test]
	fn an_entry_the_mailbox_would_refuse_is_left_out_and_its_file_named() {
		let whole = || {
			let mut file = shared("2026-12-02T10:00:00Z", &[entry("2026-12-01", "aaa", "taken", Some("submitted"))]);
			file["outcomes"] = json!([outcome("o-1", "aaa", "screen", "2026-12-02")]);
			file["withdrawals"] = json!([{ "id": "w-1", "outcome": "mail-1" }]);
			file["nextSteps"] = json!([answer("a-1", "mail-2", "2026-12-02T09:00:00Z", "done")]);
			file
		};
		let counts = |value: &Value| ["picks", "outcomes", "takenBack", "answers"].map(|list| value[list].as_array().unwrap().len());
		let mut longest = whole();
		let part = "ab ".repeat(99) + "abc";
		longest["picks"][0]["fingerprint"] = json!([part.as_str(); 3].join("|"));
		for file in [whole(), longest] {
			let good = of(&from(Vec::new(), &[("decisions-2026-12-01.json", file)]));
			assert_eq!((counts(&good), &good["unread"]), ([1, 1, 1, 1], &json!([])));
		}
		let breaks: [(&str, Value, [usize; 4]); 21] = [
			("/picks/0/day", json!("2026-02-30"), [0, 1, 1, 1]),
			("/picks/0/day", json!("+2026-1-10"), [0, 1, 1, 1]),
			("/picks/0/pickId", json!(""), [0, 1, 1, 1]),
			("/picks/0/decision", json!("maybe"), [0, 1, 1, 1]),
			("/picks/0/debrief/result", json!("ghosted"), [0, 1, 1, 1]),
			("/outcomes/0/on", json!("soon"), [1, 0, 1, 1]),
			("/outcomes/0/event", json!("Dana called"), [1, 0, 1, 1]),
			("/withdrawals/0/outcome", json!("Dana said"), [1, 1, 0, 1]),
			("/picks/0/fingerprint", json!("Dana said"), [0, 1, 1, 1]),
			("/outcomes/0/id", json!("Dana said"), [1, 0, 1, 1]),
			("/outcomes/0/fingerprint", json!("a||b"), [1, 0, 1, 1]),
			("/outcomes/0/fingerprint", json!("a|data:audio/webm;|c"), [1, 0, 1, 1]),
			("/outcomes/0/fingerprint", json!("a|b\nDana called|c"), [1, 0, 1, 1]),
			("/outcomes/0/fingerprint", json!("a|b\u{2028}Dana called|c"), [1, 0, 1, 1]),
			("/picks/0/fingerprint", json!(["a|", &"ab ".repeat(100), "c|d"].concat()), [0, 1, 1, 1]),
			("/nextSteps/0/id", json!("Dana said"), [1, 1, 1, 0]),
			("/nextSteps/0/answer", json!("maybe"), [1, 1, 1, 0]),
			("/nextSteps/0/at", json!("2026-12-02 09:00:00Z"), [1, 1, 1, 0]),
			("/nextSteps/0/outcomeId", json!(""), [1, 1, 1, 0]),
			("/picks", json!("no"), [0, 1, 1, 1]),
			("/schema", json!("some-ui.job-decisions/9"), [0, 0, 0, 0]),
		];
		for (at, value, left) in breaks {
			let mut file = whole();
			*file.pointer_mut(at).unwrap() = value.clone();
			let read = of(&from(Vec::new(), &[("decisions-2026-12-01.json", file)]));
			assert_eq!((counts(&read), &read["unread"]), (left, &json!(["decisions-2026-12-01.json"])), "{at} as {value}");
		}
		// One for a day before the window is not named: it would stay so for good.
		let broken = || json!({ "schema": "some-ui.job-decisions/1" });
		let old = String::from("decisions-") + TOO_OLD + ".json";
		let first = String::from("decisions-") + FIRST + "-2.json";
		let read = of(&from(Vec::new(), &[(&old, broken()), (&first, broken())]));
		assert_eq!(read["unread"], json!([first]));
	}

	#[test]
	fn a_digest_that_does_not_say_a_pick_whole_leaves_out_what_it_lacks() {
		let file = shared("2026-12-02T10:00:00Z", &[entry("2026-12-01", "aaa", "taken", Some("submitted"))]);
		let with = |at: &str, value: Value| {
			let mut body: Value = serde_json::from_slice(&digest("2026-12-01", &[("aaa", 0.8, 0.3)]).body).unwrap();
			*body.pointer_mut(at).unwrap() = value;
			of(&from(vec![held("digest-2026-12-01.json", &body)], &[("decisions-2026-12-01.json", file.clone())]))
		};
		let long = "a".repeat(301);
		let run = "a".repeat(256);
		for refused in ["", " Remote", "Remote\n", "Data:ML/AI, Remote", "https://drive.google.com/x", &long, &run] {
			assert_eq!(with("/picks/0/posting/location", json!(refused))["picks"][0]["posting"], Value::Null, "{refused}");
		}
		assert_eq!(with("/picks/0/posting/location", json!("São Paulo"))["picks"][0]["posting"]["location"], "São Paulo");
		assert_eq!(with("/picks/0/scores/odds", json!(35))["calibration"], json!([]));
	}

	#[test]
	fn an_instant_is_one_the_mailbox_reads() {
		for good in ["2026-12-02T09:00:00Z", "2026-12-02T09:00:00.123456789Z", "2026-12-02T09:00:00-08:00"] {
			assert!(is_instant(good), "{good}");
		}
		for bad in [
			"2026-12-02",
			"2026-12-02 09:00:00Z",
			"2026-12-02t09:00:00Z",
			"2026-12-02T09:00:00z",
			"2026-12-02T09:00:00.1234567890Z",
			"2026-12-02T09:00:60Z",
			"2026-12-02T09:00:00\u{2212}08:00",
			"soon",
		] {
			assert!(!is_instant(bad), "{bad}");
		}
	}
}
