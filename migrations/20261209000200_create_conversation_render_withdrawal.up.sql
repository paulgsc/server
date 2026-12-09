-- A conversation version withdrawn because a take it plays went from home
-- (paulgsc/server#1426; docs/identity.md's recording exception for
-- conversation essays, rule (c): the owner, 2026-12-09, "go with 1", C1980).
-- A version's podcast and video hold the owner's voice. A take that version
-- plays (`turns[].take`) that is deleted from My data, or whose recording is
-- let go, takes that version's podcast and video with it: this receipt, then
-- every file of the version on the drive (`conversation_renders::pass`). A
-- withdrawn version is never given to the render worker again.
--
-- Reach inward first: `cards_essay_video_deletion` keeps a cards essay's
-- receipts, keyed by the essay's key and stepped (video, then the rest of
-- its folder) because a cards essay is linked and let go too. A conversation
-- version's files are given, made and removed by one pass, and its feed's
-- link and let-go are paulgsc/server#1343's, so one receipt a version holds
-- what this needs.
--
-- Columns of `conversation_render_withdrawal`:
--
--   subject_id      -- whose conversation and take.
--   conversation_id -- the record's id (a `showId`).
--   version         -- the version withdrawn, from 1.
--   cause           -- `take-deleted`: a take it plays went from home.
--   note_id         -- that take, beside the note's own receipt
--                      (`voice_note_deletion`).
--   withdrawn_at    -- ISO-8601 UTC, when.
--
-- APPEND-ONLY (the trigger below aborts an UPDATE); a row leaves only with
-- its account, since it names the subject's note.
CREATE TABLE conversation_render_withdrawal (
    subject_id      TEXT    NOT NULL,
    conversation_id TEXT    NOT NULL CHECK (length(conversation_id) BETWEEN 1 AND 64 AND conversation_id NOT GLOB '*[^a-z0-9-]*' AND substr(conversation_id, 1, 1) <> '-'),
    version         INTEGER NOT NULL CHECK (version >= 1),
    cause           TEXT    NOT NULL CHECK (cause IN ('take-deleted')),
    note_id         TEXT    NOT NULL,
    withdrawn_at    TEXT    NOT NULL,
    PRIMARY KEY (subject_id, conversation_id, version)
);

CREATE TRIGGER conversation_render_withdrawal_is_append_only
BEFORE UPDATE ON conversation_render_withdrawal
BEGIN
    SELECT RAISE(ABORT, 'conversation_render_withdrawal is append-only: a version is withdrawn once');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12), as `conversation_render` does.
CREATE TRIGGER conversation_render_withdrawal_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM conversation_render_withdrawal WHERE subject_id = OLD.subject_id;
END;
