-- What each saved summary says of its game at that moment, kept apart from
-- the answer (paulgsc/server#1668, call C2910): the snap to come, the score's
-- clock and the weather, which only the full answer held. A bite is matched
-- against the game as it was when the bite was said, and ESPN serves only the
-- game as it is now, so once a full answer goes this row is what is left of it
-- besides its plays (`game_feed_play`).
--
-- `game_feed_repo` is the one module that writes it: `keep` with each answer,
-- `read_states` for those kept before this table.
--
-- One row per summary kept with a 200, for each version of the reading that
-- read it (`game_feed_repo::READING`), one that did not read included: a
-- reader then says so, as it does with the answer in hand, and a prune can
-- check that every answer it lets go has its row.
--
-- Expected size: about 100 bytes a row. Home had kept 56,088 answers on
-- 2026-12-23, so about 6 MB, then a few MB a season for one team. Its
-- ceiling is 64 MiB (`file_host::storage::CEILINGS`), past which home warns.
--
-- APPEND-ONLY: a new version of the reading adds a row and rewrites none.
-- Columns:
--
--   response_id      -- the answer, `game_feed_response`'s.
--   reading          -- the version of the reading that made this row. A
--                       column added later is NULL under the versions before
--                       it, which never read it: unknown, not absent.
--   readable         -- 0 when the answer did not read as a summary; every
--                       column below is then NULL.
--   state .. clock   -- `nfl_feed::Status`; `state` in ESPN's spelling.
--   plays            -- how many plays the answer held, which says whether a
--                       final is whole.
--   home, away, kickoff -- the header's teams and start, ISO-8601 UTC.
--   snap             -- 1 when the answer gave a snap to come, whose fields
--                       are the next seven; 0 when it gave none.
--   weather          -- 1 when it gave the weather, whose fields are the last
--                       five; 0 when it gave none.
CREATE TABLE game_feed_state (
    response_id      INTEGER NOT NULL REFERENCES game_feed_response (response_id),
    reading          INTEGER NOT NULL CHECK (reading > 0),
    readable         INTEGER NOT NULL CHECK (readable IN (0, 1)),
    state            TEXT,
    completed        INTEGER,
    period           INTEGER,
    clock            TEXT,
    plays            INTEGER,
    home             TEXT,
    away             TEXT,
    kickoff          TEXT,
    snap             INTEGER,
    possession       TEXT,
    down             INTEGER,
    distance         INTEGER,
    yard_line        INTEGER,
    yards_to_endzone INTEGER,
    home_timeouts    INTEGER,
    away_timeouts    INTEGER,
    weather          INTEGER,
    temperature      INTEGER,
    condition_id     TEXT,
    display          TEXT,
    gust             INTEGER,
    precipitation    INTEGER,
    PRIMARY KEY (response_id, reading),
    CHECK (readable = (plays IS NOT NULL) AND readable = (snap IS NOT NULL) AND readable = (weather IS NOT NULL))
) WITHOUT ROWID;

-- An `INSERT OR REPLACE` would otherwise delete the held row without firing a
-- trigger: `game_feed_body` carries the same.
CREATE TRIGGER game_feed_state_keeps_the_first
BEFORE INSERT ON game_feed_state
WHEN EXISTS (SELECT 1 FROM game_feed_state WHERE response_id = NEW.response_id AND reading = NEW.reading)
BEGIN
    SELECT RAISE(IGNORE);
END;

CREATE TRIGGER game_feed_state_no_update
BEFORE UPDATE ON game_feed_state
BEGIN
    SELECT RAISE(ABORT, 'game_feed_state is append-only: a kept reading is never rewritten');
END;

CREATE TRIGGER game_feed_state_no_delete
BEFORE DELETE ON game_feed_state
BEGIN
    SELECT RAISE(ABORT, 'game_feed_state is append-only: a kept reading is never deleted');
END;
