-- Reverses 20270102000100_send_spoken_notes.up.sql.
--
-- **It refuses rather than discards,** as
-- 20270101000100_create_voice_note_about.down.sql does: once a spoken
-- note was filed for the mailbox, this fails on the CHECK below and the
-- migration's transaction rolls back.
CREATE TEMP TABLE mailbox_spoken_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO mailbox_spoken_is_empty (n) SELECT COUNT(*) FROM mailbox_spoken;
DROP TABLE mailbox_spoken_is_empty;

DROP TRIGGER mailbox_spoken_leaves_with_account;
DROP TRIGGER mailbox_spoken_is_append_only;
DROP TABLE mailbox_spoken;
DROP TRIGGER spoken_sent_from_never_goes;
DROP TRIGGER spoken_sent_from_never_moves;
DROP TABLE spoken_sent_from;
