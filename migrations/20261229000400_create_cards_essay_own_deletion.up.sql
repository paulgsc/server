-- The receipt of an owner's own cards essay going (paulgsc/some-ui#4472).
--
-- `cards_essay_video_deletion` keeps a public essay's, and names its
-- `cards_essay` row. An owner's own has none
-- (`20261229000200_create_cards_essay_held`), so its receipt is here, one row
-- for the whole of it: neither cause goes step by step.
--
--   subject_id  -- whose essay.
--   essay_key   -- the essay (`quickfire-2027-w02-2027-01-18`).
--   cause       -- `take-deleted`: a take it plays was deleted from My data or
--                  let go, so it went, its video made or not; `superseded`: a
--                  later essay of theirs, of the same slug, replaced it before
--                  its video was made.
--   youtube_id  -- the link it had, for `take-deleted`, if it had one.
--   note_id     -- the deleted take, for `take-deleted`; else NULL.
--   size        -- the bytes that went.
--   deleted_at  -- when.
--
-- An essay with a receipt is on no list and is never given to the render
-- worker again (`cards_essay_repo::gone`).
--
-- Subject-scoped, read only by its subject and by home, and leaves with the
-- account (docs/identity.md invariants 12 and 23). APPEND-ONLY. No REFERENCES,
-- matching every other subject-scoped table.
CREATE TABLE cards_essay_own_deletion (
    subject_id TEXT    NOT NULL,
    essay_key  TEXT    NOT NULL,
    cause      TEXT    NOT NULL CHECK (cause IN ('take-deleted', 'superseded')),
    youtube_id TEXT,
    note_id    TEXT,
    size       INTEGER NOT NULL CHECK (size >= 0),
    deleted_at TEXT    NOT NULL,
    PRIMARY KEY (subject_id, essay_key),
    CHECK (
        (cause = 'take-deleted' AND note_id IS NOT NULL)
        OR (cause = 'superseded' AND note_id IS NULL AND youtube_id IS NULL)
    )
);

CREATE TRIGGER cards_essay_own_deletion_is_append_only
BEFORE UPDATE ON cards_essay_own_deletion
BEGIN
    SELECT RAISE(ABORT, 'cards_essay_own_deletion is append-only: a receipt is never rewritten');
END;

CREATE TRIGGER cards_essay_own_deletion_is_kept
BEFORE DELETE ON cards_essay_own_deletion
WHEN EXISTS (SELECT 1 FROM account WHERE subject_id = OLD.subject_id)
BEGIN
    SELECT RAISE(ABORT, 'cards_essay_own_deletion is append-only: a receipt goes only with its account');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12).
CREATE TRIGGER cards_essay_own_deletion_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM cards_essay_own_deletion WHERE subject_id = OLD.subject_id;
END;
