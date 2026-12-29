-- Reverses 20261229000100_create_quickfire_pick.up.sql.
--
-- **It refuses rather than discards,** as
-- 20261119000200_create_rust_work_span_event.down.sql does: the table is the
-- owner's record, append-only, so once it holds a row this fails on the CHECK
-- below and the migration's transaction rolls back, leaving it as it was.
CREATE TEMP TABLE quickfire_pick_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO quickfire_pick_is_empty (n) SELECT COUNT(*) FROM quickfire_pick;
DROP TABLE quickfire_pick_is_empty;

-- The account trigger lives on `account`, so dropping the table would leave
-- it behind, failing every later account deletion. It goes first.
DROP TRIGGER quickfire_pick_leaves_with_account;
DROP TRIGGER quickfire_pick_is_kept;
DROP TRIGGER quickfire_pick_is_append_only;
DROP TABLE quickfire_pick;
