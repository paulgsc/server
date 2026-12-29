-- It refuses rather than discards: once the table holds a row this fails on
-- the CHECK below and rolls back, leaving the owner's record as it was.
CREATE TEMP TABLE cards_essay_own_deletion_is_empty (n INTEGER NOT NULL CHECK (n = 0));
INSERT INTO cards_essay_own_deletion_is_empty (n) SELECT COUNT(*) FROM cards_essay_own_deletion;
DROP TABLE cards_essay_own_deletion_is_empty;
DROP TRIGGER cards_essay_own_deletion_leaves_with_account;
DROP TRIGGER cards_essay_own_deletion_is_kept;
DROP TRIGGER cards_essay_own_deletion_is_append_only;
DROP TABLE cards_essay_own_deletion;
