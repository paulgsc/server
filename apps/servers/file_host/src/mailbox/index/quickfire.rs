//! Home's bookkeeping for Quickfire's routine (paulgsc/some-ui#4472).
//!
//! The record of each set the owner picked in or whose week is over, put in
//! the mailbox's `index` folder after each pass, as [`super::interview`] puts
//! the interview weeks'.
//!
//! `{"schema":"some-ui.routine-index/1","routine":"quickfire","asOf","sets":[…]}`:
//! `sets` is every set of the last [`WEEKS`] weeks that is past its `due` or
//! has a pick, newest week first, each exactly as `GET /quickfire-sets/:id/record`
//! answers it (`handlers::quickfire_sets::SetRecord`, the same struct): every
//! pick on each card and the voice notes said for it, by id. The routine
//! reads what was said in the takes' transcripts, which the pass files as
//! every take's. `asOf` is the latest of the closed sets' `due` and of when
//! home took the listed ones' picks.
//!
//! **A set still open is there once it has a pick** (paulgsc/some-ui#4696),
//! `closed` false: the routine writes a topic's next round once its last has
//! a pick on every card, which only the picks tell. Whether a round is
//! answered is the routine's to say, not home's.
//!
//! **Never whether a pick was right:** home never reads the key
//! (`super::super::pass::ARCHIVES`); the routine marks the picks.
//!
//! **A view, not a record**: no table keeps it, and what home remembers is a
//! [`LastIndex`] in memory, the SHA-256 of the bytes. Nothing is made final:
//! a pick or a take that comes after `due` changes the bytes, and the next
//! pass puts the index again.
//!
//! **Bounded per pass:** one read of the last [`WEEKS`] weeks' sets off the
//! key's range, at most [`SETS_MOST`], and per set its picks and its takes,
//! each a keyed range. It writes nothing. A body over the mailbox's ceiling
//! drops its oldest sets until it fits, and the pass whose index the mailbox
//! takes logs how many. So a pick or a take that comes after its set's week
//! has left those weeks is in its record and not here, and one made after the mailbox has archived the
//! set's key can't be marked.
//!
//! **What it carries:** the subject's own sets, and nothing beyond them
//! (docs/identity.md invariant 28); nothing of a record reaches a log line.

use mailbox_kit::{Mailbox, MailboxTransport};
use rust_round_repo::quickfire::TOPICS;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

use super::{index_name, put_index, stamp_of, Computed, LastIndex, INDEX_SCHEMA};
use crate::handlers::quickfire_sets::{reads_as_named, set_record, SetRecord};
use crate::mailbox::pass::{storage, Failure, Outcome, MAILBOX_BODY_CEILING};

/// The routine this index is for, as its name and `routine` say.
pub const QUICKFIRE: &str = "quickfire";

/// How many weeks back a pass looks, this one with them.
///
/// More than the other weekly indexes, since the routine works out what to
/// ask again from every closed set's picks, and reads them only here. It can
/// mark only a set whose key is still in the mailbox, which home archives
/// after `MAILBOX_ARCHIVE_DAYS` (90 by default), so its memory is about 12 to
/// 13 weeks and not these 17.
pub const WEEKS: u32 = 17;

/// The most sets those weeks can hold: a round a day of every topic.
#[allow(clippy::cast_possible_wrap)] // five topics
pub const SETS_MOST: i64 = WEEKS as i64 * 7 * TOPICS.len() as i64;

/// The first of the [`WEEKS`] weeks a pass at `at` looks at, as a set's id
/// writes one (`2027-w02`).
///
/// Counted back by day, never as a moment: an hour a clock change skips or
/// repeats is no moment to land on, and `DateTime - Days` panics there.
fn first_week(at: &str) -> Result<String, chrono::ParseError> {
	let first = chrono::DateTime::parse_from_rfc3339(at)?.with_timezone(&chrono_tz::America::Los_Angeles).date_naive() - chrono::Days::new(7 * (u64::from(WEEKS) - 1));
	Ok(first.format("%G-w%V").to_string())
}

#[derive(Serialize)]
struct QuickfireIndex<'a> {
	schema: &'static str,
	routine: &'static str,
	#[serde(rename = "asOf")]
	as_of: Option<String>,
	sets: &'a [SetRecord],
}

/// The latest of each closed set's `due` and of when home took each set's
/// picks, as UTC to the millisecond.
fn as_of(sets: &[SetRecord]) -> Result<Option<String>, chrono::ParseError> {
	let mut latest = None;
	for set in sets {
		let picks = set.cards.iter().flat_map(|card| &card.picks);
		let due = set.closed.then_some(set.due.as_str());
		for at in due.into_iter().chain(picks.map(|pick| pick.received_at.as_str())) {
			latest = latest.max(Some(chrono::DateTime::parse_from_rfc3339(at)?));
		}
	}
	Ok(latest.map(|at| at.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
}

/// The index's bytes for `sets` (newest first): every set while they fit
/// under the mailbox's ceiling, else without the oldest until they do or one
/// is left; and how many it left out.
fn quickfire_index(mut sets: Vec<SetRecord>) -> Result<(Vec<u8>, usize), sqlx::Error> {
	let mut dropped = 0;
	loop {
		let index = QuickfireIndex {
			schema: INDEX_SCHEMA,
			routine: QUICKFIRE,
			as_of: as_of(&sets).map_err(|err| sqlx::Error::Decode(Box::new(err)))?,
			sets: &sets,
		};
		let mut body = Vec::new();
		serde_json::to_writer(&mut body, &index).map_err(|err| sqlx::Error::Encode(Box::new(err)))?;
		if body.len() <= MAILBOX_BODY_CEILING || sets.len() <= 1 {
			return Ok((body, dropped));
		}
		sets.pop();
		dropped += 1;
	}
}

/// Puts the record of each of `subject`'s newest Quickfire sets past its
/// `due` or with a pick, when one changed since the last index the mailbox answered (the
/// module doc). While none is, it puts none.
///
/// # Errors
/// A [`Failure`] when the database fails or the mailbox cannot be reached;
/// nothing is remembered, so the next pass computes and puts it again.
pub(in crate::mailbox) async fn put_quickfire_index<T: MailboxTransport>(
	db: &SqlitePool,
	mailbox: &Mailbox<T>,
	subject: &str,
	last: &LastIndex,
	now: &(impl Fn() -> String + Sync),
	outcome: &mut Outcome,
) -> Result<(), Failure> {
	let at = now();
	let Some(stamp) = stamp_of(&at) else {
		return Ok(());
	};
	let since = first_week(&at).map_err(|err| Failure::Storage(sqlx::Error::Decode(Box::new(err))))?;
	let mut conn = db.acquire().await.map_err(Failure::Storage)?;
	let held = mailbox_repo::quickfire_sets(&mut conn, subject, &since, SETS_MOST).await.map_err(storage)?;
	let mut sets = Vec::new();
	for set in held.iter().filter_map(|file| reads_as_named(&file.id, &file.body)) {
		let record = set_record(&mut conn, subject, set, &at).await.map_err(Failure::Storage)?;
		if record.closed || record.cards.iter().any(|card| card.pick.is_some()) {
			sets.push(record);
		}
	}
	drop(conn);
	if sets.is_empty() {
		last.nothing_to_count();
		return Ok(());
	}
	let (body, dropped) = quickfire_index(sets).map_err(Failure::Storage)?;
	let marker = hex::encode(Sha256::digest(&body));
	if last.holds(subject, Some(&marker), |_| true) {
		return Ok(());
	}
	let computed = Computed {
		subject: subject.to_owned(),
		as_of: Some(marker),
		valid: None,
	};
	let before = outcome.indexed.len();
	put_index(mailbox, &index_name(QUICKFIRE, &stamp), body, (last, computed), outcome).await?;
	say_dropped(dropped, outcome.indexed.get(before..));
	Ok(())
}

/// Says that an index was cut short by `dropped` sets once the mailbox has
/// taken it (`answers`, what this put was told), so never on a pass that puts
/// none.
fn say_dropped(dropped: usize, answers: Option<&[&'static str]>) {
	if dropped > 0 && answers.is_some_and(|answers| answers.contains(&"added")) {
		tracing::warn!(dropped, "the Quickfire index was over the mailbox's ceiling; its oldest sets were left out");
	}
}

#[cfg(test)]
mod tests {
	use super::{first_week, quickfire_index, say_dropped};
	use crate::handlers::quickfire_sets::{CardRecord, SetRecord};
	use crate::mailbox::pass::MAILBOX_BODY_CEILING;
	use rust_round_repo::quickfire::{Kind, StoredPick};
	use serde_json::{json, Value};

	fn set(id: &str, received_at: &str, choice: String) -> SetRecord {
		SetRecord {
			set: id.to_owned(),
			opens: String::from("2027-01-11T00:00:00-08:00"),
			due: String::from("2027-01-17T23:59:00-08:00"),
			closed: true,
			cards: vec![CardRecord {
				card: String::from("q1"),
				kind: Kind::Knowledge,
				pick: None,
				picks: vec![StoredPick {
					card: String::from("q1"),
					choice,
					at: String::from("2027-01-12T18:00:00Z"),
					received_at: received_at.to_owned(),
				}],
				takes: Vec::new(),
			}],
		}
	}

	#[test]
	fn as_of_is_when_home_took_a_late_pick() {
		let sets = vec![set("2027-w02-react", "2027-01-19T00:00:00.000Z", String::from("A"))];
		let index: Value = serde_json::from_slice(&quickfire_index(sets).unwrap().0).unwrap();
		assert_eq!(index["asOf"], json!("2027-01-19T00:00:00.000Z"));
	}

	/// An open set's `due` is still to come, so it is no moment the index is of.
	#[test]
	fn as_of_never_names_an_open_sets_due() {
		let mut open = set("2027-w02-react-2", "2027-01-13T00:00:00.000Z", String::from("A"));
		open.closed = false;
		let index: Value = serde_json::from_slice(&quickfire_index(vec![open]).unwrap().0).unwrap();
		assert_eq!(index["asOf"], json!("2027-01-13T00:00:00.000Z"));
	}

	#[test]
	fn the_first_week_is_sixteen_before_this_one_on_the_owners_clock() {
		// 2026 has 53 weeks, and 2027-w01 starts on January 4, midnight Pacific.
		assert_eq!(first_week("2027-01-04T07:59:59.000Z").unwrap(), "2026-w37");
		assert_eq!(first_week("2027-01-04T08:00:00.000Z").unwrap(), "2026-w38");
		assert_eq!(first_week("2027-06-01T17:00:00.000Z").unwrap(), "2027-w06");
		// Sixteen weeks before, 01:30 came twice and 02:30 never did.
		assert_eq!(first_week("2027-02-21T09:30:00.000Z").unwrap(), "2026-w44");
		assert_eq!(first_week("2027-07-04T09:30:00.000Z").unwrap(), "2027-w10");
	}

	#[test]
	fn a_body_over_the_ceiling_drops_its_oldest_sets_until_it_fits() {
		let big = || "A".repeat(MAILBOX_BODY_CEILING / 2);
		let sets = vec![set("2027-w02-react", "2027-01-12T18:00:00Z", big()), set("2027-w01-react", "2027-01-05T18:00:00Z", big())];
		let (body, dropped) = quickfire_index(sets).unwrap();
		assert_eq!(dropped, 1);
		let index: Value = serde_json::from_slice(&body).unwrap();
		let kept: Vec<&Value> = index["sets"].as_array().unwrap().iter().map(|set| &set["set"]).collect();
		assert_eq!(kept, ["2027-w02-react"], "the newest set is kept");
	}

	/// Sets left out are said with the put that left them out: not when none
	/// were, and not while the mailbox has not taken the index.
	#[test]
	fn sets_left_out_are_said_only_of_an_index_the_mailbox_took() {
		for (dropped, answers, said) in [
			(2, Some(&["added"][..]), 1),
			(0, Some(&["added"][..]), 0),
			(2, Some(&["refused"][..]), 0),
			(2, Some(&[][..]), 0),
			(2, None, 0),
		] {
			let (captured, _guard) = crate::privacy::capture();
			say_dropped(dropped, answers);
			let lines = captured.lines();
			let told = lines.iter().filter(|line| line.contains("its oldest sets were left out")).count();
			assert_eq!(told, said, "{dropped} {answers:?}: {lines:#?}");
		}
	}
}
