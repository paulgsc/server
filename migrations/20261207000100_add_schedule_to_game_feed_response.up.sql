-- The game feed keeps a team's season schedule too (paulgsc/server#1346,
-- CLK8; Clock, paulgsc/some-ui#3703). The scoreboard lists only the current
-- week, so nothing home kept could say when a chosen team plays next week.
-- The worker now fetches each chosen team's schedule (ESPN's
-- `/teams/<team>/schedule`) about once a day, and keeps it as it keeps every
-- fetch (GW10): a `game_feed_response` row, its bytes once in
-- `game_feed_body`. One new kind:
--
--   schedule -- one team's season; `game_id` is NULL, and the team is the
--               one its `url` names (`nfl_feed::schedule_url`), which is how
--               `game_feed_repo::schedule` finds the newest.
--
-- `game_feed_repo` is still the one module that writes these tables.
--
-- SQLite cannot alter a CHECK, so the table is rebuilt exactly as
-- 20261029000200_store_each_game_feed_body_once rebuilt it, and for the same
-- reason the foreign keys are deferred (see there): `game_feed_play` names a
-- response by id, so the rows wait in a staging table with the table's
-- AUTOINCREMENT high-water mark and come back under the same ids. Only the
-- CHECK on `kind` widens; every column, the index and the three triggers are
-- recreated word for word, and one index is new, for the schedule read.
-- A write comes first, so the migration holds the write lock before it reads
-- a row: a transaction that reads first and then writes while the server
-- still writes is refused at once (SQLITE_BUSY), not made to wait out its
-- busy timeout (`migrate::tests::a_migration_waits_out_a_busy_writer`).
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
--   sha256      -- lowercase hex SHA-256 of the body: its `game_feed_body` key.
--   size        -- the body's length in bytes.
CREATE TABLE game_feed_response (
    response_id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind        TEXT    NOT NULL CHECK (kind IN ('scoreboard', 'summary', 'schedule')),
    game_id     TEXT,
    url         TEXT    NOT NULL,
    fetched_at  TEXT    NOT NULL,
    status      INTEGER NOT NULL CHECK (status BETWEEN 100 AND 599),
    sha256      TEXT    NOT NULL REFERENCES game_feed_body (sha256),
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
