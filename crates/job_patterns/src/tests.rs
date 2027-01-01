//! Every history here is made up, drawn from a seed: what was planted in it is
//! known, so what is found, and what is claimed though nothing was there, can
//! be counted.

use super::{check, patterns, week_of, About, Ask, Case, End, Leans, Question, Row, Shown, Workplace, WINDOW_WEEKS};
use chrono::{Days, NaiveDate};
use std::collections::BTreeMap;

const HISTORIES: u64 = 120;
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
			place: None,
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

/// How the made-up owner acts, and what comes before them.
#[derive(Clone, Copy, Default)]
struct World {
	/// A kind acted on more or less than the 35% of everything else.
	on: Option<(Question, f64)>,
	/// How much likelier the first of a day's jobs is acted on than the last.
	first: f64,
	mood: Option<Mood>,
	/// How often a remote job, and any other, ends before the owner acts, of
	/// those they would never have acted on.
	ends_early: [f64; 2],
	/// Remote jobs are mostly software ones.
	remote_is_software: bool,
	/// Software jobs are listed first, whatever pattern holds.
	software_first: bool,
}

/// Days, or whole weeks, on which the owner acts on nearly all or hardly any,
/// and the jobs are mostly suggested by email or mostly not: two things that
/// have nothing to do with each other.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mood {
	ByDay,
	ByWeek,
}

impl World {
	fn jobs(self, draw: &mut Draw, mostly_email: f64) -> Vec<About> {
		let mut jobs: Vec<About> = (0..JOBS_A_DAY).map(|_| draw.job()).collect();
		for job in &mut jobs {
			let About::Job {
				software, workplace, by_email, ..
			} = job
			else {
				continue;
			};
			if self.mood.is_some() {
				*by_email = draw.chance(mostly_email);
			}
			if self.remote_is_software && draw.chance(0.8) {
				*workplace = Some(if *software { Workplace::Remote } else { Workplace::Hybrid });
			}
		}
		jobs
	}

	fn ends(self, draw: &mut Draw, about: &About, mood: f64) -> End {
		let of_kind = self.on.map_or(0.0, |(question, more)| if question.of(about) == Some(true) { more } else { 0.0 });
		let place = match about {
			About::Job { place, .. } => f64::from(place.unwrap()) / f64::from(JOBS_A_DAY - 1),
			About::Request { .. } => 0.5,
		};
		let acts = draw.chance(self.first.mul_add(0.5 - place, 0.35 + of_kind + mood));
		let [remote, other] = self.ends_early;
		let early = if Question::RemoteJob.of(about) == Some(true) { remote } else { other };
		if acts {
			End::Acted
		} else if draw.chance(early) {
			End::Gone
		} else {
			End::LetPass
		}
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
	fn jobs(mut self, weeks: usize, days: u64, world: World) -> Self {
		let moody = |draw: &mut Draw| {
			let mood = if draw.chance(0.5) { 0.5 } else { -0.2 };
			(mood, if draw.chance(0.5) { 0.85 } else { 0.15 })
		};
		for _ in 0..weeks {
			let monday = START + Days::new(7 * self.weeks.len() as u64);
			let mut week = Vec::new();
			let of_week = moody(&mut self.draw);
			for day in 0..days {
				let of_day = moody(&mut self.draw);
				let (mood, mostly_email) = match world.mood {
					Some(Mood::ByDay) => of_day,
					Some(Mood::ByWeek) => of_week,
					None => (0.0, 0.0),
				};
				let mut jobs = world.jobs(&mut self.draw, mostly_email);
				// Each pattern puts its kind first, or last.
				jobs.sort_by_key(|about| {
					let for_it = |(question, leans): (&Question, &Leans)| match (question.of(about), leans) {
						(Some(true), Leans::More) => -1,
						(Some(true), Leans::Less) => 1,
						_ => 0,
					};
					let software = world.software_first && Question::SoftwareJob.of(about) == Some(true);
					(!software, self.held.iter().map(for_it).sum::<i32>())
				});
				for (at, mut about) in (0..).zip(jobs) {
					if let About::Job { place, .. } = &mut about {
						*place = Some(at);
					}
					let end = world.ends(&mut self.draw, &about, mood);
					week.push(case(monday + Days::new(day), about, end));
				}
			}
			self.end_week(week);
		}
		self
	}

	/// So many requests a week.
	fn requests(mut self, weeks: usize, each: u32, world: World) -> Self {
		for _ in 0..weeks {
			let monday = START + Days::new(7 * self.weeks.len() as u64);
			let week = (0..each)
				.map(|_| {
					let about = self.draw.request();
					let end = world.ends(&mut self.draw, &about, 0.0);
					case(monday, about, end)
				})
				.collect();
			self.end_week(week);
		}
		self
	}

	fn end_week(&mut self, week: Vec<Case>) {
		self.weeks.push(week);
		// Until there is enough to check, a pattern put in by a test stands.
		if self.weeks.len() >= 4 {
			let now = week_of(START) + i32::try_from(self.weeks.len()).unwrap() - 1;
			let recent = self.weeks.iter().rev().take(usize::try_from(WINDOW_WEEKS).unwrap());
			let weeks = (0..).zip(recent).map(|(ago, week)| (now - ago, week.iter().collect())).collect();
			self.held = check(&weeks, now, &self.held);
		}
		self.history.push(self.held.clone());
	}

	fn today(&self) -> NaiveDate {
		START + Days::new(7 * self.weeks.len() as u64)
	}
}

fn case(due: NaiveDate, about: About, end: End) -> Case {
	Case {
		id: String::new(),
		due,
		about,
		end,
	}
}

/// The share of made-up histories `holds` is true of.
fn share(holds: impl Fn(u64) -> bool) -> f64 {
	let held = (0..HISTORIES).filter(|&seed| holds(seed * 7919 + 1)).count();
	f64::from(u32::try_from(held).unwrap()) / f64::from(u32::try_from(HISTORIES).unwrap())
}

const EVENLY: World = World {
	on: None,
	first: 0.0,
	mood: None,
	ends_early: [0.0; 2],
	remote_is_software: false,
	software_first: false,
};
const MOSTLY_THE_FIRST: World = World { first: 0.6, ..EVENLY };
const REMOTE: World = World {
	on: Some((Question::RemoteJob, 0.4)),
	..EVENLY
};

/// The share of half-years of `world`, on so many days a week, in which
/// `holds` is true of what held at any week's end.
fn ever(world: World, days: u64, holds: impl Fn(&Held) -> bool) -> f64 {
	share(|seed| Lived::new(seed).jobs(26, days, world).history.iter().any(&holds))
}

/// Half a year in which the owner favours no kind: almost never anything
/// claimed, at any week of it, however the jobs came and went.
#[test]
fn a_history_with_nothing_in_it_claims_nothing() {
	let worlds = [
		("nothing at all", EVENLY),
		("the first acted on more", MOSTLY_THE_FIRST),
		(
			"the first acted on more, and software always first",
			World {
				software_first: true,
				..MOSTLY_THE_FIRST
			},
		),
		(
			"good days and bad",
			World {
				mood: Some(Mood::ByDay),
				..EVENLY
			},
		),
		(
			"good weeks and bad",
			World {
				mood: Some(Mood::ByWeek),
				..EVENLY
			},
		),
		("most remote jobs ended early", World { ends_early: [0.7, 0.0], ..EVENLY }),
		(
			"nearly all remote jobs ended early",
			World {
				ends_early: [0.85, 0.2],
				..EVENLY
			},
		),
	];
	for (what, world) in worlds {
		let claimed = ever(world, 3, |held| !held.is_empty());
		assert!(claimed <= 0.03, "{what}: {claimed}");
	}
	let requests = share(|seed| Lived::new(seed).requests(26, 4, EVENLY).history.iter().any(|held| !held.is_empty()));
	assert!(requests <= 0.03, "requests: {requests}");
}

/// A kind acted on 75% of the time against 35%: found, leaning the right way,
/// and hardly ever with anything else beside it.
#[test]
fn a_clear_pattern_is_found() {
	let more = |held: &Held, question| held.get(&question) == Some(&Leans::More);
	let found = ever(REMOTE, 3, |held| more(held, Question::RemoteJob));
	// On site may be named for a while before remote is: it is acted on less
	// than the rest, since the rest is mostly remote.
	let beside = ever(REMOTE, 3, |held| held.keys().any(|question| !matches!(question, Question::RemoteJob | Question::OnSiteJob)));
	assert!(found >= 0.95 && beside <= 0.05, "{found}, with another {beside}");

	// Few cases a week find it later, and that is the price of claiming nothing false.
	let tests = World {
		on: Some((Question::Test, 0.4)),
		..EVENLY
	};
	let few = share(|seed| Lived::new(seed).requests(26, 4, tests).history.iter().any(|held| more(held, Question::Test)));
	assert!((0.3..0.7).contains(&few), "{few}");
}

/// Where remote jobs are mostly software ones and the owner goes by remote
/// alone, software stands out too, but what is named is remote.
#[test]
fn a_kind_that_comes_with_another_is_not_named_for_it() {
	let world = World {
		remote_is_software: true,
		..REMOTE
	};
	let at_last = |question| share(|seed| Lived::new(seed).jobs(26, 3, world).held.contains_key(&question));
	let (remote, software) = (at_last(Question::RemoteJob), at_last(Question::SoftwareJob));
	assert!(remote >= 0.8 && software <= 0.15, "remote {remote}, software {software}");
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
	assert!(alive <= 0.02, "{alive}");
}

/// A true one goes on holding though its kind is put first from then on.
#[test]
fn a_true_pattern_goes_on_holding() {
	let world = World { first: 0.6, ..REMOTE };
	let (mut after, mut held) = (0_u32, 0_u32);
	for seed in 0..HISTORIES / 3 {
		let lived = Lived::new(seed).jobs(40, 3, world);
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
	let still = share(|seed| Lived::new(seed).jobs(26, 3, REMOTE).jobs(12, 3, EVENLY).held.contains_key(&Question::RemoteJob));
	assert!(still <= 0.1, "{still}");
}

/// A half-year in which remote is found, and its cases.
fn with_remote() -> (Lived, Vec<Case>) {
	let lived = Lived::new(3).jobs(40, 3, REMOTE);
	assert!(lived.held.contains_key(&Question::RemoteJob));
	let cases = lived.weeks.concat();
	(lived, cases)
}

/// `patterns` lives the weeks as they were lived, and hands over each case it
/// counted and no other.
#[test]
fn a_pattern_opens_to_its_cases() {
	let (lived, cases) = with_remote();
	let found = patterns(&cases, lived.today());
	assert_eq!(found.iter().map(|each| (each.question, each.leans)).collect::<Held>(), lived.held);
	let remote = found.iter().find(|each| each.question == Question::RemoteJob).unwrap();
	let (kind, rest) = (&remote.kind, &remote.rest);
	assert!(kind.acted.iter().chain(&kind.not_acted).all(|case| Question::RemoteJob.of(&case.about) == Some(true)));
	assert!(rest.acted.iter().chain(&rest.not_acted).all(|case| Question::RemoteJob.of(&case.about) == Some(false)));
	assert!(kind.acted.iter().chain(&rest.acted).all(|case| case.end == End::Acted));
	let counted = [&kind.acted, &kind.not_acted, &rest.acted, &rest.not_acted].map(Vec::len).iter().sum::<usize>();
	let since = START + Days::new(7 * 14);
	let known = cases.iter().filter(|case| case.due >= since && Question::RemoteJob.of(&case.about).is_some());
	assert_eq!(counted, known.count(), "the last {WINDOW_WEEKS} weeks' alone");
}

/// The answer is the same all week, and a case still open then counts for
/// nothing, acted on or not.
#[test]
fn a_case_counts_once_its_week_is_over() {
	let (lived, before) = with_remote();
	let (mut cases, today) = (before.clone(), lived.today());
	for at in 0..40_u32 {
		cases.push(case(today + Days::new(u64::from(at % 7)), at_place(Draw(u64::from(at)).job(), Some(at % 5)), End::Acted));
	}
	for day in 0..7 {
		assert_eq!(patterns(&cases, today + Days::new(day)), patterns(&before, today));
	}
}

fn at_place(mut about: About, at: Option<u32>) -> About {
	if let About::Job { place, .. } = &mut about {
		*place = at;
	}
	about
}

/// What lapsed while the owner was away, and what ended before they acted, are
/// nowhere in the answer (C1896). A few change nothing; where one kind lost
/// far more that way, nothing is said of it.
#[test]
fn what_says_nothing_of_the_owner_is_left_out() {
	let (lived, before) = with_remote();
	let today = lived.today();
	let with = |each_week: u64, remote_alone: bool| {
		let mut cases = before.clone();
		for (at, end) in [End::Gone, End::Lapsed { opened: false }].into_iter().cycle().take(40 * 20).enumerate() {
			let about = at_place(Draw(at as u64).job(), Some(u32::try_from(at % 5).unwrap()));
			if at as u64 % 20 < each_week && (!remote_alone || Question::RemoteJob.of(&about) == Some(true)) {
				cases.push(case(START + Days::new(7 * (at as u64 / 20)), about, end));
			}
		}
		assert!(cases.len() > before.len());
		cases
	};
	let says = |cases: &[Case]| {
		let found = patterns(cases, today);
		let counted = |case: &&Case| matches!(case.end, End::Acted | End::LetPass);
		assert!(found.iter().all(|each| [&each.kind.acted, &each.kind.not_acted, &each.rest.acted, &each.rest.not_acted]
			.into_iter()
			.flatten()
			.all(counted)));
		found.iter().any(|each| each.question == Question::RemoteJob)
	};
	assert_eq!(patterns(&with(1, false), today), patterns(&before, today), "a few");
	assert!(says(&with(5, false)), "some, of every kind alike");
	assert!(!says(&with(20, true)), "many, and remote alone");
}

/// Too few cases, too few weeks, or none: nothing, however plain it looks. Nor
/// where the places aren't known.
#[test]
fn too_little_says_nothing() {
	let plain = |weeks: u64, each: u32, place: Option<u32>| -> usize {
		let mut cases = Vec::new();
		for week in 0..weeks {
			for remote in [true, false].into_iter().flat_map(|side| vec![side; each as usize]) {
				let about = About::Job {
					place,
					software: true,
					workplace: Some(if remote { Workplace::Remote } else { Workplace::Hybrid }),
					years: None,
					pay_shown: true,
					by_email: false,
				};
				cases.push(case(START + Days::new(7 * week), about, if remote { End::Acted } else { End::LetPass }));
			}
		}
		patterns(&cases, START + Days::new(7 * weeks)).len()
	};
	let first = Some(0);
	assert_eq!(patterns(&[], START), []);
	assert_eq!((plain(12, 2, first), plain(4, 9, first)), (1, 1), "every remote job and no other");
	assert_eq!((plain(3, 30, first), plain(7, 1, first), plain(4, 3, first), plain(12, 9, None)), (0, 0, 0, 0));
}

/// Each question is about jobs or requests alone, and a fact not known is no
/// answer.
#[test]
fn a_fact_not_known_answers_no_question() {
	let job = About::Job {
		place: None,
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

/// Weeks, each the cases at some places: how many of the kind were acted on,
/// of how many, and the same of the rest.
fn shown(weeks: &[&[(u32, [u32; 4])]]) -> Shown {
	let mut rows = Vec::new();
	for (week, tables) in (0..).zip(weeks) {
		for &(place, [acted, kind, rest_acted, rest]) in *tables {
			for (of_kind, acted, all) in [(true, acted, kind), (false, rest_acted, rest)] {
				rows.extend((0..all).map(|at| Row {
					week,
					beside: (place, Vec::new()),
					of_kind,
					acted: Some(at < acted),
				}));
			}
		}
	}
	Shown::new(rows)
}

/// Each limit alone is enough to say no.
#[test]
fn every_limit_says_no_alone() {
	type Week<'a> = &'a [(u32, [u32; 4])];
	let found = |older: &[Week<'_>], newer: &[Week<'_>]| super::found(&shown(older), &shown(newer));
	let (good, better): (Week<'_>, Week<'_>) = (&[(0, [4, 5, 1, 5])], &[(0, [5, 5, 1, 5])]);
	let clear = &[good, better, good, better, good, better];
	assert_eq!(found(clear, clear), Some(Leans::More));
	let (bad, worse): (Week<'_>, Week<'_>) = (&[(0, [1, 5, 4, 5])], &[(0, [1, 5, 5, 5])]);
	assert_eq!(found(&[bad, worse, bad, worse, bad, worse], &[bad, worse, bad, worse]), Some(Leans::Less));

	let narrow = &[
		&[(0, [12, 20, 8, 20])][..],
		&[(0, [13, 20, 8, 20])],
		&[(0, [12, 20, 8, 20])],
		&[(0, [13, 20, 8, 20])],
		&[(0, [12, 20, 8, 20])],
		&[(0, [13, 20, 8, 20])],
	];
	assert_eq!((found(narrow, clear), found(clear, narrow)), (None, None), "sure, but under 25 points apart");
	let at_odds: &[Week<'_>] = &[&[(0, [9, 9, 0, 9])], &[(0, [3, 9, 5, 9])], &[(0, [9, 9, 0, 9])], &[(0, [3, 9, 5, 9])]];
	assert_eq!((found(at_odds, clear), found(clear, at_odds)), (None, None), "far apart, but the weeks don't agree");
	assert_eq!(found(clear, &[bad, worse, bad, worse]), None, "the newest third leans the other way");
	let (one, two): (Week<'_>, Week<'_>) = (&[(0, [9, 10, 6, 10]), (1, [5, 10, 1, 9])], &[(0, [9, 10, 5, 10]), (1, [5, 10, 2, 9])]);
	let steady = [one, two, one, two, one, two];
	assert_eq!(found(&steady, clear), Some(Leans::More));
	let (one, two): (Week<'_>, Week<'_>) = (&[(0, [9, 10, 24, 40]), (1, [24, 40, 1, 10])], &[(0, [9, 10, 23, 40]), (1, [24, 40, 1, 10])]);
	let shown_less = [one, two, one, two, one, two];
	assert_eq!(
		(found(&shown_less, clear), found(clear, &shown_less)),
		(None, None),
		"66% against 50% of all, which is what the owner is shown"
	);
	let (one, two): (Week<'_>, Week<'_>) = (&[(0, [18, 20, 4, 5]), (1, [1, 5, 2, 20])], &[(0, [18, 20, 4, 5]), (1, [1, 5, 1, 20])]);
	let by_place = [one, two, one, two, one, two];
	assert_eq!((found(&by_place, clear), found(clear, &by_place)), (None, None), "far apart only since it stood first");
	assert_eq!(found(&[better, &[(0, [2, 2, 0, 5])]], clear), None, "seven of the kind");
	let (apart, further): (Week<'_>, Week<'_>) = (&[(0, [4, 5, 0, 0]), (4, [0, 0, 1, 5])], &[(0, [5, 5, 0, 1]), (4, [0, 0, 1, 4])]);
	let apart = &[apart, further, apart, apart, apart, apart];
	assert_eq!((found(apart, clear), found(clear, apart)), (None, None), "hardly ever at the same place");

	let stands = |older: &[Week<'_>], newer: &[Week<'_>]| super::still_holds(&shown(older), &shown(newer), Leans::More);
	assert!(stands(clear, &[&[(0, [6, 9, 4, 9])]]), "one that holds needs less to go on");
	assert!(!stands(clear, &[&[(0, [5, 9, 4, 9])]]));
	assert!(!stands(clear, apart), "nothing to compare");
	assert!(!stands(&[&[(0, [1, 1, 4, 20])]], &[&[(0, [6, 6, 0, 9])]]), "seven of the kind in all");

	// The newest weeks hold only if they do with those left out counted too.
	let stands_with = |of_kind: bool, leans: Leans, rest_acted: u32| {
		let mut newer = shown(&[&[(0, [6, 10, rest_acted, 10])]]);
		let gone = || Row {
			week: 0,
			beside: (0, Vec::new()),
			of_kind,
			acted: None,
		};
		newer.left_out.extend((0..10).map(|_| gone()));
		super::still_holds(&shown(clear), &newer, leans)
	};
	assert!(!stands_with(true, Leans::More, 3), "60% against 30%, or 30% against 30%");
	assert!(!stands_with(true, Leans::Less, 6), "60% of both, and 30% only by what was left out");
	assert!(stands_with(false, Leans::More, 3), "more either way");
}

/// How sure the weeks are, against Student's t worked out by hand.
#[test]
fn the_weeks_are_weighed_as_student_has_it() {
	// Weekly numbers 1, 2 and 3 (each of 2, 4 and 6 cases beside as many, all
	// of the kind acted on and no other): t is 2√3 on two degrees of freedom,
	// passed by chance 7.42% of the time, as a normal deviate of 1.785 is.
	let weeks = shown(&[&[(0, [2, 2, 0, 2])], &[(0, [4, 4, 0, 4])], &[(0, [6, 6, 0, 6])]]);
	assert!((weeks.sureness() - 1.785).abs() < 0.03, "{}", weeks.sureness());
	let other = shown(&[&[(0, [0, 2, 2, 2])], &[(0, [0, 4, 4, 4])], &[(0, [0, 6, 6, 6])]]);
	assert!((weeks.sureness() + other.sureness()).abs() < 1e-12, "the same the other way");
	let one = shown(&[&[(0, [90, 90, 0, 90])]]);
	assert!(one.sureness().abs() < 1e-12, "one week has none to agree with");
	let even = shown(&[&[(0, [2, 4, 2, 4])], &[(0, [1, 4, 1, 4])]]);
	assert!(even.sureness().abs() < 1e-9);
}
