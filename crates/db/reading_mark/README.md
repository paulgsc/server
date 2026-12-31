# reading_mark_repo

Which of the readings on home's web app the owner has read (`reading_mark`):
a row each time one is marked read or unread, append-only, per subject. The
newest row of a name says how it stands. The rules are in `src/lib.rs`, in
`migrations/20261231000100_create_reading_mark.up.sql`, and in
`docs/identity.md`, invariant 48.
