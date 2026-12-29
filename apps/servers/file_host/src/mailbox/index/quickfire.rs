//! Home's bookkeeping for Quickfire's routine (paulgsc/some-ui#4472): each
//! closed set's record, put in the mailbox's `index` folder after each pass,
//! as [`super::interview`] puts the interview weeks'.
//!
//! `{"schema":"some-ui.routine-index/1","routine":"quickfire","asOf","sets":[…]}`:
//! `sets` is every set past its `due` among the [`NEWEST_SETS`] newest home
//! holds, newest week first, each exactly as `GET /quickfire-sets/:id/record`
//! answers it (`handlers::quickfire_sets::SetRecord`, the same struct): every
//! pick on each card and the voice notes said for it, by id. The routine
//! reads what was said in the takes' transcripts, which the pass files as
//! every take's. `asOf` is the latest of the listed sets' `due` and of when
//! home took their picks.
//!
//! **Never whether a pick was right:** home never reads the key
//! (`super::super::pass::ARCHIVES`); the routine marks the picks.
//!
//! **A view, not a record**: no table keeps it, and what home remembers is a
//! [`LastIndex`] in memory, the SHA-256 of the bytes. Nothing is made final:
//! a pick or a take that comes after `due` changes the bytes, and the next
//! pass puts the index again.
//!
//! **Bounded per pass:** one read of the newest [`NEWEST_SETS`] sets off the
//! key's range, and per closed set its picks and its takes, each a keyed
//! range. It writes nothing. A body over the mailbox's ceiling drops its
//! oldest sets until it fits. So a pick or a take that comes after a
//! set has left the newest is in its record and not here, and one
//! made after the mailbox has archived the set's key can't be marked.
//!
//! **What it carries:** the subject's own sets, and nothing beyond them
//! (docs/identity.md invariant 28); nothing of a record reaches a log line.

use mailbox_kit::{Mailbox, MailboxTransport};
use rust_round_repo::quickfire::TOPICS;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

use super::{index_name, put_index, stamp_of, Computed, LastIndex, INDEX_SCHEMA};
use crate::handlers::quickfire_sets::{is_closed, reads_as_named, set_record, SetRecord};
use crate::mailbox::pass::{storage, Failure, Outcome, MAILBOX_BODY_CEILING};

/// The routine this index is for, as its name and `routine` say.
pub const QUICKFIRE: &str = "quickfire";

/// How many of the newest sets a pass looks at: every topic's of as many
/// weeks as the other weekly indexes ([`super::rust::NEWEST_WEEKS`]).
#[allow(clippy::cast_possible_wrap)] // five topics
pub const NEWEST_SETS: i64 = super::rust::NEWEST_WEEKS * TOPICS.len() as i64;

#[derive(Serialize)]
struct QuickfireIndex<'a> {
	schema: &'static str,
	routine: &'static str,
	#[serde(rename = "asOf")]
	as_of: Option<String>,
	sets: &'a [SetRecord],
}

/// The latest of each set's `due` and of when home took its picks, as UTC to
/// the millisecond.
fn as_of(sets: &[SetRecord]) -> Result<Option<String>, chrono::ParseError> {
	let mut latest = None;
	for set in sets {
		let picks = set.cards.iter().flat_map(|card| &card.picks);
		for at in std::iter::once(set.due.as_str()).chain(picks.map(|pick| pick.received_at.as_str())) {
			latest = latest.max(Some(chrono::DateTime::parse_from_rfc3339(at)?));
		}
	}
	Ok(latest.map(|at| at.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
}

/// The index's bytes for `sets` (newest first): every set while they fit
/// under the mailbox's ceiling, else without the oldest until they do or one
/// is left.
fn quickfire_index(mut sets: Vec<SetRecord>) -> Result<Vec<u8>, sqlx::Error> {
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
			return Ok(body);
		}
		sets.pop();
	}
}

/// Puts the record of each of `subject`'s newest Quickfire sets past its
/// `due`, when one changed since the last index the mailbox answered (the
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
	let mut conn = db.acquire().await.map_err(Failure::Storage)?;
	let held = mailbox_repo::quickfire_sets(&mut conn, subject, NEWEST_SETS).await.map_err(storage)?;
	let mut sets = Vec::new();
	for set in held.iter().filter_map(|file| reads_as_named(&file.id, &file.body)).filter(|set| is_closed(set, &at)) {
		sets.push(set_record(&mut conn, subject, set, &at).await.map_err(Failure::Storage)?);
	}
	drop(conn);
	if sets.is_empty() {
		last.nothing_to_count();
		return Ok(());
	}
	let body = quickfire_index(sets).map_err(Failure::Storage)?;
	let marker = hex::encode(Sha256::digest(&body));
	if last.holds(subject, Some(&marker), |_| true) {
		return Ok(());
	}
	let computed = Computed {
		subject: subject.to_owned(),
		as_of: Some(marker),
		valid: None,
	};
	put_index(mailbox, &index_name(QUICKFIRE, &stamp), body, (last, computed), outcome).await
}

#[cfg(test)]
mod tests {
	use super::quickfire_index;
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
		let index: Value = serde_json::from_slice(&quickfire_index(sets).unwrap()).unwrap();
		assert_eq!(index["asOf"], json!("2027-01-19T00:00:00.000Z"));
	}

	#[test]
	fn a_body_over_the_ceiling_drops_its_oldest_sets_until_it_fits() {
		let big = || "A".repeat(MAILBOX_BODY_CEILING / 2);
		let sets = vec![set("2027-w02-react", "2027-01-12T18:00:00Z", big()), set("2027-w01-react", "2027-01-05T18:00:00Z", big())];
		let index: Value = serde_json::from_slice(&quickfire_index(sets).unwrap()).unwrap();
		let kept: Vec<&Value> = index["sets"].as_array().unwrap().iter().map(|set| &set["set"]).collect();
		assert_eq!(kept, ["2027-w02-react"], "the newest set is kept");
	}
}
