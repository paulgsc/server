-- Reverses 20261220000300_add_rust_ask_to_drama_prompt.up.sql.
--
-- **It refuses rather than discards,** as
-- 20261101000700_create_drama_prompt.down.sql does: an ask is the owner's
-- record, append-only, so once the table holds one this fails on the CHECK
-- below and the migration's transaction rolls back, leaving the table as it
-- was. Otherwise it drops the index and the three columns, which hold
-- nothing on a `drama-` row.
CREATE TEMP TABLE drama_prompt_holds_no_ask (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO drama_prompt_holds_no_ask (n) SELECT COUNT(*) FROM drama_prompt WHERE ask IS NOT NULL OR due IS NOT NULL OR ref IS NOT NULL;
DROP TABLE drama_prompt_holds_no_ask;

DROP INDEX drama_prompt_by_due;
ALTER TABLE drama_prompt DROP COLUMN ref;
ALTER TABLE drama_prompt DROP COLUMN due;
ALTER TABLE drama_prompt DROP COLUMN ask;
