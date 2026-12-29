-- The YouTube link of an owner's own cards essay (paulgsc/some-ui#4472).
--
-- `cards_essay_link` keeps a public essay's links, which name no one and stay.
-- An essay from an account's mailbox is that account's
-- (`20261229000200_create_cards_essay_held`), and so is the link the owner
-- recorded for its video, as a Rust Rounds or mock interview essay's is.
--
--   subject_id  -- whose essay, and whose link.
--   essay_key   -- the essay (`quickfire-2027-w02-2027-01-18`).
--   youtube_id  -- the video's 11-character id.
--   recorded_at -- ISO-8601 UTC, when home recorded it.
--
-- Subject-scoped, read only by its subject, and leaves with the account
-- (docs/identity.md invariants 12 and 23). APPEND-ONLY: a correction is a new
-- row, and the newest is the essay's link. No REFERENCES, matching every other
-- subject-scoped table.
CREATE TABLE cards_essay_own_link (
    subject_id  TEXT NOT NULL,
    essay_key   TEXT NOT NULL,
    youtube_id  TEXT NOT NULL CHECK (length(youtube_id) = 11 AND youtube_id NOT GLOB '*[^A-Za-z0-9_-]*'),
    recorded_at TEXT NOT NULL,
    PRIMARY KEY (subject_id, essay_key, youtube_id)
);

CREATE TRIGGER cards_essay_own_link_is_append_only
BEFORE UPDATE ON cards_essay_own_link
BEGIN
    SELECT RAISE(ABORT, 'cards_essay_own_link is append-only: a recorded link is never rewritten');
END;

CREATE TRIGGER cards_essay_own_link_is_kept
BEFORE DELETE ON cards_essay_own_link
WHEN EXISTS (SELECT 1 FROM account WHERE subject_id = OLD.subject_id)
BEGIN
    SELECT RAISE(ABORT, 'cards_essay_own_link is append-only: a link goes only with its account');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12).
CREATE TRIGGER cards_essay_own_link_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM cards_essay_own_link WHERE subject_id = OLD.subject_id;
END;
