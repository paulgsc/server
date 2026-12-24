-- Reverses 20261223000100_add_unpicked_to_studio_take_move.up.sql.
--
-- **It refuses rather than discards,** as the table's own down does: once a
-- move says home made it, dropping the column would leave it reading as the
-- owner's, so this fails on the CHECK below and nothing changes.
CREATE TEMP TABLE studio_take_move_unpicked_is_unused (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO studio_take_move_unpicked_is_unused (n) SELECT COUNT(*) FROM studio_take_move WHERE unpicked = 1;
DROP TABLE studio_take_move_unpicked_is_unused;

ALTER TABLE studio_take_move DROP COLUMN unpicked;
