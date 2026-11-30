//! `file_host --migrate`: the migrations, after a verified backup (AS16, #563).
//!
//! The step is its own process: home's `file-host-migrate`, a
//! one-shot compose service on `file_host`'s own image, which `file-host`
//! waits on (`condition: service_completed_successfully`,
//! `infra/compose/file_host.yml`). The server itself never migrates and
//! never copies the database: its start only reads that the schema is
//! current ([`require_current`]) and refuses to serve one behind its build.
//!
//! Before AS16, applying migrations was an operator step nobody's deploy
//! took: on 2026-10-30 home pulled an image five migrations ahead of its
//! database (#559). Until 2026-11-28 the server ran [`bring_current`] itself
//! on every start, a `VACUUM INTO` copy of the whole database first; on
//! 6.68 GB that copy took 6 min 38 s, the healthcheck marked the start
//! unhealthy, and home's deploy of release 186 rolled back (C1620). Now
//! every start path still migrates, or refuses to serve:
//!
//! - `make up`, `make home-deploy` (`envctl deploy`): compose runs
//!   `file-host-migrate` before it starts `file-host`, every `up`.
//! - `make dev`: runs `file_host --migrate --backup-copy` before it serves.
//! - a restart or a reboot: Docker starts `file-host` again on the image
//!   whose migrate step already ran, so its schema is current; if it is not
//!   (a step that never ran, a hand-made container), [`require_current`]
//!   refuses the start, naming `--migrate`.
//!
//! [`bring_current`] does, in order:
//!
//! 1. **Refuses a database it cannot trust.** No file at the path is a volume
//!    that is not mounted, not a new host, unless `init` says it is
//!    (`--init-database`); so is a file with no `_sqlx_migrations` table. A
//!    migration recorded as failed, or edited after it was applied, is
//!    refused with [`Drift`]'s own words: `sqlx` would refuse it too, after
//!    the backup.
//! 2. **Nothing pending, nothing done.** An up-to-date database (or one ahead
//!    of this build, the ordinary state after a rollback: `schema`) takes no
//!    backup, so an ordinary `up` costs one read.
//! 3. **Backs up, and verifies the backup** ([`Backup`]). Every migrating run
//!    is held to this, not only one whose migrations drop or rebuild a
//!    table: telling those apart from the SQL is a guess, and the one that
//!    dropped a table (`drop_sharing_choice`) looked like any other file
//!    (owner, 2026-11-10: a backup on every migrating run, on the
//!    database's own disk).
//!    - **On home, Litestream's replica** ([`Backup::Replica`]). Litestream
//!      runs beside `file-host` (`infra/compose/litestream.yml`) and
//!      replicates the database continuously to `${STORAGE}/litestream`, on
//!      the same disk. The step asks it, over its control socket, to sync
//!      and wait until the replica holds the database's newest transaction
//!      (`POST /sync`, `wait`), then waits, writing nothing, until a
//!      level-1 file of the replica ends at or after that TXID, so the TXID
//!      outlives Litestream's level 0 (`replica`, C1621). Only then is
//!      anything applied. That end is the backup: `litestream restore -txid
//!      <it>` gives back the database as it was before the migrations, for
//!      as long as Litestream's retention keeps it
//!      (`infra/litestream/litestream.yml`, a discard site). A replica not
//!      sealed within [`REPLICA_WITHIN`] refuses the run.
//!    - **Elsewhere, a copy** ([`Backup::Copy`], `make dev`'s small
//!      database, which no replicator watches): `VACUUM INTO` writes a
//!      consistent copy to `<database dir>/backups/<stem>-<UTC
//!      time>-before-<first pending version>.db`, opened read-only, which
//!      must pass `PRAGMA integrity_check` and hold every migration the live
//!      database had applied.
//! 4. **Applies** [`MIGRATOR`](crate::schema::MIGRATOR)'s pending migrations,
//!    each in its own transaction, then reads the drift back: anything
//!    still pending is a failure.
//! 5. **Prunes** its own copies in `backups/` beyond the newest `keep`
//!    ([`DEFAULT_KEEP_BACKUPS`], five: the owner's, 2026-11-10), after every
//!    run, failed or not: a failing migration is retried by each `up`, and
//!    each attempt of a copying run takes a copy, so only pruning then too
//!    keeps them at `keep`. The newest, the one this run took, is never
//!    removed. A replica run takes no copy, so on home this only ever bounds
//!    the copies the server took before 2026-11-28.
//!    **This is a discard site** ([`prune`]): a backup holds every row the
//!    database held when it was taken, a deleted account's included, and it
//!    is gone once five newer copying runs have each taken theirs
//!    (`docs/identity.md`, invariant 9). Litestream's retention is the
//!    other, for the replica.
//!
//! Any failure is an `Err`, and `--migrate` exits non-zero with it (1, or
//! [`EXIT_NOT_SEALED`] for [`Refused::NotSealed`], the one a later run
//! passes by waiting), so compose does not start the build that needed it.
//! The deploy runs the step alone, before it replaces anything, so the old
//! release still serves (`envctl deploy`, #1301). It migrates while the old
//! server writes: each migration is its own transaction, and waits up to
//! [`MIGRATE_BUSY`] for a write. The migrations before the one
//! that failed stay applied; a database ahead of its binary is one the old
//! `file_host` serves (`schema`). The database is never restored
//! automatically (owner, 2026-11-10); restoring a backup is README.md's
//! manual step, "Deploying to home".

mod replica;

use crate::schema::{drift, Drift};
use chrono::{DateTime, Utc};
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

/// How many of its own backups a run keeps, by default: the newest five.
///
/// A backup is taken only by a run that has something to apply, so five is
/// the last five deploys that changed the schema, not the last five days.
/// Each is a whole copy of the database on the same volume, so this is also
/// a bound on the space they take: five times the database.
pub const DEFAULT_KEEP_BACKUPS: u16 = 5;

/// The directory beside the database the backups go to, by default.
pub const BACKUP_DIR: &str = "backups";

/// How long a migrating run waits for Litestream's replica to catch up
/// before it refuses: 15 minutes.
///
/// Caught up is ordinarily a second away,
/// since Litestream syncs every second; the bound is for the first start
/// beside a new replica, whose first sync uploads the whole database (6.68
/// GB on 2026-11-28, to the same disk), and for a Litestream that is down,
/// which this turns into a refusal rather than a step that never ends. A
/// policy constant, not a variable (#617).
pub const REPLICA_WITHIN: Duration = Duration::from_secs(15 * 60);

/// The migrate step's exit status for [`Refused::NotSealed`], and only it.
///
/// `EX_TEMPFAIL` (sysexits.h), which the deploy reads as "not yet" (envctl
/// deploy's `EXIT_NOT_SEALED`, which a test there holds to this). Every
/// other refusal or failure exits 1.
pub const EXIT_NOT_SEALED: i32 = 75;

/// How long a migration waits for the old server's write to finish before
/// it gives up (`busy_timeout`).
///
/// The step migrates while the old server
/// still serves and writes (#1301), whose own writes wait 5 s
/// (`db::connect_options`); a migration's statements wait longer, so a
/// busy writer delays a migration rather than refuses it.
pub const MIGRATE_BUSY: Duration = Duration::from_secs(60);

/// Where a migrating run's backup comes from (the module doc, step 3).
#[derive(Debug, Clone)]
pub enum Backup {
	/// Litestream's replica, which must have caught up to the database:
	/// home's (`--replica-socket`).
	Replica {
		/// Litestream's control socket.
		socket: PathBuf,
		/// The replica's directory, as Litestream's configuration names it
		/// (`replica.path`), whose `ltx/1/` is read.
		replica: PathBuf,
		/// How long to wait for it: [`REPLICA_WITHIN`] in the binary.
		within: Duration,
	},
	/// A verified `VACUUM INTO` copy, for a database no replicator watches
	/// (`--backup-copy`, `make dev`'s).
	Copy {
		/// Where copies go; `<database dir>/backups` when `None`.
		dir: Option<PathBuf>,
	},
}

/// The backup a migrating run took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
	/// A verified copy, at this path.
	Copy(PathBuf),
	/// Litestream's replica, caught up to this TXID before anything was
	/// applied: `litestream restore -txid <it>` is the database as it was.
	Replica {
		/// The database's TXID, which the replica had reached.
		txid: u64,
		/// When it had.
		at: DateTime<Utc>,
	},
}

impl std::fmt::Display for Taken {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Copy(path) => write!(f, "{}", path.display()),
			Self::Replica { txid, at } => write!(
				f,
				"Litestream's replica at TXID {}, sealed for the run that started {} (restore: litestream restore -txid {})",
				replica::Txid(*txid),
				at.format("%Y-%m-%dT%H:%M:%SZ"),
				replica::Txid(*txid)
			),
		}
	}
}

/// What one run is asked to do.
#[derive(Debug, Clone)]
pub struct Options {
	/// The database, as `sqlite://<path>`.
	pub database_url: String,
	/// Where the backup comes from.
	pub backup: Backup,
	/// How many of this binary's backups to keep, at least one.
	pub keep: usize,
	/// A new host: create the database if no file is there, and migrate one
	/// that has never been migrated.
	pub init: bool,
}

/// What a run did, when it succeeded.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
	/// Nothing was pending: no backup, nothing applied.
	Current {
		/// Backups removed beyond `keep`.
		pruned: Vec<PathBuf>,
	},
	/// Migrations were applied.
	Applied {
		/// The verified backup taken first; `None` only for a database
		/// `init` had just created, which held nothing to back up.
		backup: Option<Taken>,
		/// What was applied, oldest first, as `"<version> <description>"`.
		applied: Vec<String>,
		/// Backups removed beyond `keep`.
		pruned: Vec<PathBuf>,
	},
}

impl Outcome {
	/// What the run did, a line each, for the start's own output: `main.rs`
	/// says these before the tracing subscriber exists.
	#[must_use]
	pub fn lines(&self) -> Vec<String> {
		let mut lines = Vec::new();
		let pruned = match self {
			Self::Current { pruned } => {
				lines.push(String::from("current, nothing to apply"));
				pruned
			}
			Self::Applied { backup, applied, pruned } => {
				if let Some(backup) = backup {
					let mut line = String::from("backed up to ");
					line.push_str(&backup.to_string());
					// A copy passed integrity_check; a replica's TXID is
					// sealed in a level-1 file with a snapshot behind it.
					line.push_str(match backup {
						Taken::Copy(_) => " (verified)",
						Taken::Replica { .. } => " (sealed)",
					});
					lines.push(line);
				}
				let mut line = String::from("applied ");
				let _ = write!(line, "{} ({})", applied.len(), applied.join(", "));
				lines.push(line);
				pruned
			}
		};
		for path in pruned {
			let mut line = String::from("removed the old backup ");
			line.push_str(&path.display().to_string());
			lines.push(line);
		}
		lines
	}
}

/// Why a run refused or failed. Every one leaves the database as the last
/// successful migration left it.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
	#[error("no database at {0}: is its volume mounted? A first start on a new host passes --init-database")]
	NoDatabase(PathBuf),
	#[error(
		"{0} has never been migrated (no _sqlx_migrations table), so it is empty or the wrong file: is its volume mounted? A first start on a new host passes --init-database"
	)]
	NeverMigrated(PathBuf),
	#[error("refusing to migrate: {0}")]
	Drift(Drift),
	#[error("could not open {url}: {source}")]
	Open { url: String, source: sqlx::Error },
	#[error("could not read the applied migrations: {0}")]
	Read(sqlx::Error),
	#[error("could not make {path}: {source}")]
	BackupDir { path: PathBuf, source: std::io::Error },
	#[error("{0} already exists; not overwriting a backup")]
	BackupExists(PathBuf),
	#[error("backing up to {path} failed, so nothing was applied: {source}")]
	Backup { path: PathBuf, source: sqlx::Error },
	#[error("the backup {path} does not verify, so nothing was applied (it was removed): {reason}")]
	Unverified { path: PathBuf, reason: String },
	#[error("Litestream's replica (its control socket {socket}) holds no restorable TXID of the database as it is, so nothing was applied: {reason}")]
	Replica { socket: PathBuf, reason: String },
	/// The one refusal a later run can pass by waiting: Litestream was
	/// answering and still replicating, or had caught up and was still
	/// writing the level-1 file or snapshot that seals it, when
	/// [`REPLICA_WITHIN`] ran out (#1301). The
	/// step exits [`EXIT_NOT_SEALED`] for it, so the deploy tries the same
	/// release again instead of skipping it.
	#[error(
		"Litestream's replica (its control socket {socket}) was still being written (replicated, or the files that seal it), so nothing was applied; a later run finds it done: {reason}"
	)]
	NotSealed { socket: PathBuf, reason: String },
	#[error("applying migrations failed: {source}. The ones before it stay applied; {}", backup_note(.backup.as_ref()))]
	Apply { backup: Option<Taken>, source: MigrateError },
	#[error("after applying, the database is still not current: {0}")]
	StillBehind(Drift),
	#[error("could not prune old backups in {path}: {source}")]
	Prune { path: PathBuf, source: std::io::Error },
	#[error("the database is behind this build, so it is not served: {0}")]
	Behind(Drift),
}

fn backup_note(backup: Option<&Taken>) -> String {
	backup.map_or_else(
		|| String::from("there was no database to back up"),
		|taken| {
			let mut note = String::from("the database as it was before this run is ");
			note.push_str(&taken.to_string());
			note
		},
	)
}

/// Back up `options.database_url`'s database and apply `migrator`'s pending
/// migrations to it, as the module doc says.
///
/// `migrator` is [`crate::schema::MIGRATOR`] in the binary; a test passes
/// its own.
///
/// # Errors
///
/// Every [`Refused`]: the database is missing, never migrated or drifted;
/// the backup could not be made or does not verify; a migration failed; or
/// the database is still behind afterwards.
pub async fn bring_current(options: &Options, migrator: &Migrator) -> Result<Outcome, Refused> {
	bring_current_at(options, migrator, Utc::now()).await
}

async fn bring_current_at(options: &Options, migrator: &Migrator, now: DateTime<Utc>) -> Result<Outcome, Refused> {
	let open = |source| Refused::Open {
		url: options.database_url.clone(),
		source,
	};
	let connect = SqliteConnectOptions::from_str(&options.database_url).map_err(open)?;
	let path = connect.get_filename().to_path_buf();
	let existed = path.exists();
	if !existed && !options.init {
		return Err(Refused::NoDatabase(path));
	}

	let connect = crate::db::connect_options(&options.database_url)
		.map_err(open)?
		.create_if_missing(options.init)
		.busy_timeout(MIGRATE_BUSY);
	let pool = SqlitePoolOptions::new().max_connections(1).connect_with(connect).await.map_err(open)?;
	let result = migrate(&pool, &path, existed, options, migrator, now).await;
	pool.close().await;
	result
}

/// What the server's start checks before it opens its pool.
///
/// A database is there, has been migrated, has not drifted, and has nothing
/// pending for this build (one ahead of it, after a rollback, is served: `schema`). It
/// reads `_sqlx_migrations` and writes nothing, creating no file.
///
/// # Errors
///
/// [`Refused::NoDatabase`], [`Refused::NeverMigrated`], [`Refused::Drift`]
/// or [`Refused::Behind`], or one that could not open or read it.
pub async fn require_current(database_url: &str, migrator: &Migrator) -> Result<(), Refused> {
	let open = |source| Refused::Open {
		url: database_url.to_owned(),
		source,
	};
	let connect = crate::db::connect_options(database_url).map_err(open)?.create_if_missing(false);
	let path = connect.get_filename().to_path_buf();
	if !path.exists() {
		return Err(Refused::NoDatabase(path));
	}
	let pool = SqlitePoolOptions::new().max_connections(1).connect_with(connect).await.map_err(open)?;
	let read = drift(&pool, migrator).await.map_err(Refused::Read);
	pool.close().await;
	let drift = read?;
	if drift.never_migrated {
		return Err(Refused::NeverMigrated(path));
	}
	if !drift.failed.is_empty() || !drift.modified.is_empty() {
		return Err(Refused::Drift(drift));
	}
	if !drift.pending.is_empty() {
		return Err(Refused::Behind(drift));
	}
	Ok(())
}

async fn migrate(pool: &SqlitePool, path: &Path, existed: bool, options: &Options, migrator: &Migrator, now: DateTime<Utc>) -> Result<Outcome, Refused> {
	let before = drift(pool, migrator).await.map_err(Refused::Read)?;
	if before.never_migrated && !options.init {
		return Err(Refused::NeverMigrated(path.to_path_buf()));
	}
	if !before.failed.is_empty() || !before.modified.is_empty() {
		return Err(Refused::Drift(before));
	}

	let backup_dir = match &options.backup {
		Backup::Copy { dir: Some(dir) } => dir.clone(),
		Backup::Copy { dir: None } | Backup::Replica { .. } => path.parent().unwrap_or_else(|| Path::new(".")).join(BACKUP_DIR),
	};
	let stem = path.file_stem().map_or_else(|| String::from("database"), |stem| stem.to_string_lossy().into_owned());

	if before.pending.is_empty() {
		let pruned = prune(&backup_dir, &stem, options.keep)?;
		return Ok(Outcome::Current { pruned });
	}

	let backup = if existed {
		Some(match &options.backup {
			Backup::Copy { .. } => {
				let first = before.pending.first().and_then(|name| name.split(' ').next()).unwrap_or("unknown");
				Taken::Copy(back_up(pool, &backup_dir, &stem, first, now).await?)
			}
			Backup::Replica { socket, replica, within } => {
				let txid = replica::sealed(socket, path, replica, *within).await.map_err(|unsealed| {
					if unsealed.writing {
						Refused::NotSealed {
							socket: socket.clone(),
							reason: unsealed.why,
						}
					} else {
						Refused::Replica {
							socket: socket.clone(),
							reason: unsealed.why,
						}
					}
				})?;
				Taken::Replica { txid, at: now }
			}
		})
	} else {
		None
	};

	// A run that took a backup prunes whether it succeeds or not: a failing
	// migration is retried by every run of the step (each deploy's `up`),
	// and sqlx records no failed row for it, so each attempt takes a new
	// backup. Pruning keeps them at `keep`, and the newest, this run's, is
	// never among those removed. A prune that fails is not the run's error.
	if let Err(source) = migrator.run(pool).await {
		let _ = prune(&backup_dir, &stem, options.keep);
		return Err(Refused::Apply { backup, source });
	}

	let after = drift(pool, migrator).await.map_err(Refused::Read)?;
	if !after.is_current() {
		let _ = prune(&backup_dir, &stem, options.keep);
		return Err(Refused::StillBehind(after));
	}

	let pruned = prune(&backup_dir, &stem, options.keep)?;
	Ok(Outcome::Applied {
		backup,
		applied: before.pending,
		pruned,
	})
}

/// How many of its own backups `database_url`'s backup directory holds,
/// and their bytes: what `metrics::deploy` exports. `(0, 0)` when there is
/// none or it cannot be read.
#[must_use]
pub fn backups_held(database_url: &str) -> (u64, u64) {
	let Ok(connect) = SqliteConnectOptions::from_str(database_url) else {
		return (0, 0);
	};
	let path = connect.get_filename();
	let dir = path.parent().unwrap_or_else(|| Path::new(".")).join(BACKUP_DIR);
	let stem = path.file_stem().map_or_else(|| String::from("database"), |stem| stem.to_string_lossy().into_owned());
	let Ok(entries) = std::fs::read_dir(dir) else {
		return (0, 0);
	};
	let mut held = (0, 0);
	for entry in entries.flatten() {
		let mine = entry.file_name().to_str().is_some_and(|name| is_backup_of(name, &stem));
		if let (true, Ok(meta)) = (mine, entry.metadata()) {
			if meta.is_file() {
				held.0 += 1;
				held.1 += meta.len();
			}
		}
	}
	held
}

/// The file name a backup taken at `now`, before `first_pending`, gets.
/// Fixed-width, so names sort as the times they were taken.
fn backup_name(stem: &str, first_pending: &str, now: DateTime<Utc>) -> String {
	let mut name = String::from(stem);
	let _ = write!(name, "-{}-before-{first_pending}.db", now.format("%Y%m%dT%H%M%SZ"));
	name
}

/// Is `name` one of this binary's backups of the database `stem`?
fn is_backup_of(name: &str, stem: &str) -> bool {
	name
		.strip_prefix(stem)
		.and_then(|rest| rest.strip_prefix('-'))
		.and_then(|rest| rest.strip_suffix(".db"))
		.and_then(|rest| rest.split_once("-before-"))
		.is_some_and(|(time, version)| time.len() == 16 && time.ends_with('Z') && !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()))
}

async fn back_up(pool: &SqlitePool, dir: &Path, stem: &str, first_pending: &str, now: DateTime<Utc>) -> Result<PathBuf, Refused> {
	std::fs::create_dir_all(dir).map_err(|source| Refused::BackupDir { path: dir.to_path_buf(), source })?;
	let path = dir.join(backup_name(stem, first_pending, now));
	if path.exists() {
		return Err(Refused::BackupExists(path));
	}

	if let Err(source) = sqlx::query("VACUUM INTO ?").bind(path.to_string_lossy().into_owned()).execute(pool).await {
		let _ = std::fs::remove_file(&path);
		return Err(Refused::Backup { path, source });
	}

	if let Err(reason) = verify(pool, &path).await {
		let _ = std::fs::remove_file(&path);
		return Err(Refused::Unverified { path, reason });
	}
	Ok(path)
}

/// Open `backup` read-only: it must pass `PRAGMA integrity_check` and hold
/// as many applied migrations as the live database.
async fn verify(live: &SqlitePool, backup: &Path) -> Result<(), String> {
	let applied = "SELECT COUNT(*) FROM _sqlx_migrations WHERE success";
	let has_table = "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')";

	let copy = SqlitePoolOptions::new()
		.max_connections(1)
		.connect_with(SqliteConnectOptions::new().filename(backup).read_only(true))
		.await
		.map_err(|err| err.to_string())?;
	let checked = async {
		let integrity: Vec<String> = sqlx::query_scalar("PRAGMA integrity_check").fetch_all(&copy).await.map_err(|err| err.to_string())?;
		if integrity != ["ok"] {
			return Err(integrity.join("; "));
		}
		let live_has: bool = sqlx::query_scalar(has_table).fetch_one(live).await.map_err(|err| err.to_string())?;
		if !live_has {
			return Ok(());
		}
		let live_count: i64 = sqlx::query_scalar(applied).fetch_one(live).await.map_err(|err| err.to_string())?;
		let copy_count: i64 = sqlx::query_scalar(applied).fetch_one(&copy).await.map_err(|err| err.to_string())?;
		if live_count == copy_count {
			Ok(())
		} else {
			let mut reason = String::from("it holds ");
			let _ = write!(reason, "{copy_count} applied migrations and the database {live_count}");
			Err(reason)
		}
	}
	.await;
	copy.close().await;
	checked
}

/// The discard site (module doc, step 5): remove this module's backups of
/// `stem` in `dir` beyond the newest `keep`.
/// Anything else in `dir` is left alone, and so is a missing `dir`.
fn prune(dir: &Path, stem: &str, keep: usize) -> Result<Vec<PathBuf>, Refused> {
	let failed = |source| Refused::Prune { path: dir.to_path_buf(), source };
	let entries = match std::fs::read_dir(dir) {
		Ok(entries) => entries,
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
		Err(err) => return Err(failed(err)),
	};
	let mut names = Vec::new();
	for entry in entries {
		let entry = entry.map_err(failed)?;
		if let Some(name) = entry.file_name().to_str() {
			if is_backup_of(name, stem) && entry.file_type().map_err(failed)?.is_file() {
				names.push(name.to_owned());
			}
		}
	}
	names.sort_unstable_by(|a, b| b.cmp(a));
	let mut pruned = Vec::new();
	for name in names.into_iter().skip(keep.max(1)) {
		let path = dir.join(name);
		std::fs::remove_file(&path).map_err(failed)?;
		pruned.push(path);
	}
	Ok(pruned)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::schema::MIGRATOR;
	use chrono::TimeZone;

	fn options(dir: &Path) -> Options {
		let mut url = String::from("sqlite://");
		url.push_str(&dir.join("hopium.db").to_string_lossy());
		Options {
			database_url: url,
			backup: Backup::Copy { dir: None },
			keep: usize::from(DEFAULT_KEEP_BACKUPS),
			init: false,
		}
	}

	fn up_versions() -> Vec<i64> {
		MIGRATOR.iter().filter(|m| !m.migration_type.is_down_migration()).map(|m| m.version).collect()
	}

	fn at(second: u32) -> DateTime<Utc> {
		Utc.with_ymd_and_hms(2026, 10, 31, 12, 0, second).unwrap()
	}

	async fn open(options: &Options) -> SqlitePool {
		SqlitePoolOptions::new()
			.max_connections(1)
			.connect_with(crate::db::connect_options(&options.database_url).unwrap().create_if_missing(true))
			.await
			.unwrap()
	}

	/// A database `behind` migrations behind this build, as home's was on
	/// 2026-10-30: migrated by the real history, then the newest `behind`
	/// undone by their own down migrations.
	async fn database_behind(options: &Options, behind: usize) -> SqlitePool {
		let pool = open(options).await;
		MIGRATOR.run(&pool).await.unwrap();
		let versions = up_versions();
		MIGRATOR.undo(&pool, versions[versions.len() - 1 - behind]).await.unwrap();
		pool
	}

	fn backups(dir: &Path) -> Vec<String> {
		let mut names: Vec<String> = std::fs::read_dir(dir.join(BACKUP_DIR))
			.map(|entries| entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect())
			.unwrap_or_default();
		names.sort();
		names
	}

	/// Done means (#563): a database N migrations behind is current after one
	/// run, with no manual step, and a verified copy of it as it was is kept.
	#[tokio::test]
	async fn a_database_behind_its_build_is_backed_up_then_brought_current() {
		let dir = tempfile::tempdir().unwrap();
		let options = options(dir.path());
		let pool = database_behind(&options, 5).await;
		assert_eq!(drift(&pool, &MIGRATOR).await.unwrap().pending.len(), 5);
		pool.close().await;

		let outcome = bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap();

		let Outcome::Applied { backup, applied, pruned } = outcome else {
			panic!("expected migrations applied, got {outcome:?}");
		};
		assert_eq!(applied.len(), 5, "{applied:?}");
		assert!(pruned.is_empty());
		let Some(Taken::Copy(backup)) = backup else {
			panic!("expected a copy, got {backup:?}");
		};
		let first_pending = up_versions()[up_versions().len() - 5].to_string();
		assert!(backup.ends_with(backup_name("hopium", &first_pending, at(0))), "{}", backup.display());

		let pool = open(&options).await;
		assert!(drift(&pool, &MIGRATOR).await.unwrap().is_current());
		let copy = SqlitePoolOptions::new()
			.max_connections(1)
			.connect_with(SqliteConnectOptions::new().filename(&backup).read_only(true))
			.await
			.unwrap();
		assert_eq!(drift(&copy, &MIGRATOR).await.unwrap().pending.len(), 5, "the backup is the database as it was");
	}

	/// Every start runs this: with nothing pending it takes no
	/// backup, and a database ahead of this build (a rollback) is left alone.
	#[tokio::test]
	async fn nothing_pending_takes_no_backup_even_ahead_of_the_build() {
		let dir = tempfile::tempdir().unwrap();
		let options = options(dir.path());
		let pool = open(&options).await;
		MIGRATOR.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (99991231000000, 'from the future', TRUE, X'00', 0)")
			.execute(&pool)
			.await
			.unwrap();
		pool.close().await;

		assert_eq!(bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap(), Outcome::Current { pruned: Vec::new() });
		assert!(backups(dir.path()).is_empty());
	}

	/// An unmounted volume is a missing file (or a fresh empty one), not a new
	/// host: refused, and nothing is created, unless `init` says otherwise.
	#[tokio::test]
	async fn a_missing_or_never_migrated_database_is_refused_without_init() {
		let dir = tempfile::tempdir().unwrap();
		let mut options = options(dir.path());

		let refused = bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap_err();
		assert!(matches!(refused, Refused::NoDatabase(_)), "{refused}");
		assert!(refused.to_string().contains("volume mounted"), "{refused}");
		assert!(!dir.path().join("hopium.db").exists(), "refusing creates nothing");

		open(&options).await.close().await;
		let refused = bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap_err();
		assert!(matches!(refused, Refused::NeverMigrated(_)), "{refused}");

		std::fs::remove_file(dir.path().join("hopium.db")).unwrap();
		options.init = true;
		let Outcome::Applied { backup, applied, .. } = bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap() else {
			panic!("init applies every migration");
		};
		assert_eq!(backup, None, "a database init just made holds nothing to back up");
		assert_eq!(applied.len(), up_versions().len());
	}

	/// A migration recorded as edited after it was applied is refused before
	/// any backup is taken, in `Drift`'s words.
	#[tokio::test]
	async fn a_drifted_database_is_refused_before_a_backup() {
		let dir = tempfile::tempdir().unwrap();
		let options = options(dir.path());
		let pool = database_behind(&options, 1).await;
		sqlx::query("UPDATE _sqlx_migrations SET checksum = X'00' WHERE version = ?")
			.bind(up_versions()[0])
			.execute(&pool)
			.await
			.unwrap();
		pool.close().await;

		let refused = bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap_err();
		assert!(matches!(refused, Refused::Drift(_)), "{refused}");
		assert!(refused.to_string().contains("modified after apply"), "{refused}");
		assert!(backups(dir.path()).is_empty());
	}

	/// Done means (#563): a failed migration says why, keeps its backup, and
	/// leaves the database as the last good migration left it.
	#[tokio::test]
	async fn a_failed_migration_says_why_and_keeps_the_backup() {
		let dir = tempfile::tempdir().unwrap();
		let source = dir.path().join("migrations");
		std::fs::create_dir(&source).unwrap();
		std::fs::write(source.join("1_first.sql"), "CREATE TABLE kept (id INTEGER PRIMARY KEY);").unwrap();
		let first = Migrator::new(source.as_path()).await.unwrap();
		std::fs::write(source.join("2_second.sql"), "CREATE TABLE fine (id INTEGER PRIMARY KEY);").unwrap();
		std::fs::write(source.join("3_broken.sql"), "INSERT INTO nowhere VALUES (1);").unwrap();
		let all = Migrator::new(source.as_path()).await.unwrap();

		let options = options(dir.path());
		let pool = open(&options).await;
		first.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO kept (id) VALUES (7)").execute(&pool).await.unwrap();
		pool.close().await;

		let refused = bring_current_at(&options, &all, at(0)).await.unwrap_err();
		let message = refused.to_string();
		assert!(matches!(refused, Refused::Apply { backup: Some(_), .. }), "{message}");
		assert!(message.contains("nowhere") && message.contains("before-2.db"), "{message}");
		assert_eq!(backups(dir.path()), ["hopium-20261031T120000Z-before-2.db"]);

		let pool = open(&options).await;
		let left = drift(&pool, &all).await.unwrap();
		assert_eq!(left.pending, ["3 broken"], "the migration before the broken one stays applied");
		let kept: i64 = sqlx::query_scalar("SELECT id FROM kept").fetch_one(&pool).await.unwrap();
		assert_eq!(kept, 7);
	}

	/// Done means (#780): a backup that does not verify is removed and
	/// nothing is applied. The live database here holds an index whose
	/// definition was rewritten under it, so its entries no longer match its
	/// table: `VACUUM INTO` copies the index as it is, and the copy then fails
	/// `PRAGMA integrity_check`. (A row breaking a CHECK would not do: a
	/// read-only connection, as `verify` opens, does not check CHECKs.)
	#[tokio::test]
	async fn a_backup_that_does_not_verify_is_removed_and_nothing_is_applied() {
		let dir = tempfile::tempdir().unwrap();
		let options = options(dir.path());
		let pool = database_behind(&options, 2).await;
		let pending = drift(&pool, &MIGRATOR).await.unwrap().pending;
		for statement in [
			"CREATE TABLE torn (a INTEGER, b INTEGER)",
			"CREATE INDEX torn_b ON torn (b)",
			"INSERT INTO torn (a, b) VALUES (1, 10), (2, 20)",
			"PRAGMA writable_schema = ON",
			"UPDATE sqlite_schema SET sql = 'CREATE INDEX torn_b ON torn (a)' WHERE name = 'torn_b'",
			"PRAGMA writable_schema = OFF",
		] {
			sqlx::query(statement).execute(&pool).await.unwrap();
		}
		assert_eq!(pending.len(), 2);
		pool.close().await;

		let refused = bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap_err();

		let message = refused.to_string();
		let Refused::Unverified { path, reason } = refused else {
			panic!("expected the backup refused as unverified, got {message}");
		};
		let first_pending = up_versions()[up_versions().len() - 2].to_string();
		assert_eq!(path, dir.path().join(BACKUP_DIR).join(backup_name("hopium", &first_pending, at(0))));
		assert!(reason.contains("torn"), "the reason is integrity_check's own: {reason}");
		assert!(message.contains(&path.display().to_string()) && message.contains(&reason), "{message}");
		assert!(message.contains("nothing was applied"), "{message}");
		assert!(!path.exists(), "the copy that did not verify is removed");
		assert!(backups(dir.path()).is_empty(), "nothing is left to be counted among the newest kept");

		let pool = open(&options).await;
		assert_eq!(drift(&pool, &MIGRATOR).await.unwrap().pending, pending, "no migration was applied");
	}

	/// A migration that fails is retried by every restart, and each attempt
	/// backs up again: the backups stay at `keep`, the newest kept.
	#[tokio::test]
	async fn a_migration_that_keeps_failing_keeps_its_backups_bounded() {
		let dir = tempfile::tempdir().unwrap();
		let source = dir.path().join("migrations");
		std::fs::create_dir(&source).unwrap();
		std::fs::write(source.join("1_first.sql"), "CREATE TABLE kept (id INTEGER PRIMARY KEY);").unwrap();
		let first = Migrator::new(source.as_path()).await.unwrap();
		std::fs::write(source.join("2_broken.sql"), "INSERT INTO nowhere VALUES (1);").unwrap();
		let all = Migrator::new(source.as_path()).await.unwrap();

		let mut options = options(dir.path());
		options.keep = 3;
		let pool = open(&options).await;
		first.run(&pool).await.unwrap();
		pool.close().await;

		for second in 0..7 {
			let refused = bring_current_at(&options, &all, at(second)).await.unwrap_err();
			assert!(matches!(refused, Refused::Apply { backup: Some(_), .. }), "{refused}");
		}
		assert_eq!(
			backups(dir.path()),
			[
				"hopium-20261031T120004Z-before-2.db",
				"hopium-20261031T120005Z-before-2.db",
				"hopium-20261031T120006Z-before-2.db",
			]
		);
	}

	/// Only this binary's backups count toward `keep`, newest kept, and a run
	/// with nothing pending prunes too, so lowering `keep` takes effect.
	#[tokio::test]
	async fn backups_beyond_keep_are_pruned_newest_first() {
		let dir = tempfile::tempdir().unwrap();
		let mut options = options(dir.path());
		options.keep = 2;
		let pool = database_behind(&options, 1).await;
		pool.close().await;
		let backup_dir = dir.path().join(BACKUP_DIR);
		std::fs::create_dir(&backup_dir).unwrap();
		for second in 1..=3 {
			std::fs::write(backup_dir.join(backup_name("hopium", "1", at(second))), "old").unwrap();
		}
		std::fs::write(backup_dir.join("hopium-by-hand.db"), "the owner's").unwrap();
		std::fs::write(backup_dir.join(backup_name("other", "1", at(1))), "another database's").unwrap();

		let Outcome::Applied { pruned, .. } = bring_current_at(&options, &MIGRATOR, at(9)).await.unwrap() else {
			panic!("one migration was pending");
		};
		assert_eq!(pruned.len(), 2, "{pruned:?}");
		let newest = backup_name("hopium", &up_versions()[up_versions().len() - 1].to_string(), at(9));
		assert_eq!(
			backups(dir.path()),
			[
				String::from("hopium-20261031T120003Z-before-1.db"),
				newest,
				String::from("hopium-by-hand.db"),
				String::from("other-20261031T120001Z-before-1.db"),
			]
		);

		options.keep = 1;
		let Outcome::Current { pruned } = bring_current_at(&options, &MIGRATOR, at(10)).await.unwrap() else {
			panic!("nothing was pending");
		};
		assert_eq!(pruned, [backup_dir.join("hopium-20261031T120003Z-before-1.db")]);
	}

	/// A stand-in for Litestream's control socket that answers every ask
	/// with `answer`, as its `POST /sync` does.
	fn litestream(socket: &Path, answer: &'static str) {
		use tokio::io::{AsyncReadExt, AsyncWriteExt};
		let listener = tokio::net::UnixListener::bind(socket).unwrap();
		tokio::spawn(async move {
			loop {
				let (mut stream, _) = listener.accept().await.unwrap();
				let mut asked = vec![0; 4096];
				assert!(stream.read(&mut asked).await.unwrap() > 0);
				let response = ["HTTP/1.0 200 OK\r\nContent-Length: ", &answer.len().to_string(), "\r\n\r\n", answer].concat();
				stream.write_all(response.as_bytes()).await.unwrap();
				stream.shutdown().await.unwrap();
			}
		});
	}

	/// A home run's options, its replica's level 1 ending at `sealed`.
	fn replica(dir: &Path, within: Duration, sealed: u64) -> Options {
		std::fs::create_dir_all(dir.join("litestream").join("ltx").join("0")).unwrap();
		let level_one = dir.join("litestream").join("ltx").join("1");
		std::fs::create_dir_all(&level_one).unwrap();
		let name = ["0000000000000001-", &replica::Txid(sealed).to_string(), ".ltx"].concat();
		std::fs::write(level_one.join(name), "ltx").unwrap();
		let snapshots = dir.join("litestream").join("ltx").join("9");
		std::fs::create_dir_all(&snapshots).unwrap();
		std::fs::write(snapshots.join("0000000000000001-0000000000000001.ltx"), "ltx").unwrap();
		Options {
			backup: Backup::Replica {
				socket: dir.join("control.sock"),
				replica: dir.join("litestream"),
				within,
			},
			..options(dir)
		}
	}

	/// Home's run (C1620): the backup is Litestream's replica, caught up
	/// first, and no copy of the database is made.
	#[tokio::test]
	async fn on_home_the_caught_up_replica_is_the_backup_and_nothing_is_copied() {
		let dir = tempfile::tempdir().unwrap();
		let options = replica(dir.path(), Duration::from_secs(10), 4660);
		database_behind(&options, 2).await.close().await;
		litestream(&dir.path().join("control.sock"), r#"{"status":"synced","txid":4660,"replicated_txid":4660}"#);

		let Outcome::Applied { backup, applied, .. } = bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap() else {
			panic!("two migrations were pending");
		};
		assert_eq!(backup, Some(Taken::Replica { txid: 4660, at: at(0) }));
		assert_eq!(applied.len(), 2);
		assert!(backups(dir.path()).is_empty(), "no copy is taken");
		let said = Outcome::Applied {
			backup,
			applied,
			pruned: Vec::new(),
		}
		.lines();
		assert!(
			said[0].starts_with("backed up to Litestream's replica at TXID 0000000000001234")
				&& said[0].contains("litestream restore -txid 0000000000001234")
				&& said[0].ends_with(" (sealed)"),
			"{said:?}"
		);
		let pool = open(&options).await;
		assert!(drift(&pool, &MIGRATOR).await.unwrap().is_current());
	}

	/// The step migrates while the old server still writes (#1301): a write
	/// that holds the database past the server's own 5 s busy timeout
	/// delays a migration, which waits up to [`MIGRATE_BUSY`], rather than
	/// refuses it.
	#[tokio::test]
	async fn a_migration_waits_out_a_busy_writer() {
		let dir = tempfile::tempdir().unwrap();
		let options = options(dir.path());
		let pool = database_behind(&options, 1).await;
		let mut writer = pool.acquire().await.unwrap();
		sqlx::query("BEGIN IMMEDIATE").execute(&mut *writer).await.unwrap();
		let held = tokio::spawn(async move {
			tokio::time::sleep(Duration::from_secs(7)).await;
			sqlx::query("COMMIT").execute(&mut *writer).await.unwrap();
		});
		let started = std::time::Instant::now();
		let outcome = bring_current_at(&options, &MIGRATOR, at(0)).await;
		held.await.unwrap();
		assert!(outcome.is_ok(), "{outcome:?}");
		assert!(started.elapsed() >= Duration::from_secs(6), "it waited for the writer: {:?}", started.elapsed());
		pool.close().await;
		assert!(drift(&open(&options).await, &MIGRATOR).await.unwrap().is_current());
	}

	/// A replica that is not caught up (here, no Litestream at all) is no
	/// backup: refused at the bound, and nothing is applied.
	#[tokio::test]
	async fn a_replica_not_caught_up_applies_nothing() {
		let dir = tempfile::tempdir().unwrap();
		let options = replica(dir.path(), Duration::from_millis(1200), 1);
		database_behind(&options, 1).await.close().await;

		let refused = bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap_err();
		assert!(matches!(refused, Refused::Replica { .. }), "{refused}");
		assert!(refused.to_string().contains("nothing was applied"), "{refused}");
		let pool = open(&options).await;
		assert_eq!(drift(&pool, &MIGRATOR).await.unwrap().pending.len(), 1);
	}

	/// With nothing pending, a replica run asks Litestream nothing: an
	/// ordinary `up` costs one read, whether or not Litestream is up.
	#[tokio::test]
	async fn nothing_pending_asks_the_replica_nothing() {
		let dir = tempfile::tempdir().unwrap();
		let options = replica(dir.path(), Duration::from_secs(60), 1);
		let pool = open(&options).await;
		MIGRATOR.run(&pool).await.unwrap();
		pool.close().await;
		assert_eq!(bring_current_at(&options, &MIGRATOR, at(0)).await.unwrap(), Outcome::Current { pruned: Vec::new() });
	}

	/// The server's start (`main.rs`): it serves a current database or one
	/// ahead of its build, and refuses one missing, never migrated, drifted
	/// or behind, creating nothing.
	#[tokio::test]
	async fn the_start_serves_only_a_database_that_is_not_behind() {
		let dir = tempfile::tempdir().unwrap();
		let options = options(dir.path());
		let refused = require_current(&options.database_url, &MIGRATOR).await.unwrap_err();
		assert!(matches!(refused, Refused::NoDatabase(_)), "{refused}");
		assert!(!dir.path().join("hopium.db").exists(), "the start creates no database");

		open(&options).await.close().await;
		let refused = require_current(&options.database_url, &MIGRATOR).await.unwrap_err();
		assert!(matches!(refused, Refused::NeverMigrated(_)), "{refused}");
		std::fs::remove_file(dir.path().join("hopium.db")).unwrap();

		let pool = database_behind(&options, 1).await;
		let refused = require_current(&options.database_url, &MIGRATOR).await.unwrap_err();
		assert!(matches!(refused, Refused::Behind(_)), "{refused}");
		assert!(refused.to_string().contains("file_host --migrate"), "{refused}");

		MIGRATOR.run(&pool).await.unwrap();
		require_current(&options.database_url, &MIGRATOR).await.unwrap();
		sqlx::query("INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (99991231000000, 'from the future', TRUE, X'00', 0)")
			.execute(&pool)
			.await
			.unwrap();
		require_current(&options.database_url, &MIGRATOR).await.unwrap();

		sqlx::query("UPDATE _sqlx_migrations SET checksum = X'00' WHERE version = ?")
			.bind(up_versions()[0])
			.execute(&pool)
			.await
			.unwrap();
		pool.close().await;
		let refused = require_current(&options.database_url, &MIGRATOR).await.unwrap_err();
		assert!(matches!(refused, Refused::Drift(_)), "{refused}");
	}

	/// What the metrics sweep reads: only this module's backups count.
	#[test]
	fn backups_held_counts_only_its_own() {
		let dir = tempfile::tempdir().unwrap();
		let options = options(dir.path());
		assert_eq!(backups_held(&options.database_url), (0, 0));
		let backup_dir = dir.path().join(BACKUP_DIR);
		std::fs::create_dir(&backup_dir).unwrap();
		std::fs::write(backup_dir.join(backup_name("hopium", "1", at(1))), "four").unwrap();
		std::fs::write(backup_dir.join(backup_name("hopium", "2", at(2))), "sixsix").unwrap();
		std::fs::write(backup_dir.join("hopium-by-hand.db"), "the owner's").unwrap();
		assert_eq!(backups_held(&options.database_url), (2, 10));
	}

	#[test]
	fn only_names_this_binary_writes_are_its_backups() {
		assert!(is_backup_of(&backup_name("hopium", "20261031000400", at(0)), "hopium"));
		assert!(!is_backup_of("hopium-20261031T120000Z-before-.db", "hopium"));
		assert!(!is_backup_of("hopium-copy.db", "hopium"));
		assert!(!is_backup_of("hopium.db", "hopium"));
		assert!(!is_backup_of(&backup_name("hopium-old", "1", at(0)), "hopium"));
	}
}
