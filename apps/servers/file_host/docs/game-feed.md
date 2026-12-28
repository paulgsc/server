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
| `migrations/20261207000600_index_scoreboards_by_time.up.sql` | `game_feed_response_scoreboard_by_time`: the scoreboards kept with a 200, by `fetched_at` (paulgsc/server#1390, call C1870), so `week(as_of)` and the reconciler's reads of a week are one seek. |
| `migrations/20261224000100_create_game_feed_state.up.sql` | `game_feed_state`: what each summary said of its game at that moment, one row per summary and version of the reading (paulgsc/server#1668, C2910). |
| `migrations/20261225000100_let_a_kept_summary_go.up.sql` | Lets a summary's body go once every fetch of it has a `game_feed_state` row that read (paulgsc/server#1668, C2912). |
| `src/game_feed.rs`, `src/game_feed/pass.rs` | The worker: configuration, the schedule, one pass, the `Fetch` port. |
| `src/game_feed/back.rs` | Its upkeep: reads the summaries kept before `game_feed_state` into it, a few a wake. |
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
  `CADENCE.refresh` (above). Its next good answer resets it. A 200 that is
  not JSON, or not an object, is held open meanwhile as
  `failures_open{process="game-feed",step="unreadable"}`, and a live game
  whose newest summary holds no play as `no_plays` (#1185): ESPN's shape has
  most likely changed. A season with no game (`not_asked`) is neither.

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
- **GF2: append-only.** No row of any of the four tables is updated or
  deleted; their triggers abort it. The one exception is a summary's body, once
  what home reads of all its fetches is kept (GF7): only a prune of a list the
  owner said yes to lets one go ("What a prune would let go"). The table's own
  trigger refuses any other kind, and one with a fetch that has no
  `game_feed_state` row that read; that the rows and the play log are right is
  the prune's proof, not the trigger's. Its fetches' rows stay, with its hash and size. An insert of a body already held, whatever
  its conflict clause, keeps the first (`INSERT OR REPLACE` cannot swap it).
  A response names a body already kept, at that body's length (a trigger).
  A play ESPN revises is a new `game_feed_play` row
  whose `supersedes` names the row before; a play seen again unchanged adds
  nothing. A play's versions are one chain (one first row per play, each row
  superseded at most once, held by unique indexes, and a revision names a row
  of the same play, held by a trigger).
- **GF3: the log replays** (GW10), from the bodies home still holds: all of
  them until the first prune. Which responses are read is one rule
  (`game_feed_repo::read`: a 200, parsed as what was fetched), and what a
  summary adds is one rule (`nfl_feed::log::changes`). `seen_at` is the
  response's `fetched_at`, so `game_feed_repo::replay` over the kept responses
  gives exactly the rows `game_feed_repo::log` reads back, each response read
  through its hash to its body. Tested on the real fixtures, a revision
  included (`game_feed_repo`'s tests, one of them over the migration that
  moved the bodies, and `game_feed::pass`'s end-to-end test).
- **GF4: public data only.** The worker reads ESPN's public API, sends no
  credential, and writes only these four tables; none holds anything about
  a person, so none is subject-scoped (`privacy::NOT_SUBJECT_SCOPED`).
- **GF5: logs and metrics carry counts and kinds,** never a URL, a body or a
  play's text.
- **GF6: a body home no longer holds is never read as an older one.** A read
  of a game or the week as of a time (`game_feed_repo::summary`, `week`) picks
  the newest response by then, and only then what it said. If home holds
  neither its body nor, for a summary, its row (GF7), it
  says it has none; the one before would be an earlier state told as that
  time's. The phone's offer and `offer::game_at`, which fall
  back to the week's board by one function, then leave
  the snap to come unknown (`summary_let_go`; the status stays the board's),
  since the board can be ten minutes behind. A read that says how old its
  answer is passes over a body let go to the next one held: a walk over the
  boards (`board_before`, `board_after`) and a team's season; and a game's two
  teams, the same in every body, are read from the newest held
  (`voice_repo::about`). What lets one go is GF2's.
- **GF7: what a summary said of its game outlives it.** Every summary kept with
  a 200 since that table was made has, and each kept before gets once read back, a `game_feed_state` row (`game_feed_repo::Standing`): the status,
  the snap to come, the weather, how many plays it held, the teams and the
  kickoff, which with the play log is all any reader takes of a summary. It is
  written in the transaction that keeps the answer, and `summary` reads it, so
  it says the same with the body gone. Each row carries the version of the
  reading that made it (`game_feed_repo::READING`), raised whenever a summary
  would read otherwise. The answers home still holds are then read again, into
  rows of their own; a field an older version never read stays unknown for an
  answer already gone, and is never guessed (`Standing::reading`). A body may
  go only if its own summaries have their rows: the read-back can be part done,
  so whatever deletes checks each one.

## Storage: unique bodies per followed game

Decided by the owner on 2026-10-28 (paulgsc/server#544, STORAGE4): dedupe,
only. Every fetch keeps its `game_feed_response` row, so any game can be
replayed (GW10); nothing was to be deleted, no cap limits the games followed, and no
window ages old weeks out. The owner moved that on 2026-12-23
(paulgsc/server#1668): a summary goes once what it said is kept, below.

What grows, then, is one small row per fetch (kind, game, URL, time, status,
hash, size), one smaller per summary (`game_feed_state`) and one `game_feed_body` row per **distinct** body. The bytes the
feed keeps are the unique bodies per followed game, plus the scoreboards that
changed, plus each chosen team's season about once a day (about 330 KB each;
ESPN's `timestamp` makes each one a new body). ESPN caches a summary for 5 s and a play comes about every 40 s, so
at the 15 s live cadence most consecutive fetches of a game return the same
bytes and add no body. Without the dedupe the estimate was about 840
summaries of 0.1-0.56 MB per game.

Measured on home on 2026-12-23, every game followed until then: 88 games, 154 to
271 MB each, about 3 GB a week. A season so would be some 42 to 74 GB. With one
team chosen, as since that day, its 17 games come to 2.6 to 4.6 GB, and every
other game's final, the team's season and the scoreboards bring it to about 3 to
5 GB (worked out, not measured).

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

### What each summary said, kept (C2910)

A bite is matched against the game as it stood when the bite was said, and a
bite can reach home weeks late. ESPN still serves a finished game's plays, but
never again the snap to come, the clock or the weather as they were at one
moment. So those are kept, in `game_feed_state`, one row of about 100 bytes per
summary, against about 380 KB for the summary itself.

The answers kept before the table are read back by the feed's own worker
(`game_feed::back`), 10 at each wake: about 4 MB each 5 s, so some 9 hours for
the 56,000 home held on 2026-12-23. It waits while a chosen game is within an
hour of its kickoff or in play, while the feed is paused, in a wake that
fetched, and while the WAL's log is over 64 MiB (`storage::wal_log_past`: the
file's length does not say it). It keeps no place: after a restart it looks
again from the first answer, 1,000 ids a wake, and reads only what has no row.
When it has read them all it logs `every answer kept before is read back`.

**Bounded:** about 6 MB for what home held, then a few MB a season for one
team. Its ceiling is 64 MiB (`storage::CEILINGS`); past it the owner is told
(`StorageTablePastCeiling`) and nothing is deleted.

### What a prune would let go

The owner wants the saved answers gone but for what their bites need
(2026-12-23, paulgsc/server#1668). **Nothing goes but by
a list the owner has seen and said yes to.** This prints
what would go and what would stay, and deletes nothing: it opens the database
read-only. On home:

```sh
docker exec file-host-server timeout 3600 nice -n 10 file_host --game-feed-prune-plan
```

It reads some 18 GB beside the server, so four things hold when it is run:

- **When:** no live game, no deploy, and not around 00:00 UTC, when Litestream
  takes its daily snapshot and holds the WAL back itself, nor in the hour after
  it, when the server measures its tables (docs/storage.md) and holds it back
  too.
- **Before it starts:** the container's memory, its file cache not counted, is
  under 3.5 of its 4 GB, and the WAL's log is under 16,000 pages (64 MB), by the
  command below. Home's clock is right (`date -u`) and was all week: what stays
  for being a week old is judged by it, and nothing shows one still ahead, or
  one that stood still while home was off and was then put right.
- **While it runs:** ask again by the same command, and stop it at 62,000 pages
  (256 MB). Its last part holds one snapshot, so the WAL can't start over until
  it ends; at some 500 MB (its default, `TruncatePageN`) Litestream may force a
  checkpoint and then copy the whole database, holding every write back
  meanwhile: for minutes on home, where the server's writes fail after 5 s.
- **Its end:** an hour at most, by the `timeout` above; past that it has given
  no list. To stop it sooner, on the host: `sudo pkill -f -- --game-feed-prune-plan`.
  Ctrl-C may leave it running in the container, and the name `file_host` is the
  live server's too. Stopping it is safe at any moment.

This prints how long the WAL's log is, in pages of 4 KB. The file's length
doesn't say it: Litestream starts the log over inside the file and lets the file
keep up to some 500 MB, so one large write leaves `hopium.db-wal`, and
`sqlite_wal_bytes`, long for good.

```sh
docker exec file-host-server od -An -tu4 -j16 -N4 /app/dbs/hopium.db-shm
```

Measured on 2026-12-24 on 18 GB of made-up answers with 168 bites, in a 4 GB
limit and beside about 1 MB/s of other writes: 4 minutes, 76 MB of memory of its
own, a snapshot held for the last 12 seconds, the WAL at 13 MB at most, and no
write waiting over 0.03 s. Checking each answer for what is not read made it 5.3
minutes. Home's disk is slower: reading the bodies alone took it 5 to 22 minutes
in December 2026 (docs/storage.md).

It first reads every summary home holds, some minutes on home, against what is
kept of it (GF7): its row by this version of the reading, and each of its plays
as the play log told it by then. Then it reads each game's final, and each bite home has, its
match, and for one said with no game named all that placing it reads; once with
everything kept, and once with only what would stay. It exits 1 if
anything differs or is not kept yet, as while the read-back is part done, or if
home holds no bite at all: then they have not reached it, and what is around
them would go.

A run that holds ends with the list's **code**: the time the list is as of, and
a hash of every body that would go, of the version of the reading and of the
engine's. One that does not hold has none. A delete is of one list: it makes
this whole run again as of that time, and refuses unless that holds too and
gives the same code, since a bite may have come in between.

The rule is `reconcile::prune`'s, and whatever deletes must follow it whole:

- **Never touched:** every bite, recording, match and mapping, the play log,
  what each summary said, each fetch's row, every scoreboard, every season and
  every refusal. The scoreboards are 0.42 of the 18 GB home held on 2026-12-23;
  they place a bite said with no game named, and hold the weather.
- **Of the summaries kept with a 200, these stay:** the last 7
  days (`RECENT`), and every one stamped over an hour before one that came
  earlier, since home's clock was wrong as one of them came (one stamped far
  ahead keeps every answer after it, and the run says how many); each game's newest, and its newest when it last
  gained a play; every one that did not read, or that holds
  anything the reading did not take in the parts home reads (its header, status,
  teams, weather, drives and plays): a field not known or of another kind, a
  value the reading drops, a play with no id or told two ways, or a play told
  before that this answer is the first to leave out, or to list again. `nfl_feed::unread` lists
  what is left on purpose, and what it does not know keeps the answer, since it
  is kept nowhere else and a later reading may take it. The run says each such
  thing, how many answers hold it and one of them; everything within 5
  minutes (`AROUND`) of a bite that names a game or was placed in one, and the
  newest before that; every summary of a game with a bite and no whole final,
  or with a bite whose row does not read;
  and everything within 8 hours (`POST_GRACE`) of a bite said with no game
  named, a recording with no bite row, or a bite row with no recording, by the
  phone's clock and by home's; one of those whose time does not read keeps
  everything.
- **What is lost for good:** whatever else a summary said at any other moment.
  By name: ESPN's words for the status (a delay, halftime, and of a live one
  `displayPeriod`, `statusPrimary` and `statusSecondary`), the score apart from
  each play's, how many points a play was worth, a penalty's or a review's
  details, who took part in a play, where each play left the ball (its side and
  the yards to go too, just after a kickoff or a score), which drive it was in,
  each drive's team and result, the box score, the leaders, the odds and the win
  probability as they stood then. ESPN still serves the final ones.
  What a reader takes of one is kept (GF7), so a bite that reaches home
  more than 7 days late is matched as if nothing had gone. The replay (GF3)
  goes: the play log can no longer be rebuilt
  from its answers, so a play field read later could be filled in only from
  each final, and a field of the moment never.

### The prune

```sh
docker exec file-host-server nice -n 10 file_host --game-feed-prune "<the list's code>"
```

It deletes for good, and only that list. In order, it:

1. refuses unless a scoreboard of the last 36 hours, of the week it is now,
   lists a game, and each it lists is final, starts more than two hours from
   now, or is still not called begun 8 hours after its kickoff
   (`pass::POST_GRACE`); and no answer of the last half hour says a game is on;
2. makes the whole run above again as of the list's time, and refuses unless it
   holds and gives the same code;
3. lets the bodies go, a transaction at a time (`BATCH`): 50 MB, or half a
   second of holding the write lock, whichever comes first, then a rest of a
   quarter of a second, so the server's own writes go between. It reads a
   transaction's bodies before it takes the lock. After each it says on stderr
   how much has gone. It stops before the next one if a bite, a recording or a
   match came or went since the list was made, if a game now is in play or
   starts within two hours or no scoreboard says, as in 1, or if nobody can be
   told. A body fetched again
   since stays;
4. reads every game and bite again, over the answers there were when the list
   was made. It exits 0 only if it got to the end of the list, where only a body
   fetched again stays, and all of them read as before. When a bite, a recording
   or a match came or went meanwhile it can't compare them, nor can a new list,
   which no longer holds what went: it says so and exits 1.

Run it as the dry run above is run: when, what is true before it starts and what
to watch are the same. And not on a day with a game ESPN moved out of its week,
since the week's scoreboard doesn't list it: only the feed's own answers would
tell, once it is on and followed. It reads the bodies again to check them, then
once more as they go, so it can take twice as long or more. Give it no time
limit. Run it in `tmux` on the host, and one at a time: losing the terminal may
leave it running unseen in the container, and a second run's numbers would
mislead. Open `tmux` first and type the command in it: started with the command
on its own line, `tmux` too would be stopped by the line below, and the prune's
last words lost with it. To stop it, on the host, with the space before the
closing quote: `sudo pkill -f -- '--game-feed-prune '`. A batch part way is
undone and the database is left whole, but what went before stays gone: the last
line says how much, but for a batch at most, and the dry run then shows what is
left.

**Look at the backups first,** since they are the only way back. None of
`DatabaseBackupStale`, `DatabaseBackupUnknown`, `DatabaseCopyStale` and
`DatabaseCopyMissing` is firing, and the second copy was proven (STORAGE's last
row) after the first 00:00 UTC since Litestream last started on 0.5.21 or later:
before that version a restart could leave rows out of the backup, and only a
daily snapshot taken since is sure to be whole (paulgsc/server#1693).

Until the backups let go of their last copy from before the prune, about 2 days
for Litestream's and at least about as long for the second copy's on the other
disk (docs/database-copy.md), the bodies could be copied back by hand from a restore
made beside the database. **Nobody has tried that.**

Stopped part way, what is left is a list of its own, with a code of its own. The
file keeps its size: the room is free inside it, and new answers use it first.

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
summary kept for the game by `as_of`. Nothing new is fetched for it, and it
is kept in the summary's own row (GF7).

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
    a bite finishes across passes. The day bites decided in a pass (GWB22,
    below) take the slots the games left, so games and day bites together
    are at most `BATCH`; a day bite still waiting takes none. `BATCH` is
    policy, not env.
  - **R2: which games need a match is read through indexes, never by
    redoing work per bite.** A match records the play-log row it was made
    against (`bite_match.log_row`, for an `unmatched` one), and a game is
    listed again only once its log passes that row: an integer compare on
    `bite_match_by_bite` and `game_feed_play_by_game`. The listing reads every
    game bite once per process start, and after that only what changed
    (#1370, `reconcile::listing`). The rule a bite is listed by (no match;
    a mapping at or after its newest match; a newest match under an older
    `ENGINE_VERSION`; a newest match `unmatched` below its game's newest
    log row) is one SQL text, `bite_match`'s `query_scalar_with_rule!`,
    which every read that applies it expands, so they cannot drift. A day
    bite placed in a game (GWB22) is listed under it by the same parts with
    the game its `placed_in` (`query_scalar_with_placed_rule!`, read by
    `bite_match_by_placed_game`); one not yet placed is the day listing's
    (`query_with_day_rule!`), read whole once per start and past the same
    watermarks after.
    - **A calendar edited mid-season** (GWB22): the newest readable board's
      calendar wins for every bite not yet decided, and a bite already
      decided stays decided, short of an `ENGINE_VERSION` bump. Accepted
      (#1388): ESPN moves a week's dates rarely, and re-deciding on every
      edit would make a decision depend on when home looked.
    - **What is held, and why in memory.** The watermarks and the pending
      set live in the worker's `reconcile::Done`, not in a table: a restart
      loses them by design, and the first pass rebuilds them.
    - **First pass.** A fresh worker takes its marks (below), then reads
      every game bite by the rule in one read
      (`bite_match::games_to_match`), the cost of one pass before #1370,
      once per start, and from its next pass reads past the marks. The
      engine-version test is needed only there: the version changes only
      with a new build, so only across a restart. Every game that read
      finds is pending at once, so a restart delays nothing past its first
      pass: every level is whole in it. R1 still bounds what a pass
      reconciles, so games past `BATCH` are reconciled over the passes
      after, as before; until then the bites that do not read of each such
      game are read once per process and counted (`Done::carried`), so the
      `unreadable` level is whole in the first pass too.
    - **Watermarks.** Each pass first takes the newest `game_bite` rowid,
      `bite_mapping.mapping_id` and `game_feed_play.row_id`, then reads the
      rows past the last pass's marks and at or below its own, each a range
      read on the key, so a row committed mid-pass is read the next pass. A
      new bite lists its game (it has no match); a new mapping lists its
      bite's game; a game whose log gained rows is listed if one of its
      bites, read by `voice_note_by_ref`, needs a match by the rule.
      `bite_mapping` and `game_feed_play` are `AUTOINCREMENT`, so an id is
      never given twice. `game_bite` has only a rowid, which is given again
      once the newest bites are deleted (they leave with their account), so
      the mark keeps the newest bite's key too, and when that bite is gone
      the next pass reads every bite again, as a first pass does. For the
      same reason `bite_match::BiteState` (R3) holds a game's newest bite's
      key, not only its rowid.
    - **Pending.** A listed game stays in a pending set until a pass
      reconciles it, finds it already reconciled at its `State` (R3), or,
      holding no final, finds no bite of it needing a match. A game carried
      past `BATCH` (R1), or whose reconcile failed, stays, so the listing
      never drops one. While a pending game holds no final, each pass counts
      its bites with no match row past `OVERDUE` (#1347). A final game with
      a bite that does not read stays pending (that bite never gets a match
      row), and its count stays in `Done` while it does (#1348).
    - **Cost.** After the first pass, a pass in which nothing changed and
      no pending game waits on its final reads no bite to list
      (`Pass::listing_reads`). The per-bite `State` read (R3) is made only
      for a game the pass reconciles, at most `BATCH`, and for one already
      reconciled whose state is compared; a game carried past `BATCH` costs
      its unreadable count once per process, not a read each pass.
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

paulgsc/some-ui#3721, placed by paulgsc/server#1388 (`reconcile::place`).
The phone can take a bite before it knows the game (no live connection, no
game picked). Call C1847 shipped such a bite unplaced; #1388 places it by
ESPN's league calendar, the design agreed on the issue (2026-12-07), after
four review rounds of inferring weeks from neighbouring scoreboards (C1823,
C1845, C1846) each found the guess wrong at a week's edge.

- **Intake** (`voice_repo::describe`, `PUT /voice-notes/:id?of=game`). A
  game note's `ref` is ESPN's event id (one or more ASCII digits) or
  `day:YYYY-MM-DD` with a real calendar date (`voice_repo::day_of`);
  anything else is a 422 naming `ref`. A day bite may say `tz`, the phone's
  UTC offset in east-positive whole minutes (`-getTimezoneOffset()`), -840
  to 840, kept as `game_bite.tz_minutes`
  (`20261207000400_add_tz_to_game_bite`) and part of what a replay must
  match; a missing one is accepted. `tz` on any other note, a bite said
  with a game's id included, is a 422 naming `tz`. An offset is coarse
  location (docs/identity.md). Neither the day nor the offset is read to
  place it: only when it was said, on home's clock.
- **Its week is a lookup.** Every scoreboard carries `leagues[0].calendar`
  (`nfl_feed::scoreboard::Calendar`): each season type's weeks with their
  start and end, contiguous (ESPN writes an end as its last minute, so a
  week runs to the next one's start). The bite's week W is the entry with
  start ≤ t < end, t its start on home's clock, in the calendar of the
  newest readable board (one per season; an older season's is read from the
  newest readable board before that calendar starts). t in the Off Season,
  or between two seasons' calendars, is decided at once: `no_game_in_play`.
  t past the newest calendar, or before every one with none older kept,
  waits: home has not seen the calendar that holds it.
- **Its candidates.** W's games come from W's newest readable board,
  found by walking back over the scoreboards kept in W's fetch window
  (W's span widened by `place::ROLL`, two days, either side, since ESPN
  rolls on its own schedule), each one seek of
  `game_feed_response_scoreboard_by_time`; a board that does not read, or
  is of another week, is passed over. The week before's games, from its own
  newest readable board, are candidates too: that covers a game postponed
  past ESPN's roll (2020's BAL–PIT), whose new kickoff the week before's
  board gives. A candidate kicked off by t, less than
  `game_feed::pass::POST_GRACE` (8 h) before it, and is not called off
  (`post`, with `completed` false) by the board listing it. A game whose
  kickoff does not read holds the bite.
- **When it decides:** once now ≥ t + `POST_GRACE`, a readable board of W
  is held, and every candidate holds a whole final (`whole_final`). A
  game's end is its last play's wallclock plus `reconcile::WINDOW`, so it
  was in play at t when kickoff ≤ t ≤ end. Then: no game in play,
  `no_game_in_play`; one, placed in it; more, placed in the one with a team
  `game-teams` names if exactly one has (with no team named, every game is
  followed and none is told apart), otherwise `several_in_play`. Never a
  guess. Latency: minutes after the last candidate's final, at least
  `POST_GRACE` after t.
- **Final until an engine bump.** The decision is a `bite_match` row:
  placed, `placed_in` its game and matched there exactly as that game's
  bites are (`game_at`: when no board kept by its time lists the game, as
  for one postponed past the roll, its teams and kickoff come from its
  summary); unplaced, `unmatched` (or `no-scenario` for a bite said first
  that nothing mapped) with its `reason`. A later setting, board or final
  changes nothing. A mapping only renames an unplaced bite, its reason
  kept; a placed one is a bite of its game, so a mapping, or its game's log
  growing past its `unmatched` row, matches it again there (R2), still
  `placed_in` it. An `ENGINE_VERSION` bump places every day bite again.
- **Waits cost nothing while nothing changes** (R1, R3). A waiting bite is
  held in the worker's memory (`place::Days`) under its basis: its lookup,
  whether a board of W is held, whether the grace has passed, whether
  `game-teams` read, and each candidate's kickoff and end (or that it is
  open, and whether home fetched it). Never a response id: a board kept
  every ten minutes that says the same changes nothing. A pass that finds a
  bite's basis unchanged does no work for it and takes no `BATCH` slot.
  The reads that make a basis are per week, not per bite: each board in a
  window is read once per process (a later pass reads only the boards kept
  since), a whole final's end once, and an open candidate's final once a
  pass. Every walk over boards, the calendars' included, takes from one
  budget of `place::READS` (200) boards a pass and resumes where it stopped;
  a bite whose reading was cut short is left for the next pass
  (`days_carried`), never decided or counted on half of it. Once overdue, a
  waiting bite is read again by its key each pass, so one deleted while it
  waited is let go rather than counted for good, as a game waiting on its
  final reads its bites each pass; one deleted while not overdue is let go
  at the next restart. A day bite whose row does not read is held by key and
  read again each pass, one read each, so one deleted or mended leaves the
  `unreadable` level; such bites are rare (the table's CHECKs allow only
  names the build reads). A pass whose placing fails on storage keeps the
  day bites' levels as the last whole one left them.
- **Counted while it waits** (#1347): past `reconcile::OVERDUE` (a day), as
  `bite-matched/never_fetched` when it waits on a calendar or a week home
  never kept a readable board of (once `ROLL` past the week's start, so a
  late roll is not an alarm), a kickoff that does not read, or games
  home never fetched; `no_final` when it waits on a game home fetched. The
  grace and an unread `game-teams` are never counted (the feed says an
  unread setting itself). A day bite whose row does not read is
  `unreadable`. A waiting bite deleted is let go when it would be counted.
- **The listing** (R2): every day bite due is read once per process start
  (`bite_match::day_bites_to_place`, one range of `voice_note_by_ref`),
  then the new bites and mappings past the watermarks name the day bites
  among them, each read by its key. A day is never read as a game's id: the
  game listing's reads leave `day:` refs out.
- **On the wire** (`voice_repo::about`, `GET /voice-notes/takes`), as agreed
  with the UI session. `about.placedFrom` is the `day:` ref of every day
  bite, null for a bite said with a game's id. A day bite not yet decided
  reads `about.game` as its `ref` as stored (`day:2026-12-07`), its key
  `game:day:2026-12-07`, `about.label` null and `about.match` null. Unplaced,
  `about.match.method` is `unplaced` with `about.match.reason`
  (`no_game_in_play` or `several_in_play`). Placed, it is read as its
  game's, under `?about=game:<id>`. `GET /games/:id/moments` is unchanged.
