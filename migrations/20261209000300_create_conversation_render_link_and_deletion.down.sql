-- Reverses 20261209000300_create_conversation_render_link_and_deletion.up.sql.
--
-- **It refuses rather than discards:** a link or a receipt is the owner's
-- record, so once either table holds a row this fails on the CHECK below
-- and the migration's transaction rolls back.
CREATE TEMP TABLE conversation_render_link_and_deletion_are_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO conversation_render_link_and_deletion_are_empty (n)
    SELECT (SELECT COUNT(*) FROM conversation_render_link) + (SELECT COUNT(*) FROM conversation_render_deletion);
DROP TABLE conversation_render_link_and_deletion_are_empty;

DROP TRIGGER conversation_render_deletion_leaves_with_account;
DROP TRIGGER conversation_render_deletion_is_append_only;
DROP TRIGGER conversation_render_deletion_rest_after_video;
DROP TABLE conversation_render_deletion;
DROP TRIGGER conversation_render_link_leaves_with_account;
DROP TRIGGER conversation_render_link_is_append_only;
DROP TABLE conversation_render_link;
