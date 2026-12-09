-- The day bites placed in a game (paulgsc/server#1388, GWB22). Once home
-- places a bite said with no game known in a game, it is a bite of that game:
-- read with the game's own (`bite_match::bites_of_game`, `bite_state`), and
-- listed again under the game when a mapping names it or the game's log grows
-- past its `unmatched` row (`needs_match`, docs/game-feed.md R2). Those reads
-- find it by its match's `placed_in`, which `bite_match_by_bite` cannot seek.
-- Partial: only a placed day bite's rows name a game here.
--
-- An index only: no row and no table changes, and `bite_match_is_append_only`
-- and `bite_match_leaves_with_account` stand (docs/schema.md).
CREATE INDEX bite_match_by_placed_game ON bite_match (placed_in, subject_id, note_id)
WHERE placed_in IS NOT NULL;
