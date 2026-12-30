//! Gauges that must not be sampled from the request or scrape path — see
//! #227 (C2) and #228 (C3).
//!
//! `WebSocketFsm::connection_gauges` awaits every connection actor to answer
//! `live`/`subscribed`, which is fine on a periodic sweep and not fine on
//! every `/metrics` scrape at scale (#227's own task list says so). The
//! SQLite pool gauges are cheap synchronous reads, but sampling them here
//! too keeps this one place responsible for every gauge that isn't updated
//! from its own mutation site, rather than growing a second spawned loop
//! for a handful of `gauge!` calls that cost nothing extra to batch in.

use crate::rate_limiter::HttpLimiter;
use crate::websocket::connection::instrument;
use crate::AppState;
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, info};

/// Spawn the periodic gauge refresh, cancelled through the shared token.
/// Unconditional — unlike the nudge waker, there is no configuration under
/// which these gauges shouldn't run.
///
/// `rate_limiter` rides this same cadence for two reasons: its state gauges
/// (#215/#230) are cheap atomic reads batched in with everything else here,
/// same as the `SQLite` pool's, and its idle-bucket eviction (#231) is
/// exactly the kind of "not on the request or scrape path" work this sweep
/// already exists for.
///
/// `dependency_up` rides it too (AS19, #565): `/ready` sets it only when
/// asked, and an alert (`DatabaseBehindBuild`, `infra/prometheus/rules/home.yml`)
/// must not depend on something outside this process asking. Each check is
/// bounded by `/ready`'s own 2 s timeout, so a hung dependency delays one
/// tick by at most that, not the sweep.
pub fn spawn(state: AppState, rate_limiter: Arc<HttpLimiter>, freshness: Duration, interval: Duration) {
	let cancel = state.core.cancel_token.clone();

	// `/compat`'s results at 0 and this build's epochs, before the first
	// sweep reads the deploy's state (`metrics::deploy`).
	crate::metrics::deploy::register_all();

	tokio::spawn(async move {
		info!(interval_secs = interval.as_secs(), "operational gauge refresh started");
		let mut tick = tokio::time::interval(interval);
		// What the deploy's gauges last read (`metrics::deploy::Last`).
		let mut deploy_last = crate::metrics::deploy::Last::default();
		// What the ringer's gauges last read (`metrics::deploy::RingLast`).
		let mut ring_last = crate::metrics::deploy::RingLast::default();

		loop {
			tokio::select! {
				() = cancel.cancelled() => {
					info!("operational gauge refresh cancelled");
					return;
				}
				_ = tick.tick() => {
					let snapshot = state.realtime.ws.connection_gauges(freshness).await;
					instrument::set_presence_gauges(snapshot.connected, snapshot.live, snapshot.subscribed);
					instrument::set_guard_occupancy(state.core.connection_guard.active_global());
					crate::metrics::pool::record(&state.core.shared_db);
					crate::storage::refresh_footprint(&state.core.shared_db).await;
					crate::handlers::readiness::refresh_gauges(&state).await;
					// Phones holding something home should have by now (some-ui#4582).
					crate::metrics::phone::refresh(&state.core.shared_db, chrono::Utc::now().timestamp()).await;
					// Home's on-demand deploy (`metrics::deploy`): two small files.
					let folder = std::path::Path::new(crate::deploy::FOLDER);
					crate::metrics::deploy::record_state(
						&mut deploy_last,
						&crate::deploy::read_recorded(folder),
						&crate::deploy::marker_since(folder),
						chrono::Utc::now().timestamp(),
					);
					// The ringer's failure totals (server#1584): one small file.
					crate::metrics::deploy::record_ringer(
						&mut ring_last,
						&crate::metrics::deploy::read_ringer(std::path::Path::new(crate::metrics::deploy::RINGER_STATE)),
					);
					crate::metrics::deploy::record_unfired(
						&mut ring_last,
						&crate::metrics::deploy::unfired_seconds(std::path::Path::new(crate::metrics::deploy::ROUTINE_DIR), chrono::Utc::now()),
					);

					// Both only read the limiter's state (eviction drops only
					// clients whose bucket is full, which decide the same either
					// way), so this sweep cannot change a decision.
					let evicted = rate_limiter.evict_full();
					if evicted > 0 {
						debug!(evicted, "forgot rate limiter clients back at full allowance");
					}
					let limiter = rate_limiter.snapshot();
					crate::metrics::rate_limit::record_state(limiter.average_available, limiter.tracked);
				}
			}
		}
	});
}
