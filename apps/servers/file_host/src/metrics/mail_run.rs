//! What the Jobs mail check's newest runs say of themselves
//! (`crate::mail_watch`): how each went, never how many messages.
//!
//! Every value is an instant, or 1, 0 or `NaN` for yes, no or not known. A
//! count of messages here could be the number of rejections
//! (docs/identity.md, invariant 47).

use crate::mail_watch::{Left, Said, State};

/// `None` is `NaN`: not known, which every panel and rule reads as no data.
#[allow(clippy::cast_precision_loss)] // whole seconds; exact until year 285 million
fn known(value: Option<i64>) -> f64 {
	value.map_or(f64::NAN, |value| value as f64)
}

/// Every gauge, from one read of the records, so they agree.
pub(crate) fn record(said: &Said) {
	for state in State::ALL {
		metrics::gauge!("mail_run_state", "state" => state.name()).set(known(said.state.map(|now| i64::from(now == state))));
	}
	metrics::gauge!("mail_run_finished_timestamp_seconds").set(known(said.finished));
	metrics::gauge!("mail_unread_since_timestamp_seconds").set(known(said.unread_since));
	metrics::gauge!("mail_trash_fails").set(known(said.trash_fails.map(i64::from)));
	metrics::gauge!("mail_run_missed").set(known(said.missed.map(i64::from)));
	for left in Left::ALL {
		let is_left = said.left.as_ref().map(|all| i64::from(all.contains(&left)));
		metrics::gauge!("mail_run_left", "what" => left.name()).set(known(is_left));
	}
}
