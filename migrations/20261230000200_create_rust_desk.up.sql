-- The owner's desk: the machine where they work Rust Rounds' exercises
-- (paulgsc/some-ui#4659, RR42; #4660, RR43). Two tables.
--
-- `desk_session`, one row per account that has paired its desk: what the
-- desk's token opens, which is a week's desk view and adding stretches of
-- work, and nothing else (docs/identity.md, "Pairing the desk").
--
--   subject_id  -- whose. One desk an account: pairing again replaces it.
--   token_hash  -- SHA-256 of the desk's token over a prefix of its own, so
--                  the token is no phone's and no browser's session.
--   expires_at  -- unix seconds, slid as the desk is used, as a phone's.
--
-- Deliberately absent: the day it paired, any last-used time, and any name
-- of the machine (docs/identity.md invariants 7 and 10).
--
-- Not a row of `auth_session`: its CHECK allows a browser or a phone, and
-- every reader of it takes a live row for one of them.
CREATE TABLE desk_session (
    subject_id TEXT    NOT NULL PRIMARY KEY,
    token_hash BLOB    NOT NULL UNIQUE,
    expires_at INTEGER NOT NULL
);

CREATE TRIGGER desk_session_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM desk_session WHERE subject_id = OLD.subject_id;
END;

-- `rust_desk_stretch`, one row per stretch of work the desk measured on one
-- exercise. A stretch ends after a stated quiet time and is sent once it has
-- ended, so it is never open: it neither waits for nor blocks the phone's own
-- tracker (`rust_work_span_event`), and the two may overlap in time. Whoever
-- adds them up counts an overlap once.
--
--   stretch_id -- a UUID the desk derives from its own log, so a resend is
--                 the same row.
--   week_id, ticket, exercise -- which exercise (`2027-w02`, `TB-101`, 1).
--   at         -- when it began, as the desk wrote it (RFC 3339).
--   seconds    -- how long, by the desk's running clock, which a clock set
--                 back doesn't change.
--   runs       -- how often its program was compiled in it.
--   done       -- 1 when, in it, a program changed from the exercise's own
--                 compiled and exited 0.
--   kept_at    -- ISO-8601 UTC, when it reached home.
--
-- How large `exercise` and `runs` may be is policy, so the code holds it, not a
-- CHECK.
--
-- Never what was typed, a file's contents or the machine's name.
--
-- Subject-scoped, and leaves with the account (docs/identity.md invariants 12
-- and 28). APPEND-ONLY: the triggers below hold it.
CREATE TABLE rust_desk_stretch (
    subject_id TEXT    NOT NULL,
    stretch_id TEXT    NOT NULL,
    week_id    TEXT    NOT NULL,
    ticket     TEXT    NOT NULL,
    exercise   INTEGER NOT NULL CHECK (exercise >= 1),
    at         TEXT    NOT NULL,
    seconds    INTEGER NOT NULL CHECK (seconds BETWEEN 0 AND 86400),
    runs       INTEGER NOT NULL CHECK (runs >= 0),
    done       INTEGER NOT NULL CHECK (done IN (0, 1)),
    kept_at    TEXT    NOT NULL,
    PRIMARY KEY (subject_id, stretch_id)
);

CREATE INDEX rust_desk_stretch_by_week ON rust_desk_stretch (subject_id, week_id);

CREATE TRIGGER rust_desk_stretch_is_append_only
BEFORE UPDATE ON rust_desk_stretch
BEGIN
    SELECT RAISE(ABORT, 'rust_desk_stretch is append-only: a stretch is never rewritten');
END;

CREATE TRIGGER rust_desk_stretch_is_kept
BEFORE DELETE ON rust_desk_stretch
WHEN EXISTS (SELECT 1 FROM account WHERE subject_id = OLD.subject_id)
BEGIN
    SELECT RAISE(ABORT, 'rust_desk_stretch is append-only: a stretch goes only with its account');
END;

CREATE TRIGGER rust_desk_stretch_leaves_with_account
AFTER DELETE ON account
BEGIN
    DELETE FROM rust_desk_stretch WHERE subject_id = OLD.subject_id;
END;
