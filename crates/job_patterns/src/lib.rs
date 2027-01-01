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
//! - **The weeks have to agree.** Each week says by how much the kind did
//!   better than chance, and the weeks are weighed against each other: a good
//!   day with many of a kind in it is one good day, however many they were.
//! - **Cases are compared at the same place in the day's list.** What is put
//!   first is acted on more, whatever it is, so without this a pattern that
//!   moves jobs up would prove itself.
//! - **One habit, one pattern.** Of kinds that often come together the surest
//!   is taken, and the others are compared among cases alike in it. Of two
//!   that nearly always do, it can be the wrong one.
//! - **It is checked again each week,** and one that stops holding stops.
//! - **Nothing of how an employer answered is a field here** (C1896). A case
//!   that ended before the owner acted is left out whoever ended it
//!   ([`End::Gone`]), and nothing handed back counts those left out. Leaving
//!   them out flatters a kind that often ends early, and counting them as not
//!   acted on slights it, so a pattern has to show both ways.
//!
//! It can't see why: a habit that always comes with a kind reads as the kind's,
//! and so may a mood that lasts for months.
//! The limits are policy: they move as the owner's use shows what fits.

use chrono::{Datelike, NaiveDate};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

/// How many weeks back it reads.
const WINDOW_WEEKS: i32 = 26;
/// The fewest cases of the kind, and of the rest, in the older weeks.
const MIN_OLDER: u32 = 8;
/// The gap a pattern needs, in the older weeks and in the newest third.
const GAP: f64 = 0.25;
/// The gap one that holds already keeps while the newest third shows it.
const KEPT_GAP: f64 = 0.15;
/// How sure the older weeks must be, as a normal deviate: chance alone passes
/// it, for any of the twelve questions, one time in twenty.
const SURE_OLDER: f64 = 2.87;
/// The same in the newest third, for the one found: one time in ten.
const SURE_NEWER: f64 = 1.64;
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
		/// Its place in the day's list, from 0. Not known, it is compared with
		/// none.
		place: Option<u32>,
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
	pub about: About,
	pub end: End,
}

type Beside = (u32, Vec<Option<bool>>);

impl Case {
	/// Whether the owner acted on it, or `None` where that says nothing.
	const fn acted(&self) -> Option<bool> {
		match self.end {
			End::Acted => Some(true),
			End::LetPass | End::Lapsed { opened: true } => Some(false),
			End::Lapsed { opened: false } | End::Gone => None,
		}
	}

	/// What it is compared within: its place, and whether it is of each kind
	/// in `given`. `None` for a job whose place isn't known.
	fn beside(&self, given: &BTreeMap<Question, Leans>) -> Option<Beside> {
		let place = match self.about {
			About::Job { place, .. } => place?,
			About::Request { .. } => 0,
		};
		Some((place, given.keys().map(|question| question.of(&self.about)).collect()))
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
	/// [`SURE_OLDER`] allows for how many there are.
	const ALL: [Self; 12] = [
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
				place: _,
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
/// Give it every case kept, not the window's alone: what held before counts.
///
/// Each week since the first case is checked in turn, since one that
/// holds already needs less to go on than one to be found.
#[must_use]
pub fn patterns(cases: &[Case], today: NaiveDate) -> Vec<Pattern<'_>> {
	let now = week_of(today) - 1;
	let mut weeks: BTreeMap<i32, Vec<&Case>> = BTreeMap::new();
	for case in cases {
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
///
/// The surest is taken first, and each next is compared among cases alike in
/// those taken, so that a kind that only came with one of them has nothing
/// left to show.
fn check(weeks: &BTreeMap<i32, Vec<&Case>>, week: i32, held: &BTreeMap<Question, Leans>) -> BTreeMap<Question, Leans> {
	let mut taken = BTreeMap::new();
	loop {
		let next = Question::ALL
			.into_iter()
			.filter(|question| !taken.contains_key(question))
			.filter_map(|question| {
				let (older, newer) = halves(weeks, week, question, &taken)?;
				let leans = match held.get(&question) {
					Some(&leans) => still_holds(&older, &newer, leans).then_some(leans),
					None => found(&older, &newer),
				}?;
				Some((question, leans, older.sureness() * leans.sign()))
			})
			.max_by(|a, b| a.2.total_cmp(&b.2));
		let Some((question, leans, _)) = next else {
			return taken;
		};
		taken.insert(question, leans);
	}
}

/// What the older weeks and the newest third show of `question`, among cases
/// alike in `given`; `None` with no case.
fn halves(weeks: &BTreeMap<i32, Vec<&Case>>, week: i32, question: Question, given: &BTreeMap<Question, Leans>) -> Option<(Shown, Shown)> {
	let rows: Vec<Row> = window(weeks, week)
		.filter_map(|case| {
			Some(Row {
				week: week_of(case.due),
				beside: case.beside(given)?,
				of_kind: question.of(&case.about)?,
				acted: case.acted(),
			})
		})
		.collect();
	let span = week - rows.iter().map(|row| row.week).min()? + 1;
	let cut = week - (span / 3).max(2);
	let (older, newer): (Vec<Row>, Vec<Row>) = rows.into_iter().partition(|row| row.week <= cut);
	Some((Shown::new(older), Shown::new(newer)))
}

/// Which way the older weeks lean, if the newest third agrees.
fn found(older: &Shown, newer: &Shown) -> Option<Leans> {
	let leans = if older.whole().gap()? > 0.0 { Leans::More } else { Leans::Less };
	let stands_out = |part: &Shown, sure: f64| {
		let wide = |gap: Option<f64>| gap.is_some_and(|gap| gap * leans.sign() >= GAP);
		wide(part.whole().gap()) && wide(part.gap()) && wide(part.gap_with_left_out()) && part.sureness() * leans.sign() >= sure
	};
	(older.whole().fewest() >= MIN_OLDER && stands_out(older, SURE_OLDER) && stands_out(newer, SURE_NEWER)).then_some(leans)
}

/// Whether one that leaned this way still does. With too few to compare it
/// stops: one that put its kind first would otherwise stand for want of any
/// case beside it.
fn still_holds(older: &Shown, newer: &Shown, leans: Leans) -> bool {
	let mut whole = older.whole();
	whole.join(&newer.whole());
	let wide = |gap: Option<f64>| gap.is_some_and(|gap| gap * leans.sign() >= KEPT_GAP);
	whole.fewest() >= MIN_OLDER && wide(newer.gap()) && wide(newer.gap_with_left_out())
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
}

/// One case, as far as one question goes.
struct Row {
	week: i32,
	beside: Beside,
	of_kind: bool,
	/// As [`Case::acted`] has it.
	acted: Option<bool>,
}

/// What some weeks show of one question.
struct Shown {
	/// The cases that say something of the owner.
	counted: Vec<Row>,
	left_out: Vec<Row>,
}

impl Shown {
	fn new(rows: Vec<Row>) -> Self {
		let (counted, left_out) = rows.into_iter().partition(|row| row.acted.is_some());
		Self { counted, left_out }
	}

	/// The cases counted, by what they are compared within.
	fn tables(&self) -> BTreeMap<&Beside, Table> {
		tables(self.counted.iter())
	}

	fn whole(&self) -> Table {
		let mut whole = Table::default();
		for table in self.tables().values() {
			whole.join(table);
		}
		whole
	}

	/// The gap between cases alike.
	fn gap(&self) -> Option<f64> {
		gap(&self.tables())
	}

	/// The same were each case left out one not acted on.
	fn gap_with_left_out(&self) -> Option<f64> {
		gap(&tables(self.counted.iter().chain(&self.left_out)))
	}

	/// How sure the lean is, as a normal deviate, above 0 for more.
	///
	/// Each week gives one number: how far its cases of the kind were acted on
	/// beyond what cases alike were. This is Student's t of those numbers, as
	/// the deviate as unlikely (Wallace's approximation), so few weeks or weeks
	/// at odds count for little, whatever the number of cases.
	fn sureness(&self) -> f64 {
		let tables = self.tables();
		let mut weeks: BTreeMap<i32, f64> = BTreeMap::new();
		for row in &self.counted {
			let table = &tables[&row.beside];
			let all = f64::from(table.kind + table.rest);
			let of_kind = f64::from(u32::from(row.of_kind)) - f64::from(table.kind) / all;
			let acted = f64::from(u32::from(row.acted == Some(true))) - f64::from(table.acted + table.rest_acted) / all;
			*weeks.entry(row.week).or_default() += of_kind * acted;
		}
		let count = weeks.values().fold(0.0, |count, _| count + 1.0);
		let sum: f64 = weeks.values().sum();
		let mean = sum / count;
		let free = count - 1.0;
		let spread = weeks.values().map(|week| (week - mean).powi(2)).sum::<f64>() / free;
		if free < 1.0 || sum == 0.0 {
			return 0.0;
		}
		// Weeks all alike leave no spread, and no doubt.
		let t_squared = sum * sum / (count * spread.max(f64::EPSILON));
		(free * (t_squared / free).ln_1p()).sqrt() * (free + 0.125) / (free + 0.375) * sum.signum()
	}
}

/// `rows` by what they are compared within.
fn tables<'a>(rows: impl Iterator<Item = &'a Row>) -> BTreeMap<&'a Beside, Table> {
	let mut tables: BTreeMap<&Beside, Table> = BTreeMap::new();
	for row in rows {
		let acted = u32::from(row.acted == Some(true));
		let (kind, rest) = (u32::from(row.of_kind), u32::from(!row.of_kind));
		tables.entry(&row.beside).or_default().join(&Table {
			acted: acted * kind,
			kind,
			rest_acted: acted * rest,
			rest,
		});
	}
	tables
}

/// The gap within each table, weighed by how much it can show. `None` where
/// too few cases were alike.
fn gap(tables: &BTreeMap<&Beside, Table>) -> Option<f64> {
	let (mut sum, mut total) = (0.0, 0.0);
	for table in tables.values() {
		if let Some(gap) = table.gap() {
			let (kind, rest) = (f64::from(table.kind), f64::from(table.rest));
			let weight = kind * rest / (kind + rest);
			sum += weight * gap;
			total += weight;
		}
	}
	(total >= MIN_COMPARED).then(|| sum / total)
}
