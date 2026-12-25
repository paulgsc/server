-- A receipt for each study session its owner deleted (paulgsc/server#1717).
-- The rule it follows (paulgsc/some-ui's CLAUDE.md): every delete of a record
-- home keeps leaves a receipt, never deleted but with the account. Without
-- one a session deleted looks the same as a session lost, so the second copy
-- of the database could not tell an older database put back from the owner's
-- own act (infra/database-copy/rows.sql, docs/database-copy.md).
--
-- Written only by `DELETE /sessions` and `DELETE /sessions/:id`
-- (`session_repo::SessionRepository::delete` and `delete_many`), in the
-- transaction that deletes the session, and only for one that was there. It
-- says that it went and when, and holds nothing of what was in it: no name, no
-- activity, no scene, no time studied. How each block of it went stays in
-- activity_outcome, as before, and what the phone noted around it in
-- session_note. Sessions deleted before this table have none.
--
-- It is a record, so it is APPEND-ONLY: a receipt is never updated (the
-- trigger below aborts an UPDATE), and goes only with the account, as every
-- subject-scoped table does (docs/identity.md invariant 45).
--
-- Columns of `session_deletion`:
--
--   subject_id  -- whose session it was.
--   session_id  -- the session's id (`sessions.id`).
--   deleted_at  -- ISO-8601 UTC with milliseconds, when home deleted it. In
--                  the key, since a create or an edit that lands after the
--                  delete makes the session anew, to be deleted again.
CREATE TABLE session_deletion (
    subject_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    deleted_at TEXT NOT NULL,
    PRIMARY KEY (subject_id, session_id, deleted_at)
);

CREATE TRIGGER session_deletion_is_append_only
BEFORE UPDATE ON session_deletion
BEGIN
    SELECT RAISE(ABORT, 'session_deletion is append-only: a receipt is never rewritten');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12), as `voice_note_deletion` does.
CREATE TRIGGER session_deletion_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM session_deletion WHERE subject_id = OLD.subject_id;
END;
