-- Reverses 20261209000100_create_conversation_render.up.sql.
--
-- **It refuses rather than discards,** as the conversation record's own down
-- migration does: once a step was given, this fails on the CHECK below and
-- the migration's transaction rolls back.
CREATE TEMP TABLE conversation_render_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO conversation_render_is_empty (n) SELECT COUNT(*) FROM conversation_render;
DROP TABLE conversation_render_is_empty;

DROP INDEX conversation_event_by_event;
DROP TRIGGER conversation_render_leaves_with_account;
DROP TRIGGER conversation_render_is_append_only;
DROP TABLE conversation_render;
