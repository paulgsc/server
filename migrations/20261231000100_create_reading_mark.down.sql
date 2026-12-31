-- Reverses 20261231000100_create_reading_mark.up.sql.
--
-- **It refuses rather than discards,** as 20261230000200_create_rust_desk.down.sql
-- does: the marks are the owner's record of what they read.
CREATE TEMP TABLE reading_mark_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO reading_mark_is_empty (n) SELECT COUNT(*) FROM reading_mark;
DROP TABLE reading_mark_is_empty;

-- The account trigger lives on `account`, so it goes first.
DROP TRIGGER reading_mark_leaves_with_account;
DROP TRIGGER reading_mark_is_kept;
DROP TRIGGER reading_mark_is_append_only;
DROP INDEX reading_mark_by_name;
DROP TABLE reading_mark;
