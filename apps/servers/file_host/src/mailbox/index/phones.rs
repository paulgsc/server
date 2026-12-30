//! What each paired phone runs, and how many of the owner's recordings home
//! holds, wait and were refused (paulgsc/some-ui#4345).
//!
//! Put in the mailbox's `index` folder after each pass, so the owner's
//! sessions can see it for themselves. The owner, 2026-12-24: "yes, home can
//! keep each phone's version and share the counts".
//!
//! `{"schema":"some-ui.routine-index/1","routine":"phones","home","phones":[{"phone","build"}],"recordings":{<kind>:{"held","waiting","refused"}}}`:
//! `home` is the commit home runs; `phones` every live paired phone, numbered
//! in the order the owner's list shows them, `build` null for one that has
//! not said; `recordings`, by what a voice note is said for, how many home
//! holds, and how many wait or were refused over all the phones.
//!
//! **Versions and counts only,** as the owner allowed: nothing else of what a
//! phone tells ([`crate::handlers::phone`]), so not its room, permissions or
//! failures, nor what it could not count, nor the day it last changed. So a
//! phone that has gone quiet is not told apart here from one that is well.
//!
//! The mailbox takes only the kinds it lists (paulgsc/some-ui
//! `apps/mailbox/src/index-shapes.ts`) and refuses the whole index for
//! another: a new `voice_repo::Of` goes into that list, and the Worker out,
//! before home holds a note of it. A kind this build doesn't know itself (a
//! note home holds, or a phone's count, from before a rollback) is left out:
//! a Worker rolled back with home may not list it, and one name it refuses
//! would cost the whole index.
//!
//! **A view, not a record**, as the Jobs index is (the parent module): what
//! home remembers is a [`LastIndex`] in memory. **Put only when it moves:**
//! what it was computed from is the body itself, so a pass that would say the
//! same puts nothing. None is put until a phone has told, or by a build that
//! does not know its own commit (a local one). Once one is put, a phone signed
//! out leaves the next. After a restart with no phone left that has told, the
//! one last put stands as it was until another tells.

use auth_repo::AuthRepository;
use chrono::DateTime;
use mailbox_kit::{Mailbox, MailboxTransport};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::BTreeMap;

use super::{index_name, put_index, stamp_of, Computed, LastIndex, INDEX_SCHEMA};
use crate::mailbox::pass::{Failure, Outcome};

/// The routine this index is for, as its name and `routine` say.
pub const PHONES: &str = "phones";

/// The commit this build was made from; a test's stands for a release's,
/// which a local build has only twelve digits of.
#[cfg(not(test))]
const HOME: &str = crate::metrics::build_info::GIT_SHA;
#[cfg(test)]
pub(in crate::mailbox) const HOME: &str = "387d165398b77e529a878cd802fbe0952295a6c9";

/// What of a phone's report the index reads.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Told {
	build: Option<String>,
	waiting: BTreeMap<String, u64>,
	refused: BTreeMap<String, u64>,
}

#[derive(Serialize)]
struct Phone {
	phone: usize,
	build: Option<String>,
}

#[derive(Default, Serialize)]
struct Recordings {
	held: u64,
	waiting: u64,
	refused: u64,
}

#[derive(Serialize)]
struct PhonesIndex<'a> {
	schema: &'static str,
	routine: &'static str,
	home: &'a str,
	phones: Vec<Phone>,
	recordings: BTreeMap<String, Recordings>,
}

/// The index's body for `home`, what each phone told, in the owner's order
/// (nothing for one that has not), and how many recordings of each kind this
/// build knows home holds.
fn phones_index(home: &str, told: Vec<Told>, held: Vec<(String, u64)>) -> Result<String, serde_json::Error> {
	let mut recordings: BTreeMap<String, Recordings> = BTreeMap::new();
	for (kind, held) in held {
		recordings.entry(kind).or_default().held = held;
	}
	for phone in &told {
		for (kind, count) in &phone.waiting {
			if let Some(kind) = kind.strip_prefix("voiceNotes:") {
				recordings.entry(kind.to_owned()).or_default().waiting += count;
			}
		}
		for (kind, count) in &phone.refused {
			if let Some(kind) = kind.strip_prefix("voiceNotes:") {
				recordings.entry(kind.to_owned()).or_default().refused += count;
			}
		}
	}
	recordings.retain(|kind, _| voice_repo::Of::named(kind).is_some());
	let index = serde_json::to_value(PhonesIndex {
		schema: INDEX_SCHEMA,
		routine: PHONES,
		home,
		phones: told.into_iter().zip(1..).map(|(told, phone)| Phone { phone, build: told.build }).collect(),
		recordings,
	})?;
	Ok(index.to_string())
}

/// Computes the phones' index and puts it, when it says anything the last
/// one the mailbox answered did not (the module doc). It writes nothing to
/// the database, so it takes no deletion hold.
///
/// # Errors
/// A [`Failure`] when the database fails or the mailbox cannot be reached;
/// the next pass computes and puts it again.
pub(in crate::mailbox) async fn put_phones_index<T: MailboxTransport>(
	db: &SqlitePool,
	mailbox: &Mailbox<T>,
	subject: &str,
	last: &LastIndex,
	now: &(impl Fn() -> String + Sync),
	outcome: &mut Outcome,
) -> Result<(), Failure> {
	let unread = |err: serde_json::Error| Failure::Storage(sqlx::Error::Decode(Box::new(err)));
	let at = now();
	let (Some(stamp), Ok(read_at)) = (stamp_of(&at), DateTime::parse_from_rfc3339(&at)) else {
		return Ok(());
	};
	let phones = AuthRepository::new(db.clone()).phones(subject, read_at.timestamp()).await.map_err(Failure::Storage)?;
	if HOME.len() != 40 || (phones.iter().all(|phone| phone.running.is_none()) && !last.answered()) {
		last.nothing_to_count();
		return Ok(());
	}
	let told = phones
		.into_iter()
		.map(|phone| phone.running.map_or_else(|| Ok(Told::default()), |running| serde_json::from_str(&running.body)))
		.collect::<Result<_, _>>()
		.map_err(unread)?;
	let held = voice_repo::held_by_kind(&mut *db.acquire().await.map_err(Failure::Storage)?, subject)
		.await
		.map_err(Failure::Storage)?;
	let body = phones_index(HOME, told, held).map_err(unread)?;
	if last.holds(subject, Some(&body), |_| true) {
		return Ok(());
	}
	let computed = Computed {
		subject: subject.to_owned(),
		as_of: Some(body.clone()),
		valid: None,
	};
	put_index(mailbox, &index_name(PHONES, &stamp), body.into_bytes(), (last, computed), outcome).await
}
