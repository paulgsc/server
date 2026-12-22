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
//! ([`record_ringer`]) for its `RoutineRing*` alerts, and how long a due ask
//! waits for it ([`unfired_seconds`]) for `RoutineAskUnfired`.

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

/// How long since its last tick (`ringer/alive.json`) before the ringer
/// counts as stopped: it ticks a minute after its last run ends, and a run
/// takes at most two (`nix/modules/home-ringer.nix`).
pub const RINGER_STOPPED: chrono::Duration = chrono::Duration::minutes(5);

/// An RFC 3339 instant, as the marker and the ringer's files write them.
fn instant<'de, D: serde::Deserializer<'de>>(from: D) -> Result<chrono::DateTime<chrono::Utc>, D::Error> {
	let text = <String as serde::Deserialize>::deserialize(from)?;
	chrono::DateTime::parse_from_rfc3339(&text)
		.map(|at| at.with_timezone(&chrono::Utc))
		.map_err(serde::de::Error::custom)
}

/// The ring marker, as far as [`unfired_seconds`] reads it.
#[derive(serde::Deserialize)]
struct Ring {
	asks: Vec<RingAsk>,
}

#[derive(serde::Deserialize)]
struct RingAsk {
	stamp: String,
	#[serde(deserialize_with = "instant")]
	due: chrono::DateTime<chrono::Utc>,
}

/// The ringer's last tick (`ringer/alive.json`).
#[derive(serde::Deserialize)]
struct Alive {
	#[serde(deserialize_with = "instant")]
	at: chrono::DateTime<chrono::Utc>,
}

/// The fires the ringer kept (`ringer/fires.json`).
#[derive(Default, serde::Deserialize)]
struct RingFires {
	fires: Vec<RingFire>,
}

#[derive(serde::Deserialize)]
struct RingFire {
	#[serde(deserialize_with = "instant")]
	at: chrono::DateTime<chrono::Utc>,
	stamps: Vec<String>,
	outcome: RingOutcome,
	#[serde(default)]
	retry_after: Option<u32>,
	#[serde(default)]
	answers: bool,
}

/// How a kept fire came out (`ringer::record::Outcome`). One this build does
/// not know is an error, not a guess.
#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum RingOutcome {
	Fired,
	Unauthorized,
	RateLimited,
	Failed,
	Unknown,
	Unheard,
}

impl RingFire {
	/// Whether this fire leaves `RoutineAskUnfired` nothing to say of its
	/// asks: a session started, or their end was told (`RoutineAskUnheard`).
	/// One that only may have started (a timeout, a `5xx`) does not, or a
	/// routine that is down would go unsaid until the third such fire, about
	/// 90 minutes on; unless the marker had no answers then, since the ringer
	/// never fires that ask again.
	const fn settles(&self) -> bool {
		match self.outcome {
			RingOutcome::Fired | RingOutcome::Unheard => true,
			RingOutcome::Unknown => !self.answers,
			RingOutcome::Failed | RingOutcome::Unauthorized | RingOutcome::RateLimited => false,
		}
	}

	/// When the ringer may fire again after this one: the wait it keeps
	/// after a fire that did not start a session, or may not have, whatever
	/// ask it was for (`ringer::plan::retry_after`; change both together).
	/// None after one that started a session, which makes no ask wait.
	fn holds_until(&self) -> Option<chrono::DateTime<chrono::Utc>> {
		let seconds = match self.outcome {
			RingOutcome::Fired | RingOutcome::Unheard => return None,
			RingOutcome::Failed | RingOutcome::Unknown => 5 * 60,
			RingOutcome::Unauthorized => 30 * 60,
			RingOutcome::RateLimited => self.retry_after.map_or(0, i64::from).clamp(15 * 60, 60 * 60),
		};
		Some(self.at + chrono::Duration::seconds(seconds))
	}
}

/// `path` parsed, or `None` when it isn't there.
fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> std::io::Result<Option<T>> {
	match std::fs::read(path) {
		Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(std::io::Error::other),
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
		Err(err) => Err(err),
	}
}

/// How long the oldest due ask in the marker has waited, while the ringer was
/// free to fire it, with no session started for it, in seconds; 0 when none
/// waits (`RoutineAskUnfired`, RA1).
///
/// The ringer's other alerts each need a fire to have been tried; this one
/// sees a ringer that has run and now fires nothing (its units stopped, its
/// token or address missing, a crash before it keeps a fire), from the
/// marker `file_host` writes itself and the fires the ringer keeps
/// (`ringer/fires.json`). An ask is settled only by a fire known to have
/// started a session for it: one whose fire failed, or may have, still waits,
/// so a ringer that never tries it again is heard, and so is a routine that
/// is down.
///
/// An ask waits from its due, or from the end of the wait the ringer keeps
/// after a fire that failed or may have, if that is later: a fire it may not make yet is
/// not one it missed. A ringer that has stopped ([`RINGER_STOPPED`]) keeps no
/// wait, so its asks count from their due. The ringer's cap of 12 fires an
/// hour is no such wait: an ask it holds back is late, and no other alert
/// says so.
///
/// A ringer never enabled (no `ringer/alive.json`, which the ringer writes
/// every tick) counts no ask: until the owner sets its token and starts its
/// units, an ask waits quietly for the routine's own schedule.
///
/// # Errors
/// The ringer has ticked, and its tick, the marker or the fires can't be
/// read or parsed, or there is no marker, which `file_host` writes at every
/// start (`RoutineRingUnreadable`). No fires file is no fire.
pub fn unfired_seconds(dir: &std::path::Path, now: chrono::DateTime<chrono::Utc>) -> std::io::Result<f64> {
	let ringer = dir.join("ringer");
	let Some(alive) = read_json::<Alive>(&ringer.join("alive.json"))? else {
		return Ok(0.0);
	};
	let Some(marker) = read_json::<Ring>(&dir.join("ring"))? else {
		return Err(std::io::Error::other("the ringer runs and there is no ring marker"));
	};
	let kept = read_json::<RingFires>(&ringer.join("fires.json"))?.unwrap_or_default().fires;
	// An ask's end is kept as a fire and is none.
	let latest = kept.iter().filter(|fire| fire.outcome != RingOutcome::Unheard).max_by_key(|fire| fire.at);
	let held_until = latest.filter(|_| now - alive.at < RINGER_STOPPED).and_then(RingFire::holds_until);
	let settled = |stamp: &String| kept.iter().any(|fire| fire.settles() && fire.stamps.contains(stamp));
	let oldest = marker.asks.iter().filter(|ask| ask.due < now && !settled(&ask.stamp)).map(|ask| ask.due).min();
	let since = oldest.map(|due| held_until.map_or(due, |until| due.max(until)));
	#[allow(clippy::cast_precision_loss, reason = "milliseconds of a wait under 30 days are exact in f64")]
	Ok(since.map_or(0.0, |since| (now - since).num_milliseconds().max(0) as f64 / 1000.0))
}

/// Export [`unfired_seconds`] as `home_routine_ask_unfired_seconds`.
///
/// A gap (`NaN`) while the ringer's tick, the marker or the fires can't be
/// read, logged once when they turn unreadable, and held open at the
/// ringer's `read_ring` meanwhile (`RoutineRingUnreadable`).
pub fn record_unfired(last: &mut RingLast, read: &std::io::Result<f64>) {
	if let (Err(err), false) = (read, last.unfired_unreadable) {
		tracing::warn!(error = %err, "the ring marker or the ringer's fires can't be read: how long an ask waits is unknown");
	}
	last.unfired_unreadable = read.is_err();
	crate::failure::open(crate::failure::Step::RingerReadRing, usize::from(read.is_err()));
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
/// when it turns unreadable, held open at the ringer's `read_totals`
/// meanwhile (`RoutineRingUnreadable`).
pub fn record_ringer(last: &mut RingLast, read: &std::io::Result<RingCounts>) {
	if let (Err(err), false) = (read, last.unreadable) {
		tracing::warn!(error = %err, "the ringer's totals can't be read: they stay as last read");
	}
	last.unreadable = read.is_err();
	crate::failure::open(crate::failure::Step::RingerReadTotals, usize::from(read.is_err()));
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
	use super::{record_ringer, record_state, record_unfired, unfired_seconds, Last, RingCounts, RingLast};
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
				.filter(|(key, ..)| key.key().name() == "home_routine_ring_failures")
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

	fn at(minutes_ago: i64) -> chrono::DateTime<chrono::Utc> {
		use chrono::TimeZone as _;
		chrono::Utc.with_ymd_and_hms(2026, 12, 20, 18, 0, 0).unwrap() - chrono::Duration::minutes(minutes_ago)
	}

	/// The routine folder as home has it at 18:00: asks A, due 20 minutes
	/// ago, B, due 10 minutes ago, and one not yet due; the ringer's last
	/// tick `ticked` minutes ago; and its `fires`, (minutes ago, ask, outcome).
	fn routine(ticked: i64, fires: &[(i64, &str, &str)]) -> tempfile::TempDir {
		let dir = tempfile::tempdir().unwrap();
		std::fs::create_dir_all(dir.path().join("ringer")).unwrap();
		let asks =
			serde_json::json!([{ "stamp": "A", "due": at(20).to_rfc3339() }, { "stamp": "B", "due": at(10).to_rfc3339() }, { "stamp": "later", "due": at(-30).to_rfc3339() }]);
		let fires: Vec<serde_json::Value> = fires
			.iter()
			.map(|(ago, stamp, outcome)| serde_json::json!({ "at": at(*ago).to_rfc3339(), "stamps": [stamp], "outcome": outcome, "answers": true }))
			.collect();
		for (name, value) in [
			(
				"ring",
				serde_json::json!({ "schema": "server.routine-ring/1", "at": at(60).to_rfc3339(), "answers": true, "asks": asks }),
			),
			("ringer/alive.json", serde_json::json!({ "at": at(ticked).to_rfc3339() })),
			("ringer/fires.json", serde_json::json!({ "fires": fires })),
		] {
			std::fs::write(dir.path().join(name), value.to_string()).unwrap();
		}
		dir
	}

	/// The age `RoutineAskUnfired` reads, in whole minutes.
	#[allow(clippy::cast_possible_truncation, reason = "minutes of a wait")]
	fn waits(dir: &tempfile::TempDir) -> i64 {
		(unfired_seconds(dir.path(), at(0)).unwrap() / 60.0).round() as i64
	}

	/// `RoutineAskUnfired`'s age: the oldest due ask no session started for.
	#[test]
	fn an_ask_due_with_no_session_started_is_aged_from_its_due() {
		assert_eq!(waits(&routine(1, &[])), 20, "never fired: the oldest due, and one not yet due is no wait");
		assert_eq!(waits(&routine(1, &[(19, "A", "fired")])), 10, "a session started for A settles A alone");
		assert_eq!(waits(&routine(1, &[(19, "A", "fired"), (9, "B", "fired")])), 0);
		assert_eq!(waits(&routine(1, &[(9, "A", "unheard"), (8, "B", "fired")])), 0, "an unheard end was told already");
		let dir = routine(1, &[]);
		std::fs::remove_file(dir.path().join("ringer/fires.json")).unwrap();
		assert_eq!(waits(&dir), 20, "no fires file is no fire");
		std::fs::remove_file(dir.path().join("ringer/alive.json")).unwrap();
		assert_eq!(waits(&dir), 0, "a ringer never enabled is quiet, however many asks wait");
	}

	/// RA1's first gap: a fire kept lately no longer hides a ringer that
	/// stopped. An ask waits from the end of the wait a failed fire puts on a
	/// ringer that ticks, and from its due once the ringer has stopped.
	#[test]
	fn a_ringer_that_stops_after_a_fire_is_heard_and_its_own_waits_are_not() {
		assert_eq!(waits(&routine(9, &[(12, "A", "fired")])), 10, "stopped after a good fire: B waits, from its due");
		for (outcome, wait) in [("failed", 5), ("unauthorized", 30), ("rate_limited", 15)] {
			assert_eq!(waits(&routine(9, &[(4, "A", outcome)])), 20, "stopped after a {outcome} fire: A was never started");
			assert_eq!(waits(&routine(1, &[(wait, "A", outcome)])), 0, "ticking, within the wait after a {outcome} fire");
		}
		assert_eq!(waits(&routine(1, &[(12, "A", "failed")])), 7, "ticking, and never tried again when its wait ended");
		assert_eq!(waits(&routine(1, &[(19, "A", "unauthorized")])), 0);
		assert_eq!(waits(&routine(1, &[(4, "A", "unknown")])), 0, "one that may have started holds every ask for its 5 minutes");
		assert_eq!(
			waits(&routine(1, &[(15, "A", "unknown"), (9, "B", "fired")])),
			20,
			"and is no start: the routine may be down"
		);
		assert_eq!(
			waits(&routine(1, &[(30, "A", "failed"), (12, "A", "fired")])),
			10,
			"a fire that started a session ends the wait"
		);
		assert_eq!(
			waits(&routine(1, &[(4, "A", "failed"), (3, "C", "unheard")])),
			0,
			"an unheard end is no fire: the wait stands"
		);
		// Fired once, before the marker had answers: never fired again.
		let dir = routine(1, &[]);
		let once = serde_json::json!({ "fires": [{ "at": at(15).to_rfc3339(), "stamps": ["A", "B"], "outcome": "unknown", "answers": false }] });
		std::fs::write(dir.path().join("ringer/fires.json"), once.to_string()).unwrap();
		assert_eq!(waits(&dir), 0);
		// A 429's own Retry-After, up to an hour.
		let dir = routine(1, &[]);
		for (seconds, want) in [(60, 5), (1080, 2), (86_400, 0)] {
			let fires = serde_json::json!({ "fires": [{ "at": at(20).to_rfc3339(), "stamps": ["A"], "outcome": "rate_limited", "retry_after": seconds }] });
			std::fs::write(dir.path().join("ringer/fires.json"), fires.to_string()).unwrap();
			assert_eq!(waits(&dir), want, "Retry-After {seconds}");
		}
	}

	/// RA1's second gap: what can't be read is said, never 0 and never only
	/// a log line.
	#[test]
	fn an_unreadable_marker_fires_or_tick_is_an_error_held_open() {
		for (name, body) in [
			("ring", Some("{")),
			("ring", Some(r#"{"schema":"server.routine-ring/1"}"#)),
			("ring", None),
			("ringer/fires.json", Some("{")),
			("ringer/fires.json", Some(r#"{"fires":[{"at":"2026-12-20T17:00:00Z","stamps":[],"outcome":"new"}]}"#)),
			("ringer/alive.json", Some("{}")),
		] {
			let dir = routine(1, &[]);
			match body {
				Some(body) => std::fs::write(dir.path().join(name), body).unwrap(),
				None => std::fs::remove_file(dir.path().join(name)).unwrap(),
			}
			assert!(unfired_seconds(dir.path(), at(0)).is_err(), "{name}: {body:?}");
		}
		let said = |unfired: &std::io::Result<f64>, totals: &std::io::Result<RingCounts>| {
			let recorder = DebuggingRecorder::new();
			let snapshotter = recorder.snapshotter();
			let mut last = RingLast::default();
			metrics::with_local_recorder(&recorder, || {
				record_unfired(&mut last, unfired);
				record_ringer(&mut last, totals);
			});
			let mut said: Vec<(String, f64)> = snapshotter
				.snapshot()
				.into_vec()
				.into_iter()
				.filter(|(key, ..)| key.key().name() == "failures_open")
				.map(|(key, _, _, value)| {
					let DebugValue::Gauge(value) = value else { panic!("a gauge") };
					let step = key.key().labels().find(|label| label.key() == "step").unwrap();
					(step.value().to_owned(), value.into_inner())
				})
				.collect();
			said.sort_by(|a, b| a.0.cmp(&b.0));
			said
		};
		let garbled = || std::io::Error::other("garbled");
		let both = |ring, totals| vec![(String::from("read_ring"), ring), (String::from("read_totals"), totals)];
		assert_eq!(said(&Ok(0.0), &Ok(RingCounts::default())), both(0.0, 0.0));
		assert_eq!(said(&Err(garbled()), &Ok(RingCounts::default())), both(1.0, 0.0));
		assert_eq!(said(&Ok(0.0), &Err(garbled())), both(0.0, 1.0));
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
