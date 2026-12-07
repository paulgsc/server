-- Reverses 20261207000200_create_clock_record.up.sql.
--
-- **It refuses rather than discards,** as
-- 20261101000100_create_written_reflection.down.sql does: the table is the
-- owner's record of what they told Clock, append-only, so once it holds a row
-- this fails on the CHECK below and the migration's transaction rolls back,
-- leaving the table as it was. Rolling back past this migration with a
-- record in it is a decision for a person, never a side effect of a down
-- migration.
CREATE TEMP TABLE clock_record_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO clock_record_is_empty (n) SELECT COUNT(*) FROM clock_record;
DROP TABLE clock_record_is_empty;

-- The account trigger lives on `account`, so dropping the table would leave
-- it behind, failing every later account deletion. It goes first.
DROP TRIGGER clock_record_leaves_with_account;
DROP TRIGGER clock_record_is_append_only;
DROP INDEX clock_record_by_day;
DROP TABLE clock_record;
