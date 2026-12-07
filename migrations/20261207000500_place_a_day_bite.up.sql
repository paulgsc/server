-- Where home placed a bite said with no game known (paulgsc/some-ui#3721,
-- GWB22). Such a bite's `ref` is `day:YYYY-MM-DD`; the reconciler places it
-- by when it was said, in the one game in play then (or the one of several
-- with a followed team), and from then on it is a bite of that game, matched
-- as any of its bites (docs/game-feed.md, "A bite said with no game known").
--
--   placed_in -- the game (ESPN's event id) a day bite was placed in; NULL
--                for every bite said with a game's id, and for a day bite
--                home could not place.
--   reason    -- why a day bite was not placed: `no_game_in_play` (no game
--                was in play when it was said) or `several_in_play` (more
--                than one was, and not exactly one with a followed team).
--                NULL on every other row. An unplaced bite is `unmatched`
--                (or `no-scenario`, for a bite said first that nothing
--                mapped, since `unmatched` names a scenario) with a reason.
--                Home decides only once the bite's scoreboard week is over
--                and every game that could have been in play holds its whole
--                final (call C1846), so the decision is final: only an
--                engine bump places the bite again.
--
-- Additive: SQLite adds each column with its CHECK in place, so no rebuild,
-- and `bite_match_is_append_only` and `bite_match_leaves_with_account` stand
-- as they were (docs/schema.md, invariant 2). Each row is placed or has a
-- reason, never both. NULL on every match made before this.
ALTER TABLE bite_match ADD COLUMN placed_in TEXT CHECK (placed_in IS NULL OR length(placed_in) BETWEEN 1 AND 200);
ALTER TABLE bite_match ADD COLUMN reason TEXT
    CHECK (reason IS NULL OR (reason IN ('no_game_in_play', 'several_in_play')
                              AND method IN ('unmatched', 'no-scenario') AND placed_in IS NULL));
