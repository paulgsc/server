-- `voice_note`'s last rebuild (paulgsc/server#512, S14; the owner,
-- 2026-12-08, "last rebuild then no more", C1893). Six rebuilds of this
-- append-only table each widened `of_kind`'s CHECK (`add_game_bite`,
-- `add_studio`, `add_takes`, `add_rust_round`, `add_interview`,
-- `add_hunch`). This one drops that CHECK instead: from now on the kinds a
-- note may be said for are held by the type, `voice_repo::Of` (`kinds!`), and
-- its one writer, `voice_repo::put_note`, which `file_host`'s lifecycle test
-- holds to be the only production INSERT or REPLACE literal into the table
-- (docs/schema.md, invariant 2's note). A new kind is a code change
-- with no migration; the first is `day` (paulgsc/some-ui#3712, CLK9).
--
-- It is rebuilt as 20261127000200_add_hunch_to_voice_note rebuilt it (the
-- copy now in rowid order): a fresh
-- `voice_note_new`, every row copied across unchanged under the same key, the
-- old table dropped and the new one renamed in. Only the `of_kind` CHECK goes;
-- every column, the `content_type` and `size` CHECKs, the append-only
-- trigger, both indexes and the account trigger are recreated word for word.
-- The account trigger names `voice_note` in its body, so it is dropped first
-- and recreated once the rebuilt table holds the name again. Every other
-- table names a note by its id only and is untouched. The copy rewrites no
-- row (docs/schema.md invariant 3).
DROP TRIGGER voice_note_leaves_with_account;

CREATE TABLE voice_note_new (
    subject_id   TEXT    NOT NULL,
    note_id      TEXT    NOT NULL,
    of_kind      TEXT    NOT NULL,
    of_ref       TEXT    NOT NULL,
    recorded_at  TEXT    NOT NULL,
    content_type TEXT    NOT NULL CHECK (content_type IN ('audio/webm', 'audio/ogg', 'audio/mp4')),
    size         INTEGER NOT NULL CHECK (size > 0),
    sha256       TEXT    NOT NULL,
    stored_at    TEXT    NOT NULL,
    PRIMARY KEY (subject_id, note_id)
);

INSERT INTO voice_note_new (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
SELECT subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at FROM voice_note ORDER BY rowid;

DROP TABLE voice_note;
ALTER TABLE voice_note_new RENAME TO voice_note;

CREATE TRIGGER voice_note_is_append_only
BEFORE UPDATE ON voice_note
BEGIN
    SELECT RAISE(ABORT, 'voice_note is append-only: a note is never rewritten');
END;

-- The worker takes the oldest notes first.
CREATE INDEX voice_note_by_stored_at ON voice_note (stored_at, subject_id, note_id);

-- The reconciler reads one game's bites (20261113000500_create_bite_match).
CREATE INDEX voice_note_by_ref ON voice_note (of_kind, of_ref);

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12), as `jobs_event` does.
CREATE TRIGGER voice_note_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM voice_note WHERE subject_id = OLD.subject_id;
    DELETE FROM voice_note_audio WHERE subject_id = OLD.subject_id;
END;
