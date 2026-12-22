//! The panic hook's own test (#1186), in a process of its own: a hook is the
//! whole process's.

use file_host::crash_note::{on_panic, tell};

#[test]
fn a_panic_leaves_a_note_of_where_and_never_of_what() {
	let dir = tempfile::tempdir().unwrap();
	let note = dir.path().join("panicked-serving");
	on_panic(note.clone());
	assert!(!note.exists(), "nothing has panicked");

	let crashed = std::thread::spawn(|| panic!("a value nobody should read")).join();
	assert!(crashed.is_err());
	let said = std::fs::read_to_string(&note).unwrap();
	assert!(said.starts_with("at apps/servers/file_host/tests/crash_note.rs:"), "{said}");
	assert!(!said.contains("nobody"), "{said}");

	tell(&note);
	assert!(!note.exists(), "told, and gone");
}
