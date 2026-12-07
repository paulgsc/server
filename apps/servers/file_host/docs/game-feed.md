# The game feed: ESPN's play-by-play, kept at home

Design note for GWB2 (paulgsc/some-ui#2076, epic paulgsc/some-ui#2074). The
owner records voice bites about NFL games on the phone. Later stories read
the live game state home keeps here: GWB3 (a pure scenario engine offering
what can be happening now) and GWB7 (a reconciler matching each bite to its
play). The owner chose ESPN's unofficial site API on 2026-10-25; it is the
same API `apps/playoff_delta_job` reads.

| Piece | What it is |
| --- | --- |
| `crates/nfl_feed` | The adapter. Parses a scoreboard, a summary and a team's schedule into games, statuses and plays. No I/O: the same bytes always give the same output. |
| `crates/db/game_feed` (`game_feed_repo`) | The store. Keeps every response, then appends the plays it adds; replays the log from the kept responses. |
| `migrations/20261028000200_create_game_feed.up.sql` | `game_feed_response` (every raw response) and `game_feed_play` (the play log). |
| `migrations/20261029000200_store_each_game_feed_body_once.up.sql` | `game_feed_body` (each body once, by SHA-256); `game_feed_response` names its body by hash. |
| `migrations/20261207000100_add_schedule_to_game_feed_response.up.sql` | `game_feed_response` takes a `schedule` kind: a chosen team's season (CLK8). |
| `src/game_feed.rs`, `src/game_feed/pass.rs` | The worker: configuration, the schedule, one pass, the `Fetch` port. |
| `src/metrics/game_feed.rs` | Its metrics. |

One HTTP route serves what they keep of a team's season, `GET
/api/v1/games/schedule` (see "A chosen team's season" below), and one a
game's moment log, `GET /api/v1/games/:id/moments`. The paired phone's live game day
(`GET /ws/game-week`, `src/websocket/game_live.rs`, GWB4) reads them to make its
offers: see "The phone's live game day" below.

## The worker

Always started, and following or paused by the operator's switch (see
"Turning it on"). It wakes every 5 s, reads the switch and the chosen teams,
and fetches only what its schedule says is due, so an idle wake's only I/O is
those two indexed reads (and, once a run for each team newly chosen, one more:
when its season was last kept):

- **The scoreboard** (`/scoreboard`, the current week), to learn the week's
  games, their kickoffs and their states, as its state says
  (`pass::Watch`, worked out each pass from what the schedule holds):
  - **Awake** while a chosen game is live, past kickoff and not final, or
    within `game_feed::CADENCE.margin` (3,600 s) of its kickoff, or while any
    game was still live at its end read (below), to at most 8 h after its
    kickoff: every
    `game_feed::CADENCE.scoreboard` (600). Due at once on start, so a
    restart catches up.
  - **Asleep** otherwise: next read at the soonest of an hour before the next
    chosen kickoff, any listed game's **end read** (its kickoff plus
    `pass::PRE_GRACE`, 4 h, chosen or not, so every game is seen over while
    the scoreboard still lists it), and `game_feed::CADENCE.refresh`
    (86,400 s) after the last read, and never sooner than awake would be. A
    day with no game costs one read (paulgsc/some-ui#3329); a game day, one
    more per kickoff time at least 10 minutes from the last read, and one
    every 10 minutes while a game overruns its end read. A game with no
    kickoff, or one still `pre` at its end read (a delayed start), has no
    second end read: only the daily read sees it over. The daily read learns a game added,
    flexed or rescheduled. One added, or moved sooner, to within a day of the
    last read is learnt only at the next one: in the worst case the whole game
    is missed live and fetched once, as over. So is a chosen game whose kickoff
    the scoreboard does not give, or one still `pre` past its grace that then
    starts. A game still `pre` past its grace (postponed) leaves the scoreboard
    asleep until a read says its new kickoff; one called off (`post`, not
    completed) before its kickoff is not followed before that kickoff.
  - **Backing off** after a read that failed, as below, whatever the games.
- **Only the chosen teams' games.** `settings::GameTeams` (below, "Turning it
  on") names teams; a game is chosen when either side is named, or always when
  none is. Only a chosen game gets live summaries and only its kickoff wakes
  the scoreboard. Every listed game is still learnt, so a change of teams
  takes effect at the next pass. A game no team chose gets no live
  summaries, but once the scoreboard calls it completed its summary is
  fetched until one reads final, as a completed game first seen late is
  (owner, 2026-11-21, on paulgsc/some-ui#3329): the record keeps every game's
  end, and a bite about it is still matched to a play (`reconcile`, which
  reads only games held final). Its end read is what sees it completed, so a
  game that ends the week is not lost when the scoreboard moves on; one
  still live then keeps the scoreboard awake until it reads over. Until its
  final summary, the phone's game day shows it from the scoreboard alone.
  One no read ever saw completed (postponed, say) is dropped once it leaves
  the scoreboard, never fetched.
- **A final is whole, or it is read again** (#1350). A summary that says
  final but holds fewer than `game_feed_repo::MIN_FINAL_PLAYS` (60) plays is
  ESPN's body missing its drives, not the game's end: it is kept, as every
  response is, but no final is held for the game (`whole_final`, which
  `holds_final` reads, so a restart and the reconciler agree). The game is
  read again on its target's backoff, to at most `Cadence::backoff_cap`, and
  held open as `failures_open{process="game-feed",step="short_final"}`
  until a whole final is kept. Bounded in rate, not in time: a chosen game
  so read keeps the scoreboard awake (every `Cadence::scoreboard`), as a
  completed game whose summary never reads final does (#534). A restart
  after the scoreboard dropped the game lets it go unread; its bites are
  then held as `bite-matched/no_final` past a day.
- **A game's summary** (`/summary?event=<id>`) every `game_feed::CADENCE.live`
  (15) while the game is live, and from its kickoff while the scoreboard still
  calls it `pre`, since the scoreboard can be ten minutes stale at kickoff. A
  game still `pre` four hours after kickoff (delayed, postponed) waits for the
  scoreboard instead.
- **One last summary** once a game is over, then nothing more for it. A game
  first seen over (home was off during it) is fetched once, unless home
  already keeps a summary that says it is over, so a restart does not fetch
  the week's finished games again.
- **A chosen team's season** (`/teams/<team>/schedule`, paulgsc/server#1346,
  CLK8) for each team `settings::GameTeams` names, about once a
  `game_feed::CADENCE.refresh` (a day), counted from the newest one kept that
  reads, so a restart does not fetch it again. The scoreboard lists only the current week;
  this is every game of the team's season, the weeks ahead included, with its
  id, kickoff and teams, and whether ESPN's kickoff is set or a placeholder
  (`timeValid`). None while the setting names no team (every game): there is
  no team's season to keep.
  - **It never holds up a game.** No season is fetched from an hour
    (`CADENCE.margin`) before a chosen kickoff, nor while the game is followed,
    to at most `pass::POST_GRACE` (8 h) after its kickoff, so a game stuck
    unfinal (#534) never holds the seasons for good (a game with no kickoff
    never holds them); and at most one is
    fetched a pass, so a start or a new choice of many teams spreads them over
    as many wakes.
  - **A failure backs off to a day,** from the scoreboard's cadence doubling to
    at most the refresh, not the backoff cap: a team ESPN does not know (a
    typo; ESPN answers 400) costs one refusal a day. A 200 that names another
    team, or no game, is `not_asked`: kept, never served, and backed off like a
    refusal.
  - **Kept like any answer** (GF1), as a `game_feed_response` of kind
    `schedule` with no `game_id`, found again by its URL
    (`game_feed_repo::schedule`); it adds no play.
  - **Served** to a paired phone: each chosen team's newest season that reads
    (stray 200s are passed over, newest first and one body at a time, so no
    run of bad answers hides a good season, however old; `fetchedAt` says
    how old), from
    `GET /api/v1/games/schedule`, which, like the moment log, does not read the
    switch: paused, it serves what was last kept, and `fetchedAt` says how old.
    Clock (paulgsc/some-ui#3703) places each game ahead of its week from it.
  - **Only the regular season** is asked for (ESPN's default); whether
    January's playoff games appear there is not yet seen (paulgsc/server#1357).
- **Backoff.** A 429, any other non-200, a body that does not read, or no
  answer pushes that one target out by its own cadence doubled per failure in
  a row, to at most `game_feed::CADENCE.backoff_cap` (900), or for a season
  `CADENCE.refresh` (above). Its next good answer resets it.

GW6 asks that a play show up within a minute, 8 times in 10, while a game of
the week is live. The worker's own share is at most one cadence plus one wake,
20 s at the defaults; the rest is ESPN's delay, which its responses cache for
5 s (`cache-control: max-age=5`).

## Invariants

- **GF1: every answer is kept, raw, before it is read.** Each response, a 429
  or an HTML error page included, is a `game_feed_response` row with its URL,
  `fetched_at`, status, SHA-256 and size, and its bytes are the
  `game_feed_body` row that SHA-256 names, written in the transaction that
  appends the plays read from it (`game_feed_repo::keep`). A fetch with no
  answer (timeout, connection refused) stores nothing and is logged by kind.
- **GF2: append-only.** No row of any of the three tables is updated or
  deleted; their triggers abort it. An insert of a body already held, whatever
  its conflict clause, keeps the first (`INSERT OR REPLACE` cannot swap it).
  A response names a body already kept, at that body's length (a trigger).
  A play ESPN revises is a new `game_feed_play` row
  whose `supersedes` names the row before; a play seen again unchanged adds
  nothing. A play's versions are one chain (one first row per play, each row
  superseded at most once, held by unique indexes, and a revision names a row
  of the same play, held by a trigger).
- **GF3: the log replays** (GW10). Which responses are read is one rule
  (`game_feed_repo::read`: a 200, parsed as what was fetched), and what a
  summary adds is one rule (`nfl_feed::log::changes`). `seen_at` is the
  response's `fetched_at`, so `game_feed_repo::replay` over the kept responses
  gives exactly the rows `game_feed_repo::log` reads back, each response read
  through its hash to its body. Tested on the real fixtures, a revision
  included (`game_feed_repo`'s tests, one of them over the migration that
  moved the bodies, and `game_feed::pass`'s end-to-end test).
- **GF4: public data only.** The worker reads ESPN's public API, sends no
  credential, and writes only these three tables; none holds anything about
  a person, so none is subject-scoped (`privacy::NOT_SUBJECT_SCOPED`).
- **GF5: logs and metrics carry counts and kinds,** never a URL, a body or a
  play's text.

## Storage: unique bodies per followed game

Decided by the owner on 2026-10-28 (paulgsc/server#544, STORAGE4): dedupe,
only. Every fetch keeps its `game_feed_response` row, so any game can be
replayed (GW10); nothing is deleted, no cap limits the games followed, and no
window ages old weeks out.

What grows, then, is one small row per fetch (kind, game, URL, time, status,
hash, size) and one `game_feed_body` row per **distinct** body. The bytes the
feed keeps are the unique bodies per followed game, plus the scoreboards that
changed, plus each chosen team's season about once a day (about 330 KB each;
ESPN's `timestamp` makes each one a new body). ESPN caches a summary for 5 s and a play comes about every 40 s, so
at the 15 s live cadence most consecutive fetches of a game return the same
bytes and add no body. Without the dedupe the estimate was about 840
summaries of 0.1-0.56 MB per game: about 1 GB per Sunday slate and 15-20 GB
per season.

The bodies are stored uncompressed (the workspace `reqwest` has only the
`json` feature). How much the dedupe saves is the ratio of
`game_feed_response` rows to `game_feed_body` rows, measured once the feed
has run on a real Sunday; until then it is derived from ESPN's cache and play
cadence above. `storage_sample` (`docs/storage.md`) carries both tables'
bytes from the first day.

`20261029000200_store_each_game_feed_body_once.up.sql` moved the rows already
held: their bodies into `game_feed_body`, then `game_feed_response` rebuilt
without `body`, every row and `response_id` kept and its triggers recreated.
It aborts if a response's bytes differ from the body its hash names, or if a
row did not come back.

## Turning it on

Whether home follows the games is the operator's switch, not a deployment
variable: the admin setting `game-feed`, `{ "following": true }` by default
(`settings::GameFeed`), set from the web app's home switches beside Rust
Rounds' (`PUT /api/v1/admin/settings/game-feed`, operator only;
`routes::admin_settings`). With nothing set, home follows. It replaced
`GAME_FEED_ENABLED` (owner, 2026-11-13): following the games is policy, so it
moves without a sops edit or a restart, as Rust Rounds' recording did
(paulgsc/server#716). A file that still sets the variable is named at startup
(`config::retired_variables_set`).

- **Each pass reads it once, first.** A change takes effect at the next wake,
  within 5 s.
- **Paused, the feed fetches nothing and keeps what it has.** No row is
  touched (GF2 holds) and the schedule waits; the first pass after it is
  turned back on fetches whatever is due by then, the scoreboard first, so it
  catches up as a restart does.
- **The teams are a second setting,** `game-teams`, `{ "teams": [] }` by
  default (`settings::GameTeams`, every game): ESPN's abbreviations as the
  scoreboard spells them (`SF`, `WSH`), 2 to 4 capitals, at most 32, held
  sorted and once each. Its own namespace, not a field of `game-feed`,
  because the web app sets the switch with `{ following }` alone. It is read
  each pass after the switch, and one that cannot be read skips the pass as
  the switch does.
- **Said once.** Pausing and resuming are each logged once, at `INFO`, when
  the worker first sees them, not every pass.
- **A switch it cannot read skips the pass,** at `ERROR`
  (`operation_errors_total{operation="game_feed", error_type="setting"}`),
  rather than fetch on a guess. A stored value the namespace no longer parses
  is such a failure, never read as the default.
- **A kept season whose `fetched_at` does not read** (it is `stamp`'s, so
  only a store that no longer holds what it wrote) is said at `ERROR` and
  counted (`operation_errors_total{operation="game_feed",
  error_type="fetched_at"}`), and that team's season is fetched again.

`game_feed_enabled` is the switch as the last pass read it: 1 following, 0
paused, on the GAME FEED dashboard. A paused pass follows no game
(`game_feed_games_followed` 0) and has not failed; a switch that cannot be
read sets `game_feed_pass_failing`, as a storage failure does, and
`game_feed_enabled` to 1 (the default, following), so `GameFeedFailing`, which
counts only while home follows, fires on it even from boot or after a pause. Still open, and not blocking it (paulgsc/server#534):
no retry budget (GA2), a completed game whose summary never reads final is
fetched without bound (GA3), and no response size limit. The worker's class is
`file-host`'s (`docs/home-compute.md`).

## Metrics

`game_feed_enabled`, `game_feed_last_attempt_timestamp_seconds` (moves on every
wake), `game_feed_pass_failing` (a storage failure), `game_feed_games_followed`,
`game_feed_fetches_total{kind}` (what each fetch read as: `scoreboard`,
`summary`, `schedule`, `rate_limited`, `status`, `not_json`, `not_an_object`,
`not_asked`, or why there
was no answer: `timeout`, `connect`, `transport`) and
`game_feed_plays_added_total`, and the scoreboard's state after each pass that
ran: `game_feed_asleep` (1 asleep, 0 awake or backing off),
`game_feed_next_fetch_timestamp_seconds` (when it is next read) and
`game_feed_teams_chosen` (0 is every game); a paused pass leaves those three
as they were. Asleep, the worker still wakes and stamps every 5 s, so
`GameFeedStale` still means the worker stopped, never that it sleeps. The GAME FEED dashboard (`infra/grafana/dashboards/game-feed.jsonnet`) shows them.

## What ESPN's data is like

Read from the live API on 2026-10-28; the fixtures in `crates/nfl_feed/testdata`
are those responses.

- Kickoffs are written without seconds (`2026-10-30T00:15Z`), which RFC 3339
  does not allow.
- Numbers come as numbers or as strings (`sequenceNumber: "4000"`, scores as
  strings on the scoreboard).
- `down` is 0 on a kickoff or timeout; the adapter reads it as no down.
- On a kickoff, `start.team` is the kicking team.
- Weather is a forecast: present before kickoff (`gameInfo.weather` in the
  summary, `weather` on the scoreboard event), and gone from both once the
  game is over, even for an outdoor stadium.
- Every play of a finished game carries the same `modified` stamp, so it says
  nothing about which play changed; the log compares the plays themselves.
- A live game's plays are in `drives.previous` and `drives.current`.

### The snap to come (paulgsc/server#570)

Read from the live API on 2026-10-31, on college games (no NFL game was live;
it is the same site API and spelling). `nfl_feed::situation` reads it, and
`game_feed_repo::situation(conn, game, as_of)` returns it from the newest
summary kept for the game by `as_of`. Nothing new is fetched or stored: it is
read from the summaries the worker already keeps, so each distinct body is
still stored once.

- The scoreboard carries it whole, as a live competition's `situation`. The
  summary has no such object: the newest play's `end` holds the down,
  distance and spot, and the header's competitors hold `possession` (a flag)
  and `timeoutsUsed`. Fetched together, the two say the same; the summary,
  fetched every 15 s, is the one home reads.
- `yardLine` counts 0 to 100 from the home team's goal line (on plays too),
  so the yards to the end zone depend on which side has the ball.
- Between a kickoff or a score and the next snap ESPN marks no team as having
  the ball, though the play's `end.team` names one; the adapter follows the
  mark. `down` and `distance` are `-1` there.
- Timeouts left are three less `timeoutsUsed`, on every live game recorded.
  In overtime (two each) that is not known to hold, so it is read as unknown.
- `isRedZone` is the yards to the end zone being 20 or fewer.
- The summary can trail the scoreboard by a play or more; a pair fetched
  seconds apart was seen a few plays apart.

## The phone's live game day (GWB4)

`GET /ws/game-week` is a WebSocket in file_host's own `websocket` module, on
`/ws`'s upgrade and admission (`websocket::admit`), opened by a paired phone
only. Its messages are `websocket/game_live/wire.rs` (version 1), and
`dump-game-live-messages` writes one of each for some-ui's copy.

- **Push and pull.** The phone's `hello` (last `seq`, mode, game, watching
  flags, UTC offset) is answered at once with what home has: the week's games
  from the newest scoreboard kept, and the engine's offer for that game. After
  each pass that kept something, the worker calls `GameLive::fed`, and every
  socket makes its offer again and sends it if anything the phone sees moved.
  A 5 s tick does the same for what moves with the clock alone.
- **Reads only.** `game_feed_repo::week`, `summary` and `game_log` read what
  the worker kept, as of now; nothing is written and nothing of an offer is
  kept. A replay at a bite's time (GWB7) reads the same way with that time.
- **Its `seq`** is larger than every one before it on this home, across
  sockets and restarts (it starts at the boot time in milliseconds), and never
  below the `lastSeq` the phone says it saw.
- **Clocks.** A `ping` carries the phone's clock and is answered with home's,
  so each bite keeps the offset (`game_bite.clock_offset_ms`, GW5).
- **Paused is off.** Each offer reads the operator's switch once. Paused,
  the socket still opens, and every offer says `following: false` with no
  games, so the phone can say home follows none rather than look away from
  home. A change reaches an open socket at its next 5 s tick, since the
  phone would see something new (a paused pass tells no socket). A switch that cannot be read sends no offer
  that time, as a storage failure does.
- **SF reads only its own game** as one it wants won. Which side it wants in
  another game is Playoff Delta's reading, which home does not make per week
  yet; any other game is read as one that cannot move SF.


## The bite reconciler (GWB7)

`src/reconcile.rs` (paulgsc/some-ui#2081) matches each game bite to the play it
was about. It is **its own task**, not part of the feed's worker, so GF4 holds
as written: the feed reads and writes no person's data, and the reconciler,
which reads bites and writes `bite_match`, is a separate worker (call C160,
2026-11-13, the owner's "Let's just go with the recommended").

- **When.** Always started, as the feed is; with the feed paused no new game
  goes final at home, so a pass finds little. Every `reconcile::TICK` (10 minutes) it reads
  the newest scoreboard kept, and reconciles each game whose newest summary
  is final, unless it already did with as many bites and mappings
  (`bite_match::bite_state`); a bite matched under an older `ENGINE_VERSION`
  brings its game back once. A bite said after the final is matched at the
  next tick. The worker is `reconcile::reconcile`'s only caller outside tests.
- **How.** A bite's time on home's clock is its `started_at` plus its
  `clock_offset_ms`; with none measured (said without the live connection)
  the phone's clock is taken as exact and the window is not widened for it
  (C1844, #1355). One that so misses its play's window is counted once, as
  `failures_total{process="bite-matched",step="unmeasured_clock"}` (which
  `HomeFailures` tells), when its verdict is new: its offset is never
  measured later, so nothing would clear a level. A row added only because
  the log grew past the last one (R2's `log_row`) is the same miss and is not
  counted again; an engine bump counts it again. The row does not store why
  it was unmatched, so a miss whose previous row was `unmatched` for another
  reason under the same scenario and engine goes uncounted; that gap is
  accepted, since only a scenario added without an engine bump reaches it. `scenario_engine::plays_that_were` gives every play the
  bite's scenario's rule says was one (the rule "just happened" uses, SE3,
  replayed over the whole log), and the match depends on when the bite was
  said (#3040, BM5; `scenario_engine`'s README, "Which play a bite is
  about"). A bite taken on an offer of the snap to come (a third and long, a
  fourth down, a field goal try, a play call) is `next`: that snap, the
  first home had not seen when the offer was on its screen, if the rule
  accepts it, within `reconcile::WINDOW` either side. The offer was on
  home's screen at the bite's start, or `reconcile::LAG` (5 s) before it if
  home was no longer offering it then (the phone had not heard yet). A bite
  on a first possession or a red-zone trip is `next` to the play that ends
  that drive; one on the coin toss, to the opening kickoff. A bite picked
  from the whole set, or said first and mapped, takes the nearer of the
  plays either side (`next` if after it). A bite from just happened is
  `nearest`: the nearest at or before that time,
  within `reconcile::WINDOW` (90 s, the broadcast's delay plus the time to
  start talking, to be tuned on real
  Sundays). Otherwise the bite is kept and marked: `unmatched`, `not-a-play`
  (pregame, the two-minute drill, halftime, the final, the owner's own) or
  `no-scenario` (said first, not mapped).
- **A bite waiting on a final that never came** (#1347). A game with a bite
  to match that holds no final is skipped every pass, so its bites would
  wait without a row and without a word. Each pass counts its bites with no
  match said more than `reconcile::OVERDUE` (a day) before, by why, as
  `failures_open{process="bite-matched"}`, which `HomeFailuresOpen` tells the
  owner: `no_final` when home fetched the game but kept no final (in
  practice a game a team chose, seen live, whose end home missed, say down
  past the week's rollover, or that ESPN never called final);
  `never_fetched` when home never fetched it (a `ref` no game has, a game
  home missed from start to end, or one no team chose, which the feed
  fetches only once it is completed, whose end home missed or that never
  completed). The reconciler cannot ask the feed to
  fetch one: the feed reads no person's data (GF4), so it cannot know which
  games have bites. Once a final is kept, the bites are matched at the next
  tick and the count clears.
- **A bite that does not read, a game that fails** (#1348). A bite whose row
  does not read back (a `how`, `mode` or `unit` the build does not name; the
  table's CHECKs allow only names it reads, tested) is left out, so the
  game's other bites still match, and held as `unreadable`. A final game
  whose reconcile fails part way is tried again each pass and held as
  `game_failed` while it keeps failing, with a warning each pass. Both are
  `failures_open{process="bite-matched"}` levels `HomeFailuresOpen` tells.
- **A game read again when it changes** (#1351). The worker reconciles a
  final game again when its bites, their mappings or its play log changed
  since it last did (`reconcile::State`): bites by how many and the newest,
  so one deleted and another said between passes is a change. A bite whose
  newest match is `unmatched` brings its game back, whatever the week, once
  the game's play log grew past the row that match was made against (R2):
  plays home kept later (a fuller
  final, #1350) may hold its play.
- **Reconciler invariants** (#1353, agreed by the coordinator under the
  owner's standing word, 2026-12-07). Check a change to the reconciler
  against these, and raise a break rather than build it (CLAUDE.md, "Drift
  is loud"):
  - **R1: a pass is bounded.** It reconciles at most `reconcile::BATCH`
    games, oldest first (ESPN's event ids rise with the schedule); the rest
    stay due and are taken a tick later. An engine bump over every game with
    a bite finishes across passes. `BATCH` is policy, not env.
  - **R2: which games need a match is read through indexes, never by
    redoing work per bite.** A match records the play-log row it was made
    against (`bite_match.log_row`, for an `unmatched` one), and a game is
    listed again only once its log passes that row: an integer compare on
    `bite_match_by_bite` and `game_feed_play_by_game`. The listing still
    walks every game bite once a pass to find them; making that walk itself
    incremental is #1370.
  - **R3: no per-game work for a game whose state has not changed.** The
    worker's `Done` holds each reconciled game's `reconcile::State` (its
    bites, mappings and play log); a game is reconciled again only when that
    changes, or after a restart.
- **A said-first proposal** (`reconcile::propose`, for the shot writer,
  GWB9) is a `bite_mapping` row only if the scenario is in home's set and
  `scenario_engine::could_be` at the bite's time holds it; a refused one adds
  nothing, so the bite stays unmapped, never mislabelled.
- **Append-only.** A pass adds a `bite_match` row only for a bite whose match
  changed; a reader takes a bite's newest. A bite whose newest match was made
  under an older `ENGINE_VERSION` is matched again once, whatever its week, so
  a rule change reaches every bite. Logs carry counts only.

## A bite said with no game known (GWB22)

paulgsc/some-ui#3721. The phone can take a bite before it knows the game
(no live connection, no game picked). Home places such a bite in the game
that was in play when it was said; from then on it is a bite of that game.
**Call C1846** (the coordinator, 2026-12-07) settles how: **decide per
scoreboard week, once, when the week is over.** It moves C1845, which read
the scoreboards around each bite and keyed each wait on response ids: three
reviews found that shape deciding on the wrong week (a feed paused across a
week's roll), re-reading every wait each pass (a scoreboard lands every
tick), and starving the batch; C1845 itself had moved C1823's server
reading.

- **Intake** (`voice_repo::describe`, `PUT /voice-notes/:id?of=game`). A
  game note's `ref` is ESPN's event id (one or more ASCII digits) or
  `day:YYYY-MM-DD` with a real calendar date (`voice_repo::day_of`);
  anything else is a 422 naming `ref`. A day bite may say `tz`, the phone's
  UTC offset in east-positive whole minutes (`-getTimezoneOffset()`), -840
  to 840, kept as `game_bite.tz_minutes`
  (`20261207000400_add_tz_to_game_bite`); a missing one is accepted. `tz`
  on any other note, a bite said with a game's id included, is a 422 naming
  `tz`. The day and the offset are hints kept as said: placement reads
  neither. An offset is coarse location (docs/identity.md).
- **The bite's week** (`reconcile::find_week`). The instant is the bite's
  `started` on home's clock (`started_at_home`). Its week W is the
  scoreboard week (season, season type, week, as the board says) whose
  kickoffs bracket the instant: a game of it kicked off by then, and the
  instant is less than `game_feed::pass::POST_GRACE` (8 h) after its last
  kickoff. Boards of a week are kept only while ESPN shows it, so the
  readable board kept just before the instant, or the one just after, is
  of W whenever home kept one (`game_feed_repo::board_before`,
  `board_after`, one seek each). **A board that does not read is passed
  over, never read as an empty week.**
  - **Between weeks**, the bite is unplaced at once, `no_game_in_play`:
    when the board before it is of a week not begun by then (ESPN moves on
    only once a week is over), or when the boards either side are of two
    weeks one right after the other (the next number, or week 1 of a later
    season type or season) and the instant falls between them.
  - **A week home never kept a readable board of** (the boards either side
    are of weeks further apart, or none was kept after the instant yet)
    stays waiting, counted overdue past `reconcile::OVERDUE` as
    `bite-matched/never_fetched`. Nothing is guessed from the weeks around
    it. A feed paused across a week's roll leaves exactly this.
- **When it is decided.** Only when **both** hold: a readable board of a
  later week is kept, so W is over; and every game of W that kicked off by
  the instant, less than `POST_GRACE` before it, holds a whole final
  (`game_feed_repo::holds_final`) or is called off (`post` and not
  completed) by W's newest readable board. A game of W whose kickoff does
  not read makes the bite wait too, never dropped. W's newest board is
  found once, when W is over, by halving the time between a board of W and
  one of a later week (`reconcile::last_of_week`, about 25 seeks of the
  scoreboard index; weeks follow each other in fetch order), and held, as a
  week over gets no more boards.
- **Latency.** ESPN rolls its scoreboard to the next week on the Tuesday or
  Wednesday after a week's last game, and the feed's scoreboard is read at
  least daily. So a day bite is placed on the Tuesday or Wednesday after
  its week, and its `about.match` is null until then. A bite waiting for its
  week to close is never counted overdue.
- **Waiting on finals.** Once W is over, a bite waiting on a game's final is
  counted past `OVERDUE`: `bite-matched/no_final` when home fetched any game
  it waits on, `never_fetched` when none. No new reason reaches the wire.
- **The decision**, then, is a pure function of W's games, their finals'
  ends (last play's wallclock plus `reconcile::WINDOW`, 90 s) and the
  `game-teams` setting. One game in play: placed in it. None: unplaced,
  `no_game_in_play`. Several: placed only in the one with a team the
  setting names, when exactly one has; otherwise unplaced, `several_in_play`
  (with no team named, every game is followed, so several are always
  unplaced). Never a guess. It is **final**: an unplaced bite is
  `unmatched` (or `no-scenario`, for a bite said first that nothing mapped)
  with `bite_match.reason` and no marker, and only an engine bump places it
  again. A mapping whose scenario is not its row's lists it once more, and
  the reconciler only renames the row (scenario and method), the old reason
  kept, placing nothing; listed by the scenario, not by when, so it stops.
- **The key** (`reconcile::Key`, held in the worker's `Done`). A waiting
  bite is held under: its week (once found), the newest week home has a
  readable board of, whether `game-teams` read, and, once its week is over,
  how many of that week's games hold a whole final. Never a response id: a
  scoreboard of the same week kept every ten minutes changes nothing. While
  the key stands the bite is counted waiting, takes no batch slot, and is
  not placed afresh (`Pass::placings` counts those that are).
- **Once placed, it is a bite of its game.** The placing pass matches it as
  that game's bites are matched (`match_one`) and records
  `bite_match.placed_in` (`20261207000500_place_a_day_bite`). From then on
  `bite_match::bites_of_game`, `bite_state` and `games_with_bites_to_match`
  read it among that game's bites, by `bite_match_by_placed_game`, a partial
  index on `placed_in` (`20261207000600`), while its newest match was made
  under the current `ENGINE_VERSION` (all three ask that engine exactly): it
  is matched again when its game's log grows past an `unmatched` row (R2),
  when a mapping comes, and whenever its game is reconciled, as any bite of
  the game is; a match made there keeps `placed_in`.
- **The `game-teams` snapshot.** The setting is read once by the pass that
  decides, and a later change places nothing again short of a bump. A
  setting that does not read is held as `bite-matched/teams_unreadable` (1
  while day bites are due), not said each pass. Only a bite with several
  games in play needs it; such a bite waits under a key whose `teams_read`
  is false, so it takes no slot, and is decided once the setting reads.
- **Failures.** A storage failure on one day bite is counted in
  `Pass::failed` (`bite-matched/game_failed`) and holds up no other bite,
  nor the games. A bite whose `started` does not read is counted
  `unreadable` and given no row.
- **`ENGINE_VERSION`.** Placing is part of the matching rule (BM3), so it has
  no version of its own: a bump places every day bite again, under the
  setting as that pass reads it. A day bite placed under an older engine is
  read among no game's bites until it is placed again.
- **Unmeasured clocks** (#1355). A placed day bite that misses its play's
  window on an unmeasured clock is counted once, as any bite is
  (`reconcile::record`); a newer row only because its game's log grew is
  the same miss. An unplaced bite is no window miss and is never counted.
- **On the wire** (`voice_repo::about`, `GET /voice-notes/takes`). A day
  bite's `about.game` is the game it was placed in, else its `ref` as
  stored (`day:2026-12-07`), and its key follows, so `?about=game:<id>`
  lists a day bite placed in that game. `about.label` is that game's name,
  null while unplaced. `about.placedFrom` is the `day:` ref of every day
  bite, placed or not, and null for a bite said with a game's id.
  `about.match.method` is `unplaced` when `about.match.reason`
  (`no_game_in_play` or `several_in_play`) is set; `about.match` is null
  while a bite waits. `GET /games/:id/moments` is unchanged.
- **The index.** `game_feed_response_scoreboard_by_time`
  (`20261207000600`), `(fetched_at, response_id)` where `kind =
  'scoreboard' AND status = 200`, makes the board just before or after an
  instant, and the newest, one seek each (plus one per unreadable board
  passed over). `game_feed_repo::week` reads by it too. A rebuild of
  `game_feed_response` must recreate it. No other index was needed.
- **Against R1 to R3, honestly.**
  - **R1.** A pass works at most `BATCH` day bites (placed, unplaced,
    renamed, or found waiting afresh), oldest note first; the rest are
    counted in `Pass::days_carried`. A held key takes no slot. A bite
    carried past `BATCH`, and every waiting bite in the passes right after a
    restart (when `Done` holds no key and each is read afresh, `BATCH` a
    pass), is not counted overdue that pass, so those levels can dip.
  - **R2.** No clock lists a day bite: no match under the current engine
    (or, unplaced, a mapping naming another scenario) lists it; once
    placed, its game's `game_feed_play_by_game` compared with its row does.
    No read is over all plays or all responses. The day listing walks the
    day bites once a pass, as the games' listing walks the game bites
    (#1370), and the games' listing walks `bite_match_by_placed_game`'s
    rows the same way.
  - **R3.** A held key costs, per pass and shared by every bite: one read
    of the newest readable board; and, for each week over with a bite still
    waiting on its finals, `holds_final` of that week's games not yet final
    (a final, once held, is not read again). Per bite it costs nothing
    more. A key changes only when a new week appears, the setting's
    readability changes, or a game of a week over gains its final; then the
    bite is placed afresh, its two boards around the instant read (one seek
    each) and its week's games read once a pass, shared.
