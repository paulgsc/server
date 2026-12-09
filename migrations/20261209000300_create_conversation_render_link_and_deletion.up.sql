-- A conversation episode's YouTube link, and the receipts of its files going
-- once it is let go (PDG2 d2b, paulgsc/server#1343; paulgsc/some-ui#3599
-- §5). A conversation episode is a green-lit version's video, both cuts
-- (`conversation_render`, stage `video`, keyed `<conversation>-<YYYY-MM-DD>`),
-- listed in the feed its topic names. It is its subject's, since it plays
-- the owner's takes (docs/identity.md's recording exception for conversation
-- essays), so both tables are subject-scoped and leave with the account.
--
-- Reach inward first: `cards_essay_link` and `pd_video_link` /
-- `pd_video_deletion` hold the same records for an episode no one owns,
-- keyed by its own table's key; a conversation episode is keyed by its
-- subject and its `conversation_render.key`, so it takes their shape here.
-- Neither declares a REFERENCES to `conversation_render`, a subject-scoped
-- table (docs/schema.md invariant 4): `feeds::conversation` records a link
-- or a receipt only for an episode the subject holds.
--
-- Columns of `conversation_render_link`:
--
--   subject_id  -- whose episode.
--   episode_key -- `conversation_render.key`.
--   youtube_id  -- the video's eleven-character id.
--   recorded_at -- ISO-8601 UTC, when the owner recorded it.
CREATE TABLE conversation_render_link (
    subject_id  TEXT NOT NULL,
    episode_key TEXT NOT NULL,
    youtube_id  TEXT NOT NULL CHECK (length(youtube_id) = 11 AND youtube_id NOT GLOB '*[^A-Za-z0-9_-]*'),
    recorded_at TEXT NOT NULL,
    PRIMARY KEY (subject_id, episode_key, youtube_id)
);

CREATE TRIGGER conversation_render_link_is_append_only
BEFORE UPDATE ON conversation_render_link
BEGIN
    SELECT RAISE(ABORT, 'conversation_render_link is append-only: a recorded link is never rewritten');
END;

CREATE TRIGGER conversation_render_link_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM conversation_render_link WHERE subject_id = OLD.subject_id;
END;

-- Columns of `conversation_render_deletion`, a receipt per step of an
-- episode let go, as `pd_video_deletion`'s:
--
--   subject_id  -- whose episode.
--   episode_key -- `conversation_render.key`.
--   step        -- `video` (both cuts), then `rest` (the rest of its folder).
--   youtube_id  -- the link it had when it was let go.
--   size        -- the bytes that went.
--   deleted_at  -- ISO-8601 UTC, when.
CREATE TABLE conversation_render_deletion (
    subject_id  TEXT    NOT NULL,
    episode_key TEXT    NOT NULL,
    step        TEXT    NOT NULL CHECK (step IN ('video', 'rest')),
    youtube_id  TEXT    NOT NULL,
    size        INTEGER NOT NULL CHECK (size >= 0),
    deleted_at  TEXT    NOT NULL,
    PRIMARY KEY (subject_id, episode_key, step)
);

-- The rest goes only after the video, as every feed's does.
CREATE TRIGGER conversation_render_deletion_rest_after_video
BEFORE INSERT ON conversation_render_deletion
WHEN NEW.step = 'rest'
 AND NOT EXISTS (SELECT 1 FROM conversation_render_deletion WHERE subject_id = NEW.subject_id AND episode_key = NEW.episode_key AND step = 'video')
BEGIN
    SELECT RAISE(ABORT, 'conversation_render_deletion: the rest goes only after the video');
END;

CREATE TRIGGER conversation_render_deletion_is_append_only
BEFORE UPDATE ON conversation_render_deletion
BEGIN
    SELECT RAISE(ABORT, 'conversation_render_deletion is append-only: a receipt is never rewritten');
END;

CREATE TRIGGER conversation_render_deletion_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM conversation_render_deletion WHERE subject_id = OLD.subject_id;
END;
