-- `activity_outcome` keeps every row (S12 call 1, paulgsc/server#492). The
-- owner, 2026-11-29: "Stop deleting, keep all". The waker's retention sweep,
-- which deleted a row a year after it ended, is gone with this migration's
-- change, and nothing else ever rewrote a row: `OutcomeRepository::record`
-- inserts with `ON CONFLICT DO NOTHING`, first report wins. So the table is
-- an append-only record of what was studied, and this trigger holds that, as
-- every other append-only table's does (docs/schema.md, "Lifecycles"). A row
-- still leaves with its account (`DELETE /auth/account` walks
-- `SUBJECT_SCOPED_TABLES`), which a DELETE trigger would not see.
CREATE TRIGGER activity_outcome_is_append_only
BEFORE UPDATE ON activity_outcome
BEGIN
    SELECT RAISE(ABORT, 'activity_outcome is append-only: a block''s outcome is never rewritten');
END;
