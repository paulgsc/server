-- Two indexes for placing a bite said with no game known (paulgsc/some-ui#3721,
-- GWB22, call C1846). Indexes only: no row and no table changes, and every
-- trigger stands (docs/schema.md).
--
-- `game_feed_response_scoreboard_by_time`: the scoreboard kept by a past
-- instant, the first after it, and the newest (`game_feed_repo::week`,
-- `board_before`, `board_after`). Ordered by `response_id` alone, that read walked
-- back over every response kept since the instant, summaries included; by
-- this index it is one seek. A later rebuild of `game_feed_response` must
-- recreate it, as it does `game_feed_response_by_game`.
CREATE INDEX game_feed_response_scoreboard_by_time ON game_feed_response (fetched_at, response_id)
WHERE kind = 'scoreboard' AND status = 200;

-- `bite_match_by_placed_game`: the day bites placed in a game, which are
-- that game's bites from then on (`bite_match::bites_of_game`,
-- `bite_state`). Partial: only a placed day bite's rows name a game here.
CREATE INDEX bite_match_by_placed_game ON bite_match (placed_in, subject_id, note_id)
WHERE placed_in IS NOT NULL;
