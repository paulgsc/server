-- Where home will place a bite said with no game known (paulgsc/some-ui#3721,
-- GWB22). Such a bite's `ref` is `day:YYYY-MM-DD`. Call C1847 ships the bite
-- without placing it: **no row carries these columns yet**. Placing it in the
-- game in play when it was said is a follow-up, which will read ESPN's league
-- calendar for each week's start and end; the columns, their CHECKs and the
-- wire that reads them (`about.match.reason`, `unplaced`) are here so that
-- follow-up adds no migration and changes no contract.
--
--   placed_in -- the game (ESPN's event id) a day bite was placed in; NULL
--                for every bite said with a game's id, and for a day bite
--                home did not place.
--   reason    -- why a day bite was not placed: `no_game_in_play` (no game
--                was in play when it was said) or `several_in_play` (more
--                than one was, and not exactly one with a followed team).
--                NULL on every other row. Only with `unmatched` (or
--                `no-scenario`, for a bite said first that nothing mapped,
--                since `unmatched` must name a scenario), and never with
--                `placed_in`.
--
-- Additive: SQLite adds each column with its CHECK in place, so no rebuild,
-- and `bite_match_is_append_only` and `bite_match_leaves_with_account` stand
-- as they were (docs/schema.md, invariant 2). NULL on every row.
ALTER TABLE bite_match ADD COLUMN placed_in TEXT CHECK (placed_in IS NULL OR length(placed_in) BETWEEN 1 AND 200);
ALTER TABLE bite_match ADD COLUMN reason TEXT
    CHECK (reason IS NULL OR (reason IN ('no_game_in_play', 'several_in_play')
                              AND method IN ('unmatched', 'no-scenario') AND placed_in IS NULL));
