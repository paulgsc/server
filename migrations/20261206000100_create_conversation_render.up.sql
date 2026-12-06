-- What home has handed the render worker of each conversation (PDG2 d2,
-- paulgsc/some-ui#3599, folding in HOST13 #3555): one row per step of one
-- version, given once. `file_host::conversation_renders` writes a version's
-- input for the worker's `conversation` job (`infra/render/render-calls.sh`)
-- and keeps this row in the same pass, so a version is given once, whatever
-- the worker does with it.
--
-- Two steps, one job (the cards-essay family's, never a Playoff Delta lane):
-- `podcast`, the audio only (the owner's conditioned spans and the agent's
-- lines, laid end to end, with the speaker-timed transcript), which home
-- measures and writes back as the record's `heard`; and `video`, both cuts
-- of the green-lit version, which the feed lists.
--
-- Reach inward first: `cards_essay` keeps an essay served from
-- `paulgsc/testing`, keyed by the essay's own key and holding its body; a
-- conversation's body is its record (`conversation_event`), which home holds
-- already, so this keeps only what was given and how.
--
-- It is APPEND-ONLY (the trigger below aborts an UPDATE), and a row leaves
-- only with its account.
--
-- Columns of `conversation_render`:
--
--   subject_id      -- whose conversation.
--   conversation_id -- the record's id (a `showId`).
--   version         -- the version given, from 1.
--   stage           -- `podcast` or `video`.
--   key             -- a video's episode key, `<conversation_id>-<YYYY-MM-DD>`
--                      by home's day of the hand-off (`CARDS_KEY`'s shape);
--                      NULL for a podcast. All lower case, so never the legacy
--                      Playoff Delta shape `<season>-<TEAM>-<NN>`
--                      (`pd_fill_repo::parse_key`, paulgsc/some-ui C1722).
--   feed            -- the topic's feed: `cards-essay` or `playoff-delta`.
--   voice           -- the agent's line voice: `kokoro` or `chatterbox-turbo`.
--   given_at        -- ISO-8601 UTC, when home handed it over.
CREATE TABLE conversation_render (
    subject_id      TEXT    NOT NULL,
    conversation_id TEXT    NOT NULL CHECK (length(conversation_id) BETWEEN 1 AND 64 AND conversation_id NOT GLOB '*[^a-z0-9-]*' AND substr(conversation_id, 1, 1) <> '-'),
    version         INTEGER NOT NULL CHECK (version >= 1),
    stage           TEXT    NOT NULL CHECK (stage IN ('podcast', 'video')),
    key             TEXT    CHECK (
                        (stage = 'podcast' AND key IS NULL)
                        OR (stage = 'video'
                            AND key IS NOT NULL
                            AND length(key) = length(conversation_id) + 11
                            AND substr(key, 1, length(conversation_id) + 1) = conversation_id || '-'
                            AND substr(key, length(conversation_id) + 2) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]')
                    ),
    feed            TEXT    NOT NULL CHECK (feed IN ('cards-essay', 'playoff-delta')),
    voice           TEXT    NOT NULL CHECK (voice IN ('kokoro', 'chatterbox-turbo')),
    given_at        TEXT    NOT NULL,
    PRIMARY KEY (subject_id, conversation_id, version, stage),
    UNIQUE (subject_id, key)
);

CREATE TRIGGER conversation_render_is_append_only
BEFORE UPDATE ON conversation_render
BEGIN
    SELECT RAISE(ABORT, 'conversation_render is append-only: a step is given once');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12), as `conversation_event` does.
CREATE TRIGGER conversation_render_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM conversation_render WHERE subject_id = OLD.subject_id;
END;

-- What the conversation renders pass reads each minute (`conversation_renders::pass`):
-- the versions, measures and green lights of every log, by kind, so an idle
-- pass is an indexed read, never a scan of every event.
CREATE INDEX conversation_event_by_event ON conversation_event (event, subject_id, conversation_id);
