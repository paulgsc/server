//! The session types the server sends and the app reads, kept apart so
//! `ts-rs`'s derive (`file_host`'s `dump-types`, U11 call 3), which expands to
//! `format!`, is allowed here and nowhere else. Their methods stay in
//! [`super`].
#![cfg_attr(
	feature = "ts",
	allow(clippy::disallowed_macros, reason = "ts-rs's derive expands to format!; this module holds only type definitions")
)]

use super::deserialize_explicit_null;
use serde::{Deserialize, Serialize};

/// The five statuses `SessionStatus` admits in the client. Not four, not six —
/// the vocabulary is fixed, and the policy's candidate ranking is written
/// against exactly these names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum SessionStatus {
	Draft,
	Scheduled,
	Active,
	Paused,
	Completed,
}

/// Whether a session was composed by a person or proposed by the waker
/// (`nudge::propose::materialize_provisioned_session`, `#279`/`#282`).
///
/// `Momentum` reads this to decide whether a `paused` transition is a real
/// abandonment (see [`super::session_abandonment_is_real`]): a proposal nobody
/// opened was never abandoned, it was offered and not taken, and crediting
/// that as abandonment would drain momentum for a person who has not
/// actually studied. Two values, not an inferred boolean derived from
/// `name`/`started_at` — see `SessionOrigin::parse`'s own doc comment for
/// why an unrecognised value is refused rather than guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum SessionOrigin {
	User,
	System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum LayoutMode {
	Basic,
	Advanced,
}

/// The server's copy of `SessionRecord`.
///
/// Field names are `camelCase` on the wire because the client's type is the
/// contract and this is the side that moved.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionRecord {
	pub id: String,
	pub name: String,
	pub status: SessionStatus,
	pub origin: SessionOrigin,
	/// Opaque to this crate; the client owns the shape.
	pub activities: Vec<serde_json::Value>,
	/// Opaque except for `start_time` and `duration`, which
	/// [`super::total_duration_of`] reads.
	pub scenes: Vec<serde_json::Value>,
	pub layout_mode: LayoutMode,
	#[cfg_attr(feature = "ts", ts(optional))]
	#[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "deserialize_explicit_null")]
	pub layout: Option<serde_json::Value>,
	pub total_duration_ms: i64,
	pub created_at: String,
	pub updated_at: String,
	#[cfg_attr(feature = "ts", ts(optional))]
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub started_at: Option<String>,
	#[cfg_attr(feature = "ts", ts(optional))]
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub completed_at: Option<String>,
	#[cfg_attr(feature = "ts", ts(optional))]
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub final_elapsed_ms: Option<i64>,
}
