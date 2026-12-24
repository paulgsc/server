-- One SELECT per table of the account's that is only ever added to, which
-- lists its rows, and one last that says how many they are (rows.sh). No list
-- of tables is kept: a table is append-only when it carries a trigger that
-- aborts every UPDATE, and the account's when it has a subject_id. file_host's
-- `lifecycle` tests hold both true, and run this on home's schema
-- (docs/schema.md, invariant 2).
--
-- A row is its table and its primary key. Where there is no key, or the key is
-- one number that is given out again once a row is lost, it is every column
-- that may not be NULL: one a migration adds to a table that holds rows may
-- be, or has a default, so it changes no row that was there. In front of it,
-- the note it is about, if any: a receipt for that note says why the row may
-- be gone. A change to what a line says makes every copy's list unlike the
-- next: give the lists another name with it (`rows`, in copy.sh and
-- restore.sh).
WITH kept AS (
	SELECT DISTINCT m.tbl_name AS t
	FROM sqlite_master AS m
	WHERE m.type = 'trigger' AND m.sql LIKE '%BEFORE UPDATE ON%' AND m.sql LIKE '%RAISE(ABORT%'
		AND EXISTS (SELECT 1 FROM pragma_table_info(m.tbl_name) WHERE name = 'subject_id')
), shaped AS (
	SELECT t,
		EXISTS (SELECT 1 FROM pragma_table_info(t) WHERE name = 'note_id') AS about,
		(SELECT count(*) = 0 OR (count(*) = 1 AND max(type) = 'INTEGER') FROM pragma_table_info(t) WHERE pk > 0) AS by_columns
	FROM kept
), asked AS (
	SELECT t, 'SELECT ' || iif(about, 'iif(note_id IS NULL, ''-'', json_array(subject_id, note_id))', '''-''') || ' || char(9) || json_array(' || quote(t) || ', '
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
