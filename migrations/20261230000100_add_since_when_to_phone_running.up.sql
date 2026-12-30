-- Two dates more of each paired phone (paulgsc/some-ui#4582; the owner,
-- 2026-12-30, asked whether home may keep the last day the app was opened there
-- and, for each kind of thing still waiting, the day the oldest one began to
-- wait, days only and only the latest: "yes, home can keep those two dates").
-- docs/identity.md invariant 44.
--
--   oldest    -- a JSON object, a UTC day for each kind that waited once the
--                phone had last tried to send, where the phone knows it.
--   opened_on -- the UTC day it told that, by home's clock: a phone tells only
--                with the app in front.
--
-- Both are written over together, and only by a telling that says what was
-- left after a try, so one that opens the app and is closed at once moves
-- neither. Null for a phone that has not told one. Never a time.
ALTER TABLE phone_running ADD COLUMN oldest TEXT CHECK (oldest IS NULL OR json_type(oldest) = 'object');
ALTER TABLE phone_running ADD COLUMN opened_on TEXT;
