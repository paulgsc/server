-- Drops every kept reading. While `game_feed_body` still holds the answers they
-- can be read again; once an answer has gone, its row here was the last of it.
DROP TABLE game_feed_state;
