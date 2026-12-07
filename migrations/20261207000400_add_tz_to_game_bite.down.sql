-- Reverses 20261207000400_add_tz_to_game_bite.up.sql. The offset is a hint
-- placement never reads, so dropping it changes no match.
ALTER TABLE game_bite DROP COLUMN tz_minutes;
