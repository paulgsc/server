-- Reverses 20261231000200_add_kind_to_reading_mark.up.sql.
--
-- **It refuses rather than discards:** without its kind, a mark that a page is
-- saved would say that it was read.
CREATE TEMP TABLE reading_mark_is_all_read (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO reading_mark_is_all_read (n) SELECT COUNT(*) FROM reading_mark WHERE kind <> 'read';
DROP TABLE reading_mark_is_all_read;

DROP INDEX reading_mark_by_name;
ALTER TABLE reading_mark RENAME COLUMN is_on TO is_read;
ALTER TABLE reading_mark DROP COLUMN kind;
CREATE INDEX reading_mark_by_name ON reading_mark (subject_id, name, mark_id);
