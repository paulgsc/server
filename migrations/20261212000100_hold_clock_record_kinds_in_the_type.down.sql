-- Reverses 20261212000100_hold_clock_record_kinds_in_the_type.up.sql:
-- rebuilds `clock_record` with the `kind` CHECK
-- 20261211000100_add_mode_to_clock_record left (the eight kinds through
-- `mode`), the same way, every row, the index and both triggers kept.
--
-- **It refuses rather than discards** (C1873's rule, as
-- 20261208000100_hold_voice_note_kinds_in_the_type.down.sql does): a record
-- of a kind that CHECK does not name is what the owner told Clock, kept for
-- good, so once any is held the copy fails on that row and the migration's
-- transaction rolls back, leaving the table as it was.
DROP TRIGGER clock_record_leaves_with_account;

CREATE TABLE clock_record_new (
    subject_id  TEXT    NOT NULL,
    record_id   TEXT    NOT NULL,
    kind        TEXT    NOT NULL CHECK (kind IN ('check-in', 'skip', 'shift', 'event', 'dropped', 'plan', 'tune', 'mode')),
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
