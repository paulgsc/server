-- A second kind of mark on a reading (paulgsc/some-ui#4692, RR47): that its
-- page is saved on the owner's computer. Home can't see the computer, so the
-- owner says it, and the web app then offers only the command that opens it.
--
--   kind -- 'read' or 'saved' (`reading_mark_repo::Kind` holds which, not a
--           CHECK). Every row from before is 'read', by the default.
--
-- `is_read`, named when 'read' was the one kind, says for either whether the
-- mark stands: 1 read or saved, 0 no longer. The newest row of a name and kind
-- counts. No row is rewritten, and the triggers stay as they were.
ALTER TABLE reading_mark ADD COLUMN kind TEXT NOT NULL DEFAULT 'read';

DROP INDEX reading_mark_by_name;
CREATE INDEX reading_mark_by_name ON reading_mark (subject_id, name, kind, mark_id);
