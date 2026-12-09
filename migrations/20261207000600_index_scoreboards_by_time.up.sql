-- The scoreboards kept with a 200, by when they were fetched
-- (paulgsc/server#1390, carried by #1388; the owner's word on 2026-12-07,
-- call C1870: "yes to the scoreboard index, let #1388 carry it").
--
-- `game_feed_repo::week` found the newest scoreboard kept by an instant by
-- walking `game_feed_response` back by `response_id`, past every response
-- kept since then, summaries included; the reconciler reads it at a bite's
-- time, so an old bite walked over everything home had kept since. By this
-- index it is one seek, and so are the reconciler's reads of a day bite's
-- week (`board_before`, GWB22). A later rebuild of `game_feed_response` must
-- recreate it, as it does `game_feed_response_by_game`.
--
-- An index only: no row and no table changes, and every trigger stands
-- (docs/schema.md).
CREATE INDEX game_feed_response_scoreboard_by_time ON game_feed_response (fetched_at, response_id)
WHERE kind = 'scoreboard' AND status = 200;
