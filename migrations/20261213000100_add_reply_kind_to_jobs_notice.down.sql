-- Reverses 20261213000100_add_reply_kind_to_jobs_notice.up.sql.
--
-- **It refuses rather than discards.** Every row of `jobs_notice_sent` is
-- copied into a table that has no `kind` and whose CHECK refuses `reply`.
-- A row of kind `reply` is copied as said `reply`, whatever it said, so the
-- copy fails on the first one, and the migration's transaction rolls back,
-- leaving every table as it was. The rows are append-only, so rolling back
-- past them is a decision for a person, never a side effect of a down
-- migration.
--
-- A phone that asked only for replies has `runs_since` NULL. It is deleted
-- first, since with the columns gone its row would read as asking for runs.
-- A phone that withdrew the run notice and kept replies is deleted the same
-- way.
DELETE FROM jobs_notice_device WHERE runs_since IS NULL;
ALTER TABLE jobs_notice_device DROP COLUMN replies_since;
ALTER TABLE jobs_notice_device DROP COLUMN runs_since;

DROP TRIGGER jobs_notice_leaves_with_account;

CREATE TABLE jobs_notice_sent_old (
    subject_id TEXT    NOT NULL,
    run_name   TEXT    NOT NULL,
    said       TEXT    NOT NULL CHECK (said IN ('picks', 'trouble', 'skipped', 'expired')),
    devices    INTEGER NOT NULL CHECK (devices >= 0),
    at         TEXT    NOT NULL,
    PRIMARY KEY (subject_id, run_name)
);

INSERT INTO jobs_notice_sent_old (subject_id, run_name, said, devices, at)
SELECT subject_id, name, CASE kind WHEN 'run' THEN said ELSE 'reply' END, devices, at FROM jobs_notice_sent ORDER BY rowid;

DROP TABLE jobs_notice_sent;
ALTER TABLE jobs_notice_sent_old RENAME TO jobs_notice_sent;

CREATE TRIGGER jobs_notice_sent_is_append_only
BEFORE UPDATE ON jobs_notice_sent
BEGIN
    SELECT RAISE(ABORT, 'jobs_notice_sent is append-only: what home said is never rewritten');
END;

CREATE TRIGGER jobs_notice_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM jobs_notice_device WHERE subject_id = OLD.subject_id;
    DELETE FROM jobs_notice_sent WHERE subject_id = OLD.subject_id;
END;
