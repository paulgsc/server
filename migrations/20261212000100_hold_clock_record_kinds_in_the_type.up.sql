-- `clock_record`'s last kind rebuild (paulgsc/server#1451; the owner,
-- 2026-12-12, "yes, clock_record should follow voice notes"), following S14
-- (paulgsc/server#512), the ruling `voice_note` had on 2026-12-08: "last
-- rebuild then no more" (C1893,
-- 20261208000100_hold_voice_note_kinds_in_the_type). Two rebuilds of this
-- append-only table each widened `kind`'s CHECK
-- (20261207000800_add_tune_to_clock_record,
-- 20261211000100_add_mode_to_clock_record). This one drops that CHECK
-- instead: from now on the kinds a record may have are held by the type,
-- `clock_repo::Kind` (its `TryFrom<String>`, which `parse` reads a record's
-- kind through, before any SQL), and its one writer, `clock_repo::put_record`,
-- which `file_host`'s lifecycle test holds to be the only production INSERT
-- or REPLACE literal into the table (docs/schema.md, invariant 2's note). A
-- new kind is a code change with no migration.
--
-- It is rebuilt as 20261211000100_add_mode_to_clock_record rebuilt it: a
-- fresh `clock_record_new`, every row copied across unchanged under the same
-- key in rowid order, the old table dropped and the new one renamed in. Only
-- the `kind` CHECK goes; every column, the primary key, the body-size CHECK,
-- the index and both triggers are recreated word for word. The account
-- trigger lives on `account` and names this table in its body, so it is
-- dropped first and recreated once the rebuilt table holds the name again.
-- The copy rewrites no row (docs/schema.md invariant 3), and the table stays
-- append-only (invariant 2) because its update trigger is recreated below.
DROP TRIGGER clock_record_leaves_with_account;

CREATE TABLE clock_record_new (
    subject_id  TEXT    NOT NULL,
    record_id   TEXT    NOT NULL,
    kind        TEXT    NOT NULL,
    day         INTEGER NOT NULL,
    recorded_at TEXT    NOT NULL,
    body        TEXT    NOT NULL CHECK (length(CAST(body AS BLOB)) <= 65536),
    written_at  TEXT    NOT NULL,
    PRIMARY KEY (subject_id, record_id)
);

INSERT INTO clock_record_new (subject_id, record_id, kind, day, recorded_at, body, written_at)
SELECT subject_id, record_id, kind, day, recorded_at, body, written_at FROM clock_record ORDER BY rowid;

DROP TABLE clock_record;
ALTER TABLE clock_record_new RENAME TO clock_record;

-- A range of days, in the order a read answers them.
CREATE INDEX clock_record_by_day ON clock_record (subject_id, day, recorded_at, record_id);

CREATE TRIGGER clock_record_is_append_only
BEFORE UPDATE ON clock_record
BEGIN
    SELECT RAISE(ABORT, 'clock_record is append-only: a correction is a new record');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12), as `written_reflection` does.
CREATE TRIGGER clock_record_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM clock_record WHERE subject_id = OLD.subject_id;
END;
