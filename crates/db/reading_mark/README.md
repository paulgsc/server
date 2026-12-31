# reading_mark_repo

Which of the readings on home's web app the owner has read, and whose page they
saved on their computer (`reading_mark`): a row each time one is marked or a
mark is taken back, append-only, per subject. The newest row of a name and kind
says how it stands. The rules are in `src/lib.rs`, in the two migrations
`20261231000100_create_reading_mark.up.sql` and
`20261231000200_add_kind_to_reading_mark.up.sql`, and in `docs/identity.md`,
invariant 48.
