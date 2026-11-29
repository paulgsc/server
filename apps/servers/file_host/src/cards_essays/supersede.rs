//! Which essays a later essay of theirs replaces (CE1, the owner 2026-11-29:
//! "New key, retire old").
//!
//! The routine never rewrites an essay; the same subject checked again is a
//! new essay under a new day (`cards_essay`'s migration), and home keeps an
//! essay as first served (`super::pass`). So an essay that can never render
//! as kept (a page whose capture run expired, `page-gone`) is put right by
//! writing it again under a new day, and the old one is let go: the pass
//! never gives it to the worker again and clears its refusal, and while it
//! has no video it is off Studio › Renders and out of the `CardsEssay*`
//! alerts (`super::held`). Derived from the keys alone, so it needs no record
//! of its own; a video already made stays, as every other.

use super::pass::day_of;
use std::collections::{HashMap, HashSet};

/// The keys of `keys` a later essay of the same slug replaces: the same
/// `<slug>`, a later `<YYYY-MM-DD>`. A string that is no key is never one.
#[must_use]
pub fn superseded<'a>(keys: impl IntoIterator<Item = &'a str> + Clone) -> HashSet<String> {
	let slug_of = |key: &'a str| day_of(key).map(|day| (&key[..key.len() - day.len() - 1], day));
	let mut newest: HashMap<&str, &str> = HashMap::new();
	for (slug, day) in keys.clone().into_iter().filter_map(slug_of) {
		let held = newest.entry(slug).or_insert(day);
		if day > *held {
			*held = day;
		}
	}
	keys
		.into_iter()
		.filter(|key| slug_of(key).is_some_and(|(slug, day)| newest.get(slug).is_some_and(|newest| *newest > day)))
		.map(str::to_owned)
		.collect()
}

#[cfg(test)]
mod tests {
	use super::superseded;

	#[test]
	fn a_later_day_of_a_slug_replaces_the_earlier_and_nothing_else() {
		let keys = [
			"merge-queue-2026-11-23",
			"merge-queue-2026-11-29",
			"merge-queue-2026-11-25",
			"rebase-2026-11-01",
			"not a key",
		];
		let mut replaced: Vec<_> = superseded(keys).into_iter().collect();
		replaced.sort();
		assert_eq!(replaced, ["merge-queue-2026-11-23", "merge-queue-2026-11-25"]);
		assert!(superseded(["merge-2026-11-23", "merge-queue-2026-11-29"]).is_empty(), "a slug is all of it, not a prefix");
	}
}
