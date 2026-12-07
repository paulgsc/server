-- Clock's records (paulgsc/some-ui#3705, CLK2; epic paulgsc/some-ui#3703):
-- each thing the owner said to Clock on the phone, and each plan Clock made,
-- sent home by the phone's drain (paulgsc/some-ui
-- `apps/www/src/lib/home-link/clock-send.ts`), one PUT per record. Home is the
-- owner's own store (paulgsc/some-ui#2174, decision D1), so it is the record.
--
-- One table for every kind: the kind is a column, so a new kind of record is
-- a new value here, not a new table. `clock_repo` is the one module that
-- writes it, and `PUT /api/v1/clock/records/:id` its one caller.
--
-- APPEND-ONLY. A record, once stored, is never updated (the trigger below
-- aborts an UPDATE) or replaced: `clock_repo` refuses a different record
-- under an id it holds (a `409`). A correction is a new record and a re-plan
-- a new version, as the phone keeps them. The only deletes are account
-- deletion's.
--
-- Columns of `clock_record`:
--
--   subject_id  -- whose record.
--   record_id   -- the phone's id for it: 1 to 64 UTF-16 units, as the
--                  phone's `isClockRecord` holds it.
--   kind        -- what it records: `check-in`, `skip`, `shift`, `event`,
--                  `dropped` (a guess a correction contradicted) or `plan`.
--   day         -- the Clock day it is about: whole local days from Clock's
--                  epoch Monday, negative before it. What a range read reads.
--   recorded_at -- when it was recorded, the instant as the phone sent it.
--   body        -- the whole record, `{ id, kind, day, recordedAt, body }`,
--                  as canonical JSON (keys sorted, no space), nothing in it
--                  normalised: what a read answers and what decides "the same
--                  record". Its notes and labels are the owner's own words,
--                  so it never reaches a log line. At most 64 KiB.
--   written_at  -- ISO-8601 UTC, when it reached home.
CREATE TABLE clock_record (
    subject_id  TEXT    NOT NULL,
    record_id   TEXT    NOT NULL,
    kind        TEXT    NOT NULL CHECK (kind IN ('check-in', 'skip', 'shift', 'event', 'dropped', 'plan')),
    day         INTEGER NOT NULL,
    recorded_at TEXT    NOT NULL,
    body        TEXT    NOT NULL CHECK (length(CAST(body AS BLOB)) <= 65536),
    written_at  TEXT    NOT NULL,
    PRIMARY KEY (subject_id, record_id)
);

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
