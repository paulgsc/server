//! Which games a pass looks at past the newest week (paulgsc/server#1370,
//! `docs/game-feed.md`, R2): every game bite read once per process start,
//! then only what changed since the last pass, read past watermarks, and
//! games listed before and not yet reconciled.
//!
//! All of it is held in the worker's memory ([`Listing`], in `Done`), so a
//! restart loses it by design and rebuilds it in its first pass with one
//! read over every bite (`bite_match::games_to_match`, [`Phase::Fresh`]):
//! the cost of one listing before #1370, once per start. That read is also
//! the only place a bite matched under an older `ENGINE_VERSION` is found:
//! the version changes only with a new build, so only across a restart.
//!
//! [`Listing::plan`] and [`Listing::step`] are pure: the pass takes its marks
//! and reads what the plan says (`super::pass`), and the step folds that in.
//! A game listed stays pending until the pass reconciles it or finds it
//! needs nothing ([`Listing::settle`]): the step adds games and never takes
//! one away.

use std::collections::BTreeSet;
use voice_repo::bite_match::{BiteMark, Listed};

/// Where the listing has read up to: the newest row of each table it reads
/// past, taken before any read of a pass, so a row committed after them is
/// past them and read the next pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Marks {
	/// The newest game bite, `None` with none. Its key is kept with its rowid
	/// because `game_bite`'s rowid can be given again ([`BiteMark`]).
	pub bite: Option<BiteMark>,
	/// The newest `bite_mapping.mapping_id`, 0 with none.
	pub mapping: i64,
	/// The newest `game_feed_play.row_id` of any game, 0 with none.
	pub play: i64,
}

impl Marks {
	/// The newest bite's rowid, 0 with none (a rowid is at least 1).
	pub(crate) fn bite_row(&self) -> i64 {
		self.bite.as_ref().map_or(0, |bite| bite.rowid)
	}
}

/// Where the listing is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Phase {
	/// The worker just started, or the bite at the mark is gone: the next
	/// pass reads every game bite by the rule, once.
	#[default]
	Fresh,
	/// Reading only past `marks`.
	Steady { marks: Marks },
}

/// The listing's state between passes: its [`Phase`] and the games listed
/// and not yet reconciled.
#[derive(Debug, Clone, Default)]
pub(crate) struct Listing {
	phase: Phase,
	pending: BTreeSet<String>,
}

/// What a pass reads, from where the listing is and the marks it just took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
	/// The marks this pass took, before reading anything.
	pub marks: Marks,
	/// Read the deltas past these, up to [`Plan::marks`]; `None` when the
	/// pass reads every bite instead.
	pub after: Option<Marks>,
}

impl Plan {
	/// Whether the pass reads every game bite (`bite_match::games_to_match`).
	pub(crate) const fn whole(&self) -> bool {
		self.after.is_none()
	}
}

/// What a pass read, as [`Plan`] said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Read {
	/// The games the deltas listed: of a new bite, of a new mapping, of a play
	/// log that grew under a bite needing a match.
	pub deltas: Vec<String>,
	/// The read over every bite, when the plan was whole.
	pub whole: Option<Listed>,
}

impl Listing {
	/// The newest bite's mark this listing has read up to, to check it is
	/// still there before reading past it (`bite_match::bite_still_at`).
	pub(crate) const fn bite_mark(&self) -> Option<&BiteMark> {
		match &self.phase {
			Phase::Fresh => None,
			Phase::Steady { marks } => marks.bite.as_ref(),
		}
	}

	/// What to read this pass, given the marks just taken, and whether the
	/// bite at the old mark is gone (`moved`): then the newest bites were
	/// deleted, a bite said since may hold a rowid at or below the old mark,
	/// and the pass reads every bite again, as a fresh one does.
	pub(crate) fn plan(&self, marks: Marks, moved: bool) -> Plan {
		let after = match &self.phase {
			Phase::Steady { marks: old } if !moved => Some(old.clone()),
			Phase::Fresh | Phase::Steady { .. } => None,
		};
		Plan { marks, after }
	}

	/// Fold in what the pass read: every game it listed joins the pending
	/// set, and the marks become the ones the pass took, so the listing is
	/// [`Phase::Steady`]. A whole read planned and not made leaves it
	/// [`Phase::Fresh`], to read again. Returns the games to look at, in id
	/// order: every pending one. No game ever leaves here;
	/// [`Listing::settle`] is the only way out.
	pub(crate) fn step(&mut self, plan: Plan, read: Read) -> Vec<String> {
		self.pending.extend(read.deltas);
		let whole = plan.whole();
		self.phase = match read.whole {
			Some(listed) => {
				self.pending.extend(listed.games);
				Phase::Steady { marks: plan.marks }
			}
			None if whole => Phase::Fresh,
			None => Phase::Steady { marks: plan.marks },
		};
		self.pending.iter().cloned().collect()
	}

	/// `game` was reconciled, or needs nothing: it leaves the pending set.
	pub(crate) fn settle(&mut self, game: &str) {
		self.pending.remove(game);
	}

	/// Whether `game` is listed and not yet settled.
	pub(crate) fn is_pending(&self, game: &str) -> bool {
		self.pending.contains(game)
	}

	/// Where the listing is.
	#[cfg(test)]
	pub(crate) const fn phase(&self) -> &Phase {
		&self.phase
	}
}

#[cfg(test)]
mod tests {
	use super::{Listing, Marks, Phase, Plan, Read};
	use voice_repo::bite_match::{BiteMark, Listed};

	fn marks(bite: i64, mapping: i64, play: i64) -> Marks {
		Marks {
			bite: (bite > 0).then(|| BiteMark {
				rowid: bite,
				subject: "s".to_owned(),
				note_id: ["n", &bite.to_string()].concat(),
			}),
			mapping,
			play,
		}
	}

	fn games(ids: &[&str]) -> Vec<String> {
		ids.iter().map(|id| (*id).to_owned()).collect()
	}

	/// The whole read, listing `ids` of `read` bites.
	fn whole(read: usize, ids: &[&str]) -> Listed {
		Listed {
			games: games(ids),
			read,
			days: vec![],
		}
	}

	#[test]
	fn a_fresh_listing_reads_every_bite_and_no_deltas() {
		let plan = Listing::default().plan(marks(50, 7, 9), false);
		assert_eq!(
			plan,
			Plan {
				marks: marks(50, 7, 9),
				after: None,
			}
		);
		assert!(plan.whole());
	}

	#[test]
	fn the_whole_read_moves_to_steady_with_the_marks_taken_before_it() {
		let mut listing = Listing::default();
		let plan = listing.plan(marks(50, 7, 9), false);
		let listed = listing.step(
			plan,
			Read {
				deltas: vec![],
				whole: Some(whole(200, &["402", "401"])),
			},
		);
		assert_eq!(listed, games(&["401", "402"]), "every game it found, pending");
		assert_eq!(listing.phase(), &Phase::Steady { marks: marks(50, 7, 9) });
		let next = listing.plan(marks(52, 8, 9), false);
		assert_eq!(next.after, Some(marks(50, 7, 9)), "the deltas past the marks taken before the whole read");
		assert!(!next.whole());
	}

	#[test]
	fn a_whole_read_planned_and_not_made_is_made_again() {
		let mut listing = Listing::default();
		let plan = listing.plan(marks(50, 0, 0), false);
		listing.step(plan, Read::default());
		assert_eq!(listing.phase(), &Phase::Fresh, "never skipped");
		assert!(listing.plan(marks(50, 0, 0), false).whole());
	}

	#[test]
	fn deltas_list_their_games_and_the_marks_move_on() {
		let mut listing = Listing::default();
		let plan = listing.plan(marks(5, 1, 1), false);
		listing.step(
			plan,
			Read {
				deltas: vec![],
				whole: Some(whole(5, &[])),
			},
		);
		let plan = listing.plan(marks(8, 3, 40), false);
		assert_eq!(plan.after, Some(marks(5, 1, 1)), "read past the old marks");
		let listed = listing.step(
			plan,
			Read {
				deltas: games(&["403", "401", "401"]),
				whole: None,
			},
		);
		assert_eq!(listed, games(&["401", "403"]), "each once, in id order");
		assert_eq!(listing.plan(marks(8, 3, 40), false).after, Some(marks(8, 3, 40)));
	}

	#[test]
	fn a_pending_game_is_never_dropped_until_settled() {
		let mut listing = Listing::default();
		let plan = listing.plan(marks(5, 0, 0), false);
		listing.step(
			plan,
			Read {
				deltas: vec![],
				whole: Some(whole(5, &["401"])),
			},
		);
		for _ in 0..3 {
			let plan = listing.plan(marks(5, 0, 0), false);
			assert_eq!(listing.step(plan, Read::default()), games(&["401"]), "a pass that read nothing keeps it");
		}
		// A whole read again (the newest bite gone) that no longer finds it
		// keeps it too: only settling takes a game out.
		let plan = listing.plan(marks(4, 0, 0), true);
		assert_eq!(
			listing.step(
				plan,
				Read {
					deltas: vec![],
					whole: Some(whole(4, &["402"])),
				}
			),
			games(&["401", "402"])
		);
		listing.settle("401");
		let plan = listing.plan(marks(4, 0, 0), false);
		assert_eq!(listing.step(plan, Read::default()), games(&["402"]), "reconciled, it leaves");
		assert!(listing.is_pending("402"));
	}

	/// `game_bite`'s rowid is given again once the newest bites are deleted:
	/// the pass reads every bite again, as a fresh one does.
	#[test]
	fn a_deleted_newest_bite_reads_every_bite_again() {
		let mut listing = Listing::default();
		let plan = listing.plan(marks(5, 2, 3), false);
		listing.step(
			plan,
			Read {
				deltas: vec![],
				whole: Some(whole(5, &[])),
			},
		);
		let plan = listing.plan(marks(4, 2, 3), true);
		assert_eq!(
			plan,
			Plan {
				marks: marks(4, 2, 3),
				after: None
			}
		);
	}
}
