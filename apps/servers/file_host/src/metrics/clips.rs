//! The clips worker's sign of life (#809), for `ClipsStale`
//! (`infra/prometheus/rules/home.yml`).
//!
//! What a pass could not do is counted or held open where it happens
//! (`crate::failure`), and one that ends on storage is an error in the log,
//! which has its own alert; a worker that stopped has no other sign.

use std::time::{SystemTime, UNIX_EPOCH};

/// A pass begins.
pub fn record_pass_started() {
	let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |elapsed| elapsed.as_secs_f64());
	metrics::gauge!("clips_last_attempt_timestamp_seconds").set(now);
}
