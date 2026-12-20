//! The ring marker `file_host` writes (`${STORAGE}/routine/ring`): every
//! `rust-` ask still unanswered, with its due. The ringer only reads it.
//!
//! The shape, agreed with `file_host`'s side (server#1584):
//! `{"schema":"server.routine-ring/1","at":<written>,"answers":<bool>,"asks":[{"stamp":"rust-…","due":<instant>}]}`,
//! soonest first, at most 100 (the latest-due), always present, `"asks":[]`
//! when nothing waits. `answers` says whether an answered ask leaves the
//! list: false (or absent) until home reads the mailbox's `rust-answer`
//! member, and while false each ask is fired once ([`crate::plan`]).

use crate::Broken;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::path::Path;

/// The marker's file name in the routine folder.
pub const RING: &str = "ring";

/// The marker's schema, as `file_host` writes it.
pub const SCHEMA: &str = "server.routine-ring/1";

/// The most asks one marker is read with: the mailbox keeps an ask at most
/// 28 days, so this bounds only a marker gone wrong.
pub const MOST_ASKS: usize = 500;

/// One unanswered ask: its stamp and when it is due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
	pub stamp: String,
	pub due: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
	schema: String,
	/// When `file_host` wrote it: part of the shape, not used.
	#[serde(rename = "at")]
	_written: String,
	/// Whether `asks` drops an ask once it is answered (the mailbox's
	/// `rust-answer` member). Absent reads as false.
	#[serde(default)]
	answers: bool,
	/// Every unanswered ask, due or not, soonest first.
	asks: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
	stamp: String,
	due: String,
}

/// A `rust-` ask's stamp: `rust-YYYYMMDDTHHMMSSmmmZ`.
#[must_use]
pub fn is_stamp(stamp: &str) -> bool {
	stamp.strip_prefix("rust-").is_some_and(|rest| {
		let bytes = rest.as_bytes();
		bytes.len() == 19 && bytes[8] == b'T' && bytes[18] == b'Z' && bytes.iter().enumerate().all(|(at, byte)| matches!(at, 8 | 18) || byte.is_ascii_digit())
	})
}

/// What the marker says: its asks, and whether an answered one leaves it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ring {
	pub asks: Vec<Ask>,
	/// False until home drops answered asks from the marker: until then an
	/// ask still listed may well be answered, so it is fired once and never
	/// again (the coordinator's call, server#1584).
	pub answers: bool,
}

/// What a marker's bytes say.
///
/// # Errors
/// Bytes that are not the marker's shape or schema, a stamp that is not a
/// `rust-` stamp, a due that is not an RFC 3339 instant, or more than
/// [`MOST_ASKS`] asks.
pub fn parse(bytes: &[u8]) -> Result<Ring, Broken> {
	let marker: Marker = serde_json::from_slice(bytes).map_err(|err| Broken::new("the marker is not its shape", err))?;
	if marker.schema != SCHEMA {
		return Err(Broken::new("the marker is not server.routine-ring/1", marker.schema));
	}
	if marker.asks.len() > MOST_ASKS {
		return Err(Broken::new("the marker holds more asks than MOST_ASKS", marker.asks.len()));
	}
	let answers = marker.answers;
	let asks = marker
		.asks
		.into_iter()
		.map(|entry| {
			if !is_stamp(&entry.stamp) {
				return Err(Broken::new("an ask's stamp is not a rust- stamp", entry.stamp));
			}
			let due = DateTime::parse_from_rfc3339(&entry.due).map_err(|err| Broken::new("an ask's due is not an instant", err))?;
			Ok(Ask {
				stamp: entry.stamp,
				due: due.with_timezone(&Utc),
			})
		})
		.collect::<Result<Vec<Ask>, Broken>>()?;
	Ok(Ring { asks, answers })
}

/// What the marker in `dir` says: no asks while there is no marker.
///
/// # Errors
/// A marker that is there and can't be read, or doesn't parse.
pub fn read(dir: &Path) -> Result<Ring, Broken> {
	match std::fs::read(dir.join(RING)) {
		Ok(bytes) => parse(&bytes),
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Ring::default()),
		Err(err) => Err(Broken::new("the marker can't be read", err)),
	}
}

#[cfg(test)]
mod tests {
	use super::{is_stamp, parse};

	#[test]
	fn a_marker_reads_as_its_asks() {
		let body = br#"{"schema":"server.routine-ring/1","at":"2026-12-20T18:00:00.000Z","asks":[
			{"stamp":"rust-20261220T180000123Z","due":"2026-12-20T18:30:00.000Z"},
			{"stamp":"rust-20261220T170000000Z","due":"2026-12-20T09:00:00-08:00"}]}"#;
		let ring = parse(body).unwrap();
		assert_eq!(ring.asks.len(), 2);
		assert_eq!(ring.asks[1].due.to_rfc3339(), "2026-12-20T17:00:00+00:00", "an offset is an instant");
		assert!(!ring.answers, "absent: answered asks may still be listed");
		assert!(parse(br#"{"schema":"server.routine-ring/1","at":"x","asks":[]}"#).unwrap().asks.is_empty());
		assert!(parse(br#"{"schema":"server.routine-ring/1","at":"x","answers":true,"asks":[]}"#).unwrap().answers);
		assert!(parse(br#"{"schema":"server.routine-ring/1","at":"x","answers":"yes","asks":[]}"#).is_err());
	}

	#[test]
	fn a_marker_out_of_shape_is_refused() {
		for body in [
			r#"{"schema":"server.routine-ring/2","at":"x","asks":[]}"#,
			r#"{"schema":"server.routine-ring/1","at":"x","asks":[],"prompt":"hi"}"#,
			r#"{"schema":"server.routine-ring/1","at":"x","asks":[{"stamp":"drama-20261220T180000123Z","due":"2026-12-20T18:30:00Z"}]}"#,
			r#"{"schema":"server.routine-ring/1","at":"x","asks":[{"stamp":"rust-20261220T180000123Z","due":"soon"}]}"#,
			"not json",
		] {
			assert!(parse(body.as_bytes()).is_err(), "{body}");
		}
	}

	#[test]
	fn a_stamp_is_rusts() {
		assert!(is_stamp("rust-20261220T180000123Z"));
		for stamp in ["rust-20261220T180000123", "drama-20261220T180000123Z", "rust-2026122OT180000123Z", "rust-"] {
			assert!(!is_stamp(stamp), "{stamp}");
		}
	}
}
