-- What the owner said a spoken note is about (paulgsc/some-ui#4724): a note
-- said with Speak is about what was on the screen, or about the app itself,
-- and the owner settles which by one tap, before or after home heard it.
--
-- `voice_note_about` is its own table, not a column on `voice_note`, because
-- a note is never updated (docs/identity.md invariant 23). It is
-- APPEND-ONLY: a change of mind is a row of its own, and the one said last
-- stands. Nobody has said, while a note has no row.
--
-- Written only by `PUT /api/v1/voice-notes/:id/about`
-- (`voice_repo::spoken::say_about`), and only for a note the subject holds
-- that was said with Speak.
--
-- Columns of `voice_note_about`:
--
--   seq        -- home's order: of two said at one time, the later here stands.
--   subject_id -- whose record.
--   note_id    -- the voice note (`voice_note.note_id`), the phone's id.
--   about      -- 'this', what was on the screen, or 'app', the app itself.
--   said_at    -- ISO-8601 UTC to the millisecond, when the owner said so on
--                 the phone (the request's `at`).
--   stored_at  -- ISO-8601 UTC, when home recorded it.
CREATE TABLE voice_note_about (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    subject_id TEXT    NOT NULL,
    note_id    TEXT    NOT NULL,
    about      TEXT    NOT NULL CHECK (about IN ('this', 'app')),
    said_at    TEXT    NOT NULL,
    stored_at  TEXT    NOT NULL,
    UNIQUE (subject_id, note_id, said_at, about)
);

CREATE TRIGGER voice_note_about_is_append_only
BEFORE UPDATE ON voice_note_about
BEGIN
    SELECT RAISE(ABORT, 'voice_note_about is append-only: a change of mind is a row of its own');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12), as `voice_note` does.
CREATE TRIGGER voice_note_about_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM voice_note_about WHERE subject_id = OLD.subject_id;
END;
