//! Which essays a later essay of theirs replaces (CE1, the owner 2026-11-29:
//! "New key, retire old").
//!
//! The routine never rewrites an essay; the same subject checked again is a
//! new essay under a new day (`cards_essay`'s migration), and home keeps an
//! essay as first served (`super::pass`). So an essay that can never render
//! as kept (a page whose capture run expired, `page-gone`) is put right by
//! writing it again under a new day. This says which keys a later one
//! replaces; the pass's `retire` lets each go for good while it has no
//! video, with a `superseded` receipt (`cards_essay_repo::supersede`), and
//! `cards_essay_repo::gone` then keeps it off every list.
//!
//! A later essay replaces only its own owner's (paulgsc/some-ui#4472): a public
//! one a public one, and an account's own that account's.

use super::pass::day_of;
use cards_essay_repo::HeldEssay;
use std::collections::{HashMap, HashSet};

/// An essay not gone, by what tells which it replaces.
#[derive(Debug)]
pub(crate) struct Live<'a> {
	pub(crate) owner: Option<&'a str>,
	pub(crate) key: &'a str,
	slug: String,
	day: &'a str,
}

impl<'a> Live<'a> {
	/// `essay`, by the name its file has (an owner's own key has when it was
	/// received); `None` for a key that is none.
	pub(crate) fn of(essay: &'a HeldEssay) -> Option<Self> {
		let named = cards_essay_repo::file_key(&essay.key).unwrap_or_else(|| essay.key.clone());
		let day = day_of(&essay.key)?;
		Some(Self {
			owner: essay.owner.as_deref(),
			key: &essay.key,
			slug: named.strip_suffix(day)?.to_owned(),
			day,
		})
	}

	/// The essays it is one of: its owner's, of its slug.
	pub(crate) fn family(&self) -> (Option<&str>, &str) {
		(self.owner, &self.slug)
	}
}

/// Each of `live` a later essay of its family replaces: a later
/// `<YYYY-MM-DD>`, of one that is not in `unread`, which will never be given
/// and so replaces none.
#[must_use]
pub(crate) fn superseded<'l, 'a>(live: &'l [Live<'a>], unread: &HashSet<&str>) -> Vec<&'l Live<'a>> {
	let mut newest: HashMap<(Option<&str>, &str), &str> = HashMap::new();
	for essay in live.iter().filter(|essay| !unread.contains(essay.key)) {
		let held = newest.entry(essay.family()).or_insert(essay.day);
		if essay.day > *held {
			*held = essay.day;
		}
	}
	live.iter().filter(|essay| newest.get(&essay.family()).is_some_and(|newest| *newest > essay.day)).collect()
}

#[cfg(test)]
mod tests {
	use super::{superseded, Live};
	use cards_essay_repo::HeldEssay;
	use std::collections::HashSet;

	/// What of `keys`, each with its owner, is replaced, `unread` never given.
	fn replaced(keys: &[(&str, Option<&str>)], unread: &[&str]) -> Vec<String> {
		let held: Vec<HeldEssay> = keys
			.iter()
			.map(|(key, owner)| HeldEssay {
				key: (*key).to_owned(),
				day: String::new(),
				taken_at: String::new(),
				owner: owner.map(str::to_owned),
			})
			.collect();
		let live: Vec<_> = held.iter().filter_map(Live::of).collect();
		let unread: HashSet<&str> = unread.iter().copied().collect();
		let mut replaced: Vec<_> = superseded(&live, &unread).into_iter().map(|essay| essay.key.to_owned()).collect();
		replaced.sort();
		replaced
	}

	#[test]
	fn a_later_day_of_a_slug_replaces_the_earlier_and_nothing_else() {
		let keys = [
			"merge-queue-2026-11-23",
			"merge-queue-2026-11-29",
			"merge-queue-2026-11-25",
			"rebase-2026-11-01",
			"not a key",
		]
		.map(|key| (key, None));
		assert_eq!(replaced(&keys, &[]), ["merge-queue-2026-11-23", "merge-queue-2026-11-25"]);
		let prefix = [("merge-2026-11-23", None), ("merge-queue-2026-11-29", None)];
		assert!(replaced(&prefix, &[]).is_empty(), "a slug is all of it, not a prefix");
	}

	/// An owner's own are told by the slug their files have, and replace only
	/// their owner's; one that will not be given replaces none and is replaced.
	#[test]
	fn an_owners_essay_replaces_only_theirs_and_only_when_it_will_be_given() {
		const FIRST: &str = "week-20270111160000000-2027-01-11";
		const BAD: &str = "week-20270118160000000-2027-01-18";
		const GOOD: &str = "week-20270125160000000-2027-01-25";
		let mine = [
			(FIRST, Some("a")),
			(BAD, Some("a")),
			("week-2027-01-04", None),
			("week-20270104160000000-2027-01-04", Some("b")),
		];
		assert_eq!(replaced(&mine, &[]), [FIRST]);
		assert!(replaced(&mine, &[BAD]).is_empty());
		assert_eq!(replaced(&[(FIRST, Some("a")), (BAD, Some("a")), (GOOD, Some("a"))], &[BAD]), [FIRST, BAD]);
	}
}
