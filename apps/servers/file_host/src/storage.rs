//! What home keeps, by table, once a day (paulgsc/server#542, STORAGE1).
//!
//! `docs/storage.md` is the design. In short:
//!
//! - **Every hour, at most one sample a day.** [`spawn`]'s first check runs
//!   at once and then hourly. A check samples only when `storage_sample`
//!   holds no set for today (UTC), so a restart never samples a day twice,
//!   and a host that was down at any given hour still samples that day.
//! - **A day out of time is not tried again.** A pass that ran past its
//!   deadline would read as much again each hour for the same end (#1665), so
//!   no later check of that UTC day reads ([`Tried`]). It is kept in memory,
//!   so a restart may try once more. Any other failure may clear on its own,
//!   and the next hour tries again.
//! - **Bounded, and it yields.** [`check_once`] reads one b-tree at a time
//!   from `dbstat`, all but the largest (whose bytes are what the others
//!   leave of the file, #1665), each on a connection taken from the pool and
//!   handed back, and stops between any two, or before the write, at the shutdown token
//!   or [`PASS_DEADLINE`].
//!   A stopped or failed pass writes nothing. A failure is logged and
//!   counted (`storage_sample_failing`, 1 until a day is sampled) and fails
//!   nothing else.
//! - **The windows are read on the same hourly check** ([`storage_repo::figures`]:
//!   three sets, whatever the history's length), and once as the server
//!   starts, before the first, and exported as gauges
//!   (`metrics::storage`), since Prometheus keeps 32 days and a window is
//!   90 days.
//! - [`refresh_footprint`] is the O(1) part, on `metrics::periodic`'s 10 s
//!   sweep: the file's size and free pages from its header, and the WAL's
//!   length from one `stat`.

use crate::AppState;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use sqlx::SqlitePool;
use std::{ffi::OsString, os::unix::fs::FileExt as _, time::Duration};
use storage_repo::{Change, Kind, Size};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

/// How often home checks whether today is sampled.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The most one pass may spend reading b-trees before it stops and writes
/// nothing. `docs/storage.md`, "What the daily pass costs", says why this.
pub const PASS_DEADLINE: Duration = Duration::from_secs(5 * 60);

/// How long the 10 s sweep waits for a connection before skipping a tick.
const FOOTPRINT_WAIT: Duration = Duration::from_secs(1);

/// What one check did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checked {
	/// Today's set is stored now: this many rows.
	Sampled(usize),
	/// Today was already held: nothing read.
	Held,
	/// Today's pass already ran out of time in this run: nothing read, and
	/// the day stays unsampled.
	Spent,
	/// Shutdown came mid-pass: nothing written.
	Cancelled,
}

/// The last UTC day whose pass ran out of time in this run of `file_host`, so
/// no later check of that day reads the b-trees again.
#[derive(Debug, Default)]
pub struct Tried(Option<NaiveDate>);

/// Why a check wrote nothing.
#[derive(Debug, thiserror::Error)]
pub enum PassError {
	#[error("storage: {0}")]
	Storage(#[from] sqlx::Error),
	#[error("the database's filesystem: {0}")]
	Filesystem(#[from] std::io::Error),
	#[error("ran out of time after {measured} of {of} b-trees")]
	Deadline { measured: usize, of: usize },
}

/// Spawn the hourly check, cancelled through the shared token. Unconditional:
/// every deployment keeps a database.
pub fn spawn(state: &AppState) {
	let cancel = state.core.cancel_token.clone();
	let db = state.core.shared_db.clone();
	crate::metrics::storage::record_pass_deadline(PASS_DEADLINE);
	crate::metrics::storage::record_ceilings(CEILINGS);

	tokio::spawn(async move { run(&db, &cancel).await });
}

/// The figures of the newest set stored, at once, then the hourly checks until
/// shutdown. The first check may read for longer than the 15 minutes the
/// alerts on these figures bridge, so they don't wait for it.
async fn run(db: &SqlitePool, cancel: &CancellationToken) {
	info!(interval_secs = CHECK_INTERVAL.as_secs(), "storage sampler started");
	refresh_figures(db).await;
	let mut ticker = tokio::time::interval(CHECK_INTERVAL);
	ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
	let mut tried = Tried::default();
	loop {
		tokio::select! {
			() = cancel.cancelled() => {
				info!("storage sampler cancelled");
				return;
			}
			_ = ticker.tick() => {
				let started = Instant::now();
				let result = check_once(db, Utc::now(), PASS_DEADLINE, cancel, &mut tried).await;
				match &result {
					Ok(Checked::Sampled(rows)) => {
						crate::metrics::storage::record_pass_duration(started.elapsed());
						info!(rows, elapsed_ms = started.elapsed().as_millis(), "home sampled what it keeps");
					}
					Ok(Checked::Held) => {}
					Ok(Checked::Spent) => debug!("today's storage sample ran out of time earlier; not read again until tomorrow (UTC)"),
					Ok(Checked::Cancelled) => {
						info!("storage sample stopped for shutdown; nothing written");
						return;
					}
					Err(err) => {
						if matches!(err, PassError::Deadline { .. }) {
							crate::metrics::storage::record_pass_duration(started.elapsed());
						}
						error!(error = %err, "storage sample failed; nothing written. One out of time waits for tomorrow (UTC), any other for the next hour");
					}
				}
				crate::metrics::storage::record_failing(failing(&result));
				refresh_figures(db).await;
			}
		}
	}
}

/// Whether today is left unsampled by a failure: this check's own, or the
/// pass that already ran out of time.
const fn failing(result: &Result<Checked, PassError>) -> bool {
	matches!(result, Err(_) | Ok(Checked::Spent))
}

/// Sample today unless `storage_sample` already holds it, or `tried` says
/// today's pass already ran out of time.
///
/// The largest b-tree of the newest set held is not read: its bytes are the
/// file's less the free pages and every b-tree read. With no set held yet,
/// every b-tree is read.
///
/// `now` names the day and stamps the set. Reads one b-tree per step, each
/// on its own pooled connection, checking `cancel` and `deadline` between
/// steps and before the write, so a step is the most the pass outlasts
/// either by, and a pass that outlasts either writes nothing. One that
/// outlasts its deadline marks the day in `tried`.
///
/// # Errors
/// [`PassError`]; nothing is written then.
pub async fn check_once(db: &SqlitePool, now: DateTime<Utc>, deadline: Duration, cancel: &CancellationToken, tried: &mut Tried) -> Result<Checked, PassError> {
	let today = now.date_naive();
	if storage_repo::holds_day(&mut *db.acquire().await?, &today.to_string()).await? {
		return Ok(Checked::Held);
	}
	if tried.0 == Some(today) {
		return Ok(Checked::Spent);
	}
	let result = pass(db, now, deadline, cancel).await;
	if matches!(result, Err(PassError::Deadline { .. })) {
		tried.0 = Some(today);
	}
	result
}

/// Read the b-trees and write `now`'s day: [`check_once`]'s one pass.
async fn pass(db: &SqlitePool, now: DateTime<Utc>, deadline: Duration, cancel: &CancellationToken) -> Result<Checked, PassError> {
	let day = now.date_naive().to_string();
	let sampled_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
	let started = Instant::now();
	let mut btrees = storage_repo::btrees(&mut *db.acquire().await?).await?;
	// The largest in the newest set is not read: it is what the rest leave.
	let largest = storage_repo::largest_btree(&mut *db.acquire().await?).await?;
	let unread = largest.and_then(|largest| btrees.iter().position(|(_, name)| *name == largest)).map(|at| btrees.remove(at));
	let of = btrees.len();
	let mut sizes = Vec::with_capacity(of + 4);
	for (kind, name) in btrees {
		if let Some(stop) = stop(cancel, started, deadline, sizes.len(), of) {
			return stop;
		}
		let bytes = storage_repo::btree_bytes(&mut *db.acquire().await?, &name).await?;
		sizes.push(Size { kind, name, bytes });
		tokio::task::yield_now().await;
	}

	let footprint = storage_repo::footprint(&mut *db.acquire().await?).await?;
	if let Some((kind, name)) = unread {
		let bytes = storage_repo::remainder(&footprint, &sizes);
		info!(name, bytes, "the largest b-tree was worked out from the rest, not read");
		sizes.push(Size { kind, name, bytes });
	}
	sizes.push(Size::whole(Kind::Database, footprint.database_bytes));
	if !footprint.file.is_empty() {
		sizes.push(Size::whole(Kind::Wal, saturating(wal_bytes(&footprint.file)?)));
		sizes.push(Size::whole(Kind::DiskFree, saturating(disk_free_bytes(&footprint.file)?)));
	}

	// The last step may have run past the deadline, or shutdown come during
	// it: then the set is not written either.
	if let Some(stop) = stop(cancel, started, deadline, of, of) {
		return stop;
	}
	match storage_repo::record(&mut *db.acquire().await?, &day, &sampled_at, &sizes).await? {
		Change::Added(rows) => Ok(Checked::Sampled(rows)),
		Change::Unchanged => Ok(Checked::Held),
	}
}

/// Whether the pass stops here, and how: at shutdown, or past its deadline.
fn stop(cancel: &CancellationToken, started: Instant, deadline: Duration, measured: usize, of: usize) -> Option<Result<Checked, PassError>> {
	if cancel.is_cancelled() {
		Some(Ok(Checked::Cancelled))
	} else if started.elapsed() >= deadline {
		Some(Err(PassError::Deadline { measured, of }))
	} else {
		None
	}
}

/// Read the newest set's figures and export them. A failure is logged and
/// leaves the gauges as they were.
pub async fn refresh_figures(db: &SqlitePool) {
	let figures = match db.acquire().await {
		Ok(mut conn) => storage_repo::figures(&mut conn).await,
		Err(err) => Err(err),
	};
	match figures {
		Ok(Some(figures)) => crate::metrics::storage::record_figures(&figures),
		Ok(None) => debug!("no storage sample held yet"),
		Err(err) => error!(error = %err, "could not read the storage sample's figures"),
	}
}

/// The 10 s sweep's sizes. A tick that waits more than a second for a
/// connection, or fails, is skipped; the gauges keep their last values.
pub async fn refresh_footprint(db: &SqlitePool) {
	let footprint = match tokio::time::timeout(FOOTPRINT_WAIT, db.acquire()).await {
		Ok(Ok(mut conn)) => storage_repo::footprint(&mut conn).await,
		Ok(Err(err)) => Err(err),
		Err(_) => {
			debug!("no connection within a second; database size not read this tick");
			return;
		}
	};
	match footprint {
		Ok(footprint) => {
			let wal = if footprint.file.is_empty() {
				None
			} else {
				match wal_bytes(&footprint.file) {
					Ok(bytes) => Some(bytes),
					Err(err) => {
						warn!(error = %err, "could not read the WAL's length");
						None
					}
				}
			};
			crate::metrics::storage::record_footprint(footprint.database_bytes, footprint.freelist_bytes, wal);
		}
		Err(err) => debug!(error = %err, "could not read the database's size"),
	}
}

/// The most each table is meant to hold, stated by the change that made it
/// (paulgsc/server#1668).
///
/// Nothing is deleted at one: past it, the owner is told
/// (`StorageTablePastCeiling`). Policy.
pub const CEILINGS: &[(&str, i64)] = &[
	// About 100 bytes for each summary fetched: about 6 MB when it was made.
	("game_feed_state", 64 * 1024 * 1024),
	// About 300 bytes a note and a few notes a session: some 5 MB a year at
	// ten sessions a day.
	("session_note", 64 * 1024 * 1024),
	// About 100 bytes a receipt, twice with its key: under 1 MB a year at ten
	// sessions deleted a day.
	("session_deletion", 64 * 1024 * 1024),
	// One row a paired phone, 16 at most an account, each a few hundred bytes:
	// only names home lists are kept, so about 3 KiB with every one of them.
	("phone_running", 1024 * 1024),
];

/// Whether the WAL's log is over `limit` bytes long now. Never for a database in
/// memory.
///
/// The file's length doesn't say it. On home it is Litestream that starts the
/// log over, and it lets the file keep up to some 500 MB: one large write leaves
/// it long for good, however short the log inside is.
///
/// # Errors
/// The file not reading, or any storage failure.
pub(crate) async fn wal_log_past(db: &SqlitePool, limit: u64) -> Result<bool, sqlx::Error> {
	let footprint = storage_repo::footprint(&mut *db.acquire().await?).await?;
	if footprint.file.is_empty() {
		return Ok(false);
	}
	log_past(&footprint.file, limit).map_err(sqlx::Error::Io)
}

/// Each frame of the log carries the two salts of the file's header, which
/// change as the log starts over (<https://sqlite.org/fileformat2.html>, "The
/// Write-Ahead Log"). So the log reaches past `limit` when the frame there
/// carries this log's.
///
/// Read from the file, and not asked by a checkpoint that does its work: one of
/// ours that gets in between Litestream's makes it take a whole new snapshot
/// (docs/storage.md, "Checkpoints, and who makes them"). `SQLite` 3.51 and later
/// also tell it with `PRAGMA wal_checkpoint(NOOP)`, which copies nothing.
/// `SQLite` holds no lock on this file that closing it here would drop, as it
/// does on the `-shm`.
fn log_past(database: &str, limit: u64) -> Result<bool, std::io::Error> {
	/// The bytes at `at`, or `None` past the file's end.
	fn read<const N: usize>(wal: &std::fs::File, at: u64) -> Result<Option<[u8; N]>, std::io::Error> {
		let mut bytes = [0; N];
		match wal.read_exact_at(&mut bytes, at) {
			Ok(()) => Ok(Some(bytes)),
			Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => Ok(None),
			Err(err) => Err(err),
		}
	}
	let wal = match std::fs::File::open(wal_beside(database)) {
		Ok(wal) => wal,
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
		Err(err) => return Err(err),
	};
	let Some(page) = read::<4>(&wal, 8)? else { return Ok(false) };
	let Some(salts) = read::<8>(&wal, 16)? else { return Ok(false) };
	// The header is 32 bytes; a frame is 24 and its page, its salts at 8.
	let frame = 24 + u64::from(u32::from_be_bytes(page));
	Ok(read::<8>(&wal, 32 + limit / frame * frame + 8)? == Some(salts))
}

fn wal_beside(database: &str) -> OsString {
	let mut wal = OsString::from(database);
	wal.push("-wal");
	wal
}

/// The `-wal` file's length beside `database`, 0 when there is none (no
/// write since the last connection closed, or not in WAL mode).
fn wal_bytes(database: &str) -> Result<u64, std::io::Error> {
	match std::fs::metadata(wal_beside(database)) {
		Ok(metadata) => Ok(metadata.len()),
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(0),
		Err(err) => Err(err),
	}
}

/// The bytes free to an unprivileged writer on the filesystem holding
/// `database`: `statvfs`'s available blocks times their size.
fn disk_free_bytes(database: &str) -> Result<u64, std::io::Error> {
	let stat = rustix::fs::statvfs(database)?;
	Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

fn saturating(bytes: u64) -> i64 {
	i64::try_from(bytes).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
	use super::{check_once, failing, Checked, PassError, Tried};
	use chrono::{DateTime, Utc};
	use sqlx::sqlite::SqlitePoolOptions;
	use sqlx::SqlitePool;
	use std::time::Duration;
	use storage_repo::Kind;
	use tokio_util::sync::CancellationToken;

	const DEADLINE: Duration = Duration::from_secs(60);

	/// A migrated database in a file, opened as home opens it, so the sample
	/// has a WAL and a filesystem to read.
	async fn open(path: &std::path::Path) -> SqlitePool {
		let options = crate::db::connect_options(&("sqlite://".to_owned() + &path.to_string_lossy())).unwrap();
		let pool = SqlitePoolOptions::new().max_connections(2).connect_with(options.create_if_missing(true)).await.unwrap();
		crate::schema::MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	fn utc(at: &str) -> DateTime<Utc> {
		DateTime::parse_from_rfc3339(at).unwrap().with_timezone(&Utc)
	}

	async fn rows(pool: &SqlitePool, day: &str) -> Vec<(String, String, i64)> {
		sqlx::query_as("SELECT kind, name, bytes FROM storage_sample WHERE day = ?1 ORDER BY kind, name")
			.bind(day)
			.fetch_all(pool)
			.await
			.unwrap()
	}

	#[tokio::test]
	async fn one_set_a_day_across_a_restart() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("home.db");
		let cancel = CancellationToken::new();

		let pool = open(&path).await;
		let first = check_once(&pool, utc("2026-10-29T03:00:00Z"), DEADLINE, &cancel, &mut Tried::default()).await.unwrap();
		let Checked::Sampled(count) = first else { panic!("{first:?}") };
		let set = rows(&pool, "2026-10-29").await;
		assert_eq!(set.len(), count);
		for (kind, name) in [
			("database", "database"),
			("wal", "wal"),
			("disk_free", "disk_free"),
			("table", "storage_sample"),
			("table", "voice_note"),
			("table", "sqlite_schema"),
		] {
			assert!(set.iter().any(|(k, n, _)| k == kind && n == name), "{kind} {name} is in the set");
		}
		assert!(set.iter().any(|(k, _, _)| k == "index"));
		let tables: i64 = set.iter().filter(|(k, _, _)| k == "table" || k == "index").map(|(_, _, b)| b).sum();
		let database = set.iter().find(|(k, _, _)| k == "database").unwrap().2;
		assert!(tables <= database && tables > 0, "the b-trees are inside the file: {tables} of {database}");
		assert!(set.iter().find(|(k, _, _)| k == "disk_free").unwrap().2 > 0);

		// The same day again, in this process and after a restart: nothing.
		assert_eq!(
			check_once(&pool, utc("2026-10-29T04:00:00Z"), DEADLINE, &cancel, &mut Tried::default()).await.unwrap(),
			Checked::Held
		);
		pool.close().await;
		let pool = open(&path).await;
		assert_eq!(
			check_once(&pool, utc("2026-10-29T23:59:00Z"), DEADLINE, &cancel, &mut Tried::default()).await.unwrap(),
			Checked::Held
		);
		assert_eq!(rows(&pool, "2026-10-29").await.len(), count);

		// The next day is a new set, whatever hour the host was up.
		assert!(matches!(
			check_once(&pool, utc("2026-10-30T17:00:00Z"), DEADLINE, &cancel, &mut Tried::default()).await.unwrap(),
			Checked::Sampled(_)
		));
		let figures = storage_repo::figures(&mut pool.acquire().await.unwrap()).await.unwrap().unwrap();
		assert_eq!((figures.day.as_str(), figures.short.span_days), ("2026-10-30", 1));
		assert!(figures.sizes.iter().any(|size| size.kind == Kind::DiskFree));
	}

	#[tokio::test]
	async fn a_pass_out_of_time_or_cancelled_writes_nothing() {
		let dir = tempfile::tempdir().unwrap();
		let pool = open(&dir.path().join("home.db")).await;
		let now = utc("2026-10-29T03:00:00Z");

		let err = check_once(&pool, now, Duration::ZERO, &CancellationToken::new(), &mut Tried::default()).await.unwrap_err();
		assert!(matches!(err, PassError::Deadline { measured: 0, of } if of > 0), "{err}");
		let cancel = CancellationToken::new();
		cancel.cancel();
		assert_eq!(check_once(&pool, now, DEADLINE, &cancel, &mut Tried::default()).await.unwrap(), Checked::Cancelled);
		assert!(rows(&pool, "2026-10-29").await.is_empty());
		assert!(matches!(
			check_once(&pool, now, DEADLINE, &CancellationToken::new(), &mut Tried::default()).await.unwrap(),
			Checked::Sampled(_)
		));
	}

	/// SZ2: the largest b-tree of the newest set is never read again, so what
	/// it grows by costs the pass nothing, and its bytes are still exact.
	#[tokio::test]
	async fn the_largest_b_tree_is_measured_without_reading_it() {
		let dir = tempfile::tempdir().unwrap();
		let pool = open(&dir.path().join("home.db")).await;
		let cancel = CancellationToken::new();
		// How many b-trees a pass would read: one out of time says so first.
		let to_read = |at: &'static str| {
			let pool = pool.clone();
			async move {
				match check_once(&pool, utc(at), Duration::ZERO, &CancellationToken::new(), &mut Tried::default()).await {
					Err(PassError::Deadline { measured: 0, of }) => of,
					other => panic!("{other:?}"),
				}
			}
		};
		let bodies = "INSERT INTO game_feed_body (sha256, body) SELECT lower(hex(randomblob(32))), randomblob(400000) FROM (VALUES (1), (2), (3), (4), (5))";
		sqlx::query(bodies).execute(&pool).await.unwrap();
		let every = to_read("2026-12-23T00:40:00Z").await;
		check_once(&pool, utc("2026-12-23T00:40:00Z"), DEADLINE, &cancel, &mut Tried::default()).await.unwrap();

		sqlx::query(bodies).execute(&pool).await.unwrap();
		assert_eq!(to_read("2026-12-24T00:40:00Z").await, every - 1);
		check_once(&pool, utc("2026-12-24T00:40:00Z"), DEADLINE, &cancel, &mut Tried::default()).await.unwrap();

		let (before, after) = (rows(&pool, "2026-12-23").await, rows(&pool, "2026-12-24").await);
		assert_eq!(before.len(), after.len(), "every b-tree is in both sets");
		let body = after.iter().find(|(_, name, _)| name == "game_feed_body").unwrap();
		let read = storage_repo::btree_bytes(&mut pool.acquire().await.unwrap(), "game_feed_body").await.unwrap();
		assert_eq!((body.0.as_str(), body.2), ("table", read));
	}

	/// SZ1: a pass out of time is not tried again that UTC day, though every
	/// later hour could now succeed; the day reads as failing until one is
	/// sampled, and the next UTC day has a pass of its own.
	#[tokio::test]
	async fn a_pass_out_of_time_is_not_tried_again_that_day() {
		let dir = tempfile::tempdir().unwrap();
		let pool = open(&dir.path().join("home.db")).await;
		let cancel = CancellationToken::new();
		let mut tried = Tried::default();
		let first = utc("2026-12-23T00:40:00Z");
		let out = check_once(&pool, first, Duration::ZERO, &cancel, &mut tried).await;
		assert!(matches!(out, Err(PassError::Deadline { .. })) && failing(&out), "{out:?}");
		for hour in 1..24 {
			let again = check_once(&pool, first + chrono::TimeDelta::hours(hour), DEADLINE, &cancel, &mut tried).await;
			assert!(matches!(again, Ok(Checked::Spent)) && failing(&again), "{hour}: {again:?}");
		}
		assert!(rows(&pool, "2026-12-23").await.is_empty());
		let next = check_once(&pool, utc("2026-12-24T00:40:00Z"), DEADLINE, &cancel, &mut tried).await;
		assert!(matches!(next, Ok(Checked::Sampled(_))) && !failing(&next), "{next:?}");
	}

	/// SZ1's other side: a failure that may clear on its own (here a write
	/// refused) keeps its hourly try, and does not cost the day.
	#[tokio::test]
	async fn a_pass_that_could_not_write_is_tried_again_the_next_hour() {
		let dir = tempfile::tempdir().unwrap();
		let pool = open(&dir.path().join("home.db")).await;
		let cancel = CancellationToken::new();
		let mut tried = Tried::default();
		sqlx::query("CREATE TRIGGER refuse BEFORE INSERT ON storage_sample BEGIN SELECT RAISE(ABORT, 'refused'); END")
			.execute(&pool)
			.await
			.unwrap();
		let refused = check_once(&pool, utc("2026-12-23T00:40:00Z"), DEADLINE, &cancel, &mut tried).await;
		assert!(matches!(refused, Err(PassError::Storage(_))) && failing(&refused), "{refused:?}");
		sqlx::query("DROP TRIGGER refuse").execute(&pool).await.unwrap();
		let again = check_once(&pool, utc("2026-12-23T01:40:00Z"), DEADLINE, &cancel, &mut tried).await;
		assert!(matches!(again, Ok(Checked::Sampled(_))), "{again:?}");
	}

	/// A start exports the sizes stored before it without waiting for its
	/// first check, which may read for longer than the alerts bridge. Here
	/// shutdown comes first, so no check ever finishes.
	#[test]
	fn a_start_tells_the_stored_sizes_before_its_first_check() {
		let recorder = some_metrics::PrometheusBuilder::new().build_recorder();
		let handle = recorder.handle();
		metrics::with_local_recorder(&recorder, || {
			let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
			runtime.block_on(async {
				let dir = tempfile::tempdir().unwrap();
				let pool = open(&dir.path().join("home.db")).await;
				let cancel = CancellationToken::new();
				check_once(&pool, utc("2026-10-28T03:00:00Z"), DEADLINE, &cancel, &mut Tried::default()).await.unwrap();
				assert!(!handle.render().contains("storage_sample_"), "nothing exported yet");
				cancel.cancel();
				super::run(&pool, &cancel).await;
			});
		});
		let scrape = handle.render();
		for series in ["storage_sample_timestamp_seconds ", "storage_sample_bytes{kind=\"table\",name=\"game_feed_state\"} "] {
			assert!(scrape.lines().any(|line| line.starts_with(series)), "{series} is scraped:\n{scrape}");
		}
	}

	/// What `/metrics` renders after a sweep, two daily samples and a
	/// refresh: the series the sweep and the figures set.
	#[test]
	fn the_gauges_reach_the_scrape() {
		let recorder = some_metrics::PrometheusBuilder::new().build_recorder();
		let handle = recorder.handle();
		metrics::with_local_recorder(&recorder, || {
			let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
			runtime.block_on(async {
				let dir = tempfile::tempdir().unwrap();
				let pool = open(&dir.path().join("home.db")).await;
				let cancel = CancellationToken::new();
				crate::metrics::storage::record_ceilings(super::CEILINGS);
				super::refresh_footprint(&pool).await;
				for at in ["2026-10-28T03:00:00Z", "2026-10-29T03:00:00Z"] {
					check_once(&pool, utc(at), DEADLINE, &cancel, &mut Tried::default()).await.unwrap();
				}
				super::refresh_figures(&pool).await;
			});
		});
		let scrape = handle.render();
		for series in [
			"sqlite_db_bytes ",
			"sqlite_freelist_bytes ",
			"sqlite_wal_bytes ",
			"storage_sample_timestamp_seconds ",
			"storage_sample_bytes{kind=\"table\",name=\"voice_note\"} ",
			"storage_sample_bytes{kind=\"disk_free\",name=\"disk_free\"} ",
			"storage_sample_bytes{kind=\"table\",name=\"game_feed_state\"} ",
			"storage_table_ceiling_bytes{kind=\"table\",name=\"game_feed_state\"} 67108864",
			"storage_growth_span_days{window=\"7d\"} 1",
			"storage_growth_span_days{window=\"90d\"} 1",
			"storage_growth_bytes_per_day{window=\"7d\"} ",
			"storage_table_growth_7d_bytes{kind=\"index\",name=\"sqlite_autoindex_storage_sample_1\"} ",
			"storage_runway_days ",
		] {
			assert!(scrape.lines().any(|line| line.starts_with(series)), "{series} is scraped:\n{scrape}");
		}
	}
}
