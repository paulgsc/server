-- A saved summary may go once what it said is kept (paulgsc/server#1668). The
-- owner, 2026-12-23: "everything is thrown away other than the things I
-- generated". This deletes nothing: it changes what the tables allow.
--
-- 1. `game_feed_response.sha256` no longer REFERENCES `game_feed_body`: a fetch
--    keeps its row, its hash and its size after its body has gone. SQLite drops
--    a reference only by rebuilding the table, so it is rebuilt exactly as
--    20261207000100_add_schedule_to_game_feed_response rebuilt it (see there,
--    and 20261029000200 for why the foreign keys are deferred). Only the
--    reference goes, and one index is new.
-- 2. `game_feed_body` refuses a DELETE of any body but a summary's, kept with a
--    200, that read, whose every fetch has its `game_feed_state` row, where it
--    refused all. An UPDATE it still always refuses.
-- Each response dropped looks for the plays that name it, a scan of them all
-- without this: some 40 s on home, against none. Gone again at the end.
CREATE INDEX game_feed_play_by_response_for_now ON game_feed_play (response_id);

DROP INDEX game_feed_response_by_game;
DROP TRIGGER game_feed_response_names_its_body;
DROP TRIGGER game_feed_response_no_update;
DROP TRIGGER game_feed_response_no_delete;

CREATE TEMP TABLE game_feed_response_moving AS
SELECT response_id, kind, game_id, url, fetched_at, status, sha256, size FROM game_feed_response;

CREATE TEMP TABLE game_feed_response_sequence AS
SELECT seq FROM sqlite_sequence WHERE name = 'game_feed_response';

PRAGMA defer_foreign_keys = ON;

DROP TABLE game_feed_response;

-- Every response, as it arrived, its bytes in `game_feed_body`. Columns:
--
--   response_id -- order of arrival.
--   kind        -- `scoreboard`, `summary` or `schedule`.
--   game_id     -- for `summary`: the ESPN event asked for. NULL otherwise.
--   url         -- the URL fetched (ESPN's public API; no secret in it).
--   fetched_at  -- ISO-8601 UTC, when the response arrived.
--   status      -- the HTTP status.
--   sha256      -- lowercase hex SHA-256 of the body: its `game_feed_body` key,
--                  while home holds it.
--   size        -- the body's length in bytes.
CREATE TABLE game_feed_response (
    response_id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind        TEXT    NOT NULL CHECK (kind IN ('scoreboard', 'summary', 'schedule')),
    game_id     TEXT,
    url         TEXT    NOT NULL,
    fetched_at  TEXT    NOT NULL,
    status      INTEGER NOT NULL CHECK (status BETWEEN 100 AND 599),
    sha256      TEXT    NOT NULL,
    size        INTEGER NOT NULL CHECK (size >= 0),
    CHECK ((kind = 'summary') = (game_id IS NOT NULL))
);

INSERT INTO game_feed_response (response_id, kind, game_id, url, fetched_at, status, sha256, size)
SELECT response_id, kind, game_id, url, fetched_at, status, sha256, size
FROM game_feed_response_moving ORDER BY response_id;

-- Every row came back, the ones no play names included.
CREATE TEMP TABLE game_feed_response_check (missing INTEGER NOT NULL CHECK (missing = 0));
INSERT INTO game_feed_response_check (missing)
SELECT (SELECT COUNT(*) FROM game_feed_response_moving) - (SELECT COUNT(*) FROM game_feed_response);
DROP TABLE game_feed_response_check;

UPDATE sqlite_sequence
SET seq = max(seq, coalesce((SELECT seq FROM game_feed_response_sequence), 0))
WHERE name = 'game_feed_response';

DROP TABLE game_feed_response_sequence;
DROP TABLE game_feed_response_moving;

-- A game's summaries, newest first, for the worker's restart check.
CREATE INDEX game_feed_response_by_game ON game_feed_response (game_id, response_id) WHERE game_id IS NOT NULL;

-- A team's schedules, newest first, for `GET /games/schedule`.
CREATE INDEX game_feed_response_schedule_by_url ON game_feed_response (url, response_id) WHERE kind = 'schedule';

-- A response names a body already kept, and its `size` is that body's
-- length: what `size`'s CHECK held while the bytes were in this table.
CREATE TRIGGER game_feed_response_names_its_body
BEFORE INSERT ON game_feed_response
WHEN NEW.size IS NOT (SELECT length(body) FROM game_feed_body WHERE sha256 = NEW.sha256)
BEGIN
    SELECT RAISE(ABORT, 'game_feed_response: its body is kept first, and size is that body''s length');
END;

CREATE TRIGGER game_feed_response_no_update
BEFORE UPDATE ON game_feed_response
BEGIN
    SELECT RAISE(ABORT, 'game_feed_response is append-only: a kept response is never rewritten');
END;

CREATE TRIGGER game_feed_response_no_delete
BEFORE DELETE ON game_feed_response
BEGIN
    SELECT RAISE(ABORT, 'game_feed_response is append-only: a kept response is never deleted');
END;

-- The scoreboards by time (20261207000600), dropped with the table.
CREATE INDEX game_feed_response_scoreboard_by_time ON game_feed_response (fetched_at, response_id)
WHERE kind = 'scoreboard' AND status = 200;

-- Every fetch of one body, for the trigger below, which asks it of each body.
CREATE INDEX game_feed_response_by_body ON game_feed_response (sha256);

DROP TRIGGER game_feed_body_no_delete;
CREATE TRIGGER game_feed_body_goes_once_kept
BEFORE DELETE ON game_feed_body
WHEN NOT EXISTS (SELECT 1 FROM game_feed_response r WHERE r.sha256 = OLD.sha256)
  OR EXISTS (
    SELECT 1 FROM game_feed_response r
    WHERE r.sha256 = OLD.sha256
      AND NOT (r.kind = 'summary' AND r.status = 200
               AND EXISTS (SELECT 1 FROM game_feed_state s WHERE s.response_id = r.response_id AND s.readable = 1))
)
BEGIN
    SELECT RAISE(ABORT, 'game_feed_body is append-only: a body goes only once all its answers said is kept');
END;

DROP INDEX game_feed_play_by_response_for_now;
