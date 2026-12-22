//! The Rust Rounds recorder's sign of life (#1182), for `RustRoundsStale`
//! (`infra/prometheus/rules/home.yml`).
//!
//! What a pass could not do is counted, held open or an error where it happens
//! (`crate::rust_rounds`); a recorder that stopped has no other sign.

use std::time::{SystemTime, UNIX_EPOCH};

/// The recorder wakes: stamped whether or not the operator has paused it, so
/// a pause is never told as a recorder that stopped.
pub fn record_wake() {
	let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |elapsed| elapsed.as_secs_f64());
	metrics::gauge!("rust_rounds_last_attempt_timestamp_seconds").set(now);
}
