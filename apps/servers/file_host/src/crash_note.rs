//! The note a panic leaves, told once at the next start (#1186; the owner,
//! 2026-12-22).
//!
//! In a release build a panic in any task ends the whole process
//! (`panic = "abort"`), and Docker starts it again before `FileHostDown` waits
//! out its two minutes, so no alert told of one: the container's log had it,
//! and the dashboard counted a restart, as it does a deploy's. A count made as
//! the process dies would die with it, before Prometheus next scrapes. So the
//! panic hook leaves a small file beside the database, and the next start
//! removes it and counts it once (`home-server`/`panicked`), which
//! `HomeFailures` tells. A restart with no panic (a release, a stop) leaves no
//! note and says nothing.
//!
//! - **What it holds:** where the panic was in the source, which build, and
//!   when. Never the panic's message, which can quote a value (docs/identity.md);
//!   that goes to the container's stderr, as it always has, and first.
//! - **It never stops anything.** A note that can't be written changes nothing
//!   about the panic, and one that can't be read or removed is an error in the
//!   log and the start goes on. One that can't be removed is not counted, or
//!   every start would count one panic again.
//! - **One note a process,** the newest panic's: `file_host` and each job that
//!   runs alone (`crate::job`) keep their own, and the count's log line names
//!   which. `backup-watch` may only read that folder, so a panic of its is
//!   stderr's alone, and `DatabaseBackupUnknown`'s if it keeps on.
//! - **What it does not see:** the end of a process that is no Rust panic. An
//!   out-of-memory kill is `HomeOomKill`'s; a segfault, or an abort inside a C
//!   library (whisper.cpp runs in `file_host`), leaves no note.
//! - **When it is told:** once the process answers its port, by which its log
//!   and its count are up. A start that ends before then leaves the note for a
//!   later one. One that ends between the count and its first scrape loses it.
//! - A development build unwinds: a panicked task leaves a note though its
//!   process goes on, told at that process's next start.

use crate::failure::{Failure, Step};
use std::io::ErrorKind;
use std::panic::Location;
use std::path::{Path, PathBuf};

/// Where `process` (`serving`, or a job's name) leaves its note: beside the
/// database, the one folder on home it surely may write.
///
/// # Errors
/// When `database_url` is not a `SQLite` URL.
pub fn path(database_url: &str, process: &str) -> Result<PathBuf, sqlx::Error> {
	let options = crate::db::connect_options(database_url)?;
	Ok(options.get_filename().with_file_name(String::from("panicked-") + process))
}

/// Leaves a note at `note` when this process panics, after what the hook
/// before it does (stderr's message).
pub fn on_panic(note: PathBuf) {
	let before = std::panic::take_hook();
	std::panic::set_hook(Box::new(move |panic| {
		// Its message first: a drive that hangs must not keep it.
		before(panic);
		leave(&note, panic.location());
	}));
}

/// Writes the note. Nothing is logged through `tracing`: the panic may be in
/// it, holding what a second event would wait for.
fn leave(note: &Path, at: Option<&Location<'_>>) {
	let at = at.map_or_else(|| String::from("an unknown place"), |at| String::from(at.file()) + ":" + &at.line().to_string());
	let when = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
	let text = String::from("at ") + &at + ", build " + crate::metrics::build_info::GIT_SHA + ", at " + &when + "\n";
	if let Err(err) = std::fs::write(note, text) {
		#[allow(clippy::disallowed_macros)] // not tracing: the panic may be in it
		{
			eprintln!("the panic note was not written: {:?}", err.kind());
		}
	}
}

/// Tells a panic the last run of this process left at `note`, once: the note
/// is removed, then counted. Called when both the count and the log are up.
pub fn tell(note: &Path) {
	let said = match std::fs::read_to_string(note) {
		Ok(said) => said,
		Err(err) if err.kind() == ErrorKind::NotFound => return,
		// There, and not text or not readable: a panic all the same.
		Err(err) => String::from("a note that does not read: ") + &err.kind().to_string(),
	};
	if let Err(err) = std::fs::remove_file(note) {
		tracing::error!(kind = ?err.kind(), "the last run panicked, and its note could not be removed: not counted, and said again at the next start");
		return;
	}
	let said = said.trim();
	let said = if said.is_empty() { "an empty note" } else { said };
	let process = note
		.file_name()
		.and_then(|name| name.to_str())
		.and_then(|name| name.strip_prefix("panicked-"))
		.unwrap_or("this process");
	Failure::alone(Step::HomeServerPanicked, &format_args!("the last run of {process} panicked: {said}"));
}

#[cfg(test)]
mod tests {
	use super::{leave, path, tell};
	use crate::failure::{counted::failures, Step};
	use metrics_util::debugging::{DebuggingRecorder, Snapshotter};
	use std::panic::Location;
	use std::path::Path;

	/// A start that finds what is at `note`, and how many panics it counted.
	fn start(recorder: &DebuggingRecorder, snapshotter: &Snapshotter, note: &Path) -> u64 {
		metrics::with_local_recorder(recorder, || {
			crate::failure::register_all();
			tell(note);
		});
		failures(snapshotter, Step::HomeServerPanicked).unwrap()
	}

	#[test]
	fn a_panic_is_told_once_at_the_next_start_and_says_where_never_what() {
		let dir = tempfile::tempdir().unwrap();
		let note = dir.path().join("panicked-serving");
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		assert_eq!(start(&recorder, &snapshotter, &note), 0, "a restart with no panic says nothing");

		leave(&note, Some(Location::caller()));
		let (captured, _guard) = crate::privacy::capture();
		assert_eq!(start(&recorder, &snapshotter, &note), 1);
		let lines = captured.lines();
		assert!(
			lines
				.iter()
				.any(|line| line.starts_with("cause=the last run of serving panicked: at apps/servers/file_host/src/crash_note.rs:")),
			"{lines:#?}"
		);
		assert!(!note.exists());
		assert_eq!(start(&recorder, &snapshotter, &note), 0, "once");
	}

	/// The start goes on whatever the note is: one that does not read is a
	/// panic told, and one that can't be removed is not counted again and
	/// again.
	#[test]
	fn a_note_that_does_not_read_or_go_never_stops_the_start() {
		let dir = tempfile::tempdir().unwrap();
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let garbled = dir.path().join("panicked-garbled");
		std::fs::write(&garbled, [0xff, 0xfe]).unwrap();
		assert_eq!(start(&recorder, &snapshotter, &garbled), 1);
		let empty = dir.path().join("panicked-empty");
		std::fs::write(&empty, b"").unwrap();
		assert_eq!(start(&recorder, &snapshotter, &empty), 1);
		// A folder is there, does not read as a file, and is not removed as one.
		let stuck = dir.path().join("panicked-stuck");
		std::fs::create_dir(&stuck).unwrap();
		assert_eq!((start(&recorder, &snapshotter, &stuck), stuck.exists()), (0, true));
		// Nowhere to write: the panic is as it was.
		leave(&dir.path().join("missing/panicked"), None);
	}

	#[test]
	fn each_process_keeps_its_note_beside_the_database() {
		let at = |process| path("sqlite:///app/dbs/file_host.db", process).unwrap();
		assert_eq!(at("serving"), Path::new("/app/dbs/panicked-serving"));
		assert_eq!(at("renders-intake"), Path::new("/app/dbs/panicked-renders-intake"));
	}
}
