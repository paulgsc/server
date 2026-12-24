//! A job that runs alone (S15, paulgsc/server#1280).
//!
//! The owner's rule (CLAUDE.md, "One job per file, one job per process"): a
//! process has one job, and `file_host`'s is serving. Every other job it held
//! leaves it, one at a time (the owner, 2026-11-29: "we are moving all, so
//! pick any first"). A job that has left is a case of [`Job`], run by
//! `file_host --job <name>` as its own compose service on file-host's own
//! image (`infra/compose/file_host.yml`), the way `file-host-migrate` runs
//! `--migrate`. Nothing else starts it: `start_polls` no longer names it, and
//! `every_job_is_one_compose_service_and_start_polls_starts_none` holds both.
//!
//! **What a job process is.** No listener for the API, no `AppState`, no
//! Redis or NATS: the database, for a job that needs it (the same file,
//! opened as file-host opens it, after `migrate::require_current` says its
//! schema is this build's), what
//! the job's own workers need ([`Intake`]), and an HTTP port that answers
//! only `GET /metrics` (Prometheus scrapes it as its own job) and
//! `GET /ready`, which the container's healthcheck reads through
//! `--health-check`, as file-host's does. `/ready` is 200 while every worker
//! the job started is running, and 503 naming the one that ended; a worker
//! that ends also ends the process, which compose starts again.
//!
//! **What may become a case.** A job that holds no in-process tie to
//! serving: `auth::DeletionLock` (docs/identity.md invariant 9) and the
//! lane's `Interactive` (LA1) both are, and #1280 says what each needs first.

use crate::{backup_watch, call_weeks, clips, game_feed, handlers::readiness::of_workers, routes::metrics::get_metrics, Config};
use axum::{
	http::{StatusCode, Uri},
	response::IntoResponse,
	Router,
};
use some_metrics::MetricsHandle;
use sqlx::SqlitePool;
use std::sync::Arc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Every job that runs alone. A move out of `file_host` adds a case, its
/// service in `infra/compose/file_host.yml`, and takes its start out of
/// `start_polls`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Job {
	/// What `paulgsc/testing` holds for the render worker: the call's weeks
	/// (`call_weeks`) and the clips' frames (`clips`), each read hourly and
	/// written to the folders the render worker reads. One job: they read one
	/// source with one client.
	RendersIntake,
	/// Whether the backup of home's database is still being taken
	/// (`backup_watch`, #1664): Litestream asked every minute. It opens no
	/// database.
	BackupWatch,
}

impl Job {
	/// Every case, for the compose check.
	pub const ALL: [Self; 2] = [Self::RendersIntake, Self::BackupWatch];

	/// Its name on the command line, `--job <name>`.
	#[must_use]
	pub const fn name(self) -> &'static str {
		match self {
			Self::RendersIntake => "renders-intake",
			Self::BackupWatch => "backup-watch",
		}
	}

	/// Its compose service.
	#[must_use]
	pub const fn service(self) -> &'static str {
		match self {
			Self::RendersIntake => "file-host-renders-intake",
			Self::BackupWatch => "file-host-backup-watch",
		}
	}

	/// Whether it opens the database, and so waits on the migrate step and
	/// refuses a schema behind its build.
	#[must_use]
	pub const fn opens_the_database(self) -> bool {
		match self {
			Self::RendersIntake => true,
			Self::BackupWatch => false,
		}
	}
}

/// The set of jobs this build can run, as home's release states it.
///
/// Home runs main's compose files with the release's images (RL11), so a
/// service that runs a job can meet an image from before the job, which
/// would refuse its command and roll the release back, as #1433's did over a
/// folder. The image provides `file-host-jobs=<this>`
/// (`infra/docker/Dockerfile.server`), the tree requires the number its
/// services need (`infra/compose/requires.txt`), and `envctl deploy` refuses
/// the pair until they agree. Raise it with every new [`Job`].
///
/// 2 (#1664): `backup-watch`, beside `renders-intake`.
pub const JOBS_EPOCH: u32 = 2;

/// What the renders intake's workers share: the database, the one client
/// that reads `paulgsc/testing`, and the token that stops them.
#[derive(Clone)]
pub struct Intake {
	pub db: SqlitePool,
	pub fetch: game_feed::pass::ReqwestFetch,
	pub cancel: CancellationToken,
}

/// A worker a job started, by the name `/ready` says it by.
struct Worker {
	name: &'static str,
	handle: JoinHandle<()>,
}

/// Start `job`'s workers, opening the database for one that needs it.
///
/// # Errors
/// A database behind this build, one that does not open, or a worker's
/// context that does not build.
async fn start(job: Job, config: &Config, cancel: CancellationToken) -> anyhow::Result<Vec<Worker>> {
	match job {
		Job::BackupWatch => Ok(vec![Worker {
			name: "backup-watch",
			handle: backup_watch::start(crate::db::connect_options(&config.database_url)?.get_filename().to_path_buf(), cancel),
		}]),
		Job::RendersIntake => {
			crate::migrate::require_current(&config.database_url, &crate::schema::MIGRATOR)
				.await
				.map_err(|refused| anyhow::Error::msg([job.name(), ": ", &refused.to_string()].concat()))?;
			let intake = Intake {
				db: sqlx::sqlite::SqlitePoolOptions::new()
					.max_connections(JOB_POOL_CONNECTIONS)
					.connect_with(crate::db::connect_options(&config.database_url)?)
					.await?,
				fetch: call_weeks::CallWeeksContext::new()?.fetch,
				cancel,
			};
			Ok(vec![
				Worker {
					name: "call-weeks",
					handle: call_weeks::start(&intake),
				},
				Worker {
					name: "clips",
					handle: clips::start(&intake),
				},
			])
		}
	}
}

/// `/ready`'s answer, file-host's own shape (`handlers::readiness`), so
/// `--health-check` reads it: 200 while every worker runs, else 503 naming
/// those that ended.
fn ready(workers: &[Worker]) -> impl IntoResponse {
	let running: Vec<(&'static str, bool)> = workers.iter().map(|worker| (worker.name, !worker.handle.is_finished())).collect();
	of_workers(&running)
}

/// Run `job` until the container is stopped.
///
/// # Errors
/// A database behind this build, one that does not open, a worker's context
/// that does not build, or a port that does not bind.
pub async fn run(job: Job, config: &Config, metrics: MetricsHandle, crash_note: &std::path::Path) -> anyhow::Result<()> {
	let _otel = crate::metrics::OtelGuard::new(&config.otel, &config.log.rust_log)?;
	let cancel = CancellationToken::new();
	let workers = Arc::new(start(job, config, cancel.clone()).await?);
	tracing::info!(job = job.name(), workers = workers.len(), "job started");

	let answer = Arc::clone(&workers);
	let app: Router = get_metrics(metrics).fallback(move |uri: Uri| {
		let workers = Arc::clone(&answer);
		async move {
			if uri.path() == "/ready" {
				ready(&workers).into_response()
			} else {
				StatusCode::NOT_FOUND.into_response()
			}
		}
	});
	let listener = tokio::net::TcpListener::bind((crate::listen::BIND, crate::listen::PORT)).await?;
	// Told once it can be scraped, as `main` does.
	crate::crash_note::tell(crash_note);
	let stop = cancel.clone();
	let watched = Arc::clone(&workers);
	// The process ends when the container is stopped, or when a worker ends
	// on its own: a job whose worker died is not this job any more, and its
	// `/metrics` would go on answering, so `up` would never say so. Exiting
	// lets compose's `restart: unless-stopped` start it again, and the gap in
	// its scrape is what `RendersIntakeDown` reads.
	let ended: Arc<tokio::sync::Mutex<Option<&'static str>>> = Arc::default();
	let said = Arc::clone(&ended);
	axum::serve(listener, app)
		.with_graceful_shutdown(async move {
			tokio::select! {
				() = some_shutdown::shutdown_signal() => {}
				name = first_to_end(&watched) => {
					tracing::error!(job = job.name(), worker = name, "a worker ended on its own; the job stops so it is started again");
					*said.lock().await = Some(name);
				}
			}
			stop.cancel();
		})
		.await?;
	let ended = *ended.lock().await;
	if let Some(name) = ended {
		return Err(anyhow::Error::msg([job.name(), ": its ", name, " worker ended"].concat()));
	}
	tracing::info!(job = job.name(), "job stopped");
	Ok(())
}

/// How often a job looks whether each of its workers still runs.
const WATCH_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// The name of the first of `workers` to end, once one has.
async fn first_to_end(workers: &[Worker]) -> &'static str {
	loop {
		if let Some(worker) = workers.iter().find(|worker| worker.handle.is_finished()) {
			return worker.name;
		}
		tokio::time::sleep(WATCH_EVERY).await;
	}
}

/// A job's pool: its workers run one pass at a time each, so a few
/// connections are all it uses, and it leaves file-host's its own.
const JOB_POOL_CONNECTIONS: u32 = 4;

#[cfg(test)]
mod tests {
	use super::Job;

	/// S15's guard: a job that runs alone is one compose service whose
	/// command names it, on file-host's image, and `start_polls` starts none
	/// of its workers.
	#[test]
	fn every_job_is_one_compose_service_and_start_polls_starts_none() {
		let compose = include_str!("../../../../infra/compose/file_host.yml");
		// Each top-level service, as its name and its own lines: a service
		// starts at a two-space `name:` line under `services:`.
		let mut services: Vec<(&str, Vec<&str>)> = Vec::new();
		for line in compose.lines() {
			if let Some(name) = line.strip_prefix("  ").and_then(|rest| rest.strip_suffix(':')).filter(|name| !name.starts_with([' ', '#'])) {
				services.push((name, Vec::new()));
			} else if let Some((_, lines)) = services.last_mut() {
				lines.push(line.trim());
			}
		}
		for job in Job::ALL {
			let command = ["command: ['--job', '", job.name(), "']"].concat();
			let running: Vec<&str> = services.iter().filter(|(_, lines)| lines.contains(&command.as_str())).map(|(name, _)| *name).collect();
			assert_eq!(running, [job.service()], "{} runs as exactly one service, {}", job.name(), job.service());
			let (_, lines) = services.iter().find(|(name, _)| *name == job.service()).unwrap();
			let image = lines.iter().find_map(|line| line.strip_prefix("image: ")).unwrap();
			assert!(
				image.starts_with("${IMAGE_FILE_HOST_"),
				"{} runs file-host's image, set per service by release.json: {image}",
				job.service()
			);
			if !job.opens_the_database() {
				assert!(
					lines
						.iter()
						.filter(|line| line.starts_with("- ") && line.contains(":/app/dbs"))
						.all(|line| line.ends_with(":ro")),
					"{} opens no database, so it may write none",
					job.service()
				);
				continue;
			}
			let migrate = lines.iter().position(|line| *line == "file-host-migrate:");
			assert!(
				migrate.is_some_and(|at| lines.get(at + 1) == Some(&"condition: service_completed_successfully")),
				"{} starts only once file-host-migrate has completed, so it never reads a schema behind its build",
				job.service()
			);
		}

		// The tree requires an image that runs every job its services name.
		let requires = include_str!("../../../../infra/compose/requires.txt");
		assert!(
			requires.lines().any(|line| line == ["file-host-jobs=", &super::JOBS_EPOCH.to_string()].concat()),
			"infra/compose/requires.txt"
		);
		assert_eq!(usize::try_from(super::JOBS_EPOCH).unwrap(), Job::ALL.len(), "raised with every new job");

		let lib = include_str!("lib.rs");
		let start_polls = &lib[lib.find("pub async fn start_polls").unwrap()..];
		let start_polls = &start_polls[..start_polls.find("\n}\n").unwrap()];
		for moved in ["call_weeks::start(", "clips::start("] {
			assert!(!start_polls.contains(moved), "start_polls no longer starts {moved}: it runs as its own job");
		}
	}
}
