-- Which readings the owner has read (paulgsc/some-ui#4684, RR46): home's web
-- app lists what there is to read at the computer, and a reading they mark as
-- read leaves the list, until they mark it unread again.
--
-- `reading_mark`, one row each time one is marked. The newest row of a name
-- says how it stands, and none means unread. So a mis-tap is undone by another
-- row, and when each was read stays.
--
--   mark_id    -- the order they came in.
--   subject_id -- whose.
--   name       -- the reading's own name (`quickfire`, `2027-w01`), as the web
--                 app names it. Never its text or what was thought of it.
--   is_read    -- 1 read, 0 unread again.
--   marked_at  -- ISO-8601 UTC, when home took it.
--
-- What a name may be and how many rows an account may hold is policy, so the
-- code holds it (`reading_mark_repo`), not a CHECK.
--
-- Subject-scoped, and leaves with the account (docs/identity.md invariants 12
-- and 48). APPEND-ONLY: the triggers below hold it.
CREATE TABLE reading_mark (
    mark_id    INTEGER PRIMARY KEY,
    subject_id TEXT    NOT NULL,
    name       TEXT    NOT NULL,
    is_read    INTEGER NOT NULL CHECK (is_read IN (0, 1)),
    marked_at  TEXT    NOT NULL
);

CREATE INDEX reading_mark_by_name ON reading_mark (subject_id, name, mark_id);

CREATE TRIGGER reading_mark_is_append_only
BEFORE UPDATE ON reading_mark
BEGIN
    SELECT RAISE(ABORT, 'reading_mark is append-only: a mark is never rewritten');
END;

CREATE TRIGGER reading_mark_is_kept
BEFORE DELETE ON reading_mark
WHEN EXISTS (SELECT 1 FROM account WHERE subject_id = OLD.subject_id)
BEGIN
    SELECT RAISE(ABORT, 'reading_mark is append-only: a mark goes only with its account');
END;

CREATE TRIGGER reading_mark_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM reading_mark WHERE subject_id = OLD.subject_id;
END;
