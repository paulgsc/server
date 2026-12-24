//! Whether the backup of home's database is still being taken (server#1664).
//!
//! Litestream (`infra/compose/litestream.yml`) copies the database to its
//! replica every second. Between deploys that migrate, nothing else looks at
//! it, so one that stopped would be found when the replica was needed.
//!
//! **Asked, not read from its metrics.** Litestream's own metrics listener
//! cannot say this: measured on 0.5.18 (2026-12-23), a replica it could no
//! longer write, beside a database still being written, left
//! `litestream_sync_error_count` at 0 and `litestream_sync_count` rising.
//! Those count its reading the database, and for a replica on a local disk
//! it exports nothing of the writing. Its control socket does say: asked to
//! sync and wait, it answers the database's newest transaction and the
//! replica's (`migrate::replica`, the question a migrating run asks).
//!
//! **And seen on disk.** It answers from memory, so a replica whose files are
//! gone is still "current" to it. A yes counts only when the replica's files
//! hold a snapshot and join up from it to that transaction, none missing
//! (`migrate::replica::caught_up`).
//!
//! **Only such a yes moves the time.** `database_backup_current_timestamp_seconds`
//! is when the replica last held the database's newest transaction, set by
//! that alone. A Litestream that is stopped, hangs or cannot write,
//! a socket that is not mounted, and a watcher that died all leave it
//! where it was, or never set it, and home's alerts read both
//! (`infra/prometheus/rules/home.yml`, `database-backup`).
//!
//! **A process of its own** (`Job::BackupWatch`, `file-host-backup-watch` in
//! `infra/compose/file_host.yml`), by the rule of one job per process
//! (#1280): inside the server it would go quiet with it. It opens no
//! database: it has Litestream's socket, and the storage read-only, for the
//! replica's file names.
//!
//! **What it can't see:** whether a restore works, a file damaged where it
//! lies, and the disk the replica shares with the database.
//!
//! It asks Litestream to do what it does each second anyway, and writes
//! nothing itself.

use crate::migrate::replica::{caught_up, REPLICA, SOCKET};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// How often it is asked.
const EVERY: Duration = Duration::from_secs(60);

/// How long one ask waits for the replica to catch up. A whole
/// new copy after a restart holds it longer; the next ask asks again.
const WITHIN: Duration = Duration::from_secs(30);

/// Watch the backup of `database`, the path Litestream's configuration names
/// it at, until `cancel`: the one worker of `Job::BackupWatch`.
#[must_use]
pub fn start(database: PathBuf, cancel: CancellationToken) -> JoinHandle<()> {
	tokio::spawn(async move {
		let mut tick = tokio::time::interval(EVERY);
		tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
		loop {
			tokio::select! {
				() = cancel.cancelled() => return,
				_ = tick.tick() => look(Path::new(SOCKET), &database, Path::new(REPLICA), WITHIN).await,
			}
		}
	})
}

/// Ask once, and record the time if the replica is current. If not, why, in
/// the log at every ask: the alert sends the owner to its last lines, and the
/// reason now may not be the one it began with.
async fn look(socket: &Path, database: &Path, replica: &Path, within: Duration) {
	match caught_up(socket, database, replica, within).await {
		Ok(()) => record(chrono::Utc::now().timestamp()),
		Err(why) => tracing::warn!(why = %why, "the database's backup is not confirmed current"),
	}
}

/// The replica held the database's newest transaction at `at`.
fn record(at: i64) {
	#[allow(clippy::cast_precision_loss)] // seconds since 1970
	metrics::gauge!("database_backup_current_timestamp_seconds").set(at as f64);
}

#[cfg(test)]
mod tests {
	use super::look;
	use crate::migrate::replica::Txid;
	use metrics_util::debugging::{DebugValue, DebuggingRecorder};
	use std::path::Path;
	use std::time::Duration;
	use tokio::io::{AsyncReadExt, AsyncWriteExt};
	use tokio::net::UnixListener;

	const WITHIN: Duration = Duration::from_millis(300);

	/// What stands at the socket.
	enum Litestream {
		/// Nothing listens.
		Stopped,
		/// It takes the ask and never answers.
		Hangs,
		Answers(&'static str),
	}
	use Litestream::{Answers, Hangs, Stopped};

	/// A replica's files: the level, and the TXIDs each begins and ends at.
	type Files<'a> = &'a [(u8, u64, u64)];

	/// Whether one look moved the time, beside this Litestream and a replica
	/// of these files.
	fn moved(litestream: &Litestream, files: Files<'_>) -> bool {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let replica = dir.path().join("replica");
		for (level, min, max) in files {
			let level = replica.join("ltx").join(level.to_string());
			std::fs::create_dir_all(&level).unwrap();
			std::fs::write(
				level.join([Txid(*min).to_string(), "-".to_owned(), Txid(*max).to_string(), ".ltx".to_owned()].concat()),
				[0; 100],
			)
			.unwrap();
		}
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
		metrics::with_local_recorder(&recorder, || {
			runtime.block_on(async {
				let answer = match *litestream {
					Stopped => return look(&socket, Path::new("/app/dbs/hopium.db"), &replica, WITHIN).await,
					Hangs => None,
					Answers(answer) => Some(answer),
				};
				let listener = UnixListener::bind(&socket).unwrap();
				let served = tokio::spawn(async move {
					let (mut stream, _) = listener.accept().await.unwrap();
					let mut asked = vec![0; 4096];
					assert!(stream.read(&mut asked).await.unwrap() > 0);
					match answer {
						Some(answer) => stream.write_all(answer.as_bytes()).await.unwrap(),
						None => std::future::pending::<()>().await,
					}
				});
				look(&socket, Path::new("/app/dbs/hopium.db"), &replica, WITHIN).await;
				served.abort();
			});
		});
		snapshotter
			.snapshot()
			.into_vec()
			.into_iter()
			.any(|(key, _, _, value)| key.key().name() == "database_backup_current_timestamp_seconds" && matches!(value, DebugValue::Gauge(at) if at.into_inner() > 1.0e9))
	}

	/// Nothing written since the last ask, and the replica level at TXID 4.
	const LEVEL: &str = "HTTP/1.0 200 OK\r\n\r\n{\"status\":\"no_change\",\"path\":\"/app/dbs/hopium.db\",\"txid\":4,\"replicated_txid\":4}";
	/// A snapshot, and what was written since, compacted and not yet.
	const WHOLE: Files<'_> = &[(0, 3, 3), (0, 4, 4), (1, 2, 3), (9, 1, 1)];

	/// The answers Litestream 0.5.18 gave on 2026-12-23: only a replica that
	/// holds the database's newest transaction moves the time, a database
	/// nothing writes included.
	#[test]
	fn only_a_replica_that_caught_up_moves_the_time() {
		assert!(moved(&Answers(LEVEL), WHOLE));
		let behind = "HTTP/1.0 200 OK\r\n\r\n{\"status\":\"synced_local\",\"path\":\"/app/dbs/hopium.db\",\"txid\":9,\"replicated_txid\":7}";
		assert!(!moved(&Answers(behind), &[(9, 1, 9)]), "behind");
		let unwritable = "HTTP/1.0 500 Internal Server Error\r\n\r\n{\"error\":\"sync database: replica sync: write ltx file: open /app/dbs/litestream/hopium/ltx/0/0000000000000003-0000000000000003.ltx.tmp: operation not permitted\"}";
		assert!(!moved(&Answers(unwritable), WHOLE), "a replica it cannot write");
		assert!(!moved(&Hangs, WHOLE), "a Litestream that takes the ask and hangs");
		assert!(!moved(&Stopped, WHOLE), "a stopped Litestream");
	}

	/// Litestream says "current" from memory: a yes the replica's files do
	/// not bear out moves nothing.
	#[test]
	fn a_yes_its_files_do_not_bear_out_moves_nothing() {
		assert!(!moved(&Answers(LEVEL), &[]), "its files were deleted");
		assert!(!moved(&Answers(LEVEL), &[(0, 4, 4), (1, 1, 4)]), "no snapshot to restore from");
		assert!(!moved(&Answers(LEVEL), &[(1, 2, 3), (9, 1, 1)]), "its files end before the newest transaction");
		assert!(!moved(&Answers(LEVEL), &[(0, 4, 4), (9, 1, 1)]), "files between the snapshot and the newest are missing");
		assert!(!moved(&Answers(LEVEL), &[(0, 4, 4), (1, 2, 2), (9, 1, 1)]), "one file is missing");
		assert!(moved(&Answers(LEVEL), &[(0, 4, 4), (2, 2, 3), (9, 1, 1)]), "a level above 1 holds what joins them");
		assert!(
			moved(&Answers(LEVEL), &[(0, 4, 4), (1, 2, 2), (3, 1, 3), (9, 1, 1)]),
			"a file that ends earlier takes nothing back"
		);
		assert!(
			moved(&Answers(LEVEL), &[(0, 4, 4), (9, 1, 1), (9, 1, 3)]),
			"the newest snapshot, not an older one, is where it starts"
		);
		assert!(moved(&Answers(LEVEL), &[(9, 1, 4)]), "long unwritten: the snapshot alone holds it");
	}
}
