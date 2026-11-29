-- Reverses 20261129000100_add_superseded_to_cards_essay_video_deletion.up.sql.
--
-- **It refuses rather than discards:** a `superseded` receipt is kept for
-- good, so once the table holds one this fails on the CHECK below and the
-- migration's transaction rolls back, leaving it as it was. Otherwise it
-- rebuilds the table with the narrower CHECKs, every row and trigger kept.
CREATE TEMP TABLE cards_essay_video_deletion_no_superseded (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO cards_essay_video_deletion_no_superseded (n) SELECT COUNT(*) FROM cards_essay_video_deletion WHERE cause = 'superseded';
DROP TABLE cards_essay_video_deletion_no_superseded;

DROP TRIGGER cards_essay_video_deletion_leaves_with_account;

CREATE TABLE cards_essay_video_deletion_new (
    essay_key  TEXT    NOT NULL REFERENCES cards_essay (essay_key),
    step       TEXT    NOT NULL CHECK (step IN ('video', 'rest')),
    cause      TEXT    NOT NULL CHECK (cause IN ('let-go', 'take-deleted')),
    subject_id TEXT,
    youtube_id TEXT,
    note_id    TEXT,
    size       INTEGER NOT NULL CHECK (size >= 0),
    deleted_at TEXT    NOT NULL,
    PRIMARY KEY (essay_key, step),
    CHECK (
        (cause = 'let-go' AND youtube_id IS NOT NULL AND note_id IS NULL AND subject_id IS NULL)
        OR (cause = 'take-deleted' AND note_id IS NOT NULL AND subject_id IS NOT NULL)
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
