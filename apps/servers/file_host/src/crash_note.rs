//! The note a crash leaves, told once at the next start (#1186; the owner,
//! 2026-12-22).
//!
//! A panic in any task ends the whole process (`panic = "abort"`), and Docker
//! starts it again before `FileHostDown` waits out its two minutes, so a crash
//! was heard of only by reading the container's log. A count made as it dies
//! would die with it, before Prometheus next scrapes. So the panic hook leaves
//! a small file beside the database, and the next start removes it and counts
//! it once (`home-server`/`panicked`), which `HomeFailures` tells. A restart
//! that was no crash (a release, a stop) leaves no note and says nothing.
//!
//! - **What it holds:** where the panic was in the source, which build, and
//!   when. Never the panic's message, which can quote a value (docs/identity.md);
//!   that goes to the container's stderr, as it always has.
//! - **It never stops anything.** A note that can't be written changes nothing
//!   about the crash, and one that can't be read or removed is an error in the
//!   log and the start goes on. One that can't be removed is not counted, or
//!   every start would count one crash again.
//! - **One note a process,** the newest crash's: a process that crashes again
//!   before it has told the last one tells the newer. `file_host` and each job
//!   that runs alone (`crate::job`) keep their own.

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
	Ok(options.get_filename().with_file_name(String::from("crashed-") + process))
}

/// Leaves a note at `note` when this process panics, then does what the hook
/// before it did (stderr's message).
pub fn on_panic(note: PathBuf) {
	let before = std::panic::take_hook();
	std::panic::set_hook(Box::new(move |panic| {
		leave(&note, panic.location());
		before(panic);
	}));
}

/// Writes the note. Nothing is logged through `tracing`: the panic may be in
/// it, holding what a second event would wait for.
fn leave(note: &Path, at: Option<&Location<'_>>) {
	let at = at.map_or_else(|| String::from("an unknown place"), |at| String::from(at.file()) + ":" + &at.line().to_string());
	let when = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
	let text = at + ", build " + crate::metrics::build_info::GIT_SHA + ", at " + &when + "\n";
	if let Err(err) = std::fs::write(note, text) {
		#[allow(clippy::disallowed_macros)] // not tracing: the panic may be in it
		{
			eprintln!("the crash note was not written: {:?}", err.kind());
		}
	}
}

/// Tells a crash the last run of this process left at `note`, once: the note
/// is removed, then counted. Called when both the count and the log are up.
pub fn tell(note: &Path) {
	let said = match std::fs::read_to_string(note) {
		Ok(said) => said,
		Err(err) if err.kind() == ErrorKind::NotFound => return,
		// There, and not text or not readable: a crash all the same.
		Err(err) => String::from("a note that does not read: ") + &err.kind().to_string(),
	};
	if let Err(err) = std::fs::remove_file(note) {
		tracing::error!(kind = ?err.kind(), "the last run crashed, and its note could not be removed: not counted, and said again at the next start");
		return;
	}
	let said = said.trim();
	let said = if said.is_empty() { "an empty note" } else { said };
	Failure::alone(Step::HomeServerPanicked, &format_args!("the last run crashed: {said}"));
}

#[cfg(test)]
mod tests {
	use super::{leave, path, tell};
	use crate::failure::{counted::failures, Step};
	use metrics_util::debugging::{DebuggingRecorder, Snapshotter};
	use std::panic::Location;
	use std::path::Path;

	/// A start that finds what is at `note`, and how many crashes it counted.
	fn start(recorder: &DebuggingRecorder, snapshotter: &Snapshotter, note: &Path) -> u64 {
		metrics::with_local_recorder(recorder, || {
			crate::failure::register_all();
			tell(note);
		});
		failures(snapshotter, Step::HomeServerPanicked).unwrap()
	}

	#[test]
	fn a_crash_is_told_once_at_the_next_start_and_says_where_never_what() {
		let dir = tempfile::tempdir().unwrap();
		let note = dir.path().join("crashed-serving");
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		assert_eq!(start(&recorder, &snapshotter, &note), 0, "a restart that was no crash says nothing");

		leave(&note, Some(Location::caller()));
		let (captured, _guard) = crate::privacy::capture();
		assert_eq!(start(&recorder, &snapshotter, &note), 1);
		let lines = captured.lines();
		assert!(
			lines
				.iter()
				.any(|line| line.starts_with("cause=the last run crashed: apps/servers/file_host/src/crash_note.rs:")),
			"{lines:#?}"
		);
		assert!(!note.exists());
		assert_eq!(start(&recorder, &snapshotter, &note), 0, "once");
	}

	/// The start goes on whatever the note is: one that does not read is a
	/// crash told, and one that can't be removed is not counted again and
	/// again.
	#[test]
	fn a_note_that_does_not_read_or_go_never_stops_the_start() {
		let dir = tempfile::tempdir().unwrap();
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let garbled = dir.path().join("crashed-garbled");
		std::fs::write(&garbled, [0xff, 0xfe]).unwrap();
		assert_eq!(start(&recorder, &snapshotter, &garbled), 1);
		let empty = dir.path().join("crashed-empty");
		std::fs::write(&empty, b"").unwrap();
		assert_eq!(start(&recorder, &snapshotter, &empty), 1);
		// A folder is there, does not read as a file, and is not removed as one.
		let stuck = dir.path().join("crashed-stuck");
		std::fs::create_dir(&stuck).unwrap();
		assert_eq!((start(&recorder, &snapshotter, &stuck), stuck.exists()), (0, true));
		// Nowhere to write: the crash is as it was.
		leave(&dir.path().join("missing/crashed"), None);
	}

	#[test]
	fn each_process_keeps_its_note_beside_the_database() {
		let at = |process| path("sqlite:///app/dbs/file_host.db", process).unwrap();
		assert_eq!(at("serving"), Path::new("/app/dbs/crashed-serving"));
		assert_eq!(at("renders-intake"), Path::new("/app/dbs/crashed-renders-intake"));
	}
}
