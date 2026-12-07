//! Which games a pass looks at past the newest week (paulgsc/server#1370,
//! `docs/game-feed.md`, R2): only what changed since the last pass, read past
//! watermarks, and games listed before and not yet reconciled.
//!
//! All of it is held in the worker's memory ([`Listing`], in `Done`), so a
//! restart loses it by design and rebuilds it with one walk over every bite,
//! [`super::BATCH`] bites a pass ([`Phase::Backlog`]). That walk is also the
//! only place a bite matched under an older `ENGINE_VERSION` is found: the
//! version changes only with a new build, so only after a restart.
//!
//! [`Listing::plan`] and [`Listing::step`] are pure: the pass takes its marks
//! and reads what the plan says ([`super::pass`]), and the step folds that in.
//! A game listed stays pending until the pass reconciles it or finds it
//! needs nothing ([`Listing::settle`]): the step adds games and never takes
//! one away.

use std::collections::BTreeSet;
use voice_repo::bite_match::{BiteMark, Page};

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
	/// The worker just started: nothing read, no marks.
	#[default]
	Fresh,
	/// Walking every bite with a rowid in `(cursor, end]` by the whole rule
	/// (`bite_match::backlog_page`), a page a pass, while the deltas are read
	/// past `marks` as in [`Phase::Steady`].
	Backlog { cursor: i64, end: i64, marks: Marks },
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

/// The bites a backlog page is read over: rowids in `(cursor, end]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
	pub cursor: i64,
	pub end: i64,
}

/// What a pass reads, from where the listing is and the marks it just took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
	/// The marks this pass took, before reading anything.
	pub marks: Marks,
	/// Read the deltas past these, up to [`Plan::marks`]: `None` on a fresh
	/// start, when the backlog covers everything up to them.
	pub after: Option<Marks>,
	/// Read a backlog page over this span.
	pub backlog: Option<Span>,
}

/// What a pass read, as [`Plan`] said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Read {
	/// The games the deltas listed: of a new bite, of a new mapping, of a play
	/// log grown past an `unmatched` bite's row.
	pub deltas: Vec<String>,
	/// The backlog page, when the plan had one.
	pub page: Option<Page>,
}

impl Listing {
	/// The newest bite's mark this listing has read up to, to check it is
	/// still there before reading past it (`bite_match::bite_still_at`).
	pub(crate) const fn bite_mark(&self) -> Option<&BiteMark> {
		match &self.phase {
			Phase::Fresh => None,
			Phase::Backlog { marks, .. } | Phase::Steady { marks } => marks.bite.as_ref(),
		}
	}

	/// What to read this pass, given the marks just taken, and whether the
	/// bite at the old mark is gone (`moved`): then the newest bites were
	/// deleted, a bite said since may hold a rowid at or below the old mark,
	/// and the backlog starts again from the first bite, up to the new mark.
	pub(crate) fn plan(&self, marks: Marks, moved: bool) -> Plan {
		let from_start = Span { cursor: 0, end: marks.bite_row() };
		let (after, backlog) = match &self.phase {
			Phase::Fresh => (None, Some(from_start)),
			Phase::Backlog { marks: old, .. } | Phase::Steady { marks: old } if moved => (Some(old.clone()), Some(from_start)),
			Phase::Backlog { cursor, end, marks: old } => (Some(old.clone()), Some(Span { cursor: *cursor, end: *end })),
			Phase::Steady { marks: old } => (Some(old.clone()), None),
		};
		Plan { marks, after, backlog }
	}

	/// Fold in what the pass read: every game it listed joins the pending
	/// set, the backlog moves on by the page read (or to [`Phase::Steady`]
	/// once a page comes back short or reaches its end), and the marks become
	/// the ones the pass took. Returns the games to look at, in id order:
	/// every pending one. No game ever leaves here; [`Listing::settle`] is
	/// the only way out.
	pub(crate) fn step(&mut self, plan: Plan, read: Read) -> Vec<String> {
		self.pending.extend(read.deltas);
		let Plan { marks, backlog, .. } = plan;
		self.phase = match (backlog, read.page) {
			(None, _) => Phase::Steady { marks },
			// Planned and not read: the same span again next pass.
			(Some(span), None) => Phase::Backlog {
				cursor: span.cursor,
				end: span.end,
				marks,
			},
			(Some(span), Some(page)) => {
				let full = page.listed.read >= usize::from(super::BATCH);
				self.pending.extend(page.listed.games);
				match page.last {
					Some(last) if full && last < span.end => Phase::Backlog {
						cursor: last,
						end: span.end,
						marks,
					},
					_ => Phase::Steady { marks },
				}
			}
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
	use super::{Listing, Marks, Phase, Plan, Read, Span};
	use crate::reconcile::BATCH;
	use voice_repo::bite_match::{BiteMark, Listed, Page};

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

	/// A page of `read` bites ending at `last`, listing `ids`.
	fn page(read: usize, last: Option<i64>, ids: &[&str]) -> Page {
		Page {
			listed: Listed { games: games(ids), read },
			last,
		}
	}

	fn full() -> usize {
		usize::from(BATCH)
	}

	#[test]
	fn a_fresh_listing_reads_the_backlog_from_the_first_bite_and_no_deltas() {
		let plan = Listing::default().plan(marks(50, 7, 9), false);
		assert_eq!(
			plan,
			Plan {
				marks: marks(50, 7, 9),
				after: None,
				backlog: Some(Span { cursor: 0, end: 50 }),
			}
		);
	}

	#[test]
	fn a_backlog_page_advances_the_cursor() {
		let mut listing = Listing::default();
		let plan = listing.plan(marks(50, 7, 9), false);
		let listed = listing.step(
			plan,
			Read {
				deltas: vec![],
				page: Some(page(full(), Some(20), &["401"])),
			},
		);
		assert_eq!(listed, games(&["401"]));
		assert_eq!(
			listing.phase(),
			&Phase::Backlog {
				cursor: 20,
				end: 50,
				marks: marks(50, 7, 9)
			}
		);
		let next = listing.plan(marks(52, 7, 9), false);
		assert_eq!(next.backlog, Some(Span { cursor: 20, end: 50 }), "on from the cursor, to the end taken at the start");
		assert_eq!(next.after, Some(marks(50, 7, 9)), "and the deltas past the start's marks");
	}

	#[test]
	fn the_backlog_finishing_moves_to_steady_with_its_marks() {
		let mut listing = Listing::default();
		let start = listing.plan(marks(50, 7, 9), false);
		listing.step(
			start,
			Read {
				deltas: vec![],
				page: Some(page(full(), Some(20), &[])),
			},
		);
		// A short page: the walk reached its end.
		let last = listing.plan(marks(50, 7, 9), false);
		listing.step(
			last,
			Read {
				deltas: vec![],
				page: Some(page(3, Some(50), &[])),
			},
		);
		assert_eq!(listing.phase(), &Phase::Steady { marks: marks(50, 7, 9) });
		assert_eq!(listing.plan(marks(50, 7, 9), false).backlog, None, "steady: no backlog");

		// A full page that reached the end also ends it.
		let mut exact = Listing::default();
		let plan = exact.plan(marks(20, 0, 0), false);
		exact.step(
			plan,
			Read {
				deltas: vec![],
				page: Some(page(full(), Some(20), &[])),
			},
		);
		assert_eq!(exact.phase(), &Phase::Steady { marks: marks(20, 0, 0) });

		// No bite at all: steady at once.
		let mut empty = Listing::default();
		let plan = empty.plan(Marks::default(), false);
		empty.step(
			plan,
			Read {
				deltas: vec![],
				page: Some(page(0, None, &[])),
			},
		);
		assert_eq!(empty.phase(), &Phase::Steady { marks: Marks::default() });
	}

	#[test]
	fn a_planned_page_not_read_is_read_again() {
		let mut listing = Listing::default();
		let plan = listing.plan(marks(50, 0, 0), false);
		listing.step(plan, Read::default());
		assert_eq!(listing.plan(marks(50, 0, 0), false).backlog, Some(Span { cursor: 0, end: 50 }), "never skipped");
	}

	#[test]
	fn deltas_list_their_games_and_the_marks_move_on() {
		let mut listing = Listing::default();
		let plan = listing.plan(marks(5, 1, 1), false);
		listing.step(
			plan,
			Read {
				deltas: vec![],
				page: Some(page(1, Some(5), &[])),
			},
		);
		let plan = listing.plan(marks(8, 3, 40), false);
		assert_eq!(plan.after, Some(marks(5, 1, 1)), "read past the old marks");
		assert_eq!(plan.backlog, None);
		let listed = listing.step(
			plan,
			Read {
				deltas: games(&["403", "401", "401"]),
				page: None,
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
				page: Some(page(1, Some(5), &["401"])),
			},
		);
		for _ in 0..3 {
			let plan = listing.plan(marks(5, 0, 0), false);
			assert_eq!(listing.step(plan, Read::default()), games(&["401"]), "a pass that read nothing keeps it");
		}
		let plan = listing.plan(marks(6, 0, 0), false);
		assert_eq!(
			listing.step(
				plan,
				Read {
					deltas: games(&["402"]),
					page: None
				}
			),
			games(&["401", "402"])
		);
		listing.settle("401");
		let plan = listing.plan(marks(6, 0, 0), false);
		assert_eq!(listing.step(plan, Read::default()), games(&["402"]), "reconciled, it leaves");
		assert!(listing.is_pending("402"));
	}

	/// `game_bite`'s rowid is given again once the newest bites are deleted:
	/// the backlog starts again from the first bite, up to the new mark.
	#[test]
	fn a_deleted_newest_bite_starts_the_backlog_again() {
		let mut listing = Listing::default();
		let plan = listing.plan(marks(5, 2, 3), false);
		listing.step(
			plan,
			Read {
				deltas: vec![],
				page: Some(page(1, Some(5), &[])),
			},
		);
		let plan = listing.plan(marks(4, 2, 3), true);
		assert_eq!(plan.backlog, Some(Span { cursor: 0, end: 4 }));
		assert_eq!(plan.after, Some(marks(5, 2, 3)), "the other deltas still read past their marks");
	}
}
