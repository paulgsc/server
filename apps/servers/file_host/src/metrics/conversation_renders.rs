//! The conversation renders worker's gauges (`conversation_renders`, PDG2 d2):
//! what the `ConversationRender*` alerts read.

use crate::conversation_renders::pass::Pass;
use crate::failure::{open, Step};
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> f64 {
	SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

#[allow(clippy::cast_precision_loss)] // counts of steps, far below 2^52
const fn count(value: usize) -> f64 {
	value as f64
}

pub fn record_started() {
	metrics::gauge!("conversation_renders_pass_failing").set(0.0);
}

pub fn record_pass_started() {
	metrics::gauge!("conversation_renders_last_attempt_timestamp_seconds").set(now());
}

/// A pass's outcome: failing while any step failed or storage did, and the
/// steps that failed held open (a level, never a recount).
///
/// A pass that could not look (storage) leaves the steps' level as the last
/// pass set it: it saw none of them.
pub fn record_pass(result: &Result<Pass, sqlx::Error>) {
	let failing = result.as_ref().map_or(true, |done| done.failed > 0);
	metrics::gauge!("conversation_renders_pass_failing").set(if failing { 1.0 } else { 0.0 });
	if let Ok(done) = result {
		open(Step::ConversationRendersStep, done.failed);
		metrics::gauge!("conversation_renders_waiting").set(count(done.waiting));
	}
}

pub fn record_failed(failed: usize) {
	metrics::gauge!("conversation_render_failed").set(count(failed));
}

pub fn record_failed_unknown() {
	metrics::gauge!("conversation_render_failed").set(f64::NAN);
}
