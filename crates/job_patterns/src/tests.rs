//! Every history here is made up, drawn from a seed: what was planted in it is
//! known, so what is found, and what is claimed though nothing was there, can
//! be counted.

use super::{check, found, patterns, still_holds, week_of, About, Ask, Case, End, Leans, Places, Question, Table, Workplace, MIN_WEEKS, WINDOW_WEEKS};
use chrono::{Days, NaiveDate};
use std::collections::BTreeMap;

const HISTORIES: u64 = 300;
const JOBS_A_DAY: u32 = 5;
/// A Monday.
const START: NaiveDate = NaiveDate::from_ymd_opt(2027, 1, 4).unwrap();

/// Numbers that look random and are the same each run (splitmix64).
struct Draw(u64);

impl Draw {
	fn share(&mut self) -> f64 {
		self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
		f64::from(u32::try_from((z ^ (z >> 31)) >> 32).unwrap()) / f64::from(u32::MAX)
	}

	fn chance(&mut self, of: f64) -> bool {
		self.share() < of
	}

	fn job(&mut self) -> About {
		let at = self.share();
		About::Job {
			software: self.chance(0.6),
			workplace: if at < 0.4 {
				Some(Workplace::Remote)
			} else if at < 0.7 {
				Some(Workplace::OnSite)
			} else if at < 0.9 {
				Some(Workplace::Hybrid)
			} else {
				None
			},
			years: Some(if self.chance(0.3) { 7 } else { 3 }),
			pay_shown: self.chance(0.5),
			by_email: self.chance(0.4),
		}
	}

	fn request(&mut self) -> About {
		let at = self.share();
		About::Request {
			ask: if at < 0.35 {
				Ask::Call
			} else if at < 0.65 {
				Ask::Test
			} else if at < 0.85 {
				Ask::Interview
			} else {
				Ask::Other
			},
			minutes: Some(if self.chance(0.4) { 180 } else { 45 }),
			notice_days: Some(if self.chance(0.4) { 1 } else { 6 }),
			in_person: Some(self.chance(0.3)),
		}
	}
}

/// How the made-up owner acts: a share on everything, more or less on one
/// kind, and more on what stands first.
#[derive(Clone, Copy)]
struct Habit {
	on: Option<(Question, f64)>,
	/// How much likelier the first of a day's jobs is acted on than the last.
	first: f64,
}

impl Habit {
	fn acts(self, draw: &mut Draw, about: &About, place: u32) -> bool {
		let of_kind = self.on.map_or(0.0, |(question, more)| if question.of(about) == Some(true) { more } else { 0.0 });
		let by_place = self.first * (0.5 - f64::from(place) / f64::from(JOBS_A_DAY - 1));
		draw.chance(0.35 + of_kind + by_place)
	}
}

type Held = BTreeMap<Question, Leans>;

/// Weeks lived one by one, each day's jobs put in the order the patterns that
/// hold would put them, and what held as each week ended.
struct Lived {
	draw: Draw,
	weeks: Vec<Vec<Case>>,
	held: Held,
	history: Vec<Held>,
}

impl Lived {
	fn new(seed: u64) -> Self {
		Self {
			draw: Draw(seed),
			weeks: Vec::new(),
			held: Held::new(),
			history: Vec::new(),
		}
	}

	/// Jobs on so many days of the week.
	fn jobs(mut self, weeks: usize, days: u64, habit: Habit) -> Self {
		for _ in 0..weeks {
			let monday = START + Days::new(7 * self.weeks.len() as u64);
			let mut week = Vec::new();
			for day in 0..days {
				let mut jobs: Vec<About> = (0..JOBS_A_DAY).map(|_| self.draw.job()).collect();
				// Each pattern puts its kind first, or last.
				jobs.sort_by_key(|about| {
					let for_it = |(question, leans): (&Question, &Leans)| match (question.of(about), leans) {
						(Some(true), Leans::More) => -1,
						(Some(true), Leans::Less) => 1,
						_ => 0,
					};
					self.held.iter().map(for_it).sum::<i32>()
				});
				for (place, about) in (0..).zip(jobs) {
					let end = if habit.acts(&mut self.draw, &about, place) { End::Acted } else { End::LetPass };
					week.push(case(monday + Days::new(day), place, about, end));
				}
			}
			self.end_week(week);
		}
		self
	}

	/// So many requests a week.
	fn requests(mut self, weeks: usize, each: u32, habit: Habit) -> Self {
		for _ in 0..weeks {
			let monday = START + Days::new(7 * self.weeks.len() as u64);
			let week = (0..each)
				.map(|_| {
					let about = self.draw.request();
					let end = if habit.acts(&mut self.draw, &about, 2) {
						End::Acted
					} else {
						End::Lapsed { opened: true }
					};
					case(monday, 0, about, end)
				})
				.collect();
			self.end_week(week);
		}
		self
	}

	fn end_week(&mut self, week: Vec<Case>) {
		self.weeks.push(week);
		// Until there is enough to check, a pattern put in by a test stands.
		if self.weeks.len() >= usize::try_from(MIN_WEEKS).unwrap() {
			let now = week_of(START) + i32::try_from(self.weeks.len()).unwrap() - 1;
			let recent = self.weeks.iter().rev().take(usize::try_from(WINDOW_WEEKS).unwrap());
			let weeks = (0..).zip(recent).map(|(ago, week)| (now - ago, week.iter().collect())).collect();
			self.held = check(&weeks, now, &self.held);
		}
		self.history.push(self.held.clone());
	}

	fn cases(&self) -> Vec<Case> {
		self.weeks.concat()
	}

	fn today(&self) -> NaiveDate {
		START + Days::new(7 * self.weeks.len() as u64)
	}
}

fn case(due: NaiveDate, place: u32, about: About, end: End) -> Case {
	Case {
		id: String::new(),
		due,
		place,
		about,
		end,
	}
}

/// The share of made-up histories `holds` is true of.
fn share(holds: impl Fn(u64) -> bool) -> f64 {
	let held = (0..HISTORIES).filter(|&seed| holds(seed * 7919 + 1)).count();
	f64::from(u32::try_from(held).unwrap()) / f64::from(u32::try_from(HISTORIES).unwrap())
}

const EVENLY: Habit = Habit { on: None, first: 0.0 };
const MOSTLY_THE_FIRST: Habit = Habit { on: None, first: 0.6 };
const REMOTE: Habit = Habit {
	on: Some((Question::RemoteJob, 0.4)),
	first: 0.0,
};

/// Half a year with nothing planted: almost never anything claimed, at any
/// week of it.
#[test]
fn a_history_with_nothing_in_it_claims_nothing() {
	let quiet = |lived: Lived| lived.history.iter().all(BTreeMap::is_empty);
	let jobs = share(|seed| !quiet(Lived::new(seed).jobs(26, 3, EVENLY)));
	let first = share(|seed| !quiet(Lived::new(seed).jobs(26, 3, MOSTLY_THE_FIRST)));
	let requests = share(|seed| !quiet(Lived::new(seed).requests(26, 4, EVENLY)));
	assert!(
		jobs <= 0.02 && first <= 0.02 && requests <= 0.02,
		"jobs {jobs}, the first acted on more {first}, requests {requests}"
	);
}

/// A kind acted on 75% of the time against 35%: found, leaning the right way,
/// and hardly ever with anything else beside it.
#[test]
fn a_clear_pattern_is_found() {
	let found = |lived: &Lived, question| lived.history.iter().position(|held| held.get(&question) == Some(&Leans::More));
	let mut weeks: Vec<usize> = (0..HISTORIES)
		.filter_map(|seed| found(&Lived::new(seed).jobs(26, 3, REMOTE), Question::RemoteJob))
		.collect();
	weeks.sort_unstable();
	// On site is the other side of remote, so it may lean the other way.
	let else_claimed = share(|seed| {
		let lived = Lived::new(seed).jobs(26, 3, REMOTE);
		lived.history.iter().any(|held| {
			held
				.iter()
				.any(|claim| !matches!(claim, (Question::RemoteJob, Leans::More) | (Question::OnSiteJob, Leans::Less)))
		})
	});
	let half_by = weeks[weeks.len() / 2] + 1;
	assert!(
		weeks.len() as u64 * 100 >= HISTORIES * 95 && half_by <= 10 && else_claimed <= 0.02,
		"{}, by {half_by}, else {else_claimed}",
		weeks.len()
	);

	// Few cases a week find it seldom, and that is the price of claiming nothing false.
	let tests = Habit {
		on: Some((Question::Test, 0.4)),
		first: 0.0,
	};
	let few = share(|seed| found(&Lived::new(seed).requests(26, 4, tests), Question::Test).is_some());
	assert!((0.1..0.6).contains(&few), "{few}");
}

/// A kind put first without reason, where the first is acted on far more: it
/// doesn't prove itself, and is soon gone.
#[test]
fn a_false_pattern_does_not_prove_itself() {
	let alive = share(|seed| {
		let mut lived = Lived::new(seed);
		lived.held.insert(Question::RemoteJob, Leans::More);
		lived.jobs(8, 3, MOSTLY_THE_FIRST).held.contains_key(&Question::RemoteJob)
	});
	assert!(alive <= 0.05, "{alive}");
}

/// A true one goes on holding though its kind is put first from then on.
#[test]
fn a_true_pattern_goes_on_holding() {
	let habit = Habit {
		on: Some((Question::RemoteJob, 0.4)),
		first: 0.6,
	};
	let (mut after, mut held) = (0_u32, 0_u32);
	for seed in 0..HISTORIES {
		let lived = Lived::new(seed).jobs(40, 3, habit);
		for week in lived.history.iter().skip_while(|held| !held.contains_key(&Question::RemoteJob)) {
			after += 1;
			held += u32::from(week.contains_key(&Question::RemoteJob));
		}
	}
	assert!(after > 0 && held * 10 >= after * 8, "{held} of {after}");
}

/// What the owner does changes, and the pattern stops by itself.
#[test]
fn a_pattern_stops_once_it_no_longer_holds() {
	let still = share(|seed| Lived::new(seed).jobs(16, 3, REMOTE).jobs(8, 3, EVENLY).held.contains_key(&Question::RemoteJob));
	assert!(still <= 0.1, "{still}");
}

/// `patterns` lives the weeks as they were lived, and hands over each case it
/// counted and no other.
#[test]
fn a_pattern_opens_to_its_cases() {
	let lived = Lived::new(3).jobs(14, 3, REMOTE);
	let cases = lived.cases();
	let found = patterns(&cases, lived.today());
	assert_eq!(found.iter().map(|each| (each.question, each.leans)).collect::<Held>(), lived.held);
	let remote = found.iter().find(|each| each.question == Question::RemoteJob).unwrap();
	let (kind, rest) = (&remote.kind, &remote.rest);
	assert!(kind.acted.iter().chain(&kind.not_acted).all(|case| Question::RemoteJob.of(&case.about) == Some(true)));
	assert!(rest.acted.iter().chain(&rest.not_acted).all(|case| Question::RemoteJob.of(&case.about) == Some(false)));
	assert!(kind.acted.iter().chain(&rest.acted).all(|case| case.end == End::Acted));
	let counted = [&kind.acted, &kind.not_acted, &rest.acted, &rest.not_acted].map(Vec::len).iter().sum::<usize>();
	let known = cases
		.iter()
		.filter(|case| case.due >= START + Days::new(14) && Question::RemoteJob.of(&case.about).is_some());
	assert_eq!(counted, known.count(), "the last {WINDOW_WEEKS} weeks' alone");
}

/// The answer is the same all week, and a case still open then counts for
/// nothing, acted on or not.
#[test]
fn a_case_counts_once_its_week_is_over() {
	let lived = Lived::new(3).jobs(14, 3, REMOTE);
	let (mut cases, today) = (lived.cases(), lived.today());
	let before = cases.clone();
	for place in 0..40_u32 {
		let about = Draw(u64::from(place)).job();
		cases.push(case(today + Days::new(u64::from(place % 7)), place % 5, about, End::Acted));
	}
	for day in 0..7 {
		assert_eq!(patterns(&cases, today + Days::new(day)), patterns(&before, today));
	}
}

/// What lapsed while the owner was away, and what ended before they acted,
/// change nothing and are nowhere in the answer (C1896).
#[test]
fn what_says_nothing_of_the_owner_is_left_out() {
	let lived = Lived::new(3).jobs(14, 3, REMOTE);
	let (mut cases, today) = (lived.cases(), lived.today());
	let before = patterns(&lived.weeks.concat(), today).len();
	assert!(before > 0);
	for (at, end) in [End::Gone, End::Lapsed { opened: false }].into_iter().cycle().take(300).enumerate() {
		let about = Draw(at as u64).job();
		let mut left_out = case(START + Days::new(at as u64 % 98), 0, about, end);
		left_out.id.push_str("left out");
		cases.push(left_out);
	}
	let kept: Vec<Case> = lived.cases();
	assert_eq!(patterns(&cases, today), patterns(&kept, today));
}

/// Too few cases, too few weeks, or none: nothing, however plain it looks.
#[test]
fn too_little_says_nothing() {
	let plain = |weeks: u64, each: u32| -> usize {
		let mut cases = Vec::new();
		for week in 0..weeks {
			for (remote, place) in [(true, 0), (false, 0)].into_iter().flat_map(|side| vec![side; each as usize]) {
				let about = About::Job {
					software: true,
					workplace: Some(if remote { Workplace::Remote } else { Workplace::Hybrid }),
					years: None,
					pay_shown: true,
					by_email: false,
				};
				cases.push(case(START + Days::new(7 * week), place, about, if remote { End::Acted } else { End::LetPass }));
			}
		}
		patterns(&cases, START + Days::new(7 * weeks)).len()
	};
	assert_eq!(patterns(&[], START), []);
	assert_eq!((plain(12, 2), plain(4, 9)), (1, 1), "every remote job and no other");
	assert_eq!((plain(3, 30), plain(7, 1), plain(4, 3)), (0, 0, 0));
}

/// Each question is about jobs or requests alone, and a fact not known is no
/// answer.
#[test]
fn a_fact_not_known_answers_no_question() {
	let job = About::Job {
		software: false,
		workplace: None,
		years: None,
		pay_shown: false,
		by_email: false,
	};
	let request = About::Request {
		ask: Ask::Other,
		minutes: None,
		notice_days: None,
		in_person: None,
	};
	let answered = |about| Question::ALL.into_iter().filter(|question| question.of(&about).is_some()).collect::<Vec<_>>();
	assert_eq!(answered(job), [Question::SoftwareJob, Question::PayShownJob, Question::ByEmailJob]);
	assert_eq!(answered(request), [Question::Call, Question::Test, Question::Interview]);
}

/// Each limit alone is enough to say no.
#[test]
fn every_limit_says_no_alone() {
	type Rows<'a> = &'a [(u32, [u32; 4])];
	let places = |rows: Rows<'_>| {
		let table = |&(place, [acted, kind, rest_acted, rest]): &(u32, [u32; 4])| (place, Table { acted, kind, rest_acted, rest });
		Places(rows.iter().map(table).collect())
	};
	let clear: Rows<'_> = &[(0, [18, 20, 4, 20])];
	let says = |older: Rows<'_>, newer: Rows<'_>| found(&places(older), &places(newer));
	assert_eq!(says(clear, clear), Some(Leans::More));
	assert_eq!(says(&[(0, [4, 20, 18, 20])], &[(0, [1, 9, 8, 9])]), Some(Leans::Less));

	let narrow: Rows<'_> = &[(0, [120, 200, 80, 200])];
	assert_eq!((says(narrow, clear), says(clear, narrow)), (None, None), "sure, but under 25 points apart");
	assert_eq!(says(clear, &[(0, [4, 6, 2, 6])]), None, "chance may well do that in the newest third");
	assert_eq!(says(clear, &[(0, [4, 20, 18, 20])]), None, "the newest third leans the other way");
	let never_beside: Rows<'_> = &[(0, [18, 20, 0, 1]), (4, [0, 0, 4, 19])];
	assert_eq!((says(never_beside, clear), says(clear, never_beside)), (None, None), "hardly ever at the same place");
	let by_place: Rows<'_> = &[(0, [90, 100, 240, 400]), (1, [240, 400, 10, 100])];
	assert_eq!(says(by_place, clear), None, "66% against 50% of all, which is what the owner is shown");

	let stands = |older: Rows<'_>, newer: Rows<'_>| still_holds(&places(older), &places(newer), Leans::More);
	assert!(stands(clear, &[(0, [6, 9, 4, 9])]), "one that holds needs less to go on");
	assert!(!stands(clear, &[(0, [5, 9, 4, 9])]));
	assert!(!stands(clear, never_beside), "nothing to compare");
	assert!(!stands(&[(0, [1, 1, 4, 20])], &[(0, [6, 6, 0, 9])]), "seven of the kind in all");
}

/// Fisher's exact test, against sums done by hand.
#[test]
fn chance_is_counted_exactly() {
	let chance = |acted, kind, rest_acted, rest| Table { acted, kind, rest_acted, rest }.chance();
	// Three of four against one of four: 17 of 70 ways, twice.
	assert!((chance(3, 4, 1, 4) - 34.0 / 70.0).abs() < 1e-12);
	assert!((chance(1, 4, 3, 4) - 34.0 / 70.0).abs() < 1e-12, "the same the other way");
	// Five of five against none of five: 1 of 252 ways, twice.
	assert!((chance(5, 5, 0, 5) - 2.0 / 252.0).abs() < 1e-12);
	assert!((chance(2, 4, 2, 4) - 1.0).abs() < 1e-12);
	assert!((chance(0, 9, 0, 9) - 1.0).abs() < 1e-12, "nothing acted on tells nothing");
	assert!(chance(300, 400, 100, 400) < 1e-30);
}
