//! What home's render worker has made of the weeks home holds, read from the
//! drive they share (paulgsc/some-ui#2635, CW5).
//!
//! The worker (`infra/render/render-calls.sh`) keeps each week's video in
//! `renders/call/<from>/call.mp4`, or, for a week that is a series of parts
//! (paulgsc/some-ui#2918), each part's: part 1's there and part k's in
//! `renders/call/<from>-p<k>/call.mp4`, with how many in
//! `renders/call/<from>.parts` ([`parts`]). Everything below counts a part
//! as an episode of its own, keyed as `call_week_repo::video` keys it. It
//! stamps each pass it starts in `renders/call-worker/last-pass`, and keeps
//! a part's last failed attempt in `renders/call-worker/<key>.failed.log`, all under `STORAGE`, which this
//! server mounts at `/app/dbs` and the worker's `/renders` is a folder of
//! (`infra/compose/call-render.yml`). Every tick of the call weeks worker
//! reads those against `call_week` for the CALL dashboard and the
//! `CallRender*` alerts (`metrics::call_weeks::record_renders`).
//!
//! A week whose video the owner let go from My data (`feeds::videos::let_go`) is
//! counted apart, never as waiting (CW8).
//!
//! The same folder carries the batch lane's files (`super::lane`): `lane`,
//! the decision this server writes for the worker, and `job` and `peak`, the
//! job in progress and what its kind needs, which the worker writes (LA5).
//!
//! It reads file names and one number, never a week's words or a log's.
//! Cost: one read of `call_week`'s days and up to two `stat`s per week held,
//! each minute; the table grows by a week a week.
//!
//! [`disk`] reads what the call takes of that drive, for the CALL dashboard
//! and the `CallRenderCacheFull` and `HomeDriveLow` alerts: the bytes of the
//! videos kept for good and of the waiting weeks' work (their step caches),
//! when the worker last wrote a cache warning (a step past the render
//! policy's budget, `renders/call-worker/*.cache.log`), and the drive's free
//! and total bytes. Cost: a `stat` per file under `renders/` (about eighty a
//! week rendered) and one `statvfs`, each minute.

use chrono::DateTime;
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};

/// The video's file in a week's folder.
pub const VIDEO: &str = "call.mp4";

/// Where the worker keeps each week's video, as this server sees it.
pub const RENDERS_FOLDER: &str = "/app/dbs/renders/call";

/// Where the worker says how its passes went, as this server sees it.
pub const STATUS_FOLDER: &str = "/app/dbs/renders/call-worker";

/// Where the worker keeps a waiting week's work and step cache between
/// attempts, as this server sees it.
pub const WORK_FOLDER: &str = "/app/dbs/renders/call-work";

/// A file the render worker writes, as one tick read it (#1207).
///
/// There is none ([`Reading::Absent`]: the worker never wrote it), it read,
/// or it is there and could not be read or does not say what it should
/// ([`Reading::Unreadable`]). Unreadable is never absent: it is `NaN` on its
/// gauge, a gap, never 0 or the last value (OA6).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Reading<T> {
	/// Not there.
	#[default]
	Absent,
	/// There, and read.
	Read(T),
	/// There, and not read.
	Unreadable,
}

impl Reading<i64> {
	/// The newer of two times. A time read beside one unreadable is still a
	/// lower bound on the newest, so it is kept, and a warning known to be
	/// recent still tells (`CallRenderCacheFull` asks only whether there was
	/// one in the last day); the unreadable one is held open by its caller
	/// (`call_weeks::observe_renders`). Unknown only when nothing read.
	#[must_use]
	pub const fn newest(self, other: Self) -> Self {
		match (self, other) {
			(Self::Read(one), Self::Read(two)) => Self::Read(if one > two { one } else { two }),
			(Self::Read(at), Self::Absent | Self::Unreadable) | (Self::Absent | Self::Unreadable, Self::Read(at)) => Self::Read(at),
			(Self::Unreadable, _) | (_, Self::Unreadable) => Self::Unreadable,
			(Self::Absent, Self::Absent) => Self::Absent,
		}
	}

	/// The gauge's value: 0 when absent (the alerts on these times read only
	/// above 0), the time when read, `NaN` when unreadable.
	#[must_use]
	#[allow(clippy::cast_precision_loss)] // Unix seconds, far below 2^52
	pub const fn gauge(self) -> f64 {
		match self {
			Self::Absent => 0.0,
			Self::Read(at) => at as f64,
			Self::Unreadable => f64::NAN,
		}
	}
}

/// What the call takes of the drive that keeps it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Disk {
	/// Bytes of every video kept for good, and what each was made from.
	pub videos_bytes: u64,
	/// Bytes of the waiting weeks' work and step caches.
	pub work_bytes: u64,
	/// Unix seconds of the newest cache warning, if one was ever written.
	pub cache_warning_at: Reading<i64>,
	/// The drive's bytes free to the worker and its size; `None` only when
	/// `statvfs` fails.
	pub drive: Option<(u64, u64)>,
}

impl Disk {
	/// What two of the render worker's jobs take of the drive together: their
	/// bytes added, their newest cache warning, and the drive (one drive keeps
	/// both).
	#[must_use]
	pub fn and(self, other: &Self) -> Self {
		Self {
			videos_bytes: self.videos_bytes.saturating_add(other.videos_bytes),
			work_bytes: self.work_bytes.saturating_add(other.work_bytes),
			cache_warning_at: self.cache_warning_at.newest(other.cache_warning_at),
			drive: self.drive.or(other.drive),
		}
	}
}

/// Reads what the call takes of the drive (the module doc).
pub async fn disk(renders: &Path, work: &Path, status: &Path) -> Disk {
	Disk {
		videos_bytes: bytes_under(renders).await,
		work_bytes: bytes_under(work).await,
		cache_warning_at: newest_cache_warning(status).await,
		drive: drive(renders.parent().unwrap_or(renders)),
	}
}

/// Every file's bytes under `dir`, not following links; nothing when it is
/// missing.
pub(crate) async fn bytes_under(dir: &Path) -> u64 {
	let mut total = 0_u64;
	let mut folders = vec![dir.to_path_buf()];
	while let Some(folder) = folders.pop() {
		let Ok(mut entries) = tokio::fs::read_dir(&folder).await else {
			continue;
		};
		while let Ok(Some(entry)) = entries.next_entry().await {
			// `DirEntry::metadata` does not follow a link.
			let Ok(meta) = entry.metadata().await else {
				continue;
			};
			if meta.is_dir() {
				folders.push(entry.path());
			} else {
				total = total.saturating_add(meta.len());
			}
		}
	}
	total
}

/// When the newest `*.cache.log` in `status` was written: absent when there
/// is none (or no `status` yet), unreadable when the folder or a warning's
/// time can't be read (#1207).
async fn newest_cache_warning(status: &Path) -> Reading<i64> {
	let mut entries = match tokio::fs::read_dir(status).await {
		Ok(entries) => entries,
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Reading::Absent,
		Err(_) => return Reading::Unreadable,
	};
	let mut newest = Reading::Absent;
	loop {
		let entry = match entries.next_entry().await {
			Ok(Some(entry)) => entry,
			Ok(None) => return newest,
			Err(_) => return Reading::Unreadable,
		};
		// The worker writes a warning as a hidden `.<name>.cache.log` and then
		// moves or removes it; one a killed attempt left behind was never
		// published either: never one to read.
		let name = entry.file_name();
		let name = name.to_string_lossy();
		if name.starts_with('.') || !name.ends_with(".cache.log") {
			continue;
		}
		let at = match entry.metadata().await.and_then(|meta| meta.modified()) {
			Ok(at) => at,
			// Removed between the listing and this read: not there.
			Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
			Err(_) => return Reading::Unreadable,
		};
		let Ok(since) = at.duration_since(std::time::UNIX_EPOCH) else {
			return Reading::Unreadable;
		};
		let at = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
		newest = newest.newest(Reading::Read(at));
	}
}

/// The drive's bytes free to an unprivileged writer, and its size.
fn drive(path: &Path) -> Option<(u64, u64)> {
	let stat = rustix::fs::statvfs(path).ok()?;
	let block = stat.f_frsize;
	Some((stat.f_bavail.saturating_mul(block), stat.f_blocks.saturating_mul(block)))
}

/// What the worker has made of the weeks home holds, counted by episode:
/// each part of a week that is a series counts as one (paulgsc/some-ui#2918),
/// a week of one video as one, as before.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Renders {
	/// Episodes (weeks, or their parts) home holds.
	pub held: usize,
	/// Of those, weeks whose video the owner let go from My data (CW8): never
	/// waiting, and never rendered again.
	pub let_go: usize,
	/// Of those, weeks with no video yet, and not let go.
	pub waiting: usize,
	/// Of those, weeks whose last attempt failed.
	pub failed: usize,
	/// Unix seconds when home took the week that has waited longest, if any
	/// waits.
	pub oldest_waiting_taken: Option<i64>,
	/// Unix seconds when the worker last started a pass, if it ever has.
	pub worker_last_pass: Reading<i64>,
}

/// Reads what the worker has made of each week home holds.
///
/// # Errors
/// A storage failure reading `call_week`. A file that cannot be read counts
/// as missing: a video that cannot be seen is a week still waiting.
pub async fn observe(db: &SqlitePool, renders: &Path, status: &Path) -> Result<Renders, sqlx::Error> {
	let (held, let_go) = held(db, renders).await?;
	Ok(tally(&held, &let_go, renders, status, VIDEO).await)
}

/// How many parts the worker found the week of `week` is.
///
/// Read from `<renders>/<week>.parts` (paulgsc/some-ui#2918), which it writes
/// from the recorder's `render call-parts` before it records the week's first
/// part, and drops only when it takes in a newer revision of a week no part
/// of which is made (paulgsc/server#879, C380). A week it has not looked at yet, or one rendered before
/// parts, is one part, as every week was.
pub async fn parts(renders: &Path, week: &str) -> u32 {
	parts_read(renders, week).await.unwrap_or(1)
}

/// [`parts`], strictly.
///
/// A parts file that is there but can't be read, or that names no count,
/// is an error rather than one part. Letting a part go must never take a
/// series for a week of one video, which would let the whole week go with
/// its first part.
///
/// # Errors
/// The drive refusing the read, or a file that names no count.
pub async fn parts_read(renders: &Path, week: &str) -> std::io::Result<u32> {
	let text = match tokio::fs::read_to_string(renders.join(String::from(week) + PARTS)).await {
		Ok(text) => text,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(1),
		Err(error) => return Err(error),
	};
	text
		.trim()
		.parse::<u32>()
		.ok()
		.filter(|of| (1..=call_week_repo::video::MOST_PARTS).contains(of))
		.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "a week's parts file names no count of parts"))
}

/// The file beside a week's folder that says how many parts it is.
pub const PARTS: &str = ".parts";

/// The keys of each part of the week of `week`, first to last: the week's day
/// for part 1, `<day>-p<k>` after (`call_week_repo::video::split_key`).
pub async fn part_keys(renders: &Path, week: &str) -> Vec<String> {
	(1..=parts(renders, week).await).map(|part| call_week_repo::video::part_key(week, part)).collect()
}

/// Each part of each week home holds, and the parts of those the owner let
/// go, by key.
///
/// # Errors
/// A storage failure reading `call_week`.
pub(crate) async fn held(db: &SqlitePool, renders: &Path) -> Result<(Vec<Held>, Vec<String>), sqlx::Error> {
	let (weeks, let_go) = {
		let mut conn = db.acquire().await?;
		(call_week_repo::taken(&mut conn).await?, call_week_repo::video::let_go(&mut conn).await?)
	};
	let mut held = Vec::with_capacity(weeks.len());
	for week in weeks {
		for key in part_keys(renders, &week.from).await {
			held.push(Held {
				key,
				taken_at: week.taken_at.clone(),
			});
		}
	}
	Ok((held, let_go))
}

/// An episode a feed holds, as [`tally`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Held {
	/// Its folder's name under the feed's renders and status folders: one
	/// plain path segment, by its table's own checks.
	pub key: String,
	/// ISO-8601 UTC, when home took it.
	pub taken_at: String,
}

/// What the worker has made of a feed's episodes (the call's weeks, the
/// essays'): each is let go, rendered (`<renders>/<key>/<video>`),
/// or waiting, and failed when `<status>/<key>.failed.log` is there.
pub(crate) async fn tally(held: &[Held], let_go: &[String], renders: &Path, status: &Path, video: &str) -> Renders {
	let mut seen = Renders {
		held: held.len(),
		worker_last_pass: last_pass(status).await,
		..Renders::default()
	};
	for episode in held {
		if let_go.contains(&episode.key) {
			seen.let_go += 1;
			continue;
		}
		if exists(&renders.join(&episode.key).join(video)).await {
			continue;
		}
		seen.waiting += 1;
		let mut failed_log = episode.key.clone();
		failed_log.push_str(".failed.log");
		if exists(&status.join(failed_log)).await {
			seen.failed += 1;
		}
		if let Ok(taken) = DateTime::parse_from_rfc3339(&episode.taken_at) {
			let taken = taken.timestamp();
			seen.oldest_waiting_taken = Some(seen.oldest_waiting_taken.map_or(taken, |oldest| oldest.min(taken)));
		}
	}
	seen
}

/// Whether `path` is there; one that can't be read counts as missing.
pub(crate) async fn exists(path: &Path) -> bool {
	tokio::fs::try_exists(path).await.unwrap_or(false)
}

/// Every entry of `dir`, by name and path. A folder that is not there has
/// none; one that does not read, or stops reading part way, counts one
/// failure in `failed`, so a tidy that could not see an essay's files is a
/// failing tidy, never a quiet one, and an observation that could not see
/// them is unknown, never none.
pub(crate) async fn entries(dir: &Path, failed: &mut usize) -> Vec<(String, PathBuf)> {
	let mut found = Vec::new();
	let mut read = match tokio::fs::read_dir(dir).await {
		Ok(read) => read,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => return found,
		Err(_) => {
			*failed += 1;
			return found;
		}
	};
	loop {
		match read.next_entry().await {
			Ok(Some(entry)) => found.push((entry.file_name().to_string_lossy().into_owned(), entry.path())),
			Ok(None) => return found,
			Err(_) => {
				*failed += 1;
				return found;
			}
		}
	}
}

/// The worker's `last-pass`: Unix seconds on one line. Absent when the
/// worker never wrote one; unreadable when it is there and can't be read or
/// is not a time (#1207).
async fn last_pass(status: &Path) -> Reading<i64> {
	match tokio::fs::read_to_string(status.join("last-pass")).await {
		Ok(text) => text.trim().parse().map_or(Reading::Unreadable, Reading::Read),
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => Reading::Absent,
		Err(_) => Reading::Unreadable,
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use call_week_repo::Week;
	use sqlx::sqlite::SqlitePoolOptions;

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		crate::schema::MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	async fn hold(pool: &SqlitePool, from: &str, to: &str, taken_at: &str) {
		let mut conn = pool.acquire().await.unwrap();
		let week = Week { from, to, body: b"{}", taken_at };
		call_week_repo::keep(&mut conn, &week).await.unwrap();
	}

	#[tokio::test]
	async fn the_drive_reads_as_videos_work_cache_warnings_and_free_space() {
		let dir = tempfile::tempdir().unwrap();
		let (renders, work, status) = (dir.path().join("call"), dir.path().join("call-work"), dir.path().join("call-worker"));
		// One read: the drive's free space moves between two reads while other
		// tests write to the same disk (paulgsc/server#1003).
		let empty = disk(&renders, &work, &status).await;
		assert_eq!(
			empty,
			Disk {
				drive: empty.drive,
				..Disk::default()
			},
			"nothing rendered, nothing waiting, no warning"
		);

		std::fs::create_dir_all(renders.join("2026-10-30")).unwrap();
		std::fs::write(renders.join("2026-10-30").join("call.mp4"), [0_u8; 10]).unwrap();
		std::fs::write(renders.join("2026-10-30").join("01-open.wav"), [0_u8; 5]).unwrap();
		std::fs::create_dir_all(work.join("2026-11-06").join("cache").join("steps")).unwrap();
		std::fs::write(work.join("2026-11-06").join("cache").join("steps").join("a.mkv"), [0_u8; 20]).unwrap();
		std::fs::create_dir_all(&status).unwrap();
		std::fs::write(status.join("last-pass"), b"1").unwrap();
		std::fs::write(status.join("2026-11-06.cache.log"), b"cache warning: not cached").unwrap();

		let seen = disk(&renders, &work, &status).await;
		assert_eq!((seen.videos_bytes, seen.work_bytes), (15, 20));
		let other = Disk {
			videos_bytes: 1,
			work_bytes: 2,
			cache_warning_at: Reading::Read(i64::MAX),
			drive: None,
		};
		let both = seen.clone().and(&other);
		assert_eq!(
			(both.videos_bytes, both.work_bytes, both.cache_warning_at),
			(16, 22, Reading::Read(i64::MAX)),
			"both jobs' bytes and the newest warning"
		);
		assert_eq!(both.drive, seen.drive);
		assert!(matches!(seen.cache_warning_at, Reading::Read(at) if at > 1_700_000_000));
		let (free, size) = seen.drive.unwrap();
		assert!(size > 0 && free <= size);
	}

	/// #1207: a warning the worker is still writing (hidden, `.<name>`) is
	/// never read; none else is absent, never unreadable; a status that is
	/// not a folder is unreadable.
	#[tokio::test]
	async fn a_hidden_warning_is_never_read_and_none_is_absent() {
		let dir = tempfile::tempdir().unwrap();
		let status = dir.path().join("call-worker");
		assert_eq!(newest_cache_warning(&status).await, Reading::Absent, "no status yet");
		std::fs::create_dir_all(&status).unwrap();
		std::fs::write(status.join(".2026-11-06.cache.log"), b"").unwrap();
		assert_eq!(newest_cache_warning(&status).await, Reading::Absent, "being written");
		std::fs::write(status.join("2026-11-06.cache.log"), b"cache warning").unwrap();
		assert!(matches!(newest_cache_warning(&status).await, Reading::Read(_)));
		let file = dir.path().join("a-file");
		std::fs::write(&file, b"").unwrap();
		assert_eq!(newest_cache_warning(&file).await, Reading::Unreadable);
	}

	#[tokio::test]
	async fn each_week_held_reads_as_rendered_waiting_or_failed() {
		let (pool, dir) = (pool().await, tempfile::tempdir().unwrap());
		let (renders, status) = (dir.path().join("call"), dir.path().join("call-worker"));

		let nothing = observe(&pool, &renders, &status).await.unwrap();
		assert_eq!(nothing, Renders::default(), "no week held, no worker yet");

		hold(&pool, "2026-10-23", "2026-10-29", "2026-10-30T08:00:00.000Z").await;
		hold(&pool, "2026-10-30", "2026-11-05", "2026-11-06T08:00:00.000Z").await;
		hold(&pool, "2026-11-06", "2026-11-12", "2026-11-13T08:00:00.000Z").await;
		std::fs::create_dir_all(renders.join("2026-10-23")).unwrap();
		std::fs::write(renders.join("2026-10-23").join("call.mp4"), b"v").unwrap();
		// A folder without its video is not a video.
		std::fs::create_dir_all(renders.join("2026-11-06")).unwrap();
		std::fs::create_dir_all(&status).unwrap();
		std::fs::write(status.join("2026-10-30.failed.log"), b"the recorder exited 1\n").unwrap();
		std::fs::write(status.join("last-pass"), b"1794000000\n").unwrap();

		let seen = observe(&pool, &renders, &status).await.unwrap();
		assert_eq!(
			seen,
			Renders {
				held: 3,
				let_go: 0,
				waiting: 2,
				failed: 1,
				oldest_waiting_taken: Some(DateTime::parse_from_rfc3339("2026-11-06T08:00:00.000Z").unwrap().timestamp()),
				worker_last_pass: Reading::Read(1_794_000_000),
			}
		);

		std::fs::write(renders.join("2026-11-06").join("call.mp4"), b"v").unwrap();
		std::fs::create_dir_all(renders.join("2026-10-30")).unwrap();
		std::fs::write(renders.join("2026-10-30").join("call.mp4"), b"v").unwrap();
		std::fs::write(status.join("last-pass"), b"not a time").unwrap();
		let done = observe(&pool, &renders, &status).await.unwrap();
		assert_eq!((done.waiting, done.failed, done.oldest_waiting_taken), (0, 0, None), "a video counts whatever log is left");
		assert_eq!(done.worker_last_pass, Reading::Unreadable, "a stamp that is not a time is unreadable, never none (#1207)");

		// A week whose video was let go is counted apart, never as waiting.
		std::fs::remove_file(renders.join("2026-10-23").join("call.mp4")).unwrap();
		let mut conn = pool.acquire().await.unwrap();
		call_week_repo::video::record_link(&mut conn, "2026-10-23", "dQw4w9WgXcQ", "2026-11-07T12:00:00.000Z")
			.await
			.unwrap();
		let receipt = call_week_repo::video::Receipt {
			from: "2026-10-23".to_owned(),
			step: call_week_repo::video::Step::Video,
			youtube_id: "dQw4w9WgXcQ".to_owned(),
			size: 1,
			deleted_at: "2026-11-07T12:00:00.000Z".to_owned(),
		};
		call_week_repo::video::write_receipt(&mut conn, &receipt, 1).await.unwrap();
		drop(conn);
		let after = observe(&pool, &renders, &status).await.unwrap();
		assert_eq!((after.held, after.let_go, after.waiting, after.oldest_waiting_taken), (3, 1, 0, None));
	}
}
