-- Reverses 20270101000100_create_voice_note_about.up.sql.
--
-- **It refuses rather than discards,** as
-- 20261101000900_create_voice_note_set_aside.down.sql does: the table is the
-- owner's own word on each note, so once it holds a row this fails on the CHECK below and the migration's transaction
-- rolls back.
CREATE TEMP TABLE voice_note_about_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO voice_note_about_is_empty (n) SELECT (SELECT COUNT(*) FROM voice_note_about);
DROP TABLE voice_note_about_is_empty;

DROP TRIGGER voice_note_about_leaves_with_account;
DROP TRIGGER voice_note_about_is_append_only;
DROP TABLE voice_note_about;
