-- Who may read each cards essay (paulgsc/some-ui#4472, epic #4469).
--
-- An essay from paulgsc/testing's `cards/` is public and no one's: its cut
-- list is in `cards_essay.body`, as `20261114000100_create_cards_essay` says.
-- One from the mailbox (`brief/cards-essay-<key>.json`) is its owner's, since
-- it can say what they picked and said in a week of Quickfire. Its body stays
-- in `mailbox_item` alone, and its `cards_essay` row holds its key and day and
-- an empty body, which no public essay has (it must read as a cut list).
--
-- That row names no one and is never deleted, so a link or a receipt can name
-- it (docs/schema.md invariant 4). The body goes with the account, as every
-- `mailbox_item` does, and the essay is then no one's to read.
--
-- `cards_essay_held` is that rule once, for every reader
-- (`cards_essay_repo`): each essay with its body and whose it is
-- (`subject_id` NULL for a public one). An essay more than one account holds
-- is none of theirs: the drive keys its files by its key alone.
--
-- Each private essay costs one probe of `mailbox_item`'s key per account.
CREATE VIEW cards_essay_held AS
SELECT essay_key, day, taken_at, body, NULL AS subject_id
FROM cards_essay
WHERE size > 0
UNION ALL
SELECT essay.essay_key, essay.day, essay.taken_at, item.body, item.subject_id
FROM cards_essay AS essay
CROSS JOIN account
JOIN mailbox_item AS item
  ON item.subject_id = account.subject_id AND item.folder = 'brief' AND item.name = 'cards-essay-' || essay.essay_key || '.json'
WHERE essay.size = 0
  AND NOT EXISTS (
    SELECT 1 FROM account AS other
    JOIN mailbox_item AS theirs
      ON theirs.subject_id = other.subject_id AND theirs.folder = 'brief' AND theirs.name = 'cards-essay-' || essay.essay_key || '.json'
    WHERE other.subject_id <> account.subject_id
  );
