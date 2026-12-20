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
//!   than an endpoint that did not answer.
//! - **An ask fired the most times and still unanswered** [`REFIRE_AFTER`]
//!   after the last is unheard: kept once, so the owner hears of it once.

use crate::record::{Fire, Outcome};
use chrono::{DateTime, Duration, Utc};

/// How long an ask waits, after a fire started a session for it, before
/// it is fired again.
pub const REFIRE_AFTER: Duration = Duration::minutes(30);

/// How many times an ask is fired again after its first.
pub const REFIRES: usize = 2;

/// How long a failed fire's asks wait before the next try.
#[must_use]
pub const fn retry_after(outcome: Outcome) -> Duration {
	match outcome {
		Outcome::Unauthorized => Duration::minutes(30),
		Outcome::RateLimited => Duration::minutes(15),
		Outcome::Fired | Outcome::Failed | Outcome::Unheard => Duration::minutes(5),
	}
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
pub fn plan(asks: &[(String, DateTime<Utc>)], fires: &[Fire], now: DateTime<Utc>) -> Plan {
	let mut plan = Plan::default();
	for (stamp, due) in asks {
		if *due > now {
			continue;
		}
		let of_ask: Vec<(&Fire, DateTime<Utc>)> = fires.iter().filter(|fire| fire.stamps.contains(stamp)).map(|fire| (fire, fire.at)).collect();
		if of_ask.iter().any(|(fire, _)| fire.outcome == Outcome::Unheard) {
			continue;
		}
		let started: Vec<DateTime<Utc>> = of_ask.iter().filter(|(fire, _)| fire.outcome == Outcome::Fired).map(|(_, at)| *at).collect();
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
			.filter(|(fire, at)| fire.outcome != Outcome::Fired && last_started.is_none_or(|last| at > last))
			.any(|(fire, at)| now - *at < retry_after(fire.outcome));
		if !held {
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
		}
	}

	fn fires_for(fires: &[Fire]) -> Plan {
		plan(&[ask(STAMP, now() - Duration::minutes(1))], fires, now())
	}

	#[test]
	fn one_fire_covers_every_due_ask_and_none_not_yet_due() {
		let asks = [
			ask("rust-20261220T170000000Z", now() - Duration::hours(1)),
			ask("rust-20261220T175900000Z", now()),
			ask("rust-20261220T180100000Z", now() + Duration::minutes(1)),
		];
		assert_eq!(plan(&asks, &[], now()).fire, ["rust-20261220T170000000Z", "rust-20261220T175900000Z"]);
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
		assert_eq!(fires_for(&[fire(&[STAMP], 29, Outcome::Unauthorized)]), Plan::default());
		// A failure before the last session started holds nothing.
		assert_eq!(fires_for(&[fire(&[STAMP], 40, Outcome::Unauthorized), fire(&[STAMP], 31, Outcome::Fired)]).fire, [STAMP]);
		// Failures never count toward the refires.
		let failing: Vec<Fire> = (0..6).map(|n| fire(&[STAMP], 60 - n * 6, Outcome::Failed)).collect();
		assert_eq!(fires_for(&failing).fire, [STAMP]);
	}

	#[test]
	fn a_fire_of_another_ask_holds_nothing() {
		assert_eq!(fires_for(&[fire(&["rust-20261220T170000000Z"], 1, Outcome::Fired)]).fire, [STAMP]);
	}
}
