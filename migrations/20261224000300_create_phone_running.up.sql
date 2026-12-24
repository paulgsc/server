-- How each paired phone is running, as it last told home
-- (paulgsc/some-ui#4345; the owner, 2026-12-24: "yes, home can keep each
-- phone's version and share the counts"). `PUT /phone/running` writes it,
-- `GET /auth/phones` shows it. docs/identity.md invariant 44.
--
-- State, not a record: one row per pairing, written over, and what it said
-- before is not kept. It is its own table and not columns of `auth_session`,
-- which keeps no timeline (invariant 10).
--
-- Columns:
--
--   subject_id, pairing_id -- the paired phone (`auth_session`'s).
--   body       -- what it told, as canonical JSON: the app's build and that
--                 commit's time, counts by names home lists, and whether it
--                 has room. Never a word, id or title of a record, an
--                 error's text or the phone's model.
--   changed_on -- the UTC day `body` last changed: the day
--                 of the last telling that differed, never the time.
CREATE TABLE phone_running (
    subject_id TEXT NOT NULL,
    pairing_id BLOB NOT NULL,
    body       TEXT NOT NULL CHECK (json_type(body) = 'object'),
    changed_on TEXT NOT NULL,
    PRIMARY KEY (subject_id, pairing_id)
);

-- It leaves with its pairing, however that ends: signed out, signed out
-- everywhere, or expired and swept.
CREATE TRIGGER phone_running_leaves_with_pairing
AFTER DELETE ON auth_session
BEGIN
    DELETE FROM phone_running WHERE subject_id = OLD.subject_id AND pairing_id = OLD.pairing_id;
END;

-- And with the account, on every binary that can run against this schema
-- (docs/identity.md invariant 12).
CREATE TRIGGER phone_running_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM phone_running WHERE subject_id = OLD.subject_id;
END;
