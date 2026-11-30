-- A cards essay replaced by a later essay of its slug before its video is
-- made (CE1, paulgsc/server#1285; the owner 2026-11-29, "New key, retire
-- old", C1642). Home keeps an essay as first served, so one that can never
-- render as kept (merge-queue-2026-11-23, refused `page-gone` once its
-- Public Pages Capture artifact expired) is written again under a new day,
-- and the older one is let go here: both steps' receipts at once, cause
-- `superseded`, written by `cards_essays::pass`, so `cards_essay_repo::gone`
-- keeps it off every list and away from the render worker, and the minute's
-- tidy removes what of it the worker holds. An essay with a video is never
-- superseded. It names no one: `subject_id`, `note_id` and `youtube_id` are
-- NULL, and the receipt is kept for good, as a `let-go` one is.
--
-- SQLite cannot alter a CHECK, so this rebuilds the table the way
-- `20261124000200_add_expired_to_jobs_notice_sent.up.sql` rebuilt
-- `jobs_notice_sent`: a fresh `cards_essay_video_deletion_new` with the
-- wider CHECKs, every row copied across unchanged, the old table dropped and
-- the new one renamed in. The columns, their order and the primary key are
-- the original's; only `cause` gains `superseded` and its row shape.
--
-- Columns are as `20261121000200_create_cards_essay_video_deletion.up.sql`
-- describes them; `cause` is now `let-go`, `take-deleted` or `superseded`.
--
-- Every trigger is the original's, recreated word for word. Those on this
-- table go with the dropped table; the account trigger lives on `account`
-- and names this table in its body, so it is dropped first and recreated
-- once the rebuilt table holds the name again.
DROP TRIGGER cards_essay_video_deletion_leaves_with_account;

CREATE TABLE cards_essay_video_deletion_new (
    essay_key  TEXT    NOT NULL REFERENCES cards_essay (essay_key),
    step       TEXT    NOT NULL CHECK (step IN ('video', 'rest')),
    cause      TEXT    NOT NULL CHECK (cause IN ('let-go', 'take-deleted', 'superseded')),
    subject_id TEXT,
    youtube_id TEXT,
    note_id    TEXT,
    size       INTEGER NOT NULL CHECK (size >= 0),
    deleted_at TEXT    NOT NULL,
    PRIMARY KEY (essay_key, step),
    CHECK (
        (cause = 'let-go' AND youtube_id IS NOT NULL AND note_id IS NULL AND subject_id IS NULL)
        OR (cause = 'take-deleted' AND note_id IS NOT NULL AND subject_id IS NOT NULL)
        OR (cause = 'superseded' AND youtube_id IS NULL AND note_id IS NULL AND subject_id IS NULL)
    )
);

INSERT INTO cards_essay_video_deletion_new (essay_key, step, cause, subject_id, youtube_id, note_id, size, deleted_at)
SELECT essay_key, step, cause, subject_id, youtube_id, note_id, size, deleted_at FROM cards_essay_video_deletion ORDER BY rowid;

DROP TABLE cards_essay_video_deletion;
ALTER TABLE cards_essay_video_deletion_new RENAME TO cards_essay_video_deletion;

CREATE TRIGGER cards_essay_video_deletion_rest_after_video
BEFORE INSERT ON cards_essay_video_deletion
WHEN NEW.step = 'rest'
 AND NOT EXISTS (
    SELECT 1 FROM cards_essay_video_deletion WHERE essay_key = NEW.essay_key AND step = 'video'
 )
BEGIN
    SELECT RAISE(ABORT, 'cards_essay_video_deletion: the rest of an essay goes only after its video');
END;

CREATE TRIGGER cards_essay_video_deletion_let_go_needs_its_link
BEFORE INSERT ON cards_essay_video_deletion
WHEN NEW.cause = 'let-go'
 AND NOT EXISTS (
    SELECT 1 FROM cards_essay_link WHERE essay_key = NEW.essay_key AND youtube_id = NEW.youtube_id
 )
BEGIN
    SELECT RAISE(ABORT, 'cards_essay_video_deletion: an essay is let go only once its link is recorded');
END;

CREATE TRIGGER cards_essay_video_deletion_is_append_only
BEFORE UPDATE ON cards_essay_video_deletion
BEGIN
    SELECT RAISE(ABORT, 'cards_essay_video_deletion is append-only: a receipt is never rewritten');
END;

CREATE TRIGGER cards_essay_video_deletion_is_kept
BEFORE DELETE ON cards_essay_video_deletion
WHEN OLD.subject_id IS NULL OR EXISTS (SELECT 1 FROM account WHERE subject_id = OLD.subject_id)
BEGIN
    SELECT RAISE(ABORT, 'cards_essay_video_deletion is append-only: a receipt goes only with its account');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12): a `take-deleted` receipt names the
-- subject's note.
CREATE TRIGGER cards_essay_video_deletion_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM cards_essay_video_deletion WHERE subject_id = OLD.subject_id;
END;
