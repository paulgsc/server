//! Since when the oldest of each kind of thing the owner sent has waited for
//! an answer (`crate::unanswered`). Labelled by kind only.

use crate::unanswered::Kind;
use chrono::{DateTime, Utc};

/// Since when the oldest `kind` still waiting has waited, or 0 when none is.
/// `SentUnanswered` reads it.
#[allow(clippy::cast_precision_loss)] // whole seconds; exact until year 285 million
pub fn record(kind: Kind, since: Option<DateTime<Utc>>) {
	metrics::gauge!("unanswered_since_timestamp_seconds", "kind" => kind.name()).set(since.map_or(0.0, |at| at.timestamp() as f64));
}
