-- The Jobs notice gets a second kind: a reply that waits on the owner
-- (the owner, 2026-12-12: "there is actually a Indeed response that says
-- that I got a message in the Indeed app that's waiting for my response. My
-- job APK is not letting me know about this. That's a gap."). After each
-- mailbox pass, home tells each phone that asked, once per mail event, when
-- the pass took into the Jobs record a reply that waits on the owner: an
-- `outcome` of `reply`, `screen`, `interview` or `offer`, or a
-- `mail-waiting` (`file_host::jobs_notice`).
--
-- **On `jobs_notice_device`, one column per kind.** A phone is one row and
-- holds its token once (docs/identity.md; C1513 kept the token out of a
-- second table for the same reason). The kinds it asked for are columns
-- on that row:
--
--   runs_since    -- ISO-8601 UTC, when the phone asked to be told of the
--                    morning run's record; NULL when it no longer wants that.
--                    Every row standing today asked for that alone, when it
--                    registered, so it starts as `registered_at`.
--   replies_since -- ISO-8601 UTC, when it asked to be told of a reply that
--                    waits on the owner; NULL when it does not. A phone is
--                    owed only a reply home took in after this time, so
--                    turning it on never sends old replies.
--
-- `registered_at` stays as the time the phone first asked for anything.
-- The row is a standing request, as before. When a phone withdraws its last
-- kind, the row is deleted (`notice_repo::stop`), so no row with both NULL
-- is kept.
--
-- **`jobs_notice_sent` names what it noticed by kind.** It was one row per
-- run record. Now it is one row per run record or per mail event, so:
--
--   kind -- `run` (a run record, by its mailbox name) or `reply` (a Jobs
--           event home took in from mail, by its event id).
--   name -- was `run_name`. It names what was noticed: a run record's
--           mailbox name, or a mail event's id (`mail-<id>`).
--   said -- gains `reply`: a reply waits on the owner, and a phone took it.
--           `skipped` and `expired` are said of either kind, as before.
--
-- The primary key is (subject_id, kind, name), so each one is noticed, closed
-- or lost at most once per kind.
--
-- SQLite cannot alter a CHECK, a primary key or a column's name, so this
-- rebuilds the table as `20261124000200_add_expired_to_jobs_notice_sent`
-- did. The table is append-only. Every row is copied across as a `run` row,
-- its `run_name` as `name`, with nothing changed. The append-only trigger
-- and the account trigger are recreated word for word. The account trigger
-- names this table, so it is dropped first and recreated last.
ALTER TABLE jobs_notice_device ADD COLUMN runs_since TEXT;
ALTER TABLE jobs_notice_device ADD COLUMN replies_since TEXT;
UPDATE jobs_notice_device SET runs_since = registered_at;

DROP TRIGGER jobs_notice_leaves_with_account;

CREATE TABLE jobs_notice_sent_new (
    subject_id TEXT    NOT NULL,
    kind       TEXT    NOT NULL CHECK (kind IN ('run', 'reply')),
    name       TEXT    NOT NULL,
    said       TEXT    NOT NULL CHECK (said IN ('picks', 'trouble', 'skipped', 'expired', 'reply')),
    devices    INTEGER NOT NULL CHECK (devices >= 0),
    at         TEXT    NOT NULL,
    PRIMARY KEY (subject_id, kind, name)
);

INSERT INTO jobs_notice_sent_new (subject_id, kind, name, said, devices, at)
SELECT subject_id, 'run', run_name, said, devices, at FROM jobs_notice_sent ORDER BY rowid;

DROP TABLE jobs_notice_sent;
ALTER TABLE jobs_notice_sent_new RENAME TO jobs_notice_sent;

CREATE TRIGGER jobs_notice_sent_is_append_only
BEFORE UPDATE ON jobs_notice_sent
BEGIN
    SELECT RAISE(ABORT, 'jobs_notice_sent is append-only: what home said is never rewritten');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12), as `voice_note` does.
CREATE TRIGGER jobs_notice_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM jobs_notice_device WHERE subject_id = OLD.subject_id;
    DELETE FROM jobs_notice_sent WHERE subject_id = OLD.subject_id;
END;
