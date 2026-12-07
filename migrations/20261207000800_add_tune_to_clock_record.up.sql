-- Clock's tune record (paulgsc/some-ui#3714, CLK11; epic paulgsc/some-ui#3703):
-- the owner's answer to a proposed move of one predictor's parameter. The
-- phone measures each predictor's weekly bias and proposes the move; home
-- only keeps the decision, as one more kind of Clock record. `kind` gains
-- `tune`; nothing else about the table changes.
--
-- SQLite cannot alter a CHECK, so this rebuilds the table the way
-- `20261130000100_add_superseded_to_cards_essay_video_deletion.up.sql`
-- rebuilt `cards_essay_video_deletion`: a fresh `clock_record_new` with the
-- wider CHECK, every row copied across unchanged, the old table dropped and
-- the new one renamed in. The columns, their order, the primary key and the
-- body-size CHECK are the original's (`20261207000200_create_clock_record.up.sql`
-- describes them); only `kind` gains `tune`.
--
-- The copy rewrites no row (docs/schema.md invariant 3): each row is carried
-- across as it was, under the same key, and the table stays append-only
-- (invariant 2) because its update trigger is recreated word for word below.
--
-- The index and every trigger are the original's, recreated word for word.
-- The index and the update trigger go with the dropped table; the account
-- trigger lives on `account` and names this table in its body, so it is
-- dropped first and recreated once the rebuilt table holds the name again.
DROP TRIGGER clock_record_leaves_with_account;

CREATE TABLE clock_record_new (
    subject_id  TEXT    NOT NULL,
    record_id   TEXT    NOT NULL,
    kind        TEXT    NOT NULL CHECK (kind IN ('check-in', 'skip', 'shift', 'event', 'dropped', 'plan', 'tune')),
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
