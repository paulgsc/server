-- What the phone notes around a study session (paulgsc/some-ui#4281): each
-- stop and why, how a finished session was opened and left, and the owner's
-- answers at its end. Until now all of it stayed on the phone, which drops
-- all but the newest 20 stops.
--
-- It is a record, so it is APPEND-ONLY, as `korean_entry` is: every change is
-- a new revision, no row is updated (the trigger below aborts an UPDATE), and
-- the only deletes are account deletion's. Nothing removes a note, so unlike
-- `korean_entry` a body is never NULL.
--
-- Columns of `session_note`:
--
--   seq         -- where the write falls in the order home took them, which a
--                  reader goes on from (`GET /session-notes/:kind?after=`).
--                  AUTOINCREMENT, so a number is never given twice.
--   subject_id  -- whose record.
--   kind        -- `session_note_repo::Kind`, a closed list kept in code
--                  (`stop`, `paths`, `answers`), so a new kind is a reviewed
--                  diff there and no rebuild here (docs/schema.md, 2).
--   note_key    -- the phone's id for the session, and for a stop `.` and
--                  when it stopped, in Unix milliseconds.
--   revision    -- 1 for the note as first written, then 2, 3 ... per change,
--                  to `session_note_repo::MAX_REVISIONS`.
--   body        -- the note's JSON as the phone sent it, byte for byte but for
--                  the whitespace around the value, which is trimmed.
--   sha256      -- lowercase hex SHA-256 over `body`'s bytes: how a write of
--                  the bytes already standing is told apart.
--   written_at  -- ISO-8601 UTC, when this revision was written.
CREATE TABLE session_note (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    subject_id TEXT    NOT NULL,
    kind       TEXT    NOT NULL,
    note_key   TEXT    NOT NULL,
    revision   INTEGER NOT NULL CHECK (revision >= 1),
    body       TEXT    NOT NULL,
    sha256     TEXT    NOT NULL,
    written_at TEXT    NOT NULL,
    UNIQUE (subject_id, kind, note_key, revision)
);

CREATE INDEX session_note_in_order ON session_note (subject_id, kind, seq);

CREATE TRIGGER session_note_is_append_only
BEFORE UPDATE ON session_note
BEGIN
    SELECT RAISE(ABORT, 'session_note is append-only: write a new revision');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12), as `korean_entry` does.
CREATE TRIGGER session_note_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM session_note WHERE subject_id = OLD.subject_id;
END;
