-- Who may read each cards essay (paulgsc/some-ui#4472, epic #4469).
--
-- An essay from paulgsc/testing's `cards/` is public and no one's: it is a
-- row of `cards_essay`, as `20261114000100_create_cards_essay` says. One from
-- the mailbox (`brief/cards-essay-<key>.json`) is its owner's, since it can say
-- what they picked and said in a week of Quickfire. It has no row there: it is
-- its owner's `mailbox_item`, and leaves with their account as that does. A
-- binary from before this migration reads `cards_essay` alone, so it never
-- lists one.

-- Each account's own essays: the files in its `brief` so named that read as
-- the essay their name says, a cut list stamped on the key's day
-- (`cards_essays::pass::is_essay`, which the pass asks again before the render
-- worker is given one). Any other stays a plain file, and the mailbox pass
-- counted it when it came.
--
-- `essay_key` is not the file's own key but that with when home received it
-- before the day: `quickfire-2027-w02-20270118160000123-2027-01-18` for
-- `cards-essay-quickfire-2027-w02-2027-01-18.json`. The drive, the render lane
-- and every route name an essay by its key alone, so each account's must be
-- one no other essay ever has: not a public one's, not another account's that
-- holds the same file, not one of an account made again after this one is
-- gone. Home pulls one mailbox at a time, so no two accounts receive a file
-- in the same millisecond.
-- some-ui reads a Quickfire essay by this shape (`QUICKFIRE_KEY`), so it is a
-- contract: `quickfire-<year>-w<week>-<17 digits>-<day>`.
--
-- CROSS JOIN keeps the accounts outside, so each costs one range of
-- `mailbox_item`'s key and never a scan of the mailbox.
CREATE VIEW cards_essay_own AS
SELECT
    substr(item.name, 13, length(item.name) - 27)
        || replace(replace(replace(replace(replace(item.pulled_at, '-', ''), 'T', ''), ':', ''), '.', ''), 'Z', '')
        || substr(item.name, -16, 11) AS essay_key,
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
  AND length(item.name) <= 127
  AND item.pulled_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9].[0-9][0-9][0-9]Z'
  AND date(substr(item.name, -15, 10)) = substr(item.name, -15, 10)
  AND CASE WHEN json_valid(CAST(item.body AS TEXT)) THEN
        json_type(CAST(item.body AS TEXT), '$.schema') = 'text'
        AND substr(json_extract(CAST(item.body AS TEXT), '$.schema'), 1, 17) = 'some-ui.cut-list/'
        AND json_extract(CAST(item.body AS TEXT), '$.stamp.date') = substr(item.name, -15, 10)
      ELSE 0 END;

-- Every essay home holds, with whose it is (`subject_id` NULL for a public
-- one): the one rule every reader goes through (`cards_essay_repo`).
CREATE VIEW cards_essay_held AS
SELECT essay_key, day, taken_at, body, NULL AS subject_id
FROM cards_essay
UNION ALL
SELECT essay_key, day, taken_at, body, subject_id
FROM cards_essay_own;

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
