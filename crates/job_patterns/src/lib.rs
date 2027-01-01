//! Which kinds of job, and of request from an employer, the owner acts on more
//! or less than the rest (paulgsc/some-ui#4725).
//!
//! It counts and compares; it reads no store, keeps nothing and uses no model.
//! [`patterns`] is worked out afresh from the cases each time it is asked.
//!
//! - **The questions are a closed list** ([`Question`]), so it can't search
//!   until something looks true, and the test allows for how many there are.
//! - **A pattern is found in the older weeks and must hold in the newest
//!   third** of the last [`WINDOW_WEEKS`].
//! - **Cases are compared at the same place in the day's list.** What is put
//!   first is acted on more, whatever it is, so without this a pattern that
//!   moves jobs up would prove itself.
//! - **It is checked again each week,** and one that stops holding stops.
//! - **Nothing of how an employer answered is a field here** (C1896). A case
//!   that ended before the owner acted is left out whoever ended it
//!   ([`End::Gone`]), and nothing counts those left out.
//!
//! The limits are policy: they move as the owner's use shows what fits.

use chrono::{Datelike, NaiveDate};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

/// How many weeks back it reads.
const WINDOW_WEEKS: i32 = 12;
/// The fewest weeks of cases it says anything from.
const MIN_WEEKS: i32 = 4;
/// The fewest cases of the kind, and of the rest, in the older weeks.
const MIN_OLDER: u32 = 8;
/// The gap a pattern needs, in the older weeks and in the newest third.
const GAP: f64 = 0.25;
/// The gap one that holds already keeps while the newest third shows it.
const KEPT_GAP: f64 = 0.15;
/// How often chance alone may show such a gap: in the older weeks over all the
/// questions together, and in the newest third for the one found.
const CHANCE_OLDER: f64 = 0.05;
const CHANCE_NEWER: f64 = 0.1;
/// The least weight of cases at the same place that a comparison stands on: six
/// of each at one place, or four of one beside twelve of the other.
const MIN_COMPARED: f64 = 3.0;

/// A request asks for long work over this many minutes.
const LONG_MINUTES: u32 = 120;
/// A request gives short notice under this many days.
const SHORT_NOTICE_DAYS: u32 = 3;
/// A job asks for much experience from this many years.
const MANY_YEARS: u32 = 5;

/// Where a job is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Workplace {
	Remote,
	Hybrid,
	OnSite,
}

/// What a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
	Call,
	Test,
	Interview,
	/// A form, an offer or a reply.
	Other,
}

/// What a case is, by what was known while the owner could act on it. A fact
/// not known is `None`, and the case is left out of a question on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum About {
	Job {
		software: bool,
		workplace: Option<Workplace>,
		/// The fewest years of experience it asks for.
		years: Option<u32>,
		pay_shown: bool,
		/// Suggested to the owner by a board's email.
		by_email: bool,
	},
	Request {
		ask: Ask,
		minutes: Option<u32>,
		/// Days between its coming and the day it was due.
		notice_days: Option<u32>,
		in_person: Option<bool>,
	},
}

/// How a case ended for the owner. What an employer answered is never here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
	/// They took the job, or did what was asked.
	Acted,
	/// They passed on it, or let it pass.
	LetPass,
	/// It ran out.
	Lapsed {
		/// Whether they opened Jobs while it was open. A week away says nothing
		/// of what they want.
		opened: bool,
	},
	/// It ended before they acted, whoever ended it.
	Gone,
}

/// One job put before the owner, or one thing an employer asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
	/// What its record is found by.
	pub id: String,
	/// The last day it could be acted on, also when it was acted on before. It
	/// counts once that week is over: were one acted on counted at once, each
	/// kind would look better the newer it is.
	pub due: NaiveDate,
	/// Its place in the day's list, from 0; 0 for a request, which has none.
	pub place: u32,
	pub about: About,
	pub end: End,
}

impl Case {
	/// Whether the owner acted on it, or `None` where that says nothing.
	const fn acted(&self) -> Option<bool> {
		match self.end {
			End::Acted => Some(true),
			End::LetPass | End::Lapsed { opened: true } => Some(false),
			End::Lapsed { opened: false } | End::Gone => None,
		}
	}
}

/// What is asked of the cases: whether the owner acts differently on this kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Question {
	SoftwareJob,
	RemoteJob,
	OnSiteJob,
	ManyYearsJob,
	PayShownJob,
	ByEmailJob,
	Call,
	Test,
	Interview,
	LongRequest,
	ShortNotice,
	InPerson,
}

impl Question {
	/// How many there are, which the test allows for.
	const COUNT: u8 = 12;

	pub const ALL: [Self; Self::COUNT as usize] = [
		Self::SoftwareJob,
		Self::RemoteJob,
		Self::OnSiteJob,
		Self::ManyYearsJob,
		Self::PayShownJob,
		Self::ByEmailJob,
		Self::Call,
		Self::Test,
		Self::Interview,
		Self::LongRequest,
		Self::ShortNotice,
		Self::InPerson,
	];

	/// Whether `about` is of this kind; `None` where that isn't known, or the
	/// question isn't about it.
	#[must_use]
	pub fn of(self, about: &About) -> Option<bool> {
		match *about {
			About::Job {
				software,
				workplace,
				years,
				pay_shown,
				by_email,
			} => match self {
				Self::SoftwareJob => Some(software),
				Self::RemoteJob => workplace.map(|workplace| workplace == Workplace::Remote),
				Self::OnSiteJob => workplace.map(|workplace| workplace == Workplace::OnSite),
				Self::ManyYearsJob => years.map(|years| years >= MANY_YEARS),
				Self::PayShownJob => Some(pay_shown),
				Self::ByEmailJob => Some(by_email),
				Self::Call | Self::Test | Self::Interview | Self::LongRequest | Self::ShortNotice | Self::InPerson => None,
			},
			About::Request {
				ask,
				minutes,
				notice_days,
				in_person,
			} => match self {
				Self::Call => Some(ask == Ask::Call),
				Self::Test => Some(ask == Ask::Test),
				Self::Interview => Some(ask == Ask::Interview),
				Self::LongRequest => minutes.map(|minutes| minutes > LONG_MINUTES),
				Self::ShortNotice => notice_days.map(|days| days < SHORT_NOTICE_DAYS),
				Self::InPerson => in_person,
				Self::SoftwareJob | Self::RemoteJob | Self::OnSiteJob | Self::ManyYearsJob | Self::PayShownJob | Self::ByEmailJob => None,
			},
		}
	}
}

/// Which way a kind stands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leans {
	More,
	Less,
}

impl Leans {
	const fn sign(self) -> f64 {
		match self {
			Self::More => 1.0,
			Self::Less => -1.0,
		}
	}
}

/// Cases counted, and which of them the owner acted on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counted<'a> {
	pub acted: Vec<&'a Case>,
	pub not_acted: Vec<&'a Case>,
}

/// A kind the owner acts on more, or less, than the rest, and the cases of the
/// last [`WINDOW_WEEKS`] it stands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern<'a> {
	pub question: Question,
	pub leans: Leans,
	pub kind: Counted<'a>,
	pub rest: Counted<'a>,
}

/// The patterns `cases` hold on `today`, the same until the next Monday.
///
/// Each week since the first case is checked in turn, since one that
/// holds already needs less to go on than one to be found.
#[must_use]
pub fn patterns(cases: &[Case], today: NaiveDate) -> Vec<Pattern<'_>> {
	let now = week_of(today) - 1;
	let mut weeks: BTreeMap<i32, Vec<&Case>> = BTreeMap::new();
	for case in cases.iter().filter(|case| case.acted().is_some()) {
		weeks.entry(week_of(case.due)).or_default().push(case);
	}
	let Some((&first, _)) = weeks.first_key_value() else {
		return Vec::new();
	};
	let mut held = BTreeMap::new();
	for week in first..=now {
		held = check(&weeks, week, &held);
	}
	held
		.into_iter()
		.map(|(question, leans)| {
			let (mut kind, mut rest) = (Counted::default(), Counted::default());
			for case in window(&weeks, now) {
				let side = match question.of(&case.about) {
					Some(true) => &mut kind,
					Some(false) => &mut rest,
					None => continue,
				};
				match case.acted() {
					Some(true) => side.acted.push(case),
					Some(false) => side.not_acted.push(case),
					None => {}
				}
			}
			Pattern { question, leans, kind, rest }
		})
		.collect()
}

/// The week `day` is in, counted from Mondays.
fn week_of(day: NaiveDate) -> i32 {
	(day.num_days_from_ce() - 1).div_euclid(7)
}

fn window<'a, 'w>(weeks: &'w BTreeMap<i32, Vec<&'a Case>>, week: i32) -> impl Iterator<Item = &'a Case> + 'w {
	weeks.range(week - WINDOW_WEEKS + 1..=week).flat_map(|(_, cases)| cases.iter().copied())
}

/// The patterns that hold as `week` ends, `held` being those that held a week
/// before.
fn check(weeks: &BTreeMap<i32, Vec<&Case>>, week: i32, held: &BTreeMap<Question, Leans>) -> BTreeMap<Question, Leans> {
	Question::ALL
		.into_iter()
		.filter_map(|question| {
			let (mut older, mut newer) = (Places::default(), Places::default());
			let seen: BTreeSet<i32> = window(weeks, week)
				.filter(|case| question.of(&case.about).is_some())
				.map(|case| week_of(case.due))
				.collect();
			let span = week - seen.first()? + 1;
			if span < MIN_WEEKS {
				return None;
			}
			let cut = week - (span / 3).max(2);
			for case in window(weeks, week) {
				let (Some(of_kind), Some(acted)) = (question.of(&case.about), case.acted()) else {
					continue;
				};
				let part = if week_of(case.due) <= cut { &mut older } else { &mut newer };
				part.add(case.place, of_kind, acted);
			}
			let leans = match held.get(&question) {
				Some(&leans) => still_holds(&older, &newer, leans).then_some(leans),
				None => found(&older, &newer),
			}?;
			Some((question, leans))
		})
		.collect()
}

/// Which way the older weeks lean, if the newest third agrees.
fn found(older: &Places, newer: &Places) -> Option<Leans> {
	let (before, since) = (older.whole(), newer.whole());
	if before.fewest() < MIN_OLDER {
		return None;
	}
	let leans = if before.gap()? > 0.0 { Leans::More } else { Leans::Less };
	let stands_out = |part: &Places, whole: &Table, chance: f64| {
		let alike = part.gap().is_some_and(|gap| gap * leans.sign() >= GAP);
		alike && whole.gap().is_some_and(|gap| gap * leans.sign() >= GAP) && whole.chance() <= chance
	};
	let each = CHANCE_OLDER / f64::from(Question::COUNT);
	(stands_out(older, &before, each) && stands_out(newer, &since, CHANCE_NEWER)).then_some(leans)
}

/// Whether one that leaned this way still does. With too few to compare it
/// stops: one that put its kind first would otherwise stand for want of any
/// case beside it.
fn still_holds(older: &Places, newer: &Places, leans: Leans) -> bool {
	let mut whole = older.whole();
	whole.join(&newer.whole());
	whole.fewest() >= MIN_OLDER && newer.gap().is_some_and(|gap| gap * leans.sign() >= KEPT_GAP)
}

/// How many of the kind, and of the rest, were acted on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Table {
	acted: u32,
	kind: u32,
	rest_acted: u32,
	rest: u32,
}

impl Table {
	const fn join(&mut self, other: &Self) {
		self.acted += other.acted;
		self.kind += other.kind;
		self.rest_acted += other.rest_acted;
		self.rest += other.rest;
	}

	/// How many the smaller side has.
	fn fewest(&self) -> u32 {
		self.kind.min(self.rest)
	}

	/// The share of the kind acted on less that of the rest.
	fn gap(&self) -> Option<f64> {
		(self.fewest() > 0).then(|| f64::from(self.acted) / f64::from(self.kind) - f64::from(self.rest_acted) / f64::from(self.rest))
	}

	/// How often chance alone would share out as many acted on at least this
	/// unevenly, either way (Fisher's exact test, its smaller tail twice).
	fn chance(&self) -> f64 {
		let total = self.acted + self.rest_acted;
		let (low, high) = (total.saturating_sub(self.rest), total.min(self.kind));
		// Each way of sharing them out, by how likely it is beside the first.
		let (mut ways, mut sum, mut below, mut above) = (1.0_f64, 0.0, 0.0, 0.0);
		for of_kind in low..=high {
			sum += ways;
			if of_kind <= self.acted {
				below += ways;
			}
			if of_kind >= self.acted {
				above += ways;
			}
			ways *= f64::from(total - of_kind) * f64::from(self.kind - of_kind);
			ways /= f64::from(of_kind + 1) * f64::from((self.rest + of_kind + 1).saturating_sub(total).max(1));
		}
		(2.0 * below.min(above) / sum).min(1.0)
	}
}

/// The cases by their place in the day's list.
#[derive(Debug, Default)]
struct Places(BTreeMap<u32, Table>);

impl Places {
	fn add(&mut self, place: u32, of_kind: bool, acted: bool) {
		let (one, acted) = (1, u32::from(acted));
		let table = if of_kind {
			Table {
				acted,
				kind: one,
				..Table::default()
			}
		} else {
			Table {
				rest_acted: acted,
				rest: one,
				..Table::default()
			}
		};
		self.0.entry(place).or_default().join(&table);
	}

	fn whole(&self) -> Table {
		let mut whole = Table::default();
		for table in self.0.values() {
			whole.join(table);
		}
		whole
	}

	/// The gap between cases that stood at the same place: each place's own,
	/// weighed by how much it can show. `None` where too few did.
	fn gap(&self) -> Option<f64> {
		let (mut sum, mut total) = (0.0, 0.0);
		for table in self.0.values() {
			if let Some(gap) = table.gap() {
				let (kind, rest) = (f64::from(table.kind), f64::from(table.rest));
				let weight = kind * rest / (kind + rest);
				sum += weight * gap;
				total += weight;
			}
		}
		(total >= MIN_COMPARED).then(|| sum / total)
	}
}
