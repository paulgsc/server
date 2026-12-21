//! What the ringer keeps in its own folder, `${STORAGE}/routine/ringer/`.
//!
//! Each fire it made (`fires.json`) and its failure totals (`state.json`,
//! which `file_host` exports for the alerts). Nothing else writes there.

use crate::Broken;
use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// The ringer's own folder, in the routine folder.
pub const FOLDER: &str = "ringer";
/// Each fire the ringer made, in [`FOLDER`].
pub const FIRES: &str = "fires.json";
/// The ringer's failure totals, in [`FOLDER`].
pub const STATE: &str = "state.json";
/// When the ringer last ticked, in [`FOLDER`]: written every tick, so
/// `file_host` tells a ringer that runs from one never enabled
/// (`RoutineAskUnfired` waits for it).
pub const ALIVE: &str = "alive.json";

/// How long a fire is kept after it was made, beyond the asks it covered:
/// past the 28 days the mailbox keeps an ask.
pub const KEPT_DAYS: i64 = 30;
/// The most fires kept, newest first: bounds a ringer gone wrong.
pub const MOST_KEPT: usize = 1000;

/// How one fire, or the end of an ask's fires, came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
	/// The routine started a session.
	Fired,
	/// The routine refused the token (`401`).
	Unauthorized,
	/// The routine's rate limit (`429`).
	RateLimited,
	/// Any other answer, or none, before the request could have started a
	/// session.
	Failed,
	/// The request went out and nothing said whether a session started: a
	/// timeout, a reply cut off, a `5xx`, or a fire kept before it is sent
	/// and never updated. Counted
	/// as one that started, so an ask is never fired past its limit.
	Unknown,
	/// Not a fire: its asks were fired the most times allowed and are still
	/// unanswered 30 minutes after the last. Kept once, so the owner hears
	/// of each once.
	Unheard,
}

/// One fire, as kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fire {
	/// When it was made.
	pub at: chrono::DateTime<chrono::Utc>,
	/// The stamps it covered.
	pub stamps: Vec<String>,
	pub outcome: Outcome,
	/// The HTTP status, when there was an answer.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub status: Option<u16>,
	/// The session the routine started (`claude_code_session_id`).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub session: Option<String>,
	/// A `429`'s `Retry-After`, in seconds.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub retry_after: Option<u32>,
	/// Whether the marker said `answers` true when it was made: only a
	/// session started then counts toward an ask's refires and its unheard
	/// end ([`crate::plan`]). Absent reads as false.
	#[serde(default)]
	pub answers: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fires {
	fires: Vec<Fire>,
}

/// The failure totals, which only rise: `file_host` exports each as
/// `home_routine_ring_failures{step}`, and `increase()` reads them.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
	/// Every fire that did not start a session, whatever its status.
	pub ring_failed: u64,
	/// Fires refused for the token (`401`).
	pub ring_unauthorized: u64,
	/// Fires refused for the rate limit (`429`).
	pub ring_rate_limited: u64,
	/// Asks fired the most times allowed and still unanswered.
	pub ring_unheard: u64,
}

impl Counts {
	/// Count `outcome` once.
	pub const fn count(&mut self, outcome: Outcome) {
		match outcome {
			Outcome::Fired => {}
			Outcome::Unauthorized => {
				self.ring_failed += 1;
				self.ring_unauthorized += 1;
			}
			Outcome::RateLimited => {
				self.ring_failed += 1;
				self.ring_rate_limited += 1;
			}
			Outcome::Failed | Outcome::Unknown => self.ring_failed += 1,
			Outcome::Unheard => self.ring_unheard += 1,
		}
	}
}

/// The ringer's folder in the routine folder `dir`.
#[must_use]
pub fn folder(dir: &Path) -> PathBuf {
	dir.join(FOLDER)
}

fn read_or_default<T: Default + for<'de> Deserialize<'de>>(path: &Path, what: &'static str) -> Result<T, Broken> {
	match std::fs::read(path) {
		Ok(bytes) => serde_json::from_slice(&bytes).map_err(|err| Broken::new(what, err)),
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
		Err(err) => Err(Broken::new(what, err)),
	}
}

/// Write `value` to `path` whole: a file beside it, synced, renamed over it.
fn write_whole<T: Serialize>(path: &Path, value: &T, what: &'static str) -> Result<(), Broken> {
	let bytes = serde_json::to_vec_pretty(value).map_err(|err| Broken::new(what, err))?;
	let beside = path.with_extension("json.tmp");
	let mut file = std::fs::File::create(&beside).map_err(|err| Broken::new(what, err))?;
	file.write_all(&bytes).map_err(|err| Broken::new(what, err))?;
	file.sync_all().map_err(|err| Broken::new(what, err))?;
	std::fs::rename(&beside, path).map_err(|err| Broken::new(what, err))?;
	// The rename is the folder's change: synced, so a fire kept before it is
	// sent outlives a power loss, and none is sent until it would.
	sync_folder(path.parent().unwrap_or(path), what)
}

/// Sync `folder` itself, so the names in it are on disk (a rename, a file
/// made), not only the files' bytes.
fn sync_folder(folder: &Path, what: &'static str) -> Result<(), Broken> {
	std::fs::File::open(folder).and_then(|opened| opened.sync_all()).map_err(|err| Broken::new(what, err))
}

/// Make `folder` if it isn't there, and sync it and its parent, so a folder
/// just made is linked on disk before anything is kept in it.
fn make_folder(folder: &Path) -> Result<(), Broken> {
	const WHAT: &str = "the ringer's folder can't be made";
	std::fs::create_dir_all(folder).map_err(|err| Broken::new(WHAT, err))?;
	sync_folder(folder, WHAT)?;
	folder.parent().map_or(Ok(()), |parent| sync_folder(parent, WHAT))
}

/// Keep `now` as the ringer's last tick in `folder` ([`ALIVE`]).
///
/// # Errors
/// The folder or file can't be made or written.
pub fn mark_alive(folder: &Path, now: chrono::DateTime<chrono::Utc>) -> Result<(), Broken> {
	make_folder(folder)?;
	write_whole(&folder.join(ALIVE), &serde_json::json!({ "at": now }), "the ringer's tick can't be kept")
}

/// The fires kept in `folder`, oldest first: none before the first.
///
/// # Errors
/// A file that is there and can't be read or parsed.
pub fn fires(folder: &Path) -> Result<Vec<Fire>, Broken> {
	read_or_default::<Fires>(&folder.join(FIRES), "the fires kept can't be read").map(|kept| kept.fires)
}

/// Keep `fires` in `folder`, as [`keep`] trims them.
///
/// # Errors
/// The folder or file can't be made or written.
pub fn write_fires(folder: &Path, fires: Vec<Fire>) -> Result<(), Broken> {
	make_folder(folder)?;
	write_whole(&folder.join(FIRES), &Fires { fires }, "the fires can't be kept")
}

/// The failure totals kept in `folder`: zero before the first.
///
/// # Errors
/// A file that is there and can't be read or parsed: the totals are never
/// written anew from nothing over one, which would read as a reset.
pub fn counts(folder: &Path) -> Result<Counts, Broken> {
	read_or_default(&folder.join(STATE), "the failure totals can't be read")
}

/// Keep `counts` in `folder`.
///
/// # Errors
/// The folder or file can't be made or written.
pub fn write_counts(folder: &Path, counts: &Counts) -> Result<(), Broken> {
	make_folder(folder)?;
	write_whole(&folder.join(STATE), counts, "the failure totals can't be kept")
}

/// Whether `fire` holds an ask's history: a session it may have started,
/// or its end as unheard. Never trimmed while its ask is asked.
const fn binds(fire: &Fire) -> bool {
	matches!(fire.outcome, Outcome::Fired | Outcome::Unknown | Outcome::Unheard)
}

/// The fires worth keeping, oldest first.
///
/// Every one that [`binds`] a stamp still `asked` (at most three fires and
/// one end per ask), and of the rest, those made within [`KEPT_DAYS`] of
/// `now`, the newest [`MOST_KEPT`]. Failures are only waits, so trimming one never fires an ask again
/// sooner than its last wait.
#[must_use]
pub fn keep(fires: Vec<Fire>, asked: &[String], now: chrono::DateTime<chrono::Utc>) -> Vec<Fire> {
	let since = now - chrono::Duration::days(KEPT_DAYS);
	let bound = |fire: &Fire| binds(fire) && fire.stamps.iter().any(|stamp| asked.contains(stamp));
	let rest = fires.iter().filter(|fire| !bound(fire) && fire.at >= since).count();
	let mut skip = rest.saturating_sub(MOST_KEPT);
	fires
		.into_iter()
		.filter(|fire| {
			if bound(fire) {
				return true;
			}
			if fire.at < since {
				return false;
			}
			if skip > 0 {
				skip -= 1;
				return false;
			}
			true
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::{counts, fires, keep, write_counts, write_fires, Counts, Fire, Outcome};
	use chrono::{TimeZone as _, Utc};

	fn fire(at: &str, stamp: &str) -> Fire {
		Fire {
			at: chrono::DateTime::parse_from_rfc3339(at).unwrap().with_timezone(&Utc),
			stamps: vec![stamp.to_owned()],
			outcome: Outcome::Fired,
			status: Some(200),
			session: Some(String::from("session_01")),
			retry_after: None,
			answers: true,
		}
	}

	#[test]
	fn fires_and_counts_are_kept_and_read_back() {
		let dir = tempfile::tempdir().unwrap();
		let folder = dir.path().join("ringer");
		assert!(fires(&folder).unwrap().is_empty(), "none before the first");
		assert_eq!(counts(&folder).unwrap(), Counts::default());
		let made = vec![fire("2026-12-20T18:00:00Z", "rust-20261220T180000000Z")];
		write_fires(&folder, made.clone()).unwrap();
		assert_eq!(fires(&folder).unwrap(), made);
		let mut totals = Counts::default();
		totals.count(Outcome::Unauthorized);
		totals.count(Outcome::RateLimited);
		totals.count(Outcome::Failed);
		totals.count(Outcome::Fired);
		totals.count(Outcome::Unheard);
		write_counts(&folder, &totals).unwrap();
		assert_eq!(
			counts(&folder).unwrap(),
			Counts {
				ring_failed: 3,
				ring_unauthorized: 1,
				ring_rate_limited: 1,
				ring_unheard: 1
			}
		);
		std::fs::write(folder.join("state.json"), b"{garbled").unwrap();
		assert!(counts(&folder).is_err(), "unreadable is never zero");
	}

	#[test]
	fn old_fires_go_unless_their_ask_is_still_asked() {
		let now = Utc.with_ymd_and_hms(2026, 12, 20, 18, 0, 0).unwrap();
		let fires = vec![
			fire("2026-10-01T00:00:00Z", "rust-20261001T000000000Z"),
			fire("2026-10-02T00:00:00Z", "rust-20261002T000000000Z"),
			fire("2026-12-19T00:00:00Z", "rust-20261219T000000000Z"),
		];
		let kept = keep(fires, &[String::from("rust-20261002T000000000Z")], now);
		assert_eq!(
			kept.iter().map(|each| each.at.to_rfc3339()).collect::<Vec<_>>(),
			["2026-10-02T00:00:00+00:00", "2026-12-19T00:00:00+00:00"]
		);
	}

	/// A folder made fresh, nested, is synced and kept in; a folder that
	/// can't be synced is a failure, never a fire kept only in the cache.
	#[test]
	fn a_kept_fire_is_synced_with_its_folder() {
		let dir = tempfile::tempdir().unwrap();
		let folder = dir.path().join("routine").join("ringer");
		let made = vec![fire("2026-12-20T18:00:00Z", "rust-20261220T180000000Z")];
		write_fires(&folder, made.clone()).unwrap();
		assert_eq!(fires(&folder).unwrap(), made);
		assert!(!folder.join("fires.json.tmp").exists(), "renamed, not left beside");
		assert!(super::sync_folder(&dir.path().join("gone"), "test").is_err());
	}

	/// A flood of failures never trims an asked stamp's sessions or its end.
	#[test]
	fn the_bound_trims_failures_never_an_asks_history() {
		let now = Utc.with_ymd_and_hms(2026, 12, 20, 18, 0, 0).unwrap();
		let asked = String::from("rust-20261201T000000000Z");
		let mut fires = vec![fire("2026-12-01T00:00:00Z", &asked)];
		fires[0].outcome = Outcome::Unheard;
		for minutes in 0..50 + i64::try_from(super::MOST_KEPT).unwrap() {
			let mut failed = fire("2026-12-02T00:00:00Z", &asked);
			failed.at += chrono::Duration::minutes(minutes);
			failed.outcome = Outcome::Failed;
			fires.push(failed);
		}
		let kept = keep(fires, &[asked], now);
		assert_eq!(kept.len(), super::MOST_KEPT + 1);
		assert_eq!(kept[0].outcome, Outcome::Unheard, "its end is kept");
		assert_eq!(kept[1].at, Utc.with_ymd_and_hms(2026, 12, 2, 0, 50, 0).unwrap(), "the oldest failures go");
	}
}
