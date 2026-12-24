# game_feed_repo

Home's record of ESPN's NFL feed: every response `file_host`'s `game_feed`
worker fetched (`game_feed_response`), its bytes kept once by SHA-256
(`game_feed_body`), the play log read from them (`game_feed_play`), and what
each summary said of its game at that moment (`game_feed_state`). All
four are append-only, but for a summary's body once what home reads of it is
kept (`let_go`, paulgsc/server#1668): a body ESPN sends again unchanged adds a
response row and no body, and a play ESPN revises is a new row superseding the
one before. Until the first body goes, the log can be rebuilt from the kept
responses (`replay`) to the same rows (`log`). A chosen team's season (`schedule`) is kept the same way and read
back by its URL; it adds no play (paulgsc/server#1346, CLK8). Public game
data, not subject-scoped.

The rules are in `src/lib.rs`, in
`migrations/20261028000200_create_game_feed.up.sql` and
`migrations/20261029000200_store_each_game_feed_body_once.up.sql`,
`migrations/20261207000100_add_schedule_to_game_feed_response.up.sql`,
`migrations/20261224000100_create_game_feed_state.up.sql`,
`migrations/20261225000100_let_a_kept_summary_go.up.sql`, and in
`apps/servers/file_host/docs/game-feed.md`.
