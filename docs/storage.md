# Storage: what home keeps, and how fast it grows

STORAGE1 (#542), under `[EPIC][STORAGE]` (#541). Home's database only ever
grows: most of what it keeps is append-only, `auto_vacuum` is off, and the
phone, the Jobs mailbox, voice notes and the game feed all end up there. This
measures that growth cheaply. It is an anomaly detector, not a capacity plan:
it says where an expensive question is worth asking.

| Where | What |
|---|---|
| `migrations/20261029000100_create_storage_sample.up.sql` | `storage_sample`, append-only: one row set per UTC day. |
| `crates/db/storage` (`storage_repo`) | The reads (`footprint`, `btrees`, `btree_bytes`), the day's write (`record`) and the windows (`figures`). |
| `apps/servers/file_host/src/storage.rs` | The hourly check and its pass; the 10 s sweep's sizes. |
| `apps/servers/file_host/src/metrics/storage.rs` | Every gauge below. |
| `infra/grafana/dashboards/storage.jsonnet` | The STORAGE row (`lib/storage-panels.libsonnet`). |

## What counts as "what home keeps"

The one SQLite file `file_host` opens (`DATABASE_URL`; on home
`/app/dbs/hopium.db`), measured four ways:

- **Each table and each index, by name** (`kind` `table` or `index`): every
  page its b-tree owns, interior, leaf and overflow pages alike, read from
  SQLite's `dbstat` table. A page's unused space counts toward its b-tree,
  because the file holds it. The schema table's own b-tree is
  `sqlite_schema`. These plus the free pages are the whole file, and
  `storage_repo`'s `dbstat_is_in_this_build` test checks that they add up. So
  the largest is not read: its bytes are the file's less the free pages and
  every other b-tree (SZ2, below).
- **The database** (`kind` `database`): `page_count × page_size`, the file's
  length. Growth and runway are read from this.
- **The WAL** (`kind` `wal`): the `-wal` file's length when the sample is
  taken, 0 if there is none. Kept apart: it is no growth of what home keeps, and
  counted as such would add noise to the rate. It says the most the log has held,
  not how long the log is now: on home Litestream starts the log over and lets the file
  keep up to some 500 MB, so `db::WAL_SIZE_LIMIT_BYTES` (64 MiB, STORAGE2 #543)
  seldom shortens it.
- **Free disk** (`kind` `disk_free`): bytes an unprivileged writer can still
  use on the database's filesystem (`statvfs`: `f_bavail × f_frsize`).

Not counted here: the other volumes on the same disk (the Whisper
models), Docker images, and the VPS-fit verdict, which belong to
#154; the Jobs mailbox's D1 store (some-ui#2204); the phone's own store. Free
disk is the one figure those can move, so a model download shows up as a drop
in free disk and a shorter runway, while the database's own rows stay the same.

## The cadence, and why

- **Every 10 s, O(1)** (`metrics::periodic`): `sqlite_db_bytes`,
  `sqlite_freelist_bytes` and `sqlite_wal_bytes`. Three reads of the file's
  header (`page_count`, `page_size`, `freelist_count`, about 0.15 ms) and
  one `stat` of the WAL. A tick that waits more than a second for a pooled
  connection skips, and the gauges keep their last values.
- **Once per UTC day, checked every hour** (`storage::spawn`). The first check
  runs at start, then one runs every hour. Each check reads one row: is today
  held? If it is, the check stops there. If not, it samples, unless this run
  of the server already ran out of time on today ("The budget", below). So a restart never samples a day twice (the primary key `(day, kind, name)` and the
  in-transaction check in `storage_repo::record` refuse it anyway), and a host
  that was down at any given hour still samples that day. Daily, because the
  windows are measured in days, and about 280 rows a day (some 10 MB a year)
  keeps all of the history. Hourly at most, because the issue says so: a
  sample reads every page of every b-tree but the largest.
- **The windows, every hour** (`storage::refresh_figures`). As it starts, and
  after each check, the server reads the newest set and the oldest set inside
  each window, so a restart republishes the figures within seconds, without
  sampling again and without waiting for its first check, which may take
  longer than the 15 minutes the alerts on them bridge. That is three range
  reads on the primary key, whatever the length of the history.

## A table's ceiling

"Nothing should ever be allowed to be unbounded" (the owner, 2026-12-23,
paulgsc/server#1668). A change that makes a table states the most it is meant
to hold, in `storage::CEILINGS`, exported as `storage_table_ceiling_bytes`.
Past it, by the day's sample, `StorageTablePastCeiling` tells the owner in
Slack: for about an hour when it is past and none was told in the week
before, then for an hour each Monday while it is, never all along, so it leaves Slack's red for what is broken
(SR1). One that passes within a week of another being told is told on the next
Monday home is on for at that hour, or once the week is up. **It deletes nothing:** a table outgrowing what was expected of
it is a question for the owner. Four tables have a ceiling so far, `game_feed_state`,
`session_note` and `session_deletion` (64 MiB each) and `phone_running` (1 MiB); the
rest are the epic's.

## What the daily pass costs (RE7)

RE7: idle maintenance has its own budget. A pass reads every page of every
b-tree but the largest, so its cost scales with what the rest hold.

**The largest b-tree is never read** (SZ2). Every page of the file belongs to
one b-tree or is free, so the largest one's bytes are what the others leave:
the file's length, less the free pages, less every b-tree read. The largest is
the newest set's (`storage_repo::largest_btree`); with no set held yet, all of
them are read. On home that is `game_feed_body`: on 2026-12-12 it held
11.0 GiB, the next eleven together about 40 MiB and every other under 1 MiB,
and it was 99.7% of the week's growth. The figure is right to the page but for
two things: what another b-tree gains or frees while the pass runs is off
here by as much, and past 1 GiB it counts the one page SQLite leaves unused
for its locks.

If the largest changes name (a migration that renames it), or another table
becomes the slow one before a day is stored, the pass reads a giant again and
every day runs out of time, since only a stored set says which is largest.
`storage_sample_failing` says so, and the cost is one pass a day that runs to
the deadline and at most one b-tree past it (SZ1), never one an hour. A
migration that renames the largest table changes this rule with it.

Which one was worked out rather than read is not in the set: it is the
largest of the set before, and a pass that works one out logs its name at
`info`.

**Measured.** The epic's recon (#541) measured `dbstat` at about 356 ms per GB,
warm, and a release build on 2026-10-29 at 270 to 340 ms for a 1.09 GB file.
Cold, on home's NTFS drive, it is far slower: 5 to 22 minutes for
`game_feed_body` alone in December 2026, which is what outgrew the deadline
(#1665). The rest is not timed on home yet. Its pages lie scattered between
the feed's bodies, so a cold read may cost a seek a page, far slower for each
byte than the bodies; what is known is that all of it and 11 GiB of bodies
were read inside 5 minutes on 2026-12-12.
`storage_sample_last_pass_duration_seconds` says what it takes. The 10 s
header read took about 0.15 ms.

**The budget:**

- **At most one sample per UTC day, and a pass out of time ends its day**
  (SZ1), in one run of the server. A check that finds the day held reads one
  row. A pass past its deadline would only run past it again, so no later
  check of that UTC day reads: the day stays unsampled, and
  `storage_sample_failing` stays 1 until a day is sampled. Any other failure
  (storage, the filesystem) may clear on its own, and the next hour tries
  again. The day is kept in memory, so each restart may try once more.
  Before #1665 a failed pass was tried again every hour. From 2026-12-13,
  when `game_feed_body` alone outlasted the deadline, home read that whole
  table every hour (11 GiB, then 16 by the 23rd), for 5 to 22 minutes, and
  kept nothing.
- **One b-tree per step.** Each step takes a connection from the pool and
  gives it back, and yields to the runtime between steps. The pass never
  holds more than one of the pool's five connections, and it never holds one
  across steps. It only reads, so in WAL mode it never blocks a writer. While
  a step runs, its snapshot holds the WAL's checkpoint back.
- **A deadline, `storage::PASS_DEADLINE` (5 minutes).** It is checked between
  steps, the waker's pattern, and once more before the write: a pass past it
  stops, writes nothing, and sets `storage_sample_failing` to 1. A step that
  started in time can run past the deadline by its own read time, which is at
  most the second largest b-tree's; the pass then writes nothing. The STORAGE
  row draws the last pass against the deadline, so a pass nearing its bound
  shows there before it fails.
- **It fails nothing else.** A failed check, whether storage, filesystem or
  deadline, is logged at `error`, counted, and left. Shutdown stops it between
  steps or before the write, and then nothing is written.

A day's set is not one snapshot. Each b-tree is read in its own, and a set
is taken within one pass's seconds. For a daily growth figure, that is close
enough.

## How the figures reach Grafana

Grafana has only the Prometheus datasource, and Prometheus keeps 32 days.
A 90-day window can't be read from it, so the server reads the windows from
`storage_sample` and exports the results. The panels only divide. There is no
SQLite datasource (the epic decided against one).

- **A window of N days** runs from the oldest set inside it (`day ≥ newest −
  N days`) to the newest set. The rate is the database's change over that
  span, per day. Until the history covers the window, the span is shorter
  than N. `storage_growth_span_days` says how long it is, and while the
  window reaches no earlier day there is no rate.
- **Each table's growth** is its change over the 7-day window. A b-tree that
  is new inside the window grew by all it holds. The share panel divides
  each b-tree's growth by the total, counting a shrink as 0.
- **Runway** is free disk ÷ the 7-day rate: a straight line. It is −1
  ("not growing") when the file did not grow over the week.
- **A figure with no value is NaN**, which the panels show as "no data", not
  0: a rate and each table's growth while the window reaches no earlier day
  (one day held, or the host down for longer than the window), the runway
  while there is no rate. It is set to NaN, never left alone, so a figure
  that stops being known does not keep its last value.
- **A sample over 50 hours old is not drawn** (SZ3). One missed day leaves the
  last sample about 49 hours old at most while home is up, so an older one means
  a second day unmeasured, or a machine that slept. The panels ask it of
  Prometheus (`lib/daily-sample.libsonnet`), so table sizes, growth, history,
  runway and daily free disk say "no data" however the measuring stopped, in
  place of old numbers that read as today's (#1665), and a STORAGE panel that
  draws one without asking fails the dashboards' build. The gauges themselves
  keep the last set's values.

| Series | Set by | Says |
|---|---|---|
| `sqlite_db_bytes` | 10 s sweep | The file's length now. |
| `sqlite_freelist_bytes` | 10 s sweep | Pages the file holds and no b-tree uses. |
| `sqlite_wal_bytes` | 10 s sweep | The `-wal` file's length now: the most the log has held, not how long the log is now. |
| `storage_sample_bytes{kind,name}` | hourly | Every row of the newest set. |
| `storage_table_growth_7d_bytes{kind,name}` | hourly | Each table's and index's change over the 7-day window; NaN while the span is 0. |
| `storage_growth_bytes_per_day{window}` | hourly | The database's rate over `7d` and `90d`; NaN while the span is 0. |
| `storage_growth_span_days{window}` | hourly | The days each window covers so far. |
| `storage_runway_days` | hourly | Free disk ÷ the 7-day rate; −1 not growing; NaN with no rate. |
| `storage_table_ceiling_bytes{kind,name}` | once | The most a table is meant to hold. |
| `storage_sample_timestamp_seconds` | hourly | When the newest set was taken. |
| `storage_sample_failing` | hourly | 1 if the last check failed, or today's pass already ran out of time. |
| `storage_sample_last_pass_duration_seconds` | each pass | How long the last pass that measured took. |
| `storage_sample_pass_deadline_seconds` | once | `PASS_DEADLINE`. |

Labels are a kind and a table's or index's name. The schema bounds them
(about 280), and they are never anything a person wrote. A table dropped by a
migration keeps its last series until the restart that deploys the migration.

## `dbstat` in this build

`dbstat` is an SQLite virtual table that exists only when SQLite is compiled
with `SQLITE_ENABLE_DBSTAT_VTAB`. sqlx's `sqlite` feature builds
`libsqlite3-sys` (0.40.0) with its bundled SQLite, and that crate's
`build.rs` sets the flag. The release image builds from the same lockfile,
so it links the same SQLite. This was verified on this build by
`storage_repo`'s `dbstat_is_in_this_build` test, which also checks that the
b-trees plus the free pages make up the whole file.

No fallback is built. If a later build lacks `dbstat`, that test fails first.
On home, the pass would then fail with `no such table: dbstat` and FAILING
would read 1; it would not write partial numbers. The fallback the issue names
would replace the per-table rows: `SUM(size)` on the tables that record a
size (`voice_note`, the mailbox tables), `SUM(length(body))` on
`game_feed_body` (the game feed keeps each body once, so `game_feed_response`'s
`size` counts a body once per fetch, not the bytes held), plus the database's
bytes.

## Which SQLite files are opened

**Invariant: every SQLite file a binary here opens was written by this
deployment.** That covers file_host's `DATABASE_URL` and its `-wal`, the
copy `crate::migrate` writes with `VACUUM INTO` under `make dev` and reopens
read-only to verify, and the `DATABASE_URL` an operator binary is pointed
at. All of it lives under home's storage, which only file_host, Litestream
(`infra/compose/litestream.yml`, which reads the database and its `-wal`,
checkpoints it, and writes its replica to `${STORAGE}/litestream`) and the
owner write. Restoring a backup is a manual owner step (README, "Deploying
to home"), and a database restored from the replica is written by this
deployment's Litestream from its own replica. No
path opens a database or `-wal` that a client, an upload or another host
supplied.

This invariant carried `deny.toml`'s ignore of RUSTSEC-2026-0459 (#764) until
the bundled SQLite passed 3.54.0 (#1744), so no advisory rests on it now. It
stays the rule: a crafted database reaches far more of SQLite than one it
wrote, so a change that opens one someone else supplied, such as an import of
a client's file or an uploaded backup, is raised first.

## Checkpoints, and who makes them

Two processes checkpoint home's database: Litestream, which starts the log
over itself, and file_host, through SQLite's automatic checkpoints. Below
SQLite 3.51.3 that could corrupt it: a checkpoint that starts just as another
connection starts the log over can make a later one skip part of a
transaction ([SQLite's "WAL-Reset Bug"](https://sqlite.org/wal.html), #1744).
Both sides have the fix now: file_host builds 3.54.1 (`storage_repo`'s
`this_sqlite_has_the_fix_for_the_wal_reset_bug` holds it to 3.51.3 or later),
and Litestream 0.5.21's binary carries 3.53.0. SQLite does not say whether one
fixed side is enough, so a move of either keeps both at 3.51.3 or later. That
includes any other program that writes `hopium.db`.

**Still add no checkpoint of our own while Litestream runs.** The reason left
is not corruption. Litestream holds a read lock so that others do not start
the log over, and one that gets in between
[makes it miss writes and take a whole new snapshot](https://litestream.io/tips/),
which is the size of the database again.

## Deliberately not measured

- **No per-request byte accounting.** Bytes per unit of work come from
  dividing a table's growth by the counters that already exist
  (`game_feed_fetches_total`, `mailbox_poll_items_archived_total`, voice-note
  `PUT`s in `http_requests_total`, `transcribe_attempts_total`), not from
  measuring each write.
- **No forecast beyond the straight-line runway.** No fitted curve, no
  seasonality, no second derivative. The 7-day rate against the 90-day rate
  is the only "is this new" signal.
- **Two alerts, and none reads a rate or the runway.** `StorageSampleStale`
  (`infra/prometheus/rules/home.yml`) tells the owner in Slack once the newest
  sample has been over 50 hours old for an hour. `StorageTablePastCeiling` tells
  of a table past the most it was meant to hold ("A table's ceiling", above).
- **No budget shares per table or family.** The epic decided against them.
  STORAGE3 states each family's growth model in the assurance ledger (RE9),
  and these samples are its `measured` evidence.
- **No per-subject sizes.** `storage_sample` is nobody's record
  (`docs/identity.md` invariant 1 classifies it as not subject-scoped).
- **Nothing outside the database file**, other than free disk (above).
