// These modules live in the library crate (`src/lib.rs`) and are used from
// there rather than re-declared here. Declaring `mod routes;` compiled a second
// copy of the whole tree into this binary, which meant anything the binary did
// not happen to call — the route inventory, for one — tripped `dead_code` under
// `-D warnings` despite being used by the library's other consumers.
use anyhow::Result;
use axum::{extract::Request as AxumRequest, http::StatusCode, middleware::from_fn, middleware::from_fn_with_state, middleware::Next, response::Response, Router};
use file_host::metrics::http::{track_http_metrics, unmatched, HTTP_DURATION_BUCKETS, HTTP_DURATION_METRIC};
use file_host::metrics::refusals;
use file_host::rate_limiter::{rate_limit_middleware, HttpLimiter};
use file_host::routes::{inventory, metrics::get_metrics};
use file_host::trace::RouteSpan;
use file_host::{admission, nudge, perform_health_check, AppState, Config, API_V1_BASE_PATH};
use some_services::rate_limiter::MonotonicClock;
use sqlx::sqlite::SqlitePoolOptions;
use std::{net::SocketAddr, sync::Arc};
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;
use tower::ServiceBuilder;
use tower_http::{add_extension::AddExtensionLayer, limit::RequestBodyLimitLayer, trace::TraceLayer};

/// The largest request body any route takes, in bytes: 10 MiB. A voice
/// note is at most 1 MiB (`voice_repo::NOTE_CEILING`). A source constant
/// (#617), as `MAX_REQUEST_SIZE_MB` was by default.
const MAX_REQUEST_BYTES: usize = 10 * 1024 * 1024;

/// `RequestBodyLimitLayer` answers an over-limit request directly — a `413`
/// built inside the layer itself, never routed through `admission`'s errors
/// (see #223/F3). This wraps it from the outside instead, watching for that
/// status on the way back out. Placed as the first layer inside
/// `ServiceBuilder`'s chain so it sees everything `RequestBodyLimitLayer`
/// (and everything beneath it) produces.
async fn track_body_limit_refusals(req: AxumRequest, next: Next) -> Response {
	let response = next.run(req).await;
	if response.status() == StatusCode::PAYLOAD_TOO_LARGE {
		tracing::warn!("Request body exceeded the configured limit");
		refusals::record_http("body_limit");
	}
	response
}

/// The counters whose alerts fire on any increase, each series at 0 from the
/// start: a counter the `metrics` facade has never incremented does not
/// exist, and `increase()` never sees a series' first sample.
fn register_zero_series() {
	// So "never refused" reads as zero rather than as a missing family; see
	// `refusals::register_all`.
	file_host::metrics::refusals::register_all();
	// So a failure's first count after boot is an increase HomeFailures sees
	// (#1189).
	file_host::failure::register_all();
}

/// `file_host --migrate`: `file_host::migrate::bring_current` on the
/// database, each line of what it did said on stdout as `migrate: …` (the
/// deploy's log reads them), and a refusal returned as the process's error.
/// Home's `file-host-migrate` step, which compose runs before `file-host`.
async fn migrate_step(config: &Config) -> Result<()> {
	use file_host::migrate::{bring_current, Backup, Options, DEFAULT_KEEP_BACKUPS, REPLICA_WITHIN};
	use std::io::Write as _;

	let backup = match (&config.replica_socket, &config.replica_dir, config.backup_copy) {
		(Some(socket), Some(replica), false) => Backup::Replica {
			socket: socket.clone(),
			replica: replica.clone(),
			within: REPLICA_WITHIN,
		},
		(None, None, true) => Backup::Copy { dir: None },
		_ => anyhow::bail!("migrate: name its backup: --replica-socket <Litestream's control socket> with --replica-dir <its replica> (home's), or --backup-copy for a database no replicator watches"),
	};
	let options = Options {
		database_url: config.database_url.clone(),
		backup,
		keep: usize::from(DEFAULT_KEEP_BACKUPS),
		init: config.init_database,
	};
	let result = bring_current(&options, &file_host::schema::MIGRATOR).await;
	let mut out = std::io::stdout().lock();
	// A refusal is said on stdout too, after `migrate: started`, so the
	// deploy reads one stream in order (`envctl deploy`'s `backup_from`):
	// the process's own error goes to stderr, which docker's log keeps apart.
	let outcome = match result {
		Ok(outcome) => outcome,
		Err(refused) => {
			writeln!(out, "migrate: refused: {refused}")?;
			// The one refusal a later run passes by waiting exits with its own
			// status, which the deploy reads (#1301); the rest exit 1.
			if matches!(refused, file_host::migrate::Refused::NotSealed { .. }) {
				out.flush()?;
				std::process::exit(file_host::migrate::EXIT_NOT_SEALED);
			}
			anyhow::bail!("migrate: {refused}");
		}
	};
	for line in outcome.lines() {
		writeln!(out, "migrate: {line}")?;
	}
	Ok(())
}

/// What this process was started to do instead of serving, then exit.
async fn run_once(config: &Config) -> Result<()> {
	if config.migrate {
		migrate_step(config).await
	} else if let Some(approved) = &config.game_feed_prune {
		prune(config, approved).await
	} else {
		prune_plan(config).await
	}
}

/// `file_host --game-feed-prune "<code>"`: let go of the one list the owner said
/// yes to. An error if it was refused, stopped or not compared, or anything
/// reads otherwise.
async fn prune(config: &Config, approved: &str) -> Result<()> {
	use std::io::Write as _;
	let done = file_host::prune(&config.database_url, approved).await;
	let done = done.map_err(|refused| anyhow::Error::new(refused).context("refused: nothing was deleted"))?;
	write!(std::io::stdout(), "{done}")?;
	done.whole().map_err(anyhow::Error::msg)
}

/// `file_host --game-feed-prune-plan`: what a prune of the saved ESPN answers
/// would let go, on stdout. Read-only; an error if any game or
/// bite reads differently without it, since then nothing may be deleted.
async fn prune_plan(config: &Config) -> Result<()> {
	use std::io::Write as _;
	let plan = file_host::prune_plan(&config.database_url, chrono::Utc::now()).await?;
	write!(std::io::stdout(), "{plan}")?;
	anyhow::ensure!(
		plan.holds(),
		"home holds no bite, or something would read differently or is not kept yet: nothing may be deleted"
	);
	Ok(())
}

/// What is said before `Config` is parsed.
///
/// `file_host --contract-epoch` prints the contract epoch this build serves,
/// and exits. Home's deploy reads a pulled image's with `docker run …
/// file_host --contract-epoch` before it starts it (`envctl deploy`), with
/// no configuration at all, so this answers before `Config` is parsed
/// (`file_host::contract`), and exits before anything has started.
///
/// A `--migrate` run says `migrate: started` first, before anything can
/// refuse it, a configuration that does not parse included: the deploy
/// reads the step's log, which keeps every run's lines, from the last
/// `migrate: started` on (`envctl deploy`'s `backup_from`), so a run that
/// dies saying nothing else still ends an earlier run's backup.
fn answer_before_config() -> std::io::Result<()> {
	use std::io::Write as _;
	if std::env::args().skip(1).eq(["--contract-epoch"]) {
		writeln!(std::io::stdout(), "{}", file_host::contract::CONTRACT_EPOCH)?;
		std::process::exit(0);
	}
	if std::env::args().skip(1).any(|arg| arg == "--migrate" || arg.starts_with("--migrate=")) {
		writeln!(std::io::stdout(), "migrate: started")?;
	}
	Ok(())
}

/// The HTTP rate limiter, its capacity and series recorded.
///
/// #215 (A1/A2): capacity is `config.rate_limit` — documented as requests
/// per minute — never `max_request_size`, which is megabytes of payload
/// and was only ever the rate limiter's capacity by coincidence of both
/// living on the same `Config` struct. Partitioned per client (keyed like
/// `ConnectionGuard`'s WS admission) so one client's burst can't deny
/// every other client; see `some_services::rate_limiter` for both fixes.
/// GCRA per client since the rewrite: see `some_services::rate_limiter` for
/// why the token bucket it replaces refused clients under their limit. A
/// limit of 0 would refuse everything, which is no configuration anyone
/// means, so it stops the start instead of serving 429s.
fn http_limiter(config: &Config) -> Result<Arc<HttpLimiter>> {
	let quota = file_host::rate_limiter::quota(config.rate_limit).ok_or_else(|| anyhow::anyhow!("RATE_LIMIT must be at least 1 request a minute"))?;
	file_host::metrics::rate_limit::record_capacity(config.rate_limit);
	file_host::metrics::rate_limit::register_all();
	Ok(Arc::new(HttpLimiter::new(quota, MonotonicClock::new())))
}

/// The versioned and unversioned halves of what `main` serves.
fn served_routes(config: &Config, rate_limiter: &Arc<HttpLimiter>) -> (Router<file_host::AppState>, Router<file_host::AppState>) {
	// Every route module comes from `inventory::modules`, the same list
	// `dump-routes` reads, so what is served here and what the client's
	// snapshot says is served cannot differ. See `routes::table`. The limiter
	// goes inside each versioned module's CORS, so a 429 still carries that
	// module's CORS headers (and exposes `Retry-After`): outside them, a
	// browser reads the refusal as a network error and cannot back off.
	//
	// AD4's admission goes inside each module's CORS too, for the same
	// reason, and inside the limiter, so a client over its limit is told 429
	// without taking a slot. Every module's clone of `admission` shares one
	// concurrency count (`file_host::admission`).
	let admission = admission::Admission::new(admission::MAX_CONCURRENT_REQUESTS, admission::ANSWER_WITHIN);
	inventory::routers(
		config,
		|router| admission.bound(router).layer(from_fn_with_state(Arc::clone(rate_limiter), rate_limit_middleware)),
		|module, router| if admission::exempt(module) { router } else { admission.bound(router) },
	)
}

/// The global `metrics` recorder, with the request-duration and outbound
/// buckets `main` explains, and the handle that renders its scrape.
fn install_metrics() -> Result<some_metrics::MetricsHandle> {
	let metrics_builder = some_metrics::PrometheusBuilder::new()
		.set_buckets_for_metric(some_metrics::Matcher::Full(HTTP_DURATION_METRIC.to_string()), HTTP_DURATION_BUCKETS)?
		.set_buckets_for_metric(some_metrics::Matcher::Full(outbound::DURATION_METRIC.to_string()), outbound::DURATION_BUCKETS)?;
	Ok(some_metrics::install_with(metrics_builder)?)
}

// Worker threads are a source constant (#617), not tokio's own
// TOKIO_WORKER_THREADS: compose gave it 4, so 4 it is, whatever the
// container's CPU cap.
#[tokio::main(worker_threads = 4)]
async fn main() -> Result<()> {
	// Its whole environment is what it was started with: compose's env_file
	// for the container, or `make dev`'s decrypted deploy/dev/ file. No
	// `.env` is read (#614): every value lives encrypted (#613).
	answer_before_config()?;
	let (config, held): (Config, _) = app_config::schema::parse_then_hold(&file_host::RULES);

	// Before the rules: a health check is a separate process, run by the
	// container's healthcheck, that inherits no flags the server got.
	if config.health_check {
		return perform_health_check(&config).await;
	}
	held.unwrap_or_else(|err| err.exit());

	// The migrate step is its own process (`file-host-migrate`), which
	// compose runs to completion before it starts the server.
	if config.migrate || config.game_feed_prune_plan || config.game_feed_prune.is_some() {
		return run_once(&config).await;
	}

	// Installs the global `metrics` recorder — see #139 (P1). Every
	// `counter!`/`histogram!` call anywhere in this process, direct or via
	// `crate::metrics::instruments`, writes through this recorder from here
	// on; the handle below is what turns its state into a scrape payload.
	//
	// `install_with` rather than `install`: the request-duration histogram
	// (#213/F2) needs a bucket above `admission::ANSWER_WITHIN`'s 8 s, and the
	// exporter's default buckets top out at 10s — see
	// `metrics::http::HTTP_DURATION_BUCKETS`'s own doc comment.
	// And `outbound`'s, whose callers time out at up to 30 s (`outbound::DURATION_BUCKETS`).
	let metrics_handle = install_metrics()?;

	// #213 (F4): which build the dashboard is describing, stamped once at
	// startup so a restart shows as a discontinuity rather than an inference
	// from a gap in an unrelated series.
	file_host::metrics::build_info::record();
	// Before a job hands off too: its failures page from their first count.
	register_zero_series();

	// A panic from here on leaves a note, which this process's next start
	// tells once (#1186): the job's own, or serving's.
	let crash_note = file_host::crash_note::path(&config.database_url, config.job.map_or("serving", file_host::job::Job::name))?;
	file_host::crash_note::on_panic(crash_note.clone());

	// A job that runs alone (`file_host::job`, S15 #1280) is its own
	// process: none of what follows, which is serving's, is built for it.
	if let Some(job) = config.job {
		return file_host::job::run(job, &config, metrics_handle, &crash_note).await;
	}
	file_host::metrics::stage::record_started();

	// #227 (C2): the configured ceiling `ws_connection_guard_occupancy` is
	// measured against, stamped once for the same reason build info is —
	// fixed for the process's life, so no reason to recompute it every tick.
	file_host::websocket::connection::instrument::set_guard_capacity(ws_conn_manager::MAX_GLOBAL);

	// The server never migrates and never copies the database: its migrate
	// step (`file_host --migrate`, compose's `file-host-migrate`) has done
	// that before this start. This only reads that it did, before anything
	// opens the database, so no start serves a schema behind its build: a
	// database that is missing, never migrated, drifted or behind ends the
	// process, naming the step. One ahead of it, after a rollback, is served
	// (`schema`). Said on stderr, not through tracing: the subscriber is not
	// installed until `AppState::build`, below.
	file_host::migrate::require_current(&config.database_url, &file_host::schema::MIGRATOR)
		.await
		.map_err(|refused| anyhow::anyhow!("start: {refused}"))?;

	let config = Arc::new(config);
	let connection_options = file_host::db::connect_options(&config.database_url)?.create_if_missing(true);

	// The acquire is bounded, so a request with no connection free is
	// answered busy rather than kept waiting (AD4, `file_host::admission`).
	let pool = SqlitePoolOptions::new()
		.max_connections(admission::POOL_CONNECTIONS)
		.acquire_timeout(admission::POOL_ACQUIRE_TIMEOUT)
		.connect_with(connection_options)
		.await?;
	let shutdown_token = CancellationToken::new();

	let app_state = AppState::build(config.clone(), pool, shutdown_token.clone()).await?;

	let rate_limiter = http_limiter(&config)?;

	let (versioned_routes, unversioned_routes) = served_routes(&config, &rate_limiter);

	let app = Router::new()
		.nest(API_V1_BASE_PATH, versioned_routes)
		.merge(unversioned_routes)
		// Outside the inventory on purpose: a scrape target built on its own
		// state in `some_metrics`, not a route the client calls.
		.merge(get_metrics(metrics_handle))
		.with_state(app_state.clone());

	// #213 (F2): applied to the fully merged router so `MatchedPath` covers
	// `/health`, `/ready`, `/metrics` and `/ws` alongside the versioned
	// surface, not just `/api/v1/*`. `.layer(...)` only runs for requests
	// axum's router actually matched; `.fallback(unmatched)` is the
	// complementary path for everything else, recorded with a fixed
	// `route="unmatched"` label so an unbounded set of garbage paths can
	// never grow this metric's cardinality.
	let app = app.layer(from_fn(track_http_metrics)).fallback(unmatched);

	let app = app.layer(
		ServiceBuilder::new()
			// `RouteSpan`, not the default span: that one records the whole URI, query
			// string included (docs/identity.md, invariant 13).
			.layer(TraceLayer::new_for_http().make_span_with(RouteSpan))
			.layer(RequestBodyLimitLayer::new(MAX_REQUEST_BYTES))
			.layer(AddExtensionLayer::new(config.clone()))
			// Read by `net::Peer`: which peers' `X-Forwarded-For` names the client.
			.layer(AddExtensionLayer::new(file_host::net::TrustedProxies::from_config(&config.trusted_proxies))),
	);

	// #223 (F3): outermost, so it wraps `RequestBodyLimitLayer` above (and
	// everything else) from the outside — see `track_body_limit_refusals`'s
	// own doc comment for why that layer's own rejection can't be caught via
	// `admission`'s errors. `axum::middleware::from_fn` doesn't compose
	// cleanly with `HandleErrorLayer` from inside the same `ServiceBuilder`
	// chain (ambiguous `Service` inference), hence applying it as a separate
	// `Router::layer` call rather than folding it into the chain above.
	let app = app.layer(from_fn(track_body_limit_refusals));

	// Only starts when the deployment asked for it *and* has a usable VAPID
	// identity — `AppState::build` has already refused to boot if those two
	// disagree, so reaching here with `nudge_enabled` and no context is
	// impossible rather than merely unlikely.
	//
	// Not a scheduler. The waker runs `WHERE eligible_at <= now` — an index
	// probe over instants the arithmetic already solved — so this interval is
	// the resolution at which decided work is picked up, not a cadence at which
	// anything is decided. See `nudge::waker`.
	if app_state.nudge.is_some() && config.nudge_enabled {
		// One-time reconciliation: a subscription recorded before #278 landed
		// has no reason to be re-sent, so without this pass it would never
		// reach `engagement_gate` at all. See `observe::backfill_first_contact`.
		match nudge::observe::backfill_first_contact(&app_state.core.shared_db).await {
			Ok(seeded) => tracing::info!(seeded, "first-contact backfill complete"),
			Err(err) => tracing::error!(error = %err, "first-contact backfill failed; existing subscribers may stay ungated until next boot"),
		}
		nudge::waker::spawn(&app_state, nudge::WAKER_INTERVAL);
		file_host::metrics::waker::record_enabled(true);
	} else {
		file_host::metrics::waker::record_enabled(false);
		tracing::info!("engagement waker is not running; /api/v1/push and /api/v1/signals still work");
	}

	// The polls, unlike the waker: the mailbox, the transcriber and the game
	// feed. See `file_host::start_polls`.
	file_host::start_polls(&app_state).await;

	file_host::storage::spawn(&app_state);

	// #227 (C2) / #228 (C3): `connected`/`live`/`subscribed`, guard
	// occupancy, and SQLite pool gauges — unconditional, unlike the nudge
	// waker above, since none of them depend on optional configuration.
	// `file_host::websocket::STALE_TIMEOUT` is the same "recently heard
	// from" window the WS message loop already uses for its own stale
	// check, so `live` here and the connections it actually closes agree on
	// what "recent" means.
	file_host::metrics::periodic::spawn(app_state.clone(), rate_limiter, file_host::websocket::STALE_TIMEOUT, Duration::from_secs(10));

	// `_port_file` is held to the end of `main`: dropping it removes the file,
	// so a reader never finds the port of a server that has stopped.
	let (listener, _port_file) = file_host::listen::from_config(&config).await?;
	// The last run's panic, if it ended in one: told only now, since a start
	// that ends before it serves would take the count with it.
	file_host::crash_note::tell(&crash_note);

	let shutdown_signal = some_shutdown::shutdown_signal();
	let signal_shutdown_token = shutdown_token.clone();
	tokio::spawn(async move {
		shutdown_signal.await;
		signal_shutdown_token.cancel();
	});

	// Run server with graceful shutdown
	let server_token = shutdown_token.clone();
	let server = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(async move {
		server_token.cancelled().await;
	});

	server.await?;
	tracing::info!("Server stopped");

	// Shutdown with timeout to prevent hanging forever
	tracing::info!("Starting cleanup...");

	let cleanup = async {
		shutdown_token.cancel();

		// Give tasks time to observe cancellation and run Drop cleanup
		tokio::time::sleep(Duration::from_millis(200)).await;

		app_state.core.shared_db.close().await;
		tracing::info!("Database closed");
		app_state.realtime.transport.client().flush().await.ok();
		tracing::info!("Nats channel closed");
		app_state.realtime.ws.shutdown().await;
		tracing::info!("All WebSocket connections cleanup up");

		// Take ownership of OtelGuard for shutdown
		if let Some(guard) = app_state.core.otel_guard.lock().unwrap().take() {
			if let Err(e) = guard.shutdown().await {
				tracing::error!("Failed to shutdown OpenTelemetry: {}", e);
			}
			tracing::info!("OpenTelemetry shutdown");
		}
	};

	// Add a timeout to prevent infinite hang
	match tokio::time::timeout(Duration::from_secs(5), cleanup).await {
		Ok(_) => tracing::info!("Graceful shutdown completed"),
		Err(_) => {
			tracing::error!("Shutdown timeout - forcing exit");
		}
	}

	tracing::info!("Shutdown complete");
	Ok(())
}
