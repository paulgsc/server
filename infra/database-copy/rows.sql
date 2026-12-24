-- One SELECT per table of the account's that is only ever added to, and one
-- for its study sessions, which lists the rows, and one last that says how
-- many they are (rows.sh). No list
-- of tables is kept: a table is append-only when it carries a trigger that
-- aborts every UPDATE, and the account's when it has a subject_id. file_host's
-- `lifecycle` tests hold both true, and run this on home's schema
-- (docs/schema.md, invariant 2).
--
-- A session is rewritten in place and deleted by its owner, so it is listed
-- only where every deletion leaves a receipt: in a database that has their
-- table, session_deletion (paulgsc/server#1717). One from before it lists no
-- session, so one lost from it then is not noticed.
--
-- A row is its table and its primary key. Where there is no key, or the key is
-- one number that is given out again once a row is lost, it is every column
-- that may not be NULL: one a migration adds to a table that holds rows may
-- be, or has a default, so it changes no row that was there. In front of it,
-- the note or the session it is about, if any: a receipt for that one says why
-- the row may be gone. A change to what a line says makes every copy's list unlike the
-- next: give the lists another name with it (`rows2`, `last2` and `listed2`,
-- in copy.sh and restore.sh), so that no version of them reads another's. The
-- first ones, `rows` and `last`, listed no session.
WITH kept AS (
	SELECT DISTINCT m.tbl_name AS t
	FROM sqlite_master AS m
	WHERE m.type = 'trigger' AND m.sql LIKE '%BEFORE UPDATE ON%' AND m.sql LIKE '%RAISE(ABORT%'
		AND EXISTS (SELECT 1 FROM pragma_table_info(m.tbl_name) WHERE name = 'subject_id')
	UNION
	SELECT 'sessions' FROM sqlite_master WHERE type = 'table' AND name = 'session_deletion'
), shaped AS (
	SELECT t,
		CASE
			WHEN t = 'sessions' THEN 'json_array(''session'', subject_id, id)'
			WHEN t = 'session_deletion' THEN 'json_array(''session'', subject_id, session_id)'
			WHEN EXISTS (SELECT 1 FROM pragma_table_info(t) WHERE name = 'note_id') THEN 'iif(note_id IS NULL, ''-'', json_array(subject_id, note_id))'
			ELSE '''-'''
		END AS about,
		(SELECT count(*) = 0 OR (count(*) = 1 AND max(type) = 'INTEGER') FROM pragma_table_info(t) WHERE pk > 0) AS by_columns
	FROM kept
), asked AS (
	SELECT t, 'SELECT ' || about || ' || char(9) || json_array(' || quote(t) || ', '
		|| (SELECT group_concat('"' || name || '"', ', ') FROM pragma_table_info(t) WHERE pk > 0 OR (by_columns AND "notnull" AND dflt_value IS NULL AND type <> 'BLOB'))
		|| ') FROM "' || t || '";' AS ask
	FROM shaped
)
SELECT ask
FROM (
	SELECT t, ask FROM asked
	UNION ALL
	SELECT '~', 'SELECT ''~'' || (' || group_concat('(SELECT count(*) FROM "' || t || '")', ' + ') || ');' FROM asked
)
ORDER BY t;
