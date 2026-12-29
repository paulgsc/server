-- Who may read each cards essay (paulgsc/some-ui#4472, epic #4469).
--
-- An essay from paulgsc/testing's `cards/` is public and no one's: it is a
-- row of `cards_essay`, as `20261114000100_create_cards_essay` says. One from
-- the mailbox (`brief/cards-essay-<key>.json`) is its owner's, since it can say
-- what they picked and said in a week of Quickfire. It has no row there: it is
-- its owner's `mailbox_item`, and leaves with their account as that does. A
-- binary from before this migration reads `cards_essay` alone, so it never
-- shows one.

-- Each account's own essays: the files in its `brief` so named that read as
-- the essay their name says, a cut list stamped on the key's day
-- (`cards_essays::pass::is_essay`, which the pass asks again before the render
-- worker is given one). Any other stays a plain file, and the mailbox pass
-- counted it when it came.
--
-- CROSS JOIN keeps the accounts outside, so each costs one range of
-- `mailbox_item`'s key and never a scan of the mailbox.
CREATE VIEW cards_essay_own AS
SELECT
    substr(item.name, 13, length(item.name) - 17) AS essay_key,
    substr(item.name, -15, 10) AS day,
    item.pulled_at AS taken_at,
    item.body AS body,
    item.subject_id AS subject_id,
    item.name AS item_name
FROM account
CROSS JOIN mailbox_item AS item
WHERE item.subject_id = account.subject_id
  AND item.folder = 'brief'
  AND item.name > 'cards-essay-'
  AND item.name < 'cards-essay.'
  AND item.name GLOB 'cards-essay-[a-z0-9]*-[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9].json'
  AND substr(item.name, 13, length(item.name) - 17) NOT GLOB '*[^a-z0-9-]*'
  AND item.name NOT GLOB '*--*'
  AND length(item.name) <= 145
  AND date(substr(item.name, -15, 10)) = substr(item.name, -15, 10)
  AND CASE WHEN json_valid(CAST(item.body AS TEXT)) THEN
        json_type(CAST(item.body AS TEXT), '$.schema') = 'text'
        AND substr(json_extract(CAST(item.body AS TEXT), '$.schema'), 1, 17) = 'some-ui.cut-list/'
        AND json_extract(CAST(item.body AS TEXT), '$.stamp.date') = substr(item.name, -15, 10)
      ELSE 0 END;

-- Every essay home holds, with whose it is (`subject_id` NULL for a public
-- one): the one rule every reader goes through (`cards_essay_repo`).
-- The drive keys an essay's files by its key alone, so a key is one essay's:
-- the one that came first. A public essay's key is never an owner's, and of
-- two accounts that hold one, it is the one's whose file home had first (home's
-- mailbox can be pointed at another account).
CREATE VIEW cards_essay_held AS
SELECT essay_key, day, taken_at, body, NULL AS subject_id, NULL AS item_name
FROM cards_essay
UNION ALL
SELECT own.essay_key, own.day, own.taken_at, own.body, own.subject_id, own.item_name
FROM cards_essay_own AS own
WHERE NOT EXISTS (SELECT 1 FROM cards_essay AS public WHERE public.essay_key = own.essay_key)
  AND NOT EXISTS (
    SELECT 1 FROM cards_essay_own AS other
    WHERE other.item_name = own.item_name AND (other.taken_at, other.subject_id) < (own.taken_at, own.subject_id)
  );

-- The other half of "first": no public essay is kept under a key an account's
-- own holds, by any binary. The insert is passed over, as one of a key already
-- kept is, and its writer sees that no row was added.
CREATE TRIGGER cards_essay_key_is_free
BEFORE INSERT ON cards_essay
WHEN EXISTS (SELECT 1 FROM cards_essay_own WHERE item_name = 'cards-essay-' || NEW.essay_key || '.json')
BEGIN
    SELECT RAISE(IGNORE);
END;

-- The file is all there is of an owner's own essay, so it goes only with its
-- account: nothing that ever lets a `mailbox_item` go for another reason may
-- take an essay with it unsaid. The mailbox dropping its own copy after its
-- days (`mailbox_archive`) never touches home's.
CREATE TRIGGER cards_essay_own_is_kept
BEFORE DELETE ON mailbox_item
WHEN OLD.folder = 'brief'
 AND OLD.name GLOB 'cards-essay-*'
 AND EXISTS (SELECT 1 FROM account WHERE subject_id = OLD.subject_id)
BEGIN
    SELECT RAISE(ABORT, 'mailbox_item: an account''s own cards essay goes only with its account');
END;
