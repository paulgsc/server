-- Reverses 20261207000300_add_log_row_to_bite_match.up.sql. The column
-- only ever narrows when a game is listed again, so dropping it loses
-- nothing a later match does not record anew.
ALTER TABLE bite_match DROP COLUMN log_row;
