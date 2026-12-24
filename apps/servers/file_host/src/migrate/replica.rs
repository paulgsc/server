//! Whether Litestream's replica holds the database as it is now, at a TXID it
//! can restore for as long as its retention: the backup a migrating run on
//! home takes (`migrate`, step 3).
//!
//! Two things, in order (C1621):
//!
//! 1. **Caught up.** Litestream (`infra/compose/litestream.yml`) listens on a
//!    control socket (`socket:` in `infra/litestream/litestream.yml`) that
//!    speaks HTTP. `POST /sync` with `wait` makes it read what the
//!    database's WAL holds that it has not, upload everything still pending
//!    to the replica, and answer the database's TXID (`txid`) and the
//!    replica's (`replicated_txid`). The replica holds the database as it is
//!    once the second has reached the first.
//! 2. **Sealed at level 1.** That alone is not a backup that lasts. Each sync
//!    uploads a level-0 file; every 30 s Litestream compacts the new ones
//!    into one level-1 file, and deletes level 0 five minutes later. A TXID
//!    restores (`litestream restore -txid`) only where a file ends, so once
//!    level 0 is gone, a TXID inside a level-1 file is gone with it: verified
//!    on 0.5.18 on 2026-11-28, where the TXID a sync had answered, merged
//!    with the writes that followed it into one level-1 file, answered "no
//!    matching backup files available" six minutes later. Level-1 files stay
//!    until the snapshot before them leaves the retention. So the run also
//!    waits, writing nothing, until a level-1 file ends at or after the TXID
//!    it caught up to, read from the replica's `ltx/1/` (`<min>-<max>.ltx`,
//!    each TXID 16 hex digits: the LTX file client's layout), and that end is
//!    the backup. A snapshot that ends there serves as well: 0.5.21 starts a
//!    new replica with one, and with no other file until the next write.
//!    A write the old server makes meanwhile only moves the end
//!    later; the migration's own writes come after it, so they are never in
//!    the file it ends. And the files from a snapshot to that end must all
//!    be there (#1673): with one missing Litestream answers as before, from
//!    memory, and restores nothing past the gap. That is refused once it has
//!    stood for [`MENDS`]: Litestream writes a level-0 file that is gone
//!    again at its next compaction (seen on 0.5.21), and one can be out of
//!    sight on home's drive for a moment. What mends any other is the next
//!    daily snapshot, not a longer wait.
//!
//! [`sealed`] asks again, a second apart, until both hold, or until its
//! bound. HTTP/1.0, so the answer is one body with its length, and the
//! socket closes after it: no client library for one request on one socket.

use serde::Deserialize;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::Instant;

/// Where Litestream's control socket is on home: the `litestream_socket`
/// volume (`infra/compose/litestream.yml`), at the path its configuration
/// names (`socket:` in `infra/litestream/litestream.yml`).
pub(crate) const SOCKET: &str = "/run/litestream/control.sock";

/// The replica's directory on home (`replica.path` in
/// `infra/litestream/litestream.yml`).
pub(crate) const REPLICA: &str = "/app/dbs/litestream/hopium";

/// The pause between two asks.
const AGAIN: Duration = Duration::from_secs(1);

/// How long files may be missing from the replica before it is refused: past
/// one compaction into level 1, every 30 s, that writes them again.
const MENDS: Duration = Duration::from_secs(90);

/// The least a whole LTX file takes, its header. Litestream restores from
/// none smaller.
const HEADER: u64 = 100;

/// A TXID as Litestream writes it: 16 hex digits, the form
/// `litestream restore -txid` takes.
pub(crate) struct Txid(pub(crate) u64);

impl std::fmt::Display for Txid {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{:016x}", self.0)
	}
}

/// What `POST /sync` answers when it synced.
#[derive(Debug, Deserialize)]
struct Synced {
	txid: u64,
	replicated_txid: u64,
}

/// What it answers when it did not.
#[derive(Debug, Deserialize)]
struct Failed {
	error: String,
}

/// What one ask found.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
	/// The replica holds the database's newest transaction, this TXID.
	CaughtUp(u64),
	/// Not yet, or Litestream not up yet: ask again while the bound allows.
	NotYet(String),
	/// Litestream answers and is still replicating: it said the replica is
	/// behind, or held the wait until it ended. A first sync, or a whole new
	/// copy after a restart, writes the database whole (#1301).
	Behind(String),
	/// An answer asking again cannot change: Litestream replicates no
	/// database at this path, or answered something this cannot read.
	Never(String),
}

/// The TXID the replica can restore the database at as it is now: the end
/// of a level-1 file at or after the TXID Litestream's replica caught up
/// to, asked at `socket` for `database` (the path as Litestream's
/// configuration names it, which is the path the database is opened at) and
/// read from `replica`'s `ltx/1/`, for up to `within`.
///
/// # Errors
///
/// Why it had not, when the bound passed or Litestream gave an answer that
/// asking again cannot change: [`Unsealed::writing`] only when Litestream
/// was answering and still at work, and the replica's files moved while it
/// waited.
pub(super) async fn sealed(socket: &Path, database: &Path, replica: &Path, within: Duration) -> Result<u64, Unsealed> {
	sealed_or_broken(socket, database, replica, within, MENDS).await
}

/// [`sealed`], refusing a replica with files missing once that has stood for
/// `mends`.
async fn sealed_or_broken(socket: &Path, database: &Path, replica: &Path, within: Duration, mends: Duration) -> Result<u64, Unsealed> {
	let deadline = Instant::now() + within;
	// What the replica holds now, to tell a Litestream at work from one that
	// answers but has stopped (frozen, deadlocked, or writing another
	// directory): one that writes nothing here in the whole wait is a fault
	// to look at, not a wait to repeat.
	let meta = meta_dir(database);
	let before = written(&[replica, &meta]);
	// The first TXID the replica caught up to, held while level 1 catches
	// up to it. The old server keeps serving and writing while the step
	// waits, so asking again would answer a newer TXID each time, ahead of
	// the last compaction for as long as writes go on: a target that moved
	// would never be sealed. A later seal past it still holds it (Codex on
	// #1277).
	let mut target = None;
	let mut broken_since = None;
	loop {
		let left = deadline.saturating_duration_since(Instant::now());
		let why = match target {
			Some(txid) => seal(replica, txid),
			// `ask` ends its own wait at `left`; this bound is for a socket
			// that never takes the request.
			None => match tokio::time::timeout(left + AGAIN, ask(socket, database, left)).await {
				Ok(Answer::CaughtUp(txid)) => {
					target = Some(txid);
					seal(replica, txid)
				}
				Ok(Answer::Never(why)) => return Err(Unsealed { why, writing: false }),
				Ok(Answer::NotYet(why)) => Err(Seal::Not(why)),
				Ok(Answer::Behind(why)) => Err(Seal::Writing(why)),
				Err(elapsed) => Err(Seal::Not(
					["its control socket took no request before the wait ended (", &elapsed.to_string(), ")"].concat(),
				)),
			},
		};
		if !matches!(why, Err(Seal::Broken(_))) {
			broken_since = None;
		}
		let (why, writing) = match why {
			Ok(end) => return Ok(end),
			Err(Seal::Broken(why)) => {
				if broken_since.get_or_insert_with(Instant::now).elapsed() >= mends {
					return Err(Unsealed { why, writing: false });
				}
				(why, false)
			}
			Err(Seal::Writing(why)) => (why, true),
			Err(Seal::Not(why)) => (why, false),
			Err(Seal::Never(why)) => return Err(Unsealed { why, writing: false }),
		};
		if Instant::now() + AGAIN >= deadline {
			// Moved only when both readings worked and differ.
			let after = written(&[replica, &meta]);
			let moved = matches!((&before, &after), (Ok(before), Ok(after)) if before != after);
			let still = if writing && !moved { "; nothing in the replica changed while it waited" } else { "" };
			return Err(Unsealed {
				why: ["not within ", &within.as_secs().to_string(), " s; its last answer: ", &why, still].concat(),
				writing: writing && moved,
			});
		}
		tokio::time::sleep(AGAIN).await;
	}
}

/// Why the replica held no restorable TXID ([`sealed`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Unsealed {
	pub(super) why: String,
	/// Litestream was answering and still at work: replicating (it said the
	/// replica is behind, or held the wait until it ended), or caught up and
	/// writing the level-1 file or snapshot that seals it. A replica it has
	/// just started, or one it copies whole again, writes the whole
	/// database, which a later run finds done (#1301). Anything else (no
	/// answer, an answer that cannot change, a directory that cannot be
	/// read or is not Litestream's) is not this.
	pub(super) writing: bool,
}

/// Why one look at the replica found no seal.
enum Seal {
	/// Litestream not answering yet, or answering an error.
	Not(String),
	/// Still replicating, or caught up with its level 1 or snapshot still
	/// being written.
	Writing(String),
	/// Files are missing from it: asking again seldom changes that, and does
	/// within [`MENDS`] where it does.
	Broken(String),
	/// Its directory cannot be read: asking again does not change that.
	Never(String),
}

/// The end of a level-1 file or of a snapshot, at or after `txid`, that the
/// files Litestream keeps restore to, read from `replica`'s `ltx/`; why not, when there is
/// none yet.
fn seal(replica: &Path, txid: u64) -> Result<u64, Seal> {
	// Caught up means Litestream wrote its replica, so a directory with
	// neither a level 0 nor a snapshot is not Litestream's: --replica-dir and
	// its configuration disagree, which waiting cannot change. A new
	// replica's first file is a level 0 in 0.5.18 and a snapshot in 0.5.21.
	let level = |level: u8| replica.join("ltx").join(level.to_string());
	if !level(0).is_dir() && !level(SNAPSHOTS).is_dir() {
		return Err(Seal::Never(
			[
				"the replica has caught up, but ",
				&replica.join("ltx").display().to_string(),
				" holds no files of it: is --replica-dir the replica Litestream's configuration names?",
			]
			.concat(),
		));
	}
	let level_one = level(1);
	// Level 0 does not count: it is gone in five minutes.
	let kept = Held::read(replica, 1).map_err(Seal::Never)?;
	let last = ltx_files(&level_one).map_err(Seal::Never)?.into_iter().map(|(_, max, _)| max).max();
	// With no snapshot at all it is no backup yet, though a level 1 from TXID
	// 1 on would restore: retention lets go of those files, not of a snapshot.
	if !kept.snapshots.is_empty() {
		// Where a kept file ends: level 1's, or a snapshot's own, which
		// restores by itself for as long as retention keeps it.
		let mut ends: Vec<u64> = kept.files.iter().chain(&kept.snapshots).map(|(_, max, _)| *max).filter(|end| *end >= txid).collect();
		ends.sort_unstable();
		if let Some(end) = ends.into_iter().rev().find(|end| kept.reach(*end) == Ok(*end)) {
			return Ok(end);
		}
	}
	match on_disk(replica, txid) {
		Err(Unwhole::NoSnapshot) => Err(Seal::Writing(
			[
				"the replica caught up to TXID ",
				&Txid(txid).to_string(),
				" but it holds no snapshot to restore it from yet (",
				&replica.join("ltx").join(SNAPSHOTS.to_string()).display().to_string(),
				")",
			]
			.concat(),
		)),
		Err(Unwhole::Broken(why)) => Err(Seal::Broken(
			[
				"the replica caught up to TXID ",
				&Txid(txid).to_string(),
				", but a restore would fail: ",
				&why,
				". Litestream's next daily snapshot (it begins at 00:00 UTC) mends the replica; restarting Litestream may not",
			]
			.concat(),
		)),
		Err(Unwhole::Unread(why)) => Err(Seal::Never(why)),
		Ok(()) => Err(Seal::Writing(
			[
				"the replica caught up to TXID ",
				&Txid(txid).to_string(),
				", and its level 1 (",
				&level_one.display().to_string(),
				") ends ",
				&last.map_or_else(|| String::from("nowhere yet"), |end| ["at ", &Txid(end).to_string()].concat()),
				": it waits for a compaction to seal it",
			]
			.concat(),
		)),
	}
}

/// Litestream's own directory beside `database` (0.5.18's `db.metaPath`:
/// `.<name>-litestream` in the database's directory), where it writes each
/// transaction as a level-0 file before it copies it to the replica. A
/// first sync spends its first minutes there, with the replica unchanged.
fn meta_dir(database: &Path) -> std::path::PathBuf {
	let name = database.file_name().map_or_else(Default::default, |name| name.to_string_lossy().into_owned());
	database.with_file_name([".", &name, "-litestream"].concat())
}

/// Every file under the `ltx/` levels of each of `roots` (the replica and
/// Litestream's own directory, [`meta_dir`]), by name and length, the files
/// Litestream is still writing (`.ltx.tmp`) included: what changes while it
/// replicates, compacts or snapshots. A file gone between its listing and
/// its length (retention, a `.tmp` renamed) is passed over; any other error
/// is the reading's, kept so two failed readings never look like a replica
/// that moved.
fn written(roots: &[&Path]) -> Result<Vec<(std::ffi::OsString, u64)>, std::io::ErrorKind> {
	let mut files = Vec::new();
	for root in roots {
		written_under(root, &mut files)?;
	}
	files.sort();
	Ok(files)
}

fn written_under(root: &Path, files: &mut Vec<(std::ffi::OsString, u64)>) -> Result<(), std::io::ErrorKind> {
	let levels = match std::fs::read_dir(root.join("ltx")) {
		Ok(levels) => levels,
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
		Err(err) => return Err(err.kind()),
	};
	for level in levels {
		let level = level.map_err(|err| err.kind())?;
		let entries = match std::fs::read_dir(level.path()) {
			Ok(entries) => entries,
			Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => continue,
			Err(err) => return Err(err.kind()),
		};
		for entry in entries {
			let entry = entry.map_err(|err| err.kind())?;
			match entry.metadata() {
				Ok(meta) => files.push((entry.path().into_os_string(), meta.len())),
				Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
				Err(err) => return Err(err.kind()),
			}
		}
	}
	Ok(())
}

/// Each LTX file in `dir`: the TXIDs it begins and ends at, by its name
/// (`<min>-<max>.ltx`, 16 hex digits each), and its length. A name of
/// another shape is not Litestream's and is passed over, and a missing
/// `dir` holds none.
fn ltx_files(dir: &Path) -> Result<Vec<(u64, u64, u64)>, String> {
	let unreadable = |err: std::io::Error| ["the replica's directory (", &dir.display().to_string(), ") cannot be read: ", &err.to_string()].concat();
	let entries = match std::fs::read_dir(dir) {
		Ok(entries) => entries,
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
		Err(err) => return Err(unreadable(err)),
	};
	let mut files = Vec::new();
	for entry in entries {
		let entry = match entry {
			Ok(entry) => entry,
			Err(err) => return Err(unreadable(err)),
		};
		let name = entry.file_name();
		let Some((min, max)) = name.to_str().and_then(|name| name.strip_suffix(".ltx")).and_then(|name| name.split_once('-')) else {
			continue;
		};
		if min.len() != 16 || max.len() != 16 {
			continue;
		}
		let (Ok(min), Ok(max)) = (u64::from_str_radix(min, 16), u64::from_str_radix(max, 16)) else {
			continue;
		};
		match entry.metadata() {
			Ok(meta) => files.push((min, max, meta.len())),
			// Removed since it was listed: Litestream's retention at work.
			Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
			Err(err) => return Err(unreadable(err)),
		}
	}
	Ok(files)
}

/// Whether `replica` holds the database's newest transaction, asked once at
/// `socket` for up to `within` and then read on disk (`crate::backup_watch`).
///
/// Both, since Litestream answers the replica's TXID from memory: measured
/// on 0.5.18 (2026-12-23), a replica whose files were all deleted still
/// answered as caught up, and could not be restored until its next
/// snapshot (a day's, or the one a restart of Litestream takes). How long the TXID stays restorable is [`sealed`]'s to say, for
/// a migrating run.
///
/// # Errors
/// Why not, or why it could not be said.
pub(crate) async fn caught_up(socket: &Path, database: &Path, replica: &Path, within: Duration) -> Result<(), String> {
	match tokio::time::timeout(within + AGAIN, ask(socket, database, within)).await {
		Ok(Answer::CaughtUp(txid)) => on_disk(replica, txid).map_err(|unwhole| {
			let why = match unwhole {
				Unwhole::NoSnapshot => String::from("the replica holds no snapshot to restore from"),
				Unwhole::Broken(why) | Unwhole::Unread(why) => why,
			};
			["it says the replica is current at TXID ", &Txid(txid).to_string(), ", but ", &why].concat()
		}),
		Ok(Answer::NotYet(why) | Answer::Behind(why) | Answer::Never(why)) => Err(why),
		Err(_elapsed) => Err(String::from("it did not take the question")),
	}
}

/// Why a replica's files do not restore to a TXID.
#[derive(Debug, PartialEq, Eq)]
enum Unwhole {
	/// It holds no snapshot: a new replica's first is still to come, or it
	/// was wiped.
	NoSnapshot,
	/// A file is missing or too short to be one. The next snapshot mends it (one that has
	/// already been taken that day is not taken again at a restart).
	Broken(String),
	/// It cannot be read.
	Unread(String),
}

/// Whether `replica`'s files restore to `txid`, from any level: level 0 is
/// gone after five minutes, and in a database nothing writes, the levels
/// above go too once a snapshot holds what they did.
///
/// Stricter than Litestream's restore in two cases: a new replica with no
/// snapshot yet, which level 1 could restore from TXID 1 (its first is
/// seconds or minutes away), and a file too short on the way that another
/// level holds whole. A file cut shorter, but not that short, can't be told
/// from its name and size: a restore finds it, not this.
fn on_disk(replica: &Path, txid: u64) -> Result<(), Unwhole> {
	let held = Held::read(replica, 0).map_err(Unwhole::Unread)?;
	if held.snapshots.is_empty() {
		return Err(Unwhole::NoSnapshot);
	}
	let reached = held.reach(u64::MAX).map_err(Unwhole::Broken)?;
	if reached >= txid {
		return Ok(());
	}
	Err(Unwhole::Broken(
		["files are missing from it: it restores no further than TXID ", &Txid(reached).to_string()].concat(),
	))
}

/// What a replica holds: each file as [`ltx_files`] reads it.
struct Held {
	files: Vec<(u64, u64, u64)>,
	snapshots: Vec<(u64, u64, u64)>,
}

impl Held {
	/// The levels from `lowest` up, the snapshots read last: files only move
	/// up.
	fn read(replica: &Path, lowest: u8) -> Result<Self, String> {
		let level = |level: u8| ltx_files(&replica.join("ltx").join(level.to_string()));
		let mut files = Vec::new();
		for at in lowest..SNAPSHOTS {
			files.extend(level(at)?);
		}
		files.sort_unstable();
		Ok(Self {
			files,
			snapshots: level(SNAPSHOTS)?,
		})
	}

	/// How far a restore to `to` gets, by the rule of Litestream's own
	/// (0.5.18, `CalcRestorePlan`): from the newest snapshot that ends by
	/// `to`, or from nothing, each file beginning no later than the TXID
	/// after what is reached, and none ending past `to`. With one missing it
	/// refuses, and it fails on one it needs that is shorter than [`HEADER`],
	/// which Litestream never leaves: the disk or a person did.
	fn reach(&self, to: u64) -> Result<u64, String> {
		let short = |min: u64, max: u64| ["it holds a file too short to be whole (", &Txid(min).to_string(), "-", &Txid(max).to_string(), ".ltx)"].concat();
		let mut reached = match self.snapshots.iter().filter(|(_, max, _)| *max <= to).max_by_key(|(_, max, _)| *max) {
			Some((min, max, len)) if *len < HEADER => return Err(short(*min, *max)),
			Some((_, max, _)) => *max,
			None => 0,
		};
		for (min, max, len) in self.files.iter().filter(|(_, max, _)| *max <= to) {
			if *min > reached.saturating_add(1) {
				break;
			}
			if *max > reached && *len < HEADER {
				return Err(short(*min, *max));
			}
			reached = reached.max(*max);
		}
		Ok(reached)
	}
}

/// The level Litestream keeps its snapshots at.
const SNAPSHOTS: u8 = 9;

/// One `POST /sync`, waiting at most `left` for its answer. Litestream is
/// asked to wait 2 s longer (`timeout`, whole seconds), so this side's wait
/// ends first; one still held then is Litestream still replicating.
async fn ask(socket: &Path, database: &Path, left: Duration) -> Answer {
	let mut stream = match UnixStream::connect(socket).await {
		Ok(stream) => stream,
		Err(err) => return Answer::NotYet(["its control socket ", &socket.display().to_string(), " does not answer: ", &err.to_string()].concat()),
	};
	let body = serde_json::json!({
		"path": database.to_string_lossy(),
		"wait": true,
		// Longer than this side's own wait (`left`), so this side's ends
		// first and reads as Litestream still replicating; its own,
		// answered as a 500, is read the same way below.
		"timeout": left.as_secs() + 2,
	})
	.to_string();
	let request = [
		"POST /sync HTTP/1.0\r\nHost: litestream\r\nContent-Type: application/json\r\nContent-Length: ",
		&body.len().to_string(),
		"\r\n\r\n",
		&body,
	]
	.concat();
	if let Err(err) = stream.write_all(request.as_bytes()).await {
		return Answer::NotYet(["asking it failed: ", &err.to_string()].concat());
	}
	let mut response = Vec::new();
	// Litestream holds a `wait` until the replica has caught up: one still
	// holding it when the wait ends is still replicating.
	match tokio::time::timeout(left, stream.read_to_end(&mut response)).await {
		Err(_held) => return Answer::Behind(String::from("it was still replicating when the wait ended")),
		Ok(Err(err)) => return Answer::NotYet(["reading its answer failed: ", &err.to_string()].concat()),
		Ok(Ok(_)) => {}
	}
	read(&response, database)
}

/// What an answer says, for `database`.
fn read(response: &[u8], database: &Path) -> Answer {
	// A connection closed with nothing said is a Litestream that went away
	// mid-answer (killed mid-snapshot, restarting): ask again.
	if response.is_empty() {
		return Answer::NotYet(String::from("it closed the connection without answering"));
	}
	let text = String::from_utf8_lossy(response);
	let Some((head, body)) = text.split_once("\r\n\r\n") else {
		return Answer::Never(["an answer that is not HTTP: ", &text].concat());
	};
	let status = head.split(' ').nth(1).unwrap_or("");
	let error = || match serde_json::from_str::<Failed>(body) {
		Ok(failed) => failed.error,
		Err(_unreadable) => body.trim().to_owned(),
	};
	match status {
		"200" => match serde_json::from_str::<Synced>(body) {
			Ok(synced) if synced.txid > 0 && synced.replicated_txid >= synced.txid => Answer::CaughtUp(synced.txid),
			Ok(synced) => Answer::Behind(
				[
					"the database is at TXID ",
					&Txid(synced.txid).to_string(),
					" and the replica at ",
					&Txid(synced.replicated_txid).to_string(),
				]
				.concat(),
			),
			Err(err) => Answer::Never(["an answer it could not read (", &err.to_string(), "): ", body].concat()),
		},
		"404" => Answer::Never(
			[
				"Litestream replicates no database at ",
				&database.display().to_string(),
				" (",
				&error(),
				"): its configuration names another path",
			]
			.concat(),
		),
		// Its own `timeout` passing mid-sync (measured on 0.5.18, 2026-11-30:
		// 500 {"error":"sync database: db sync: sync: write ltx from db:
		// context deadline exceeded"}): still replicating.
		"500" if error().contains("context deadline exceeded") => Answer::Behind(["it was still replicating when its wait ended: ", &error()].concat()),
		_ => Answer::NotYet(["it answered ", status, ": ", &error()].concat()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use tokio::net::UnixListener;

	fn http(status: &str, body: &str) -> Vec<u8> {
		[
			"HTTP/1.0 ",
			status,
			"\r\nContent-Type: application/json\r\nContent-Length: ",
			&body.len().to_string(),
			"\r\n\r\n",
			body,
		]
		.concat()
		.into_bytes()
	}

	/// The answers Litestream 0.5.18 gave on 2026-11-28, read as they were.
	#[test]
	fn its_answers_are_read_as_litestream_gives_them() {
		let db = Path::new("/app/dbs/hopium.db");
		let synced = r#"{"status":"synced","path":"/app/dbs/hopium.db","txid":2,"replicated_txid":2}"#;
		assert_eq!(read(&http("200 OK", synced), db), Answer::CaughtUp(2));
		let unchanged = r#"{"status":"no_change","path":"/app/dbs/hopium.db","txid":2,"replicated_txid":2}"#;
		assert_eq!(read(&http("200 OK", unchanged), db), Answer::CaughtUp(2));

		let behind = r#"{"status":"synced_local","path":"/app/dbs/hopium.db","txid":9,"replicated_txid":7}"#;
		assert!(matches!(read(&http("200 OK", behind), db), Answer::Behind(why) if why.contains("0000000000000009")));
		let empty = r#"{"status":"no_change","path":"/app/dbs/hopium.db","txid":0,"replicated_txid":0}"#;
		// Answering, with no position yet: a Litestream still starting.
		assert!(matches!(read(&http("200 OK", empty), db), Answer::Behind(_)));

		// Litestream's own wait ending mid-sync, as 0.5.18 answers it
		// (measured 2026-11-30, a sync of 800 MB under --cpus 0.1 with
		// timeout 2): still replicating.
		let expired = r#"{"error":"sync database: db sync: sync: write ltx from db: context deadline exceeded"}"#;
		assert!(matches!(read(&http("500 Internal Server Error", expired), db), Answer::Behind(why) if why.contains("deadline")));

		let waiting = r#"{"error":"sync database: replica sync: no position, waiting for data"}"#;
		assert!(matches!(read(&http("500 Internal Server Error", waiting), db), Answer::NotYet(why) if why.contains("waiting for data")));
		let elsewhere = r#"{"error":"database not found: /app/dbs/hopium.db"}"#;
		assert!(matches!(read(&http("404 Not Found", elsewhere), db), Answer::Never(why) if why.contains("another path")));
		assert!(matches!(read(b"garbage", db), Answer::Never(_)));
		// A Litestream that went away mid-answer is asked again.
		assert!(matches!(read(b"", db), Answer::NotYet(why) if why.contains("without answering")));
	}

	/// A stand-in for Litestream's socket: answers each ask with the next of
	/// `answers`, the last one again once they run out, and keeps the body of
	/// the first ask.
	fn litestream(socket: &Path, answers: Vec<Vec<u8>>) -> tokio::task::JoinHandle<String> {
		let listener = UnixListener::bind(socket).unwrap();
		tokio::spawn(async move {
			let mut first = None;
			for at in 0.. {
				let (mut stream, _) = listener.accept().await.unwrap();
				let mut asked = vec![0; 4096];
				let read = stream.read(&mut asked).await.unwrap();
				first.get_or_insert_with(|| String::from_utf8_lossy(&asked[..read]).into_owned());
				stream.write_all(&answers[at.min(answers.len() - 1)]).await.unwrap();
				stream.shutdown().await.unwrap();
				if at + 1 >= answers.len() {
					break;
				}
			}
			first.unwrap()
		})
	}

	/// A file as long as a whole one's header.
	const WHOLE: [u8; 100] = [0; 100];

	/// Litestream at work on `replica` for `for_ms`: a `.ltx.tmp` in level 9
	/// that grows, as a snapshot being written does.
	fn writing(replica: &Path, for_ms: u64) -> tokio::task::JoinHandle<()> {
		let snapshot = replica.join("ltx").join("9").join("0000000000000001-0000000000000009.ltx.tmp");
		tokio::spawn(async move {
			for at in 0..for_ms / 100 {
				std::fs::write(&snapshot, vec![0; usize::try_from(at).unwrap() + 1]).unwrap();
				tokio::time::sleep(Duration::from_millis(100)).await;
			}
		})
	}

	/// The level-0 file Litestream wrote as it caught up, which the next
	/// compaction takes into level 1.
	fn uncompacted(replica: &Path, min: u64, max: u64) {
		let name = [Txid(min).to_string(), "-".to_owned(), Txid(max).to_string(), ".ltx".to_owned()].concat();
		std::fs::write(replica.join("ltx").join("0").join(name), WHOLE).unwrap();
	}

	/// A replica directory whose level 1 holds files ending at `ends`.
	fn replica(dir: &Path, ends: &[(u64, u64)]) -> std::path::PathBuf {
		let replica = dir.join("replica");
		std::fs::create_dir_all(replica.join("ltx").join("0")).unwrap();
		let level_one = replica.join("ltx").join("1");
		std::fs::create_dir_all(&level_one).unwrap();
		for (min, max) in ends {
			std::fs::write(
				level_one.join([Txid(*min).to_string(), "-".to_owned(), Txid(*max).to_string(), ".ltx".to_owned()].concat()),
				WHOLE,
			)
			.unwrap();
		}
		std::fs::write(level_one.join("not-litestreams.txt"), "").unwrap();
		let snapshots = replica.join("ltx").join("9");
		std::fs::create_dir_all(&snapshots).unwrap();
		std::fs::write(snapshots.join("0000000000000001-0000000000000001.ltx"), WHOLE).unwrap();
		replica
	}

	/// Where the migrate step and the watcher look is where Litestream is
	/// told to write and to listen.
	#[test]
	fn the_paths_asked_are_the_ones_litestream_is_given() {
		let config = include_str!("../../../../../infra/litestream/litestream.yml");
		let given = |line: &str| config.lines().any(|given| given.trim() == line);
		assert!(given(&["path: ", super::SOCKET].concat()), "socket.path");
		assert!(given(&["path: ", super::REPLICA].concat()), "replica.path");
	}

	/// What a restore of each TXID reaches, as Litestream 0.5.18's plan says.
	#[test]
	fn a_restore_reaches_what_joins_up_from_the_newest_snapshot_by_then() {
		let held = |files: &[(u64, u64, u64)], snapshots: &[(u64, u64, u64)]| super::Held {
			files: files.to_vec(),
			snapshots: snapshots.to_vec(),
		};
		let whole = held(&[(1, 2, 100), (3, 4, 100), (5, 6, 100)], &[(1, 1, 100), (1, 4, 100)]);
		assert_eq!((whole.reach(2), whole.reach(6), whole.reach(5)), (Ok(2), Ok(6), Ok(4)));
		let gap = held(&[(2, 2, 100), (4, 4, 100)], &[(1, 1, 100)]);
		assert_eq!((gap.reach(2), gap.reach(4)), (Ok(2), Ok(2)), "TXID 3 is missing");
		let mended = held(&[(2, 2, 100), (4, 4, 100), (5, 5, 100)], &[(1, 1, 100), (1, 4, 100)]);
		assert_eq!((mended.reach(5), mended.reach(4)), (Ok(5), Ok(4)), "a later snapshot holds it");
		let nested = held(&[(1, 3, 100), (2, 2, 100), (4, 4, 100)], &[(1, 1, 100)]);
		assert_eq!(nested.reach(4), Ok(4), "a file that ends earlier takes nothing back");
		// So does one that level 2 alone holds, and one short of a header.
		assert_eq!(held(&[(2, 2, 100), (2, 4, 100), (5, 5, 100)], &[(1, 1, 100)]).reach(5), Ok(5));
		assert!(held(&[(2, 2, 99)], &[(1, 1, 100)]).reach(2).is_err() && held(&[], &[(1, 1, 99)]).reach(1).is_err());
		// An empty file matters where the restore needs it, and only there.
		assert!(held(&[(2, 4, 100)], &[(1, 1, 100), (1, 3, 0)]).reach(4).is_err(), "the newest snapshot");
		assert!(held(&[(2, 2, 0), (3, 4, 100)], &[(1, 1, 100)]).reach(4).is_err(), "a file on the way");
		assert_eq!(
			held(&[(2, 2, 0), (4, 4, 100)], &[(1, 1, 0), (1, 3, 100)]).reach(4),
			Ok(4),
			"older than the snapshot it starts at"
		);
	}

	/// Level 2 alone holds what level 1 lost: every level is read.
	#[test]
	fn a_file_of_a_higher_level_joins_too() {
		let dir = tempfile::tempdir().unwrap();
		let replica = replica(dir.path(), &[(5, 5)]);
		assert!(matches!(super::seal(&replica, 5), Err(super::Seal::Broken(_))));
		let level_two = replica.join("ltx").join("2");
		std::fs::create_dir_all(&level_two).unwrap();
		std::fs::write(level_two.join("0000000000000002-0000000000000004.ltx"), WHOLE).unwrap();
		assert!(matches!(super::seal(&replica, 5), Ok(5)));
	}

	/// Files that are back within the time given are waited for, as those
	/// Litestream writes again.
	#[tokio::test]
	async fn files_that_come_back_are_waited_for() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let replica = replica(dir.path(), &[(5, 5)]);
		let _server = litestream(&socket, vec![http("200 OK", r#"{"status":"no_change","txid":5,"replicated_txid":5}"#); 100]);
		let level_one = replica.join("ltx").join("1");
		let back = tokio::spawn(async move {
			tokio::time::sleep(Duration::from_millis(1500)).await;
			std::fs::write(level_one.join("0000000000000002-0000000000000004.ltx"), WHOLE).unwrap();
		});
		let db = Path::new("/app/dbs/hopium.db");
		assert_eq!(
			super::sealed_or_broken(&socket, db, &replica, Duration::from_secs(60), Duration::from_secs(30)).await,
			Ok(5)
		);
		back.await.unwrap();
	}

	/// A replica whose files do not join up is refused once that has stood
	/// for the time given, long before the bound, and not as "writing": what
	/// mends it is a day away at most, not a pass (#1673).
	#[tokio::test]
	async fn a_replica_with_files_missing_is_refused_before_the_bound() {
		let mends = Duration::from_secs(2);
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		// A snapshot at TXID 1, and level 1 past what Litestream caught up
		// to, but nothing for TXIDs 2 to 4: the files a person deleted.
		let replica = replica(dir.path(), &[(5, 5)]);
		let _server = litestream(&socket, vec![http("200 OK", r#"{"status":"no_change","txid":5,"replicated_txid":5}"#); 100]);
		let started = Instant::now();
		let db = Path::new("/app/dbs/hopium.db");
		let refused = super::sealed_or_broken(&socket, db, &replica, Duration::from_secs(60), mends).await.unwrap_err();
		assert!(
			refused.why.contains("files are missing") && refused.why.contains("0000000000000001") && !refused.writing,
			"{refused:?}"
		);
		assert!(refused.why.contains("next daily snapshot"), "it says what clears it: {refused:?}");
		assert!(
			started.elapsed() >= mends && started.elapsed() < Duration::from_secs(20),
			"it stood for {mends:?}, no longer"
		);

		// The next snapshot mends it, once level 1 reaches past it.
		std::fs::write(replica.join("ltx").join("9").join("0000000000000001-0000000000000005.ltx"), WHOLE).unwrap();
		assert_eq!(sealed(&socket, db, &replica, Duration::from_secs(10)).await, Ok(5));

		// An empty newest snapshot is no better, a whole older one beside it.
		std::fs::write(replica.join("ltx").join("9").join("0000000000000001-0000000000000005.ltx"), "").unwrap();
		let refused = super::sealed_or_broken(&socket, db, &replica, Duration::from_secs(60), mends).await.unwrap_err();
		assert!(refused.why.contains("too short to be whole") && !refused.writing, "{refused:?}");
	}

	/// A snapshot past the end of level 1 does not make that end restorable
	/// (a restore to it starts at the snapshot before it), but its own is.
	#[test]
	fn a_later_snapshot_seals_its_own_end_and_no_earlier_one() {
		let dir = tempfile::tempdir().unwrap();
		let replica = replica(dir.path(), &[(5, 6)]);
		std::fs::write(replica.join("ltx").join("9").join("0000000000000001-0000000000000009.ltx"), WHOLE).unwrap();
		assert_eq!(super::on_disk(&replica, 5), Ok(()));
		assert!(matches!(super::seal(&replica, 5), Ok(9)));
		std::fs::remove_file(replica.join("ltx").join("9").join("0000000000000001-0000000000000009.ltx")).unwrap();
		uncompacted(&replica, 2, 4);
		assert!(
			matches!(super::seal(&replica, 5), Err(super::Seal::Writing(_))),
			"level 1 ends at 6, which nothing kept joins"
		);
	}

	/// Litestream 0.5.21 starts a new replica with a snapshot alone, and
	/// writes no other level until the database is written again.
	#[test]
	fn a_new_replica_of_one_snapshot_is_sealed_by_it() {
		let dir = tempfile::tempdir().unwrap();
		let snapshots = dir.path().join("ltx").join("9");
		std::fs::create_dir_all(&snapshots).unwrap();
		std::fs::write(snapshots.join("0000000000000001-0000000000000001.ltx"), WHOLE).unwrap();
		assert!(matches!(super::seal(dir.path(), 1), Ok(1)));
	}

	/// Level 0 joins a gap for five minutes only, so it seals nothing.
	#[test]
	fn level_zero_seals_nothing() {
		let dir = tempfile::tempdir().unwrap();
		let replica = replica(dir.path(), &[(3, 3)]);
		uncompacted(&replica, 2, 2);
		assert_eq!(super::on_disk(&replica, 3), Ok(()));
		assert!(matches!(super::seal(&replica, 3), Err(super::Seal::Writing(_))));
	}

	/// A level 1 with no snapshot behind it (a wiped or half-written
	/// replica) restores nothing, however far it reaches.
	#[tokio::test]
	async fn a_replica_with_no_snapshot_is_no_backup() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let replica = replica(dir.path(), &[(1, 9)]);
		std::fs::remove_file(replica.join("ltx").join("9").join("0000000000000001-0000000000000001.ltx")).unwrap();
		let _server = litestream(&socket, vec![http("200 OK", r#"{"status":"no_change","txid":9,"replicated_txid":9}"#); 100]);
		let _snapshot = writing(&replica, 1500);
		let refused = sealed(&socket, Path::new("/app/dbs/hopium.db"), &replica, Duration::from_millis(1500)).await.unwrap_err();
		// Its snapshot still being written: "not yet".
		assert!(refused.why.contains("no snapshot") && refused.writing, "{refused:?}");
	}

	#[tokio::test]
	async fn it_asks_again_until_the_replica_has_caught_up() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let db = Path::new("/app/dbs/hopium.db");
		let replica = replica(dir.path(), &[(1, 40)]);
		let server = litestream(
			&socket,
			vec![
				http("500 Internal Server Error", r#"{"error":"no position, waiting for data"}"#),
				http("200 OK", r#"{"status":"synced","txid":40,"replicated_txid":40}"#),
			],
		);
		assert_eq!(sealed(&socket, db, &replica, Duration::from_secs(10)).await, Ok(40));
		let asked = server.await.unwrap();
		assert!(asked.starts_with("POST /sync HTTP/1.0\r\n"), "{asked}");
		assert!(asked.contains(r#""path":"/app/dbs/hopium.db""#) && asked.contains(r#""wait":true"#), "{asked}");
	}

	/// Writes go on while the step waits (the old server serves): every
	/// ask would answer a newer TXID than the last compaction sealed. The
	/// first caught-up TXID is held, so its seal ends the wait.
	#[tokio::test]
	async fn the_first_caught_up_txid_is_held_while_writes_go_on() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let replica = replica(dir.path(), &[(1, 4)]);
		uncompacted(&replica, 5, 5);
		let answers = (5..100)
			.map(|txid| {
				http(
					"200 OK",
					&["{\"status\":\"synced\",\"txid\":", &txid.to_string(), ",\"replicated_txid\":", &txid.to_string(), "}"].concat(),
				)
			})
			.collect();
		let _server = litestream(&socket, answers);
		let level_one = replica.join("ltx").join("1");
		let compaction = tokio::spawn(async move {
			tokio::time::sleep(Duration::from_millis(2500)).await;
			std::fs::write(level_one.join("0000000000000005-0000000000000006.ltx"), WHOLE).unwrap();
		});
		assert_eq!(sealed(&socket, Path::new("/app/dbs/hopium.db"), &replica, Duration::from_secs(10)).await, Ok(6));
		compaction.await.unwrap();
	}

	#[tokio::test]
	async fn a_replica_that_never_catches_up_is_refused_at_the_bound() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let replica = replica(dir.path(), &[(1, 5)]);
		let behind = http("200 OK", r#"{"status":"synced_local","txid":5,"replicated_txid":4}"#);
		let _server = litestream(&socket, vec![behind; 100]);
		let _copy = writing(&replica, 1500);
		let refused = sealed(&socket, Path::new("/app/dbs/hopium.db"), &replica, Duration::from_millis(1500)).await.unwrap_err();
		assert!(
			refused.why.starts_with("not within 1 s") && refused.why.contains("the replica at 0000000000000004"),
			"{refused:?}"
		);
		// Litestream answering, the replica behind and its files moving:
		// still replicating, which a later run finds done (#1301).
		assert!(refused.writing, "{refused:?}");
	}

	/// A first sync writes the database to Litestream's own directory beside
	/// it before any of it reaches the replica: that moving is Litestream at
	/// work too, so "not yet", not a fault (coordinator's review, #1303).
	#[tokio::test]
	async fn a_first_sync_writing_only_beside_the_database_is_not_yet() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let replica = replica(dir.path(), &[]);
		let database = dir.path().join("hopium.db");
		let level_zero = dir.path().join(".hopium.db-litestream").join("ltx").join("0");
		std::fs::create_dir_all(&level_zero).unwrap();
		let behind = http("200 OK", r#"{"status":"no_change","txid":0,"replicated_txid":0}"#);
		let _server = litestream(&socket, vec![behind; 100]);
		let first = level_zero.join("0000000000000001-0000000000000001.ltx.tmp");
		let _copy = tokio::spawn(async move {
			for at in 0..15_usize {
				std::fs::write(&first, vec![0; at + 1]).unwrap();
				tokio::time::sleep(Duration::from_millis(100)).await;
			}
		});
		let refused = sealed(&socket, &database, &replica, Duration::from_millis(1500)).await.unwrap_err();
		assert!(refused.writing, "{refused:?}");
		assert_eq!(meta_dir(Path::new("/app/dbs/hopium.db")), Path::new("/app/dbs/.hopium.db-litestream"));
	}

	/// A Litestream that answers but writes nothing to the replica in the
	/// whole wait (frozen, or writing another directory) is a fault: not
	/// "not yet", so the deploy skips the release rather than waiting 4
	/// passes on it.
	#[tokio::test]
	async fn a_litestream_that_answers_but_writes_nothing_is_not_not_yet() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let replica = replica(dir.path(), &[(1, 5)]);
		let behind = http("200 OK", r#"{"status":"synced_local","txid":5,"replicated_txid":4}"#);
		let _server = litestream(&socket, vec![behind; 100]);
		let refused = sealed(&socket, Path::new("/app/dbs/hopium.db"), &replica, Duration::from_millis(1500)).await.unwrap_err();
		assert!(refused.why.contains("nothing in the replica changed") && !refused.writing, "{refused:?}");

		// Caught up, its level 1 never sealing and nothing written: the same.
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let unsealed = super::tests::replica(dir.path(), &[(1, 4)]);
		uncompacted(&unsealed, 5, 6);
		let _server = litestream(&socket, vec![http("200 OK", r#"{"status":"no_change","txid":6,"replicated_txid":6}"#); 100]);
		let refused = sealed(&socket, Path::new("/app/dbs/hopium.db"), &unsealed, Duration::from_millis(1500)).await.unwrap_err();
		assert!(refused.why.contains("its level 1") && !refused.writing, "{refused:?}");
	}

	/// Caught up is not enough: the TXID must end a level-1 file, or it is
	/// gone once level 0 is. It waits for the compaction that seals it, and
	/// a later end (a write after the sync) is the backup.
	#[tokio::test]
	async fn caught_up_waits_for_level_one_to_seal_it() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let db = Path::new("/app/dbs/hopium.db");
		let replica = replica(dir.path(), &[(1, 4)]);
		uncompacted(&replica, 5, 6);
		let caught_up = http("200 OK", r#"{"status":"no_change","txid":6,"replicated_txid":6}"#);
		let _server = litestream(&socket, vec![caught_up; 100]);

		let _compacting = writing(&replica, 1500);
		let refused = sealed(&socket, db, &replica, Duration::from_millis(1500)).await.unwrap_err();
		assert!(refused.why.contains("its level 1") && refused.why.contains("ends at 0000000000000004"), "{refused:?}");
		// Caught up, its level 1 still being written: the one transient case.
		assert!(refused.writing, "{refused:?}");

		let level_one = replica.join("ltx").join("1");
		let compaction = tokio::spawn(async move {
			tokio::time::sleep(Duration::from_millis(1500)).await;
			std::fs::write(level_one.join("0000000000000005-0000000000000007.ltx"), WHOLE).unwrap();
		});
		assert_eq!(sealed(&socket, db, &replica, Duration::from_secs(10)).await, Ok(7));
		compaction.await.unwrap();
	}

	/// A replica directory Litestream does not write (no level 0 once it has
	/// caught up) is a misconfiguration: refused at once, and not "writing",
	/// so the deploy skips the release instead of waiting on it (#1301).
	#[tokio::test]
	async fn a_replica_dir_litestream_does_not_write_is_refused_at_once() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let caught_up = http("200 OK", r#"{"status":"no_change","txid":6,"replicated_txid":6}"#);
		let _server = litestream(&socket, vec![caught_up; 100]);
		let started = Instant::now();
		let refused = sealed(&socket, Path::new("/app/dbs/hopium.db"), &dir.path().join("elsewhere"), Duration::from_secs(60))
			.await
			.unwrap_err();
		assert!(refused.why.contains("--replica-dir") && !refused.writing, "{refused:?}");
		assert!(started.elapsed() < Duration::from_secs(5), "a wrong directory is not waited on");
	}

	/// A Litestream that takes the request and holds its wait to the end (a
	/// first sync copying the whole database) is still replicating.
	#[tokio::test]
	async fn a_held_wait_is_still_replicating() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let listener = UnixListener::bind(&socket).unwrap();
		// Each accepted connection is kept open, never answered.
		let (held, mut kept) = tokio::sync::mpsc::unbounded_channel();
		let _holds = tokio::spawn(async move {
			loop {
				let (stream, _) = listener.accept().await.unwrap();
				held.send(stream).unwrap();
			}
		});
		let replica = replica(dir.path(), &[]);
		let copy = writing(&replica, 1500);
		let refused = sealed(&socket, Path::new("/app/dbs/hopium.db"), &replica, Duration::from_millis(1500)).await.unwrap_err();
		assert!(refused.why.contains("still replicating") && refused.writing, "{refused:?}");
		assert!(kept.try_recv().is_ok(), "Litestream took the request");

		// The same held wait with nothing written: a socket that deadlocked.
		// The writer first runs out, which takes longer on a busy machine.
		copy.await.unwrap();
		let refused = sealed(&socket, Path::new("/app/dbs/hopium.db"), &replica, Duration::from_millis(1500)).await.unwrap_err();
		assert!(refused.why.contains("nothing in the replica changed") && !refused.writing, "{refused:?}");
	}

	#[tokio::test]
	async fn no_litestream_is_refused_at_the_bound_and_another_path_at_once() {
		let dir = tempfile::tempdir().unwrap();
		let socket = dir.path().join("control.sock");
		let db = Path::new("/app/dbs/hopium.db");
		let replica = replica(dir.path(), &[]);
		let refused = sealed(&socket, db, &replica, Duration::from_millis(1200)).await.unwrap_err();
		assert!(refused.why.contains("does not answer") && !refused.writing, "{refused:?}");

		let _server = litestream(&socket, vec![http("404 Not Found", r#"{"error":"database not found: /app/dbs/hopium.db"}"#)]);
		let started = Instant::now();
		let refused = sealed(&socket, db, &replica, Duration::from_secs(60)).await.unwrap_err();
		assert!(refused.why.contains("another path") && !refused.writing, "{refused:?}");
		assert!(started.elapsed() < Duration::from_secs(5), "a wrong path is not waited on");
	}
}
