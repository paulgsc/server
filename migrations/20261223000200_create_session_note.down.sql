-- Reverses 20261223000200_create_session_note.up.sql.
--
-- **It refuses rather than discards,** as
-- 20261026000200_create_korean_entry.down.sql does: the table is the owner's
-- record, append-only, so once it holds a row this fails on the CHECK below
-- and the migration's transaction rolls back, leaving the table as it was.
CREATE TEMP TABLE session_note_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO session_note_is_empty (n) SELECT COUNT(*) FROM session_note;
DROP TABLE session_note_is_empty;

-- The account trigger lives on `account`, so dropping the table would leave
-- it behind, failing every later account deletion. It goes first.
DROP TRIGGER session_note_leaves_with_account;
DROP TRIGGER session_note_is_append_only;
DROP TABLE session_note;
