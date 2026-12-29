-- What the owner picked in Quickfire (paulgsc/some-ui#4472, epic #4469): a
-- short multiple-choice test of a language's or a framework's vocabulary,
-- one set a topic a week.
--
-- The set is the routine's: `quickfire-set-<id>.json` in the mailbox's
-- `brief` folder, kept in `mailbox_item` as every `brief` file is. It never
-- says which choice is right (`rust_round_repo::quickfire::read` refuses one
-- with a field the format does not have), and neither does anything here:
-- the answers are in a mailbox folder home does not read, and only archives.
--
-- `quickfire_pick`, one row per pick:
--
--   subject_id  -- whose.
--   set_id      -- the set (`2027-w02-react`), as the mailbox's file names it.
--   card        -- the card in it (`q1`).
--   at          -- when the owner picked (RFC 3339), as the phone wrote it.
--   choice      -- the choice's letter (`A` to `F`).
--   received_at -- ISO-8601 UTC, when it reached home.
--
-- The pick with the latest `at` stands and every earlier one is kept. The
-- same pick again changes nothing; another choice at the same moment is
-- refused (`409`). A pick made after the set's `due` is kept as any other.
-- The reason the owner speaks for a pick is a voice note said for
-- `quickfire`, never here.
--
-- Subject-scoped, read only by its subject, and leaves with the account
-- (docs/identity.md invariants 12 and 28). APPEND-ONLY: never updated (the
-- trigger below aborts it), and never deleted while the account stands.
CREATE TABLE quickfire_pick (
    subject_id  TEXT NOT NULL,
    set_id      TEXT NOT NULL,
    card        TEXT NOT NULL,
    at          TEXT NOT NULL,
    choice      TEXT NOT NULL,
    received_at TEXT NOT NULL,
    PRIMARY KEY (subject_id, set_id, card, at)
);

CREATE TRIGGER quickfire_pick_is_append_only
BEFORE UPDATE ON quickfire_pick
BEGIN
    SELECT RAISE(ABORT, 'quickfire_pick is append-only: a pick is never rewritten');
END;

CREATE TRIGGER quickfire_pick_is_kept
BEFORE DELETE ON quickfire_pick
WHEN EXISTS (SELECT 1 FROM account WHERE subject_id = OLD.subject_id)
BEGIN
    SELECT RAISE(ABORT, 'quickfire_pick is append-only: a pick goes only with its account');
END;

-- Account deletion on every binary that can run against this schema
-- (docs/identity.md invariant 12).
CREATE TRIGGER quickfire_pick_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM quickfire_pick WHERE subject_id = OLD.subject_id;
END;
