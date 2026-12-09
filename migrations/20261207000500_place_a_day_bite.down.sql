-- Reverses 20261207000500_place_a_day_bite.up.sql. A day bite's newest match
-- then reads as an unmatched or unscenarioed bite of no game; the next build
-- with these columns places it again under its engine.
ALTER TABLE bite_match DROP COLUMN reason;
ALTER TABLE bite_match DROP COLUMN placed_in;
