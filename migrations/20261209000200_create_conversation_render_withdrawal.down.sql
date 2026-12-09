-- Reverses 20261209000200_create_conversation_render_withdrawal.up.sql.
--
-- **It refuses rather than discards:** once a version was withdrawn, this
-- fails on the CHECK below and the migration's transaction rolls back, so a
-- withdrawn version is never given again for want of its receipt.
CREATE TEMP TABLE conversation_render_withdrawal_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO conversation_render_withdrawal_is_empty (n) SELECT COUNT(*) FROM conversation_render_withdrawal;
DROP TABLE conversation_render_withdrawal_is_empty;

DROP TRIGGER conversation_render_withdrawal_leaves_with_account;
DROP TRIGGER conversation_render_withdrawal_is_append_only;
DROP TABLE conversation_render_withdrawal;
