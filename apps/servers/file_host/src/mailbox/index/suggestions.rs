//! The Jobs index's `suggestions` (paulgsc/some-ui#4721): each job a board
//! suggested by email that the morning run has yet to settle, as its file gives
//! it, so the run reads one list and no file.
//!
//! One is settled by the newest digest that answers it in `scouts`, under its
//! own id, but for `agree` with no pick: a good job that found no free place,
//! which the run tries again each day, and which a later day's "couldn't read
//! it" leaves waiting: its page was read once, and one poor search says nothing
//! of the job. It leaves the list [`DAYS`] days after
//! its email was sent, answered or not, so a list nobody works through never
//! grows past a month of suggestions. Its age counts from the email, not from
//! its posting: a board still suggests a posting that has been up for months.
//!
//! What ages out waits for the next index, as what leaves `applications` does,
//! so the run looks at the day itself. No word of the owner's or of an email is
//! in it: the mailbox holds each entry to exactly these keys (some-ui
//! `apps/mailbox/src/index-shapes.ts`).

use mailbox_repo::HeldFile;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::{add_days, Answered, DigestFile};

/// How many days after its email a suggestion is tried for
/// (`MAX_POSTING_AGE_DAYS`, some-ui `packages/job-desk/src/policy.ts`).
const DAYS: u64 = 30;

/// A suggestion, as far as the index carries it. Field order is the bytes' order.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Suggestion {
	id: String,
	company: String,
	title: String,
	location: String,
	pay: Option<String>,
	board: String,
	on: String,
}

/// Those of `files` still to settle on `day`, oldest email first.
///
/// `files` are kept only once they read as their schema (`super::super::pass`),
/// so one that does not read here is none of them.
pub(super) fn unsettled(files: &[HeldFile], digests: &[&DigestFile], day: &str) -> Vec<Suggestion> {
	let mut by_day = digests.to_vec();
	by_day.sort_by(|a, b| a.day.cmp(&b.day));
	let waits = |answer: &Answered| answer.verdict.as_deref() == Some("agree") && answer.pick_id.is_none();
	let mut newest: HashMap<&str, &Answered> = HashMap::new();
	for answer in by_day.iter().flat_map(|digest| &digest.scouts) {
		let id = answer.scout_id.as_str();
		let unread = answer.verdict.as_deref() == Some("not-found");
		if !(unread && newest.get(id).is_some_and(|before| waits(before))) {
			newest.insert(id, answer);
		}
	}
	let mut read = Vec::new();
	for file in files {
		let Ok(job) = serde_json::from_slice::<Suggestion>(&file.body) else {
			// Never one the pass kept: it read as its schema then.
			tracing::error!(file = %file.name, "a suggested job kept in the mailbox doesn't read, so the morning run isn't given it");
			continue;
		};
		read.push(job);
	}
	let mut all: Vec<Suggestion> = read
		.into_iter()
		.filter(|job| add_days(&job.on, DAYS).is_some_and(|last| last.as_str() >= day))
		.filter(|job| newest.get(job.id.as_str()).is_none_or(|answer| waits(answer)))
		.collect();
	all.sort_by(|a, b| (&a.on, &a.id).cmp(&(&b.on, &b.id)));
	all
}

#[cfg(test)]
mod tests {
	use mailbox_repo::HeldFile;
	use serde_json::{json, Value};

	use super::super::DigestFile;
	use super::unsettled;

	fn file(id: &str, on: &str) -> HeldFile {
		let body = json!({
			"schema": "some-ui.job-suggestion/1", "id": id, "company": "Quill Harbor", "title": "Platform Engineer",
			"location": "Oakland, CA", "pay": null, "board": "indeed", "on": on, "sent": "2026-12-07T18:22:10Z"
		});
		HeldFile {
			name: String::from("suggestion-") + id + ".json",
			body: body.to_string().into_bytes(),
		}
	}

	fn digest(day: &str, scouts: &Value) -> DigestFile {
		serde_json::from_value(json!({ "schema": "some-ui.job-digest/1", "day": day, "picks": [], "scouts": scouts, "read": [] })).unwrap()
	}

	fn ids(files: &[HeldFile], digests: &[DigestFile], day: &str) -> Vec<String> {
		unsettled(files, &digests.iter().collect::<Vec<_>>(), day).into_iter().map(|job| job.id).collect()
	}

	#[test]
	fn an_answer_settles_one_unless_it_waits_for_a_place() {
		let files = ["mail-1", "mail-2", "mail-3", "mail-4", "mail-5"].map(|id| file(id, "2026-12-07"));
		let said = |id: &str, verdict: &str, pick: Value| json!({ "scoutId": id, "verdict": verdict, "pickId": pick });
		let first = digest(
			"2026-12-08",
			&json!([
				said("mail-1", "agree", Value::Null),
				said("mail-2", "disagree", Value::Null),
				said("mail-3", "not-found", Value::Null),
				said("mail-4", "agree", json!("qui-7f2a")),
			]),
		);
		assert_eq!(ids(&files, std::slice::from_ref(&first), "2026-12-09"), ["mail-1", "mail-5"]);
		// The newest answer stands, in whatever order the digests come.
		let later = digest("2026-12-09", &json!([said("mail-1", "agree", json!("qui-1a2b"))]));
		assert_eq!(ids(&files, &[later, first], "2026-12-10"), ["mail-5"]);
	}

	/// Each end a suggested job can come to (`SUGGESTION_ENDS`, some-ui
	/// `packages/job-desk/src/digest.ts`), as the digest's checker holds its
	/// verdict and pick: all but `waits` leave the list.
	#[test]
	fn every_end_but_waits_leaves_the_list() {
		for (end, verdict, pick, stays) in [
			("picked", "agree", json!("qui-7f2a"), false),
			("waits", "agree", Value::Null, true),
			("poor", "disagree", Value::Null, false),
			("unread", "not-found", Value::Null, false),
			("closed", "disagree", Value::Null, false),
			("had", "disagree", Value::Null, false),
		] {
			let said = json!([{ "scoutId": "mail-1", "verdict": verdict, "pickId": pick, "suggested": { "end": end, "read": null } }]);
			let listed = ids(&[file("mail-1", "2026-12-07")], &[digest("2026-12-08", &said)], "2026-12-09");
			assert_eq!(!listed.is_empty(), stays, "{end}");
		}
	}

	#[test]
	fn one_that_waits_still_does_after_a_day_it_could_not_be_read() {
		let files = [file("mail-1", "2026-12-07")];
		let said = |day: &str, verdict: &str| digest(day, &json!([{ "scoutId": "mail-1", "verdict": verdict, "pickId": null }]));
		let days = [said("2026-12-09", "not-found"), said("2026-12-08", "agree")];
		assert_eq!(ids(&files, &days, "2026-12-10"), ["mail-1"]);
		let days = [said("2026-12-10", "disagree"), said("2026-12-09", "not-found"), said("2026-12-08", "agree")];
		assert!(ids(&files, &days, "2026-12-11").is_empty());
	}

	#[test]
	fn one_is_listed_for_thirty_days_from_its_email_oldest_first() {
		let files = [file("mail-1", "2026-12-08"), file("mail-3", "2026-12-07"), file("mail-2", "2026-12-07")];
		assert_eq!(ids(&files, &[], "2027-01-06"), ["mail-2", "mail-3", "mail-1"]);
		assert_eq!(ids(&files, &[], "2027-01-07"), ["mail-1"]);
		assert!(ids(&files, &[], "2027-01-08").is_empty());
	}

	#[test]
	fn an_entry_is_exactly_what_the_mailbox_takes() {
		let listed = unsettled(&[file("mail-1", "2026-12-07")], &[], "2026-12-08");
		assert_eq!(
			serde_json::to_value(listed).unwrap(),
			json!([{
				"id": "mail-1", "company": "Quill Harbor", "title": "Platform Engineer", "location": "Oakland, CA",
				"pay": null, "board": "indeed", "on": "2026-12-07"
			}])
		);
	}
}
