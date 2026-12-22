//! What one tick does, from the marker's asks, the fires kept and the time:
//! which asks one fire covers now, and which are given up as unheard.
//!
//! The rules (server#1584, the coordinator's call of 2026-12-20):
//!
//! - **One fire covers every due ask** that needs one: an ask is due once its
//!   `due` is past, and needs a fire when no fire has started a session for
//!   it yet.
//! - **A refire only for an ask still unanswered** [`REFIRE_AFTER`] after the
//!   last fire that started a session for it, and at most [`REFIRES`] times
//!   per ask. The routines endpoint has no idempotency key, so this bounds
//!   it: far under 30 fires an hour per routine and 100 per account.
//! - **A fire that failed is tried again**, no sooner than its outcome's
//!   wait ([`retry_after`]): a refused token or a rate limit waits longer
//!   than an endpoint that did not answer, and a `429` its `Retry-After`.
//!   The routine's failure holds every ask, not only those it covered, and
//!   never counts as one of an ask's refires.
//! - **A fire that may have started a session counts as one**: a timeout, or
//!   one kept before it was sent whose answer was never kept.
//! - **No hour holds more than [`MOST_PER_HOUR`] fires**, whatever the asks.
//! - **Until the marker drops answered asks** (its `answers` false), an ask
//!   still listed may be answered: it is fired once, never refired and never
//!   unheard. The refires and the unheard end apply once `answers` is true,
//!   and only to an ask with a session started while it was: one whose
//!   sessions all started before is settled, so the day `answers` turns true
//!   is no burst of refires and pages for old asks.
//! - **An ask fired the most times and still unanswered** [`REFIRE_AFTER`]
//!   after the last is unheard: kept once, so the owner hears of it once.

use crate::record::{Fire, Outcome};
use chrono::{DateTime, Duration, Utc};

/// How long an ask waits, after a fire started a session for it, before
/// it is fired again.
pub const REFIRE_AFTER: Duration = Duration::minutes(30);

/// How many times an ask is fired again after its first.
pub const REFIRES: usize = 2;

/// The most fires in any hour, whatever their outcome: under the routine's
/// 30 and the account's 100, whatever the asks.
pub const MOST_PER_HOUR: usize = 12;

/// The longest a `429`'s `Retry-After` holds an ask.
pub const MOST_RETRY_AFTER: Duration = Duration::hours(1);

/// How long a failed fire's asks wait before the next try: a `429` its
/// `Retry-After` when that is longer, up to [`MOST_RETRY_AFTER`].
///
/// `file_host` keeps the same waits (`metrics::deploy`, `RingFire::holds_until`),
/// so an ask held here is not one `RoutineAskUnfired` counts: change both.
#[must_use]
pub fn retry_after(fire: &Fire) -> Duration {
	match fire.outcome {
		Outcome::Unauthorized => Duration::minutes(30),
		Outcome::RateLimited => {
			let said = fire.retry_after.map_or(Duration::zero(), |seconds| Duration::seconds(i64::from(seconds)));
			said.clamp(Duration::minutes(15), MOST_RETRY_AFTER)
		}
		Outcome::Fired | Outcome::Unknown | Outcome::Failed | Outcome::Unheard => Duration::minutes(5),
	}
}

/// Whether a fire of `outcome` started, or may have started, a session.
const fn may_have_started(outcome: Outcome) -> bool {
	matches!(outcome, Outcome::Fired | Outcome::Unknown)
}

/// What one tick does.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
	/// The stamps one fire covers now; none, no fire.
	pub fire: Vec<String>,
	/// The stamps given up as unheard now.
	pub unheard: Vec<String>,
}

/// What to do for `asks` (each stamp and due) at `now`, given every fire
/// kept, oldest first.
#[must_use]
pub fn plan(asks: &[(String, DateTime<Utc>)], fires: &[Fire], now: DateTime<Utc>, answers: bool) -> Plan {
	let mut plan = Plan::default();
	// Every fire, of any ask, holds them all: the latest fire, when it
	// failed, holds every ask for its wait (a refused token or a rate limit
	// is the routine's, not one ask's), and no hour holds more than
	// MOST_PER_HOUR fires.
	let attempts: Vec<&Fire> = fires.iter().filter(|fire| fire.outcome != Outcome::Unheard).collect();
	let latest = attempts.iter().max_by_key(|fire| fire.at);
	// A fire whose outcome is unknown holds the rest too, for its wait: the
	// routine just hung or failed.
	let routine_held = latest.is_some_and(|fire| fire.outcome != Outcome::Fired && now - fire.at < retry_after(fire))
		|| attempts.iter().filter(|fire| now - fire.at < Duration::hours(1)).count() >= MOST_PER_HOUR;
	for (stamp, due) in asks {
		if *due > now {
			continue;
		}
		let of_ask: Vec<(&Fire, DateTime<Utc>)> = fires.iter().filter(|fire| fire.stamps.contains(stamp)).map(|fire| (fire, fire.at)).collect();
		if of_ask.iter().any(|(fire, _)| fire.outcome == Outcome::Unheard) {
			continue;
		}
		let started: Vec<DateTime<Utc>> = of_ask.iter().filter(|(fire, _)| may_have_started(fire.outcome)).map(|(_, at)| *at).collect();
		// Until the marker drops answered asks, one still listed may be
		// answered: fired once, never again, and never unheard.
		if !answers && !started.is_empty() {
			continue;
		}
		// Every session started while home could not tell answered asks: the
		// ask had its one fire then, and is settled.
		if !started.is_empty() && !of_ask.iter().any(|(fire, _)| may_have_started(fire.outcome) && fire.answers) {
			continue;
		}
		let last_started = started.iter().max();
		let waited = last_started.is_none_or(|last| now - *last >= REFIRE_AFTER);
		if !waited {
			continue;
		}
		if started.len() > REFIRES {
			plan.unheard.push(stamp.clone());
			continue;
		}
		// A failure since the last session started holds the ask for its wait.
		let held = of_ask
			.iter()
			.filter(|(fire, at)| !may_have_started(fire.outcome) && last_started.is_none_or(|last| at > last))
			.any(|(fire, at)| now - *at < retry_after(fire));
		if !held && !routine_held {
			plan.fire.push(stamp.clone());
		}
	}
	plan
}

#[cfg(test)]
mod tests {
	use super::{plan, Plan};
	use crate::record::{Fire, Outcome};
	use chrono::{DateTime, Duration, TimeZone as _, Utc};

	const STAMP: &str = "rust-20261220T180000000Z";

	fn now() -> DateTime<Utc> {
		Utc.with_ymd_and_hms(2026, 12, 20, 18, 0, 0).unwrap()
	}

	fn ask(stamp: &str, due: DateTime<Utc>) -> (String, DateTime<Utc>) {
		(stamp.to_owned(), due)
	}

	fn fire(stamps: &[&str], minutes_ago: i64, outcome: Outcome) -> Fire {
		Fire {
			at: now() - Duration::minutes(minutes_ago),
			stamps: stamps.iter().map(|each| (*each).to_owned()).collect(),
			outcome,
			status: None,
			session: None,
			retry_after: None,
			answers: true,
		}
	}

	fn fires_for(fires: &[Fire]) -> Plan {
		plan(&[ask(STAMP, now() - Duration::minutes(1))], fires, now(), true)
	}

	#[test]
	fn one_fire_covers_every_due_ask_and_none_not_yet_due() {
		let asks = [
			ask("rust-20261220T170000000Z", now() - Duration::hours(1)),
			ask("rust-20261220T175900000Z", now()),
			ask("rust-20261220T180100000Z", now() + Duration::minutes(1)),
		];
		assert_eq!(plan(&asks, &[], now(), true).fire, ["rust-20261220T170000000Z", "rust-20261220T175900000Z"]);
		assert_eq!(
			plan(&asks, &[], now(), false).fire,
			["rust-20261220T170000000Z", "rust-20261220T175900000Z"],
			"the same first fire either way"
		);
	}

	#[test]
	fn an_ask_is_fired_again_only_after_thirty_minutes_and_at_most_twice() {
		assert_eq!(fires_for(&[fire(&[STAMP], 29, Outcome::Fired)]), Plan::default(), "a session is working on it");
		assert_eq!(fires_for(&[fire(&[STAMP], 30, Outcome::Fired)]).fire, [STAMP], "still unanswered: refire");
		let twice = [fire(&[STAMP], 90, Outcome::Fired), fire(&[STAMP], 60, Outcome::Fired), fire(&[STAMP], 30, Outcome::Fired)];
		assert_eq!(
			fires_for(&twice),
			Plan {
				fire: Vec::new(),
				unheard: vec![STAMP.to_owned()]
			},
			"a first fire and two refires: the owner hears"
		);
		let mut heard = twice.to_vec();
		heard.push(fire(&[STAMP], 1, Outcome::Unheard));
		assert_eq!(fires_for(&heard), Plan::default(), "unheard once, never fired again");
	}

	#[test]
	fn a_failed_fire_is_tried_again_after_its_wait() {
		assert_eq!(fires_for(&[fire(&[STAMP], 4, Outcome::Failed)]), Plan::default());
		assert_eq!(fires_for(&[fire(&[STAMP], 5, Outcome::Failed)]).fire, [STAMP]);
		assert_eq!(fires_for(&[fire(&[STAMP], 14, Outcome::RateLimited)]), Plan::default());
		assert_eq!(fires_for(&[fire(&[STAMP], 15, Outcome::RateLimited)]).fire, [STAMP]);
		// A 429's Retry-After holds it longer, never past an hour, and a
		// rate-limited fire is never one of the ask's refires.
		let mut limited = fire(&[STAMP], 40, Outcome::RateLimited);
		limited.retry_after = Some(45 * 60);
		assert_eq!(fires_for(&[limited.clone()]), Plan::default());
		limited.retry_after = Some(24 * 60 * 60);
		limited.at = now() - Duration::minutes(60);
		assert_eq!(fires_for(&[limited]).fire, [STAMP]);
		assert_eq!(fires_for(&[fire(&[STAMP], 29, Outcome::Unauthorized)]), Plan::default());
		// A failure before the last session started holds nothing.
		assert_eq!(fires_for(&[fire(&[STAMP], 40, Outcome::Unauthorized), fire(&[STAMP], 31, Outcome::Fired)]).fire, [STAMP]);
		// Failures never count toward the refires.
		let failing: Vec<Fire> = (0..6).map(|n| fire(&[STAMP], 60 - n * 6, Outcome::Failed)).collect();
		assert_eq!(fires_for(&failing).fire, [STAMP]);
	}

	#[test]
	fn a_fire_of_another_ask_holds_nothing_unless_it_failed() {
		const OTHER: &str = "rust-20261220T170000000Z";
		assert_eq!(fires_for(&[fire(&[OTHER], 1, Outcome::Fired)]).fire, [STAMP]);
		for (outcome, minutes) in [(Outcome::RateLimited, 14), (Outcome::Unauthorized, 29), (Outcome::Failed, 4)] {
			assert_eq!(fires_for(&[fire(&[OTHER], minutes, outcome)]), Plan::default(), "{outcome:?} holds every ask");
		}
		// A later fire that started a session ends that hold.
		assert_eq!(fires_for(&[fire(&[OTHER], 20, Outcome::Unauthorized), fire(&[OTHER], 10, Outcome::Fired)]).fire, [STAMP]);
	}

	#[test]
	fn no_hour_holds_more_than_its_fires() {
		let busy: Vec<Fire> = (0..12).map(|n| fire(&["rust-20261220T170000000Z"], 59 - n * 4, Outcome::Fired)).collect();
		assert_eq!(fires_for(&busy), Plan::default());
		assert_eq!(fires_for(&busy[1..]).fire, [STAMP]);
	}

	/// The day `answers` turns true, an ask whose sessions all started before
	/// is settled: no refire, no unheard, however recent. One started since
	/// keeps its refires and its unheard end, however long its holds last.
	#[test]
	fn an_ask_fired_before_answers_is_settled() {
		let before = |minutes: i64| {
			let mut made = fire(&[STAMP], minutes, Outcome::Fired);
			made.answers = false;
			made
		};
		assert_eq!(fires_for(&[before(40)]), Plan::default(), "its one fire, under answers: false");
		assert_eq!(fires_for(&[before(300), before(270), before(240)]), Plan::default(), "never a late unheard");
		assert_eq!(fires_for(&[before(100), fire(&[STAMP], 40, Outcome::Fired)]).fire, [STAMP], "a session since: refired");
		// Holds never settle an ask: two refires and its end, hours apart.
		let held = [
			fire(&[STAMP], 600, Outcome::Fired),
			fire(&[STAMP], 400, Outcome::Fired),
			fire(&[STAMP], 200, Outcome::Fired),
		];
		assert_eq!(fires_for(&held).unheard, [STAMP]);
	}

	/// Until the marker drops answered asks, an ask is fired once: never
	/// again, never unheard. Failures still retry until one may have started.
	#[test]
	fn without_answers_an_ask_is_fired_once() {
		let once = |fires: &[Fire]| plan(&[ask(STAMP, now() - Duration::hours(3))], fires, now(), false);
		assert_eq!(once(&[]).fire, [STAMP]);
		assert_eq!(once(&[fire(&[STAMP], 120, Outcome::Fired)]), Plan::default(), "an hour and more later: no refire");
		let three = [fire(&[STAMP], 150, Outcome::Fired), fire(&[STAMP], 120, Outcome::Fired), fire(&[STAMP], 90, Outcome::Fired)];
		assert_eq!(once(&three), Plan::default(), "never unheard");
		assert_eq!(once(&[fire(&[STAMP], 120, Outcome::Unknown)]), Plan::default(), "one that may have started is its one");
		assert_eq!(
			once(&[fire(&[STAMP], 10, Outcome::Failed)]).fire,
			[STAMP],
			"a failure is no fire: tried again after its wait"
		);
	}

	#[test]
	fn a_fire_that_may_have_started_counts_as_started() {
		let unknown = [
			fire(&[STAMP], 90, Outcome::Unknown),
			fire(&[STAMP], 60, Outcome::Unknown),
			fire(&[STAMP], 30, Outcome::Unknown),
		];
		assert_eq!(fires_for(&unknown).unheard, [STAMP], "never past three");
		assert_eq!(fires_for(&[fire(&[STAMP], 10, Outcome::Unknown)]), Plan::default(), "waits as a session would");
		assert_eq!(
			fires_for(&[fire(&["rust-20261220T170000000Z"], 4, Outcome::Unknown)]),
			Plan::default(),
			"and holds the rest a while"
		);
		assert_eq!(fires_for(&[fire(&["rust-20261220T170000000Z"], 5, Outcome::Unknown)]).fire, [STAMP]);
	}
}
