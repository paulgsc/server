//! Home keeps every week of the weekly call (paulgsc/some-ui#2635, ST36's
//! second slice).
//!
//! The weekly routine writes each week's call to `paulgsc/testing`, under
//! `call/<from>.json`, and lists the weeks it keeps in `call/index.json`. That
//! repository keeps only the last few (the index's `keep`), so the owner
//! decided on 2026-11-06 that home keeps every one: this worker reads the
//! index on a timer and stores each week home does not hold yet, in
//! `call_week` (`call_week_repo`). The mailbox pass then lists every week home
//! holds in its `call` index (`mailbox::index::call`), and the routine lets a
//! week leave the repository only once that index lists it.
//!
//! **Why this is a poll.** GitHub tells home nothing, and home makes only
//! outbound requests. A week is written once a week, so the worker reads the
//! index every [`INTERVAL`], an hour, and an idle pass is that one request;
//! a held week still waiting for its video adds one request a pass, to see
//! whether it was re-stamped ([`pass`]).
//! The mailbox's note of a new week (MBP, paulgsc/some-ui#2142) can make it
//! immediate later.
//!
//! It reads one public folder, `paulgsc/testing`'s `call/` on `main`,
//! without a token, and writes two tables, `call_week` and
//! `call_week_revision`, append-only: a week is kept as first served, and a
//! newer revision of it is appended only while no part of the week has a
//! video (paulgsc/server#879; [`pass`]'s module doc has the rest). It also
//! writes each week it holds to [`RENDER_FOLDER`] for home's render worker,
//! which records and renders the call from it (`infra/compose/call-render.yml`):
//! its first revision, never rewritten, and a newer one beside it as
//! `<from>.next`, which the worker alone takes in (C380).
//!
//! **What it says.** Each pass's start and whether it failed (CW2), and each
//! minute what the render worker has made of the weeks held ([`render`],
//! CW5): the CALL dashboard and the `CallWeeks*` and `CallRender*` alerts in
//! `infra/prometheus/rules/home.yml`, which reach the owner on Slack.
//!
//! **When the render may run.** [`lane`] decides every five seconds whether
//! home's batch class may run, must pause or must stop (L4b, #708), writes
//! the decision where the render worker reads it, and says it on the CALL
//! dashboard and in the `Lane*` alerts.

pub mod lane;
pub mod pass;
pub mod render;

use std::time::Duration;
use tracing::{error, info, warn};

/// How often home reads the index: a week arrives once a week.
pub const INTERVAL: Duration = Duration::from_secs(3600);

/// A pass that went wrong is tried again after this doubled per failure in a
/// row (ten minutes, then twenty, ...), to at most [`INTERVAL`].
pub const RETRY: Duration = Duration::from_secs(300);

/// Where each week home holds is written for the render worker.
///
/// Each week is `<from>.json`, byte for byte, in `call-weeks/` beside the
/// database: on the host, `${STORAGE}/call-weeks`, on the same drive as
/// everything else home keeps. `infra/compose/call-render.yml` mounts it
/// read-only into the worker, which starts only once this server is healthy,
/// so the folder is always made here, by this server's uid ([`start`]).
pub const RENDER_FOLDER: &str = "/app/dbs/call-weeks";

/// The mark of a part let go, beside its week's file in [`RENDER_FOLDER`].
///
/// `file_host` leaves one for each part of a week the owner let go while
/// another part still has its video (paulgsc/some-ui#2918): `<key>.let-go`,
/// empty, so the worker renders the
/// week's other parts and never that one again. Once every part has gone,
/// the week's file and its marks go too, as a week of one video's file does
/// (`feeds::videos::let_go`, [`pass`]).
pub const LET_GO: &str = ".let-go";

/// How often the worker looks at its schedule. Nothing is fetched unless due.
pub const TICK: Duration = Duration::from_secs(60);

const _: () = assert!(RETRY.as_secs() <= INTERVAL.as_secs() && TICK.as_secs() <= RETRY.as_secs());

/// How long one request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Everything the worker needs.
///
/// Always on: it reads one public folder and needs no secret, so it is not a
/// variable (`.sops.yaml`, #613's first principle).
#[derive(Clone)]
pub struct CallWeeksContext {
	pub fetch: crate::game_feed::pass::ReqwestFetch,
}

impl CallWeeksContext {
	/// The worker's context once, at startup.
	///
	/// # Errors
	/// An HTTP client that does not build.
	pub fn new() -> anyhow::Result<Self> {
		let client = outbound::client(outbound::Caller::CallWeeks).timeout(REQUEST_TIMEOUT).build()?;
		Ok(Self {
			fetch: crate::game_feed::pass::ReqwestFetch::new(client),
		})
	}
}

/// Start the worker.
///
/// The render folder is made first, before the server answers its health
/// check, so the render worker never finds it missing.
/// A folder that cannot be made is logged here and counted by every pass.
///
/// So are the render worker's own folders (`render::RENDERS_FOLDER`,
/// `WORK_FOLDER`, `STATUS_FOLDER`): made by this server's uid, which the
/// worker runs as too (`infra/compose/call-render.yml`), so a week the owner
/// lets go from My data is one this server can delete (`feeds::videos::let_go`).
pub(crate) fn start(intake: &crate::job::Intake) -> tokio::task::JoinHandle<()> {
	if std::fs::create_dir_all(RENDER_FOLDER).is_err() {
		error!(error = "render folder", "call weeks worker cannot make its render folder");
	}
	for folder in [render::RENDERS_FOLDER, render::WORK_FOLDER, render::STATUS_FOLDER] {
		if std::fs::create_dir_all(folder).is_err() {
			error!(error = "render folder", "call weeks worker cannot make the render worker's folders");
		}
	}
	spawn(intake)
}

/// Spawn the worker, cancelled through the shared token. Its first pass is
/// due at once, so a restart catches up without waiting an interval.
fn spawn(intake: &crate::job::Intake) -> tokio::task::JoinHandle<()> {
	let cancel = intake.cancel.clone();
	let db = intake.db.clone();
	let fetch = intake.fetch.clone();

	tokio::spawn(async move {
		info!(interval_secs = INTERVAL.as_secs(), "call weeks worker started");
		crate::metrics::call_weeks::record_started();
		let mut schedule = crate::game_feed::pass::Target::now(chrono::Utc::now());
		let mut ticker = tokio::time::interval(TICK);
		ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
		loop {
			tokio::select! {
				() = cancel.cancelled() => {
					info!("call weeks worker cancelled");
					return;
				}
				_ = ticker.tick() => {
					observe_renders(&db, &Seen::server()).await;
					let now = chrono::Utc::now();
					if !schedule.due(now) {
						continue;
					}
					crate::metrics::call_weeks::record_pass_started();
					let folders = pass::Folders {
						weeks: std::path::Path::new(RENDER_FOLDER),
						renders: std::path::Path::new(render::RENDERS_FOLDER),
					};
					let result = pass::run_once(&db, &fetch, folders, &chrono::Utc::now).await;
					crate::metrics::call_weeks::record_pass(&result);
					// Whether the week the weekly routine owes has passed its
					// Friday without coming (paulgsc/some-ui#3478), as the
					// board's `coming` says it. The call's weeks are no
					// subject's. A failing read makes it unknown (`NaN`,
					// never the last value, #1207), held open while it is
					// not read (#1179).
					if let Ok(overdue) = crate::feeds::renders::overdue(&db, &crate::feeds::renders::Folders::server(), "", crate::feeds::Feed::Call, chrono::Utc::now().timestamp()).await {
						crate::metrics::call_weeks::record_next_overdue(Some(overdue));
						crate::failure::open(crate::failure::Step::CallWeeksNextOverdue, 0);
					} else {
						warn!(error = "storage", "whether the call's next week is overdue was not read");
						crate::metrics::call_weeks::record_next_overdue(None);
						crate::failure::open(crate::failure::Step::CallWeeksNextOverdue, 1);
					}
					if result.as_ref().is_ok_and(|done| done.failures.is_empty()) {
						schedule.succeeded(now, INTERVAL);
					} else {
						schedule.failed(now, RETRY, INTERVAL);
					}
					log_pass(&result);
				}
			}
		}
	})
}

/// The folders [`observe_renders`] reads.
#[derive(Clone, Copy)]
struct Seen<'a> {
	renders: &'a std::path::Path,
	status: &'a std::path::Path,
	work: &'a std::path::Path,
}

impl Seen<'static> {
	/// Where this server sees them.
	fn server() -> Self {
		Self {
			renders: std::path::Path::new(render::RENDERS_FOLDER),
			status: std::path::Path::new(render::STATUS_FOLDER),
			work: std::path::Path::new(render::WORK_FOLDER),
		}
	}
}

/// What the render worker has made of the weeks held, as metrics.
///
/// A failing read makes its gauges unknown (`NaN`, never the last values or
/// 0, #1207) and logs, and each signal not read (the renders, the worker's
/// `last-pass`, each job's cache warnings, the drive) is held open until a
/// tick reads it (#1179). The newest cache warning combines five jobs'
/// folders: a warning time read in any of them is kept, a lower bound,
/// whatever another folder holds. With a folder unreadable and no warning
/// read in any other (none read, or those that read hold none), it is
/// `NaN` (C1512).
async fn observe_renders(db: &sqlx::SqlitePool, seen: &Seen<'_>) {
	let Seen { renders, status, work } = *seen;
	let mut unread = 0;
	if let Ok(seen) = render::observe(db, renders, status).await {
		crate::metrics::call_weeks::record_renders(&seen);
		unread += usize::from(seen.worker_last_pass == render::Reading::Unreadable);
	} else {
		warn!(error = "storage", "call render observation failed");
		crate::metrics::call_weeks::record_renders_unknown();
		unread += 1;
	}
	// Playoff Delta's videos, made before the owner retired its render lane
	// (2026-12-05, paulgsc/some-ui#3598), still lie on the same drive, so the
	// videos' bytes count them; it has no work or cache warnings any more.
	let pd_videos = render::bytes_under(std::path::Path::new(crate::feeds::playoff_delta::RENDERS_FOLDER)).await;
	let essays = crate::rust_essays::disk(crate::rust_essays::Kind::RustRounds).await;
	let interview = crate::rust_essays::disk(crate::rust_essays::Kind::Interview).await;
	let cards = crate::cards_essays::disk().await;
	let report = crate::report_weeks::disk().await;
	let own = render::disk(renders, work, status).await;
	// Each job's cache warnings that can't be read, though a warning another
	// job's folder read still tells (`Reading::newest`).
	unread += [&own, &essays, &interview, &cards, &report]
		.iter()
		.filter(|disk| disk.cache_warning_at == render::Reading::Unreadable)
		.count();
	let mut disk = own.and(&essays).and(&interview).and(&cards).and(&report);
	disk.videos_bytes = disk.videos_bytes.saturating_add(pd_videos);
	crate::metrics::call_weeks::record_disk(&disk);
	unread += usize::from(disk.drive.is_none());
	crate::failure::open(crate::failure::Step::CallWeeksObserve, unread);
}

/// The pass's one log line, when it added a week or a revision, or something
/// went wrong.
fn log_pass(result: &Result<pass::Pass, sqlx::Error>) {
	match result {
		Ok(done) if done.added == 0 && done.revised == 0 && done.exported == 0 && done.failures.is_empty() => {}
		Ok(done) if done.failures.is_empty() => info!(added = done.added, revised = done.revised, held = done.held, exported = done.exported, "call weeks pass"),
		Ok(done) => warn!(
			added = done.added,
			revised = done.revised,
			held = done.held,
			exported = done.exported,
			failures = ?done.failures,
			"call weeks pass"
		),
		Err(_) => error!(error = "storage", "call weeks pass failed"),
	}
}

#[cfg(test)]
mod tests {
	use super::{observe_renders, Seen};
	use crate::failure::{held, Step};
	use metrics_util::debugging::DebuggingRecorder;
	use sqlx::sqlite::SqlitePoolOptions;

	/// #1179: a tick that cannot read what the worker made of the weeks
	/// holds it open, and a tick that reads it and the drive clears it.
	#[tokio::test]
	async fn an_observation_not_read_is_held_open_until_one_is() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		let dir = tempfile::tempdir().unwrap();
		let (renders, status, work) = (dir.path().join("call"), dir.path().join("call-worker"), dir.path().join("call-work"));
		for folder in [&renders, &status, &work] {
			std::fs::create_dir(folder).unwrap();
		}
		let seen = Seen {
			renders: &renders,
			status: &status,
			work: &work,
		};

		// No tables: the storage read fails.
		let bare = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		crate::failure::open(Step::CallWeeksObserve, 9);
		observe_renders(&bare, &seen).await;
		assert_eq!(held::open(&snapshotter, Step::CallWeeksObserve), Some(1.0), "the renders, not the drive");

		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		crate::schema::MIGRATOR.run(&pool).await.unwrap();
		crate::failure::open(Step::CallWeeksObserve, 9);
		observe_renders(&pool, &seen).await;
		assert_eq!(held::open(&snapshotter, Step::CallWeeksObserve), Some(0.0), "read, it clears");

		// #1207: the worker's `last-pass` there and not a time is not read.
		std::fs::write(status.join("last-pass"), b"not a time").unwrap();
		crate::failure::open(Step::CallWeeksObserve, 9);
		observe_renders(&pool, &seen).await;
		assert_eq!(held::open(&snapshotter, Step::CallWeeksObserve), Some(1.0), "an unreadable last-pass");

		// #1207: a status that is not a folder: neither its `last-pass` nor its
		// cache warnings can be read.
		std::fs::remove_dir_all(&status).unwrap();
		std::fs::write(&status, b"").unwrap();
		crate::failure::open(Step::CallWeeksObserve, 9);
		observe_renders(&pool, &seen).await;
		assert_eq!(held::open(&snapshotter, Step::CallWeeksObserve), Some(2.0), "the last-pass and the cache warnings");
	}
}
