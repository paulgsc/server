//! Home's on-demand deploy (`crate::deploy`), made loud and measurable.
//!
//! What clients asked `/compat`, what home's deploy did (read from its
//! `state.json` on `metrics::periodic`'s sweep), a marker nobody acted on,
//! and the migration backups held (`crate::migrate`).
//!
//! The deploy runs outside this process (`envctl deploy --on-demand`, from a systemd
//! path unit), so its totals are its own file's, exported here as gauges
//! that only rise: Prometheus' `increase()` reads them as counters, and a
//! rewrite of the file (a reset) reads as one.
//! `infra/prometheus/rules/home.yml`'s `home-deploy` group alerts on them;
//! the Deploy row on the storage dashboard draws them. The ringer's failure
//! totals (server#1584), another host unit's file, are read the same way
//! ([`record_ringer`]) for its `RoutineRing*` alerts.

use crate::deploy::{Deploy, Recorded};

/// Every result `/compat` answers with, at 0 from the first sweep, so a
/// result never asked yet reads as zero rather than a missing series.
const RESULTS: [Deploy; 8] = [
	Deploy::None,
	Deploy::ClientBehind,
	Deploy::Refused,
	Deploy::InFlight,
	Deploy::Unavailable,
	Deploy::Cooldown,
	Deploy::Wanted,
	Deploy::CannotRequest,
];

/// One `/compat` ask, by what it was answered.
pub fn record_compat(result: Deploy) {
	metrics::counter!("compat_checks_total", "result" => result.label()).increment(1);
}

/// Every result's series at 0, and this build's epochs.
pub fn register_all() {
	for result in RESULTS {
		metrics::counter!("compat_checks_total", "result" => result.label()).increment(0);
	}
	metrics::gauge!("contract_epoch").set(f64::from(crate::contract::CONTRACT_EPOCH));
	metrics::gauge!("contract_oldest_supported").set(f64::from(crate::contract::OLDEST_SUPPORTED));
}

#[allow(clippy::cast_precision_loss)] // counts and byte totals stay far inside f64's exact range
const fn as_f64(value: u64) -> f64 {
	value as f64
}

#[allow(clippy::cast_precision_loss)] // seconds since the epoch stay far inside f64's exact range
const fn seconds(value: i64) -> f64 {
	value as f64
}

/// What the gauge sweep remembers between ticks.
///
/// The deploy's totals as it last read them, and whether each file was
/// unreadable at the last tick. Held by the sweep's task, in memory only,
/// so a restart starts it empty.
#[derive(Debug, Default)]
pub struct Last {
	totals: Option<crate::deploy::Counts>,
	record_unreadable: bool,
	marker_unreadable: bool,
}

/// What home's deploy recorded, at `now` (seconds since the epoch), with
/// the marker's time if one is waiting and the migration backups held.
///
/// `recorded` is an error when `state.json` is there and can't be read, and
/// `marker_since` an error when the marker can't be read (`Ok(None)`: no
/// marker). Unknown is never 0 (HD3, #1208): a total read as 0 and then as
/// itself again would be a reset and an increase `DeployFailed` reads as a
/// failure. So while the record can't be read:
///
/// - the run totals stay as `last` last read them, since a running total that
///   was read is still true as a lower bound (the coordinator's call
///   C1511, after `NaN` on the totals hid a reset from `increase()`).
///   envctl refuses every on-demand or relayed pass over an unreadable
///   record and never writes it anew from nothing (#1224, #1326), so it
///   stays unreadable until someone repairs it. Delete it to repair it: the
///   totals then read 0, a drop `increase()` adds nothing for, and the next
///   run's own rise is seen. A restored copy whose totals are lower than
///   those held, but not 0, reads as a reset `increase()` adds whole, a
///   `DeployFailed` for an hour with no deploy behind it. A run that fails
///   within the same sweep as the repair is missed when its total equals
///   the one held, or when `file_host` restarted while the record was
///   unreadable and no sample from before the restart is left in the hour
///   (a new series' first sample is no increase);
/// - the last run's time and exit code and the newest epoch seen, which
///   state a current value, are `NaN`, a gap, as is the marker's age when it
///   can't be read.
///
/// This sweep is the pass that looks, so it holds each unreadable file open
/// at `home-deploy`'s `read_state` and `read_marker` (docs/home-compute.md,
/// invariant 9: a level, never a recount) and logs why at `warn` when a
/// file turns unreadable, not on every tick (the sweep runs every few
/// seconds). `HomeFailuresOpen` tells the owner while one stays unreadable;
/// `/compat` decides on it without saying it again on every ask.
pub fn record_state(last: &mut Last, recorded: &std::io::Result<Recorded>, marker_since: &std::io::Result<Option<i64>>, now: i64, backups: (u64, u64)) {
	if let (Err(err), false) = (recorded, last.record_unreadable) {
		tracing::warn!(error = %err, "home's deploy record can't be read: its totals stay as last read");
	}
	if let (Err(err), false) = (marker_since, last.marker_unreadable) {
		tracing::warn!(error = %err, "home's deploy marker can't be read: its age is unknown");
	}
	last.record_unreadable = recorded.is_err();
	last.marker_unreadable = marker_since.is_err();
	crate::failure::open(crate::failure::Step::HomeDeployReadState, usize::from(last.record_unreadable));
	crate::failure::open(crate::failure::Step::HomeDeployReadMarker, usize::from(last.marker_unreadable));
	if let Ok(recorded) = recorded {
		last.totals = Some(recorded.counts.clone());
	}
	if let Some(counts) = &last.totals {
		for (outcome, value) in [
			("deployed", counts.deployed),
			("rolled_back", counts.rolled_back),
			("failed", counts.failed),
			("no_newer_image", counts.no_newer_image),
			("deferred", counts.deferred),
			("superseded", counts.superseded),
			("already_applied", counts.already_applied),
		] {
			metrics::gauge!("home_deploy_runs", "outcome" => outcome).set(as_f64(value));
		}
		// The deploy relay's failures (`envctl relay`): DeployRelayFailing.
		for (step, value) in [("check", counts.relay_failed), ("report", counts.report_failed)] {
			metrics::gauge!("home_deploy_relay_failures", "step" => step).set(as_f64(value));
		}
		metrics::gauge!("home_deploy_pulls").set(as_f64(counts.pulls));
		metrics::gauge!("home_deploy_pulled_bytes").set(as_f64(counts.pulled_bytes));
	}
	recorded.as_ref().map_or_else(
		|_| {
			metrics::gauge!("home_deploy_last_run_timestamp_seconds").set(f64::NAN);
			metrics::gauge!("home_deploy_last_exit_code").set(f64::NAN);
			metrics::gauge!("home_deploy_latest_seen_epoch").set(f64::NAN);
		},
		|recorded| {
			if let Some(last) = &recorded.last_run {
				metrics::gauge!("home_deploy_last_run_timestamp_seconds").set(seconds(last.at));
				metrics::gauge!("home_deploy_last_exit_code").set(f64::from(last.exit));
			}
			if let Some(latest) = recorded.latest_seen_epoch {
				metrics::gauge!("home_deploy_latest_seen_epoch").set(f64::from(latest));
			}
		},
	);
	let waiting = marker_since
		.as_ref()
		.map_or(f64::NAN, |since| seconds(since.map_or(0, |since| now.saturating_sub(since).max(0))));
	metrics::gauge!("home_deploy_wanted_age_seconds").set(waiting);
	metrics::gauge!("migration_backups").set(as_f64(backups.0));
	metrics::gauge!("migration_backup_bytes").set(as_f64(backups.1));
}

/// The ringer's failure totals (server#1584): `${STORAGE}/routine/ringer/state.json`,
/// which only the ringer (`apps/ringer`, its own host unit) writes.
pub const RINGER_STATE: &str = "/app/dbs/routine/ringer/state.json";

/// The ringer's totals, as its `state.json` has them (`ringer::record::Counts`).
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct RingCounts {
	#[serde(default)]
	pub ring_failed: u64,
	#[serde(default)]
	pub ring_unauthorized: u64,
	#[serde(default)]
	pub ring_rate_limited: u64,
	#[serde(default)]
	pub ring_unheard: u64,
}

/// What the ringer's totals were last read as, and whether its file, or
/// the marker and its fires, were unreadable at the last tick; in memory
/// only, as [`Last`].
#[derive(Debug, Default)]
pub struct RingLast {
	totals: Option<RingCounts>,
	unreadable: bool,
	unfired_unreadable: bool,
}

/// The routine folder, `${STORAGE}/routine`: the ring marker `file_host`
/// writes (`ring`) and the ringer's own folder (`ringer/`).
pub const ROUTINE_DIR: &str = "/app/dbs/routine";

/// How long the ringer keeps no fire before an unfired ask counts: longer
/// than the longest it holds one (an hour, for a `429`).
pub const RINGER_QUIET: chrono::Duration = chrono::Duration::minutes(90);

/// How long the oldest due ask in the marker has waited with no fire kept
/// for it, in seconds; 0 when none waits (`RoutineAskUnfired`, RA1).
///
/// The ringer's other alerts each need a fire to have been tried; this one
/// sees a ringer that has run and now fires nothing (its units stopped, its
/// token or address missing, a crash before it keeps a fire) from the marker `file_host` writes itself and the
/// fires the ringer keeps (`ringer/fires.json`): an ask in the first that
/// no fire in the second names, while the ringer has kept no fire at all
/// for [`RINGER_QUIET`]. A ringer that fired lately is running: it holds a
/// new ask behind a failure for at most an hour (its `Retry-After` cap),
/// and that hold is `RoutineRingFailing`'s, `RoutineTokenRefused`'s or
/// `RoutineRateLimited`'s to say, not this alert's.
///
/// A ringer never enabled (no `ringer/alive.json`, which the ringer writes
/// every tick) counts no ask: until the owner sets its token and starts its
/// units, an ask waits quietly for the routine's own schedule.
///
/// # Errors
/// The marker or the fires are there and can't be read or parsed. No
/// marker is no ask; no fires file is no fire.
pub fn unfired_seconds(dir: &std::path::Path, now: chrono::DateTime<chrono::Utc>) -> std::io::Result<f64> {
	let read = |path: std::path::PathBuf| -> std::io::Result<Option<serde_json::Value>> {
		match std::fs::read(path) {
			Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(std::io::Error::other),
			Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
			Err(err) => Err(err),
		}
	};
	// A ringer never enabled (no tick kept yet: the owner has not set its
	// token or started its units) is one quiet state, not a page per ask.
	match std::fs::metadata(dir.join("ringer").join("alive.json")) {
		Ok(_) => {}
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0.0),
		Err(err) => return Err(err),
	}
	let marker = read(dir.join("ring"))?;
	let fires = read(dir.join("ringer").join("fires.json"))?;
	let kept: Vec<&serde_json::Value> = fires
		.as_ref()
		.and_then(|value| value.get("fires"))
		.and_then(serde_json::Value::as_array)
		.into_iter()
		.flatten()
		.collect();
	// A fire within RINGER_QUIET: the ringer is running, and any ask it
	// holds is another alert's.
	for fire in &kept {
		let Some(at) = fire.get("at").and_then(serde_json::Value::as_str) else {
			return Err(std::io::Error::other("a kept fire has no time"));
		};
		let at = chrono::DateTime::parse_from_rfc3339(at).map_err(std::io::Error::other)?;
		if now - at.with_timezone(&chrono::Utc) < RINGER_QUIET {
			return Ok(0.0);
		}
	}
	let named: Vec<&str> = kept
		.iter()
		.filter_map(|fire| fire.get("stamps").and_then(serde_json::Value::as_array))
		.flatten()
		.filter_map(serde_json::Value::as_str)
		.collect();
	let asks = marker.as_ref().and_then(|value| value.get("asks")).and_then(serde_json::Value::as_array);
	let mut oldest = 0.0_f64;
	for ask in asks.into_iter().flatten() {
		let (Some(stamp), Some(due)) = (ask.get("stamp").and_then(serde_json::Value::as_str), ask.get("due").and_then(serde_json::Value::as_str)) else {
			return Err(std::io::Error::other("an ask in the ring marker has no stamp or due"));
		};
		let due = chrono::DateTime::parse_from_rfc3339(due).map_err(std::io::Error::other)?;
		let waited = (now - due.with_timezone(&chrono::Utc)).num_milliseconds();
		if waited > 0 && !named.contains(&stamp) {
			#[allow(clippy::cast_precision_loss, reason = "milliseconds of a wait under 30 days are exact in f64")]
			let seconds = waited as f64 / 1000.0;
			oldest = oldest.max(seconds);
		}
	}
	Ok(oldest)
}

/// Export [`unfired_seconds`] as `home_routine_ask_unfired_seconds`: a gap
/// (`NaN`) while the marker or the fires can't be read, logged once when
/// they turn unreadable.
pub fn record_unfired(last: &mut RingLast, read: &std::io::Result<f64>) {
	if let (Err(err), false) = (read, last.unfired_unreadable) {
		tracing::warn!(error = %err, "the ring marker or the ringer's fires can't be read: how long an ask waits is unknown");
	}
	last.unfired_unreadable = read.is_err();
	metrics::gauge!("home_routine_ask_unfired_seconds").set(read.as_ref().map_or(f64::NAN, |seconds| *seconds));
}

/// The ringer's totals in `path`: zero before its first write.
///
/// # Errors
/// A file that is there and can't be read or parsed.
pub fn read_ringer(path: &std::path::Path) -> std::io::Result<RingCounts> {
	match std::fs::read(path) {
		Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other),
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(RingCounts::default()),
		Err(err) => Err(err),
	}
}

/// Export the ringer's totals as `home_routine_ring_failures{step}`, gauges that
/// only rise, for `RoutineRing*` (`infra/prometheus/rules/home.yml`).
///
/// As [`record_state`]'s run totals: while the file can't be read they stay
/// as last read (absent since a restart), never 0, and why is logged once
/// when it turns unreadable.
pub fn record_ringer(last: &mut RingLast, read: &std::io::Result<RingCounts>) {
	if let (Err(err), false) = (read, last.unreadable) {
		tracing::warn!(error = %err, "the ringer's totals can't be read: they stay as last read");
	}
	last.unreadable = read.is_err();
	if let Ok(counts) = read {
		last.totals = Some(counts.clone());
	}
	if let Some(counts) = &last.totals {
		for (step, value) in [
			("failed", counts.ring_failed),
			("unauthorized", counts.ring_unauthorized),
			("rate_limited", counts.ring_rate_limited),
			("unheard", counts.ring_unheard),
		] {
			metrics::gauge!("home_routine_ring_failures", "step" => step).set(as_f64(value));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{record_ringer, record_state, unfired_seconds, Last, RingCounts, RingLast};
	use crate::deploy::{Counts, Recorded};
	use metrics_util::debugging::{DebugValue, DebuggingRecorder};

	/// Every gauge `record_state` set, by name and `outcome` or `step` label.
	fn gauges(last: &mut Last, state: &std::io::Result<Recorded>, marker: &std::io::Result<Option<i64>>) -> Vec<(String, f64)> {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		metrics::with_local_recorder(&recorder, || record_state(last, state, marker, 1_000, (0, 0)));
		snapshotter
			.snapshot()
			.into_vec()
			.into_iter()
			.filter_map(|(key, _, _, value)| {
				let key = key.key();
				let outcome = key
					.labels()
					.find(|l| l.key() == "outcome" || l.key() == "step")
					.map(|l| String::from("/") + l.value())
					.unwrap_or_default();
				match value {
					DebugValue::Gauge(value) => Some((key.name().to_owned() + &outcome, value.into_inner())),
					_ => None,
				}
			})
			.filter(|(name, _)| name.starts_with("home_deploy") || name.starts_with("failures_open"))
			.collect()
	}

	/// The `failures_open` level at `step`.
	fn open(gauges: &[(String, f64)], step: &str) -> Option<f64> {
		gauges.iter().find(|(name, _)| name.strip_prefix("failures_open/") == Some(step)).map(|(_, value)| *value)
	}

	fn value(gauges: &[(String, f64)], name: &str) -> Option<f64> {
		gauges.iter().find(|(n, _)| n == name).map(|(_, v)| *v)
	}

	fn garbled<T>() -> std::io::Result<T> {
		Err(std::io::Error::other("garbled"))
	}

	/// HD3 (#1208), C1511: while the record can't be read its run totals
	/// stay as last read (a lower bound still true), and once read again
	/// they are what it now says (`record_state` says what a repair costs);
	/// read from no earlier tick (a restart) they are absent, never 0. What
	/// states a current value (the last run, the newest epoch, the marker's
	/// age) is a gap. Family: unreadable from the start, read then unreadable, then
	/// read anew; the marker absent, waiting, unreadable.
	#[test]
	fn an_unreadable_record_holds_its_totals_and_gaps_the_rest_never_zero() {
		let mut last = Last::default();
		let first = gauges(&mut last, &garbled(), &garbled());
		assert_eq!(value(&first, "home_deploy_runs/rolled_back"), None, "nothing read since the start: absent");
		assert_eq!(value(&first, "home_deploy_pulls"), None);
		for name in [
			"home_deploy_last_run_timestamp_seconds",
			"home_deploy_last_exit_code",
			"home_deploy_latest_seen_epoch",
			"home_deploy_wanted_age_seconds",
		] {
			assert!(value(&first, name).is_some_and(f64::is_nan), "{name}: {first:?}");
		}

		let recorded = |rolled_back| Recorded {
			counts: Counts {
				rolled_back,
				pulls: 4,
				..Counts::default()
			},
			..Recorded::default()
		};
		let read = gauges(&mut last, &Ok(recorded(3)), &Ok(None));
		assert_eq!(value(&read, "home_deploy_runs/rolled_back"), Some(3.0));
		assert_eq!(value(&read, "home_deploy_runs/failed"), Some(0.0));
		assert_eq!(value(&read, "home_deploy_wanted_age_seconds"), Some(0.0), "no marker is an age of 0");

		let held = gauges(&mut last, &garbled(), &Ok(Some(400)));
		assert_eq!(value(&held, "home_deploy_runs/rolled_back"), Some(3.0), "held as last read");
		assert_eq!(value(&held, "home_deploy_pulls"), Some(4.0));
		assert!(value(&held, "home_deploy_latest_seen_epoch").is_some_and(f64::is_nan));
		assert_eq!(value(&held, "home_deploy_wanted_age_seconds"), Some(600.0));

		let repaired = gauges(&mut last, &Ok(recorded(1)), &Ok(None));
		assert_eq!(value(&repaired, "home_deploy_runs/rolled_back"), Some(1.0), "read again: as it now says");
	}

	/// The ringer's totals (server#1584), by step: held while unreadable,
	/// absent before the first read, never 0.
	#[test]
	fn the_ringers_failures_are_exported_by_step_and_held_while_unreadable() {
		let ring = |last: &mut RingLast, read: &std::io::Result<RingCounts>| {
			let recorder = DebuggingRecorder::new();
			let snapshotter = recorder.snapshotter();
			metrics::with_local_recorder(&recorder, || record_ringer(last, read));
			let mut set: Vec<(String, f64)> = snapshotter
				.snapshot()
				.into_vec()
				.into_iter()
				.filter_map(|(key, _, _, value)| match value {
					DebugValue::Gauge(value) => key.key().labels().find(|l| l.key() == "step").map(|l| (l.value().to_owned(), value.into_inner())),
					_ => None,
				})
				.collect();
			set.sort_by(|a, b| a.0.cmp(&b.0));
			set
		};
		let mut last = RingLast::default();
		assert!(ring(&mut last, &garbled()).is_empty(), "nothing read since the start: absent");
		let counts = RingCounts {
			ring_failed: 3,
			ring_unauthorized: 1,
			ring_rate_limited: 2,
			ring_unheard: 1,
		};
		let read = ring(&mut last, &Ok(counts));
		assert_eq!(
			read,
			[
				(String::from("failed"), 3.0),
				(String::from("rate_limited"), 2.0),
				(String::from("unauthorized"), 1.0),
				(String::from("unheard"), 1.0)
			]
		);
		assert_eq!(ring(&mut last, &garbled()), read, "held as last read");
		let dir = tempfile::tempdir().unwrap();
		assert_eq!(super::read_ringer(&dir.path().join("state.json")).unwrap(), RingCounts::default(), "none yet: zero");
	}

	/// `RoutineAskUnfired`'s age: the oldest due ask the ringer kept no fire
	/// for, 0 when none waits, and an error when either file doesn't read.
	#[test]
	fn an_ask_due_with_no_fire_is_aged_from_its_due() {
		use chrono::TimeZone as _;
		let dir = tempfile::tempdir().unwrap();
		let now = chrono::Utc.with_ymd_and_hms(2026, 12, 20, 18, 0, 0).unwrap();
		assert!(unfired_seconds(dir.path(), now).unwrap().abs() < f64::EPSILON, "no marker, no ask");
		let marker = serde_json::json!({ "schema": "server.routine-ring/1", "at": "2026-12-20T17:00:00.000Z", "asks": [
			{ "stamp": "rust-20261220T170000000Z", "due": "2026-12-20T17:50:00.000Z" },
			{ "stamp": "rust-20261220T171000000Z", "due": "2026-12-20T17:40:00.000Z" },
			{ "stamp": "rust-20261220T172000000Z", "due": "2026-12-20T18:30:00.000Z" },
		] });
		std::fs::write(dir.path().join("ring"), marker.to_string()).unwrap();
		assert!(
			unfired_seconds(dir.path(), now).unwrap().abs() < f64::EPSILON,
			"a ringer never enabled (no tick kept) is quiet, however many asks wait"
		);
		std::fs::create_dir_all(dir.path().join("ringer")).unwrap();
		std::fs::write(dir.path().join("ringer/alive.json"), br#"{"at":"2026-12-20T17:59:00Z"}"#).unwrap();
		assert!(
			(unfired_seconds(dir.path(), now).unwrap() - 1200.0).abs() < 1e-6,
			"the oldest due, never fired; one not yet due is no wait"
		);
		std::fs::create_dir_all(dir.path().join("ringer")).unwrap();
		let fires = serde_json::json!({ "fires": [{ "at": "2026-12-20T16:00:00Z", "stamps": ["rust-20261220T171000000Z"], "outcome": "failed" }] });
		std::fs::write(dir.path().join("ringer/fires.json"), fires.to_string()).unwrap();
		assert!((unfired_seconds(dir.path(), now).unwrap() - 600.0).abs() < 1e-6, "a fire names its ask, failed or not");
		let lately = serde_json::json!({ "fires": [{ "at": "2026-12-20T17:41:00Z", "stamps": ["rust-20261220T171000000Z"], "outcome": "failed" }] });
		std::fs::write(dir.path().join("ringer/fires.json"), lately.to_string()).unwrap();
		assert!(
			unfired_seconds(dir.path(), now).unwrap().abs() < f64::EPSILON,
			"a ringer that fired lately is running: its holds are other alerts'"
		);
		std::fs::write(dir.path().join("ringer/fires.json"), b"{").unwrap();
		assert!(unfired_seconds(dir.path(), now).is_err(), "unreadable is never 0");
	}

	/// The deploy relay's failures are read as the runs are (RELAY, #787).
	#[test]
	fn the_relays_failures_are_exported_by_step() {
		let recorded = Recorded {
			counts: Counts {
				relay_failed: 2,
				report_failed: 1,
				..Counts::default()
			},
			..Recorded::default()
		};
		let read = gauges(&mut Last::default(), &Ok(recorded), &Ok(None));
		assert_eq!(value(&read, "home_deploy_relay_failures/check"), Some(2.0), "{read:?}");
		assert_eq!(value(&read, "home_deploy_relay_failures/report"), Some(1.0));
	}

	/// The relay's pass for a release already applied and one main moved
	/// past are exported apart (#1326).
	#[test]
	fn already_applied_and_superseded_are_exported_apart() {
		let recorded = Recorded {
			counts: Counts {
				superseded: 2,
				already_applied: 5,
				..Counts::default()
			},
			..Recorded::default()
		};
		let read = gauges(&mut Last::default(), &Ok(recorded), &Ok(None));
		assert_eq!(value(&read, "home_deploy_runs/superseded"), Some(2.0), "{read:?}");
		assert_eq!(value(&read, "home_deploy_runs/already_applied"), Some(5.0), "{read:?}");
	}

	/// HD3 (#1208), invariant 9: each unreadable file is held open, as a
	/// level set afresh by each sweep, and a sweep that reads it clears it.
	/// Family: record unreadable, marker unreadable, both, neither.
	#[test]
	fn an_unreadable_record_or_marker_is_held_open_until_read() {
		for (recorded, marker, state_open, marker_open) in [
			(garbled(), Ok(None), 1.0, 0.0),
			(Ok(Recorded::default()), garbled(), 0.0, 1.0),
			(garbled(), garbled(), 1.0, 1.0),
			(Ok(Recorded::default()), Ok(Some(400)), 0.0, 0.0),
		] {
			let set = gauges(&mut Last::default(), &recorded, &marker);
			assert_eq!(open(&set, "read_state"), Some(state_open), "{set:?}");
			assert_eq!(open(&set, "read_marker"), Some(marker_open), "{set:?}");
		}
	}

	/// Invariant 9: an unreadable file is said at `warn` when it turns
	/// unreadable, not on every tick, and again when it turns unreadable
	/// after a tick read it.
	#[test]
	fn an_unreadable_file_is_said_when_it_turns_unreadable_not_each_tick() {
		let (captured, _guard) = crate::privacy::capture_where(|meta| *meta.level() <= tracing::Level::WARN);
		let mut last = Last::default();
		let said = |captured: &crate::privacy::Captured, what: &str| captured.lines().iter().filter(|line| line.contains(what)).count();
		let (record, marker) = ("deploy record can't be read", "deploy marker can't be read");
		record_state(&mut last, &garbled(), &garbled(), 1_000, (0, 0));
		assert_eq!((said(&captured, record), said(&captured, marker)), (1, 1), "the first unreadable tick");
		record_state(&mut last, &garbled(), &garbled(), 1_000, (0, 0));
		assert_eq!((said(&captured, record), said(&captured, marker)), (1, 1), "not again while they stay unreadable");
		record_state(&mut last, &Ok(Recorded::default()), &Ok(None), 1_000, (0, 0));
		record_state(&mut last, &garbled(), &garbled(), 1_000, (0, 0));
		assert_eq!((said(&captured, record), said(&captured, marker)), (2, 2), "again once each turns unreadable after a read");
	}
}
