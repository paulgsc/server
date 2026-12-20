-- Rust Rounds asks (paulgsc/server#1584, RR36; paulgsc/some-ui#4058): the
-- owner asks the on-call routine to try a paste or fold in a focus take, now
-- or later, and home keeps the ask under a `rust-` stamp beside the drama
-- prompts, by the same route (`PUT /routine/prompts/:stamp`), append-only.
--
-- Three nullable columns, added with ADD COLUMN, so the table is not rebuilt
-- and its triggers stand as they are (docs/schema.md invariant 2):
--
--   ask -- `try` or `focus`: what the routine is asked to do.
--   due -- when, an instant in UTC to the millisecond
--          (`2026-12-20T21:00:00.000Z`), so its text sorts as time does.
--   ref -- what the ask is about, by id and checked for shape only: a paste,
--          `<week>:PASTE:<at>`, for `try`; a focus take, `<week>:FOCUS:<at>`,
--          for `focus`.
--
-- A `drama-` row has its text and none of the three; a `rust-` row has all
-- three and an empty text. That rule is held by `drama_prompt_repo`'s type
-- and its one writer, not by a CHECK (call C2571, 2026-12-20, after
-- docs/schema.md's "last rebuild then no more"): a CHECK here would cost a
-- rebuild for every change to it.
--
-- The ring marker's read (`drama_prompt_repo::ring`) is the one read across
-- subjects: the asks whose `due` falls within the mailbox's 30-day archive
-- window, by this index, and only their stamps and dues.
ALTER TABLE drama_prompt ADD COLUMN ask TEXT;
ALTER TABLE drama_prompt ADD COLUMN due TEXT;
ALTER TABLE drama_prompt ADD COLUMN ref TEXT;

CREATE INDEX drama_prompt_by_due ON drama_prompt (due) WHERE due IS NOT NULL;
