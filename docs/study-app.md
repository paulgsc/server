# The study app on home

What home serves the study app (paulgsc/some-ui's `apps/www` and the phone) and the decisions
behind it. These sections lived in `docs/study-nudge.md` until the web study nudge retired
(the owner, 2026-12-05: "Phone only, retire presence and the web nudge"; paulgsc/some-ui#3690,
#3691), and were moved here with what only the nudge did taken out; that doc now says only what
the nudge was and why it went.

## The HTTP surface

### Outcomes

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/outcomes` | How one activity block of a session went — `{ sessionId, blockIndex, activityId, startedAt, endedAt, plannedMs, elapsedMs, outcome, score? }` (#287) |

An applet that just graded someone says so here. The block is written to
`activity_outcome` (one row per block; see its migration for the grain). Until
the web study nudge retired, a poor score also derived a signal folded into the
nudge's charge; nothing is derived now.

Replays are safe: `(sessionId, blockIndex)` is the key, and only the first
report of a block writes a row. An identical retry
answers `replayed: true`; a contradictory one is a `409`. Invalid input — a
block index outside the session, the wrong activity for that block, more
elapsed time than the whole session, a score outside `[0, 1]` or on a block
that did not complete — is a `422` naming the field, never clamped. Another
subject's session is a `404`.

`score` is optional and `null` means *not assessed*, which is not the same as
scoring zero. Send it only for an assessment of the block as a whole — a
LeetType round's single selection is not one (#329): it would make a wrong tap
raise a notification.

### Curriculum

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/curriculum/manifest` | `{ version, topiks: TopikMetadata[] }` — the manifest `@some-ui/topik` reads, from the `curriculum` table (#276): `topik`'s lessons, or `?activity=<id>`'s |
| `GET` | `/curriculum/:key` | One lesson file, verbatim, or a JSON `404` |
| `GET` | `/curriculum/operator/lessons` | Every lesson's manifest entry plus `activityId`, `publishedAt`, `version`, `contentHash` and `retiredAt`, retired lessons included — the operator's view |
| `PUT` | `/curriculum/operator/lessons/:key` | Write one lesson, `{ activityId, metadata: TopikMetadata, body }`; answers `{ change, lesson }` |
| `POST` | `/curriculum/operator/lessons/:key/retire` | Take a lesson out of the manifest, without deleting it |
| `POST` | `/curriculum/operator/lessons/:key/restore` | Put it back |

The same two files `apps/www` fetches from `/topiks/` today, with the one
difference the route exists for: a lesson that does not exist is a real `404`
with an error body, where a static server behind `try_files … /index.html`
answers `200` with a page. An empty corpus is a valid, empty manifest at `200`.
Both answer `If-None-Match` with `304`: a lesson's `ETag` is its `content_hash`
(#274), and the manifest's is `content_hash` over its listing — which is also
its `version` — so one notion of "changed" serves the importer, the cache, and
#277. The manifest is bounded (`MANIFEST_CEILING`) and refused, never
truncated, above it. A lesson keyed `manifest` would be shadowed by the listing
route; the importer's corpus has none, and the write route refuses one. No key
may end in `.json` either: that is the client's file suffix, which the read
route strips, and a `foo.json` beside `foo` would answer the request for `foo`.

**The manifest is the operator's weekly batch** (canon Cor. 8.3 in
`paulgsc/some-ui`): it lists only lessons that are not **retired**
(`curriculum.retired_at`). Retiring unlists a lesson without deleting it, since a
learner's resume point or survey may still name it, so `GET /curriculum/:key`
keeps serving it. Retiring and restoring move no version.

The operator routes are what the LAN lesson CRM in `paulgsc/some-ui` calls. A
write goes through the same `CurriculumRepository::upsert` as the importer, so
`change` is one of `inserted`, `contentChanged`, `metadataChanged` and
`unchanged` with the same meanings, and the body is stored byte for byte. The
server checks only what it depends on: a plain key (URL-unreserved characters,
no `.json` suffix) that no static route shadows,
`metadata.key` equal to it, a non-empty `activityId`, and a `body` that is JSON
within `LESSON_BYTES_CEILING` (1 MiB). Each is a `422` naming the field. What a
lesson *is* stays the client's to check (`intakeLesson`). Adding or restoring a
lesson past `MANIFEST_CEILING` listed is a `400`, so the manifest never starts
refusing because of a write. The listing is bounded by
`OPERATOR_LISTING_CEILING` and refused, never truncated, over it. These routes
change what everyone is served, so they answer only a subject listed in
`OPERATOR_SUBJECTS` (see the trust model below).

### LeetType rounds

**No route serves them** (paulgsc/some-ui#2032, the owner's decision of
2026-10-30, retired `GET /leetype/rounds*` and the operator's
`/leetype/operator/rounds*` with the round CRM and the phone's copy of the
rounds). **The tables and their rows stay**: `leetype_round`,
`leetype_round_witness` and `leetype_round_run` are authored content and its
recordings, and dropping them is a separate decision that needs a durable copy
first. What reaches them is offline: `import-leetype-rounds`,
`record-leetype-runs` and `dump-leetype-snapshot`.

LeetType's round corpus, moved off the client bundle (#324) the way lessons
were. A **round** is the object `@some-ui/leetype`'s `RoundSchema` describes: a
program, a constraint diff, a budget, a cost graph, and an option set of diffs,
each mapped (`μ`) to the `CW-P` proposition it witnesses, exactly one of them
admissible.

**Stored as a blob plus an edge table** (#325; the decision is recorded in
`20260929000100_create_leetype_round.up.sql`). `leetype_round.body` is the
round's JSON, verbatim: programs, graphs and hunks change shape with the
client, and this server never reasons about them. `leetype_round_witness` holds
one row per option — the round, the option's position, its proposition, and
whether it is the admissible one — so "which rounds witness `CW-P5`" is a range
read of `idx_leetype_round_witness_proposition`, not a read of every round. It
is derived from the body on every write, in the same transaction, and never
written on its own. The snapshot's manifest carries every listed round's
witnesses.

**What the server checks** (`leetype_round_repo::parse_round`, the only reading
of a body it does): a JSON object within `ROUND_BYTES_CEILING` (256 KiB), a
string `id` equal to the key, `algorithm.language` equal to `rust`, and a
`diffOptions` array of two to five members (five is the most a phone
presents, and it bounds each round's witness rows), each with a
`member.propositionId`
of the form `CW-P<n>` (1–999, no leading zero) and a boolean
`member.admissible`, exactly one of them true. The key is held to the same
URL-segment rule as a lesson key. The importer names the field each refusal is
for (`key`, `body`, `body.id`, `body.algorithm.language`, `body.diffOptions`,
`body.diffOptions[i].member.propositionId`, `…admissible`). Whether a
`CW-P` number is one the canon's register defines, and #324's whole-corpus
lints (distractor coverage, `0 < |C| ≤ |D|`), stay the client's corpus lint:
the register is the canon's, and a copy here would drift.

A round's content hash is SHA-256 over the body's exact bytes, as a lesson's
is. The listed rounds are bounded by `MANIFEST_CEILING` (1,000): the importer
refuses to list a round past it, and the snapshot refuses a manifest above it.
A round retired before the routes went stays retired, out of the manifest and
the snapshot, and nothing retires or restores one now. An import's `change` is
`inserted`, `contentChanged` or `unchanged` — there is no metadata outside the
body, so no `metadataChanged`.

**Runs are recorded, not executed on request** (#381, LTY-EXEC). Each round's
execution transcript — for `A` and each `A + d`, at the bounds of
`constraintDiff.before` and of `constraintDiff.after`, the client's
`RunResult` — is produced offline by `record-leetype-runs` (the one caller of
`leetype_runner`, which compiles the round's programs with its `harness` using
`rustc`), stored in `leetype_round_run` against the round's content hash, and
read for the current hash only, by `dump-leetype-snapshot`: an edited round has
no runs until it is recorded again. The server itself compiles
and executes nothing. `dump-leetype-snapshot` writes the listed rounds and
their runs as static files for the GitHub Pages build (#328). Nothing about a
run reaches the ledger or the sampler. The design, its limits and
the options rejected are in
[`apps/servers/file_host/docs/leetype-execution.md`](../apps/servers/file_host/docs/leetype-execution.md).

`import-leetype-rounds` is the one way a round is written. To import a
directory in `@some-ui/leetype`'s export layout (`manifest.json`,
`{ "rounds": ["<id>", …] }`, plus one `<id>.json` per round, as in
`crates/db/leetype_round/testdata/rounds/`), offline:

```sh
DATABASE_URL=sqlite:///path/to/file_host.db \
  cargo run -q --bin import-leetype-rounds -- path/to/corpus/rounds --dry-run
# then, if the report looks right, without --dry-run
# and then, on a machine with rustc, record the new versions' runs
DATABASE_URL=sqlite:///path/to/file_host.db cargo run -q --bin record-leetype-runs
```

It is idempotent in the same way as `import-curriculum`: unchanged bytes are
not written and do not move `published_at`, changed bytes are a version bump.
A missing, malformed or refused round fails alone and is named; the exit code
is `1` if anything failed, `2` if the run could not start. It never deletes,
retires or restores a round. `crates/db/leetype_round/testdata/rounds/` is five
rounds in that layout; `leetype_runner`'s `record_corpus` test and
`leetype_round_repo::snapshot`'s tests import it.

### Learner shelf

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/shelf/:activity` | `{ items: [{ key, contentHash, savedAt }], cap }` — this subject's kept items, oldest first, never a body (#387) |
| `GET` | `/shelf/:activity/:key` | One kept body, verbatim (`application/json`), or a JSON `404` |
| `PUT` | `/shelf/:activity/:key` | Keep the request body itself (raw JSON, not wrapped); answers `{ change, item }` |
| `DELETE` | `/shelf/:activity/:key` | Remove it; `204` whether or not it was kept |

Content a learner generated themselves, from a prompt the app hands them, and
**chose** to keep on the server so another device can replay it: TOPIK lessons
(#387) and LeetType rounds (`paulgsc/some-ui#1598`). `:activity` is `topik` or
`leetype`, and the two shelves never collide. The client keeps these in
`localStorage` and works with an empty shelf; this is a convenience copy, with
no backup or retention promise, and `DELETE` really deletes. The design, point
by point against #387, is recorded in
`20260929000200_create_learner_shelf.up.sql`.

**Per person, and nowhere near the corpus.** A subject route (see the trust
model below): `401` without a passkey session, `403` for a write from an
untrusted origin, and every read and write is the session subject's own.
Another subject's key is a `404`, the same answer as a key nobody kept, so
whether someone else kept something is not observable. The table is
`learner_shelf`, not `curriculum` or `leetype_round`: a kept lesson is never
served to anyone else, and a shelf write touches no other table
(`handlers::shelf`'s `a_shelf_write_touches_no_other_table`). Nothing but these
routes writes the table; there is no background sync.

**A shelf, not a library.** At most `SHELF_CAP` (20) items per subject per
activity, matching the client's `MAX_LOCAL_LESSONS`. A new key on a full shelf
is a `409` (`conflict`, "the shelf is full…"), never an eviction: the client
decides what to delete. Replacing a kept key is always allowed. The cap is a
condition of the insert itself, so concurrent writes cannot exceed it.

**Content only, never parsed.** A row is the body verbatim, its key, its
content hash (SHA-256 over the exact bytes, as for the corpus) and when it was
kept. The server checks only that the body is one JSON object or array, UTF-8,
within `SHELF_BODY_CEILING` (256 KiB); what a lesson or round *is* stays the
client's to check. A `PUT` of the bytes already kept is `unchanged` and moves
nothing, including `savedAt`; different bytes are `replaced`; a new key is
`kept`.

**Refusals.** A read aimed at something that cannot be on a shelf, an unknown
activity or a key that is not a plain key (the corpus's rule: URL-unreserved
characters, no `.json` suffix), is a `404`: nothing can be stored there. A
write (`PUT` or `DELETE`) aimed there is a `422` naming `activity` or `key`,
because a misspelt activity answered `204` would hide a client bug. A refused
body is a `422` on `body`. A body over the server's global request limit is
refused before any of this, with a `413`.

### Subject stats

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/subjects/me/stats` | Per-activity plays, completion and abandonment rates, mean assessed score, last play — plus `history` in the client's `RankingSignals.history` shape (#289) |

One row per activity the subject has an outcome for, from `activity_outcome`,
in one grouped query over `idx_activity_outcome_subject_activity` — bounded by
the catalogue (`outcome_repo::STATS_CEILING`), not by how much someone has
played. `history` is one `ActivityPlay { activityId, at }` per activity at its
most recent play (ms since the epoch); `activities[].plays` carries the count
the client's frequency axis would otherwise get by counting entries. Skipped
blocks are not plays, and a `null` score is excluded from the mean rather than
averaged in as zero.

### Sessions

One route per `SessionsRepository` method in
`apps/www/src/lib/tenant/sessions-repository/index.ts`, matched one-to-one so that the
client change is a swap rather than a rewrite:

| Client | Server |
|---|---|
| `list()` | `GET /sessions` |
| `get(id)` | `GET /sessions/:id` |
| `create(input)` | `POST /sessions` |
| `update(id, patch)` | `PATCH /sessions/:id` |
| `remove(id)` | `DELETE /sessions/:id` |
| `removeMany(ids)` | `DELETE /sessions` — `{ ids }` |
| `updateStatusMany(ids, s)` | `PATCH /sessions/status` — `{ ids, status }` |
| `duplicate(id)` | `POST /sessions/:id/duplicate` |

Two behaviours moved server-side with the data, because leaving them on the
client would let the two diverge silently:

- **Id generation.** `session-<uuid>`, as `generateId("session")` produced.
- **`totalDurationOf(scenes)`** — `max(start_time + duration)`. If the server
  stores `total_duration_ms` but lets the client compute it, a client that
  forgets stores a zero, and the session shows as "~1 min".

**`sessions` has an owner now.** #259 added `subject_id`, backfilled to
`SINGLETON_SUBJECT` for every row that existed before the migration, and
rebuilt `idx_sessions_status` as `(subject_id, status, updated_at DESC)` for
the per-subject scan #260 (SUB2) then added: every non-admin method on
`SessionRepository` (`list`, `get`, `upsert`, `delete`, `delete_many`,
`set_status_many`, `touched_between`) now takes a `subject_id` and is scoped
by it — `get` returns `None` for a foreign id rather than the row (an id is
not a capability), `delete`/`delete_many` treat a foreign id as a no-op, and
`upsert` refuses outright, as `SessionRepoError::SubjectMismatch`, to move an
existing row to a different subject. `insert_if_absent` (`POST /sessions`
with a client's own `id`) is the one exception to "an id is not a
capability": an id another subject holds is a `409`, which says the id is in
use. It can say nothing a caller did not already hold, because such an id is
`session-` and at least 16 more characters, which the phone mints fresh for
each copy (`session_repo::is_session_id`). The route layer does not extract a real
subject yet — `handlers/db/session.rs` passes `SINGLETON_SUBJECT` explicitly,
same as every other unauthenticated caller — that thread-through is #261
(SUB3), whose own acceptance criterion (`grep -rn "SINGLETON_SUBJECT"` outside
`subject.rs` finds nothing) is what retires those call sites.

### Activities

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/activities` | The full catalogue, bounded (`activity_repo::CATALOG_CEILING`) |
| `GET` | `/activities/:id` | One activity, or `404` |

Read-only. #271's own out-of-scope note is explicit: the catalogue is seeded
and migrated, not written through this surface, so there is no `POST
/activities`.

No `SubjectId` scoping either, unlike Sessions above: an activity is
catalogue-wide, not owned by whoever plays it — `activity_repo`'s own crate
doc makes the same point about per-subject state (played, dismissed) living
in a different table, not a column here.

**`ETag`, and the one thing it has to agree with #273 about.** Both routes
answer `If-None-Match` with `304` and no body. On `GET /activities` the tag
is `ActivityRepository::fingerprint()` — a hash over every row's `(id,
version)`, so a publish, an edit, or a removal all invalidate it, not just an
increasing `version` somewhere in the set. On `GET /activities/:id` the tag
is `id@version`, scoped to the one row that response actually returned,
rather than the whole-catalogue fingerprint — an unrelated activity's edit
should not invalidate a client's cached copy of this one. `fingerprint()` is
*not* what the retired study nudge's `CurriculumUpdated` producer (#273,
CAT5) read: a single hash says *that* the catalogue changed but not *which*
entry.

**The bound is a refusal, not a truncation.** `GET /activities` counts the
table before querying it; over `CATALOG_CEILING` rows and the whole request
is refused (`FileHostError::MaxRecordLimitExceeded`) rather than answered
with a silently short prefix. The same bounded-or-refused-never-silently-partial
invariant `#253` argues for elsewhere applies to this new surface too.

### Trust model, stated plainly

Three tiers, and every route above is in exactly one:

- **Subject routes** (outcomes, sessions, subject stats, the learner shelf)
  need a passkey session (`docs/identity.md`, "Passkey auth"). Without
  one they answer `401`; a state-changing request from an untrusted origin is a
  `403`. Each acts only for the session's subject, so one person cannot read
  another's sessions.
- **Operator routes** (`/curriculum/operator/*`) change what *everyone* is
  served. They need a session **whose subject is the owner's account** (the
  only one; `docs/identity.md`, "The owner's account"), or, with
  `OPERATOR_SUBJECTS` set, one listed there, and answer `403` to every other
  subject (`auth::operator`). A refused subject is logged by id at `info`:
  with `OPERATOR_SUBJECTS`, that log line is how an operator finds the id to
  list (in `deploy/<role>/file_host.sops.env`); the owner's box needs no id.
- **Public routes** carry no authentication beyond the CORS origin allowlist.
  The corpus reads (`/activities`, `/curriculum/manifest`, `/curriculum/:key`)
  serve the same thing to everyone and hold nothing about whoever asks.
  Also public in this sense, and **not corpus**: `tabs`, `mood_events`,
  `POST /now-playing`, `POST /utter` and `/ws`. They accept writes from anyone
  who can reach the server, and they hold or relay content that belongs to no
  subject (page URLs and titles, the video playing, text a browser extension
  sends). Nothing deletes it with an account. docs/identity.md, "What is still
  exposed", says what each holds.

The CORS allowlist is not an access control on any of them: it only decides
which pages a browser lets read the answer. It is written down here so each tier
stays a conscious choice rather than an oversight.

---

## The decisions worth knowing

### Importing lesson content (#275, CUR2)

Lessons live in the `curriculum` table (#274) — one row per lesson, the lesson
file itself stored verbatim — rather than in `paulgsc/some-ui`'s
`public/topiks` directory. An operator puts them there, offline:

```sh
DATABASE_URL=sqlite:///path/to/file_host.db \
  cargo run -q --bin import-curriculum -- path/to/public/topiks --dry-run
# then, if the report looks right, without --dry-run
```

Run it when the corpus changes — a lesson added or edited in `some-ui` — and
once per environment to bring an existing corpus across. It is safe to run
again and again: a lesson whose file bytes are unchanged (`content_hash`,
SHA-256 over the exact bytes) is not written and does not look new; changed
bytes are a version bump with a new `published_at`; a manifest rename alone is
written without either. A malformed or missing lesson fails alone and is named
in the report — except on the first import, which is all or nothing (below);
the exit code is `1` if anything failed, `2` if the run could not start. It never deletes a lesson missing from the directory,
and never retires or restores one: a lesson the operator retired stays retired
through a re-import.

To change one lesson without a shell, use the operator routes (see
[Curriculum](#curriculum)) through the LAN lesson CRM.

**The first import is all or nothing.** Into an empty table, what is imported
is what the app has served all along: if any lesson fails, nothing is written,
so the re-run after fixing it is still the first import. (It was also recorded
as the study nudge's `curriculum_publication` baseline, so the nudge never
announced the existing corpus as new; that log retired with the nudge.)

Nothing in the server's startup or request path runs or waits on this.

### History is kept (S12 call 1, #492)

Nothing deletes this history. Until 2026-11-29 the study nudge's waker swept `intervention_log`
after 90 days and `activity_outcome` after a year (#265 SLI4, #286), at most 500
rows a pass. The owner, asked on #492 whether a durable copy should come before
any delete: **"Stop deleting, keep all."** Both sweeps are gone.

- **`activity_outcome` is append-only** (`activity_outcome_is_append_only`, a
  trigger that aborts every `UPDATE`): first report wins, and a row leaves only
  with its account. `POST /outcomes` refuses no block for its age.
- **What is read is still a year.** `GET /subjects/:id/stats` counts outcomes that ended within
  `outcome_repo::ACTIVITY_OUTCOME_READ_DAYS` (365) of now, as they did while the
  sweep kept nothing older: someone back after a summer away still reads as
  having played what they played in spring, and a play fourteen months ago is
  closer to never than to a signal. The window is on the read
  (`outcome_repo::read_since`), so the history stays.
- **`intervention_log` keeps every row** the waker wrote. Nothing writes it
  since the web nudge retired (paulgsc/some-ui#3691); a row leaves only with
  its account.
- **Its cost** is one small row per block played: a few thousand rows a year
  for a daily learner. `docs/storage.md`'s daily sample shows each table's size.

`sessions` retention is out of scope: a person's sessions are their data, not
the system's history.

### The server writes data; the client writes behaviour (#272)

Nothing composes a session on the server since the web study nudge retired
(paulgsc/some-ui#3691); the decision below stands for anything that does again,
and for the `system` sessions it wrote.

Every `ActivityDefinition` (`packages/activity-catalog/src/lib/types.ts`,
`paulgsc/some-ui`) carries `toSceneProps`, a closure mapping a friendly config
onto a scene's `props`. There is no JSON encoding of a function, so a
catalogue this server serves arrives without one — and a session this server
*composes* (`#279`–`#285`) hits the same wall from the other side: it cannot
write scene `props` it has no way to compute.

Two ways of closing that gap were considered and are recorded here as
**rejected**, so neither gets re-proposed:

- **Ship the source and `eval` it.** Remote code execution as a product
  feature. Not an option, for any reason.
- **Ship a template language and interpret it here.** This server would need
  a mini-interpreter, and the boundary the client's own catalogue already
  draws would sit underneath it unenforced. `interview`'s entry is explicit
  about why it passes an identifier rather than resolved content: *"importing
  anything from `@some-ui/interview` for a value puts that package in this
  app's eager bundle — undoing the lazy import the content registry exists
  for."* A server-side renderer has no way to know that, and would happily
  let someone violate it.

**What this server actually writes** is `activities: [{ activityId, config
}]` — already what the client's `SessionActivity`
(`packages/activity-catalog/src/lib/to-scene-config/index.ts`) is — and
nothing else. The client's existing `toSceneConfig`/`sequenceScenes` do the
rest, the same way they already do for a Basic-composer session where the
user made zero arrangement decisions: a server-composed session is not a new
code path on the client, it is the existing one fed data from a different
source. `paulgsc/some-ui#1036`'s ACT2 is where the closures move into a
resolver keyed on `registryKey` instead of living on each definition, but
that move is independent of this conclusion — the server was never going to
call them either way.

**The catalogue schema already honours this.** `ActivityRecord`
(`crates/db/activity/src/model.rs`) has no `toSceneProps` field at all —
`fields`, `default_config`, and `audio` are the only JSON-blob columns, and
each is opaque *data* this crate persists without interpreting, never a
column that only makes sense as executable code. Nothing about landing this
story required a schema change.

**The `scenes` consequence, faced honestly.** If the server does not write
`props`, it cannot write playable `scenes` either — and `scenes` is `NOT
NULL`. A session this server provisions therefore writes `scenes` as `'[]'`:
a real, valid empty JSON array, not a guess dressed up as a placeholder and
not the string `'null'`. That is a session state nothing before this story
produced — `activities` non-empty, `scenes` empty — and it is deliberate, not
an oversight: turning `activities` into playable `scenes` is the client's
job, using the same `sequenceScenes` pipeline a Basic-composer session
already runs, at whatever point the client chooses to materialise them
(closing that loop is `paulgsc/some-ui#1038`'s PRO1, not this story).
**RCM5 (#282)** is where a provisioned row actually gets written, and its own
"the hard one" section already arrives at the same three options this
paragraph does; #282 is expected to cite this decision rather than re-argue
it. The combination consistent with the conclusion above is #282's option 1
(`scenes: []`) for what the server writes, materialised later by #282's
option 2 (the client computing real scenes and writing them back) rather
than option 3's half-measure of structurally-complete scenes with empty
`props` — a shape that would look valid and would not be.

The round trip this implies — a catalogue row's `default_config` is
sufficient, as-is, to become a `SessionActivity.config` the client's
`toSceneConfig` accepts — is checked on both sides of the boundary:
`crates/db/activity/tests/session_activity_shape.rs` here, asserting every
seeded `default_config` is shaped like `ActivityConfigValues` (a flat object
of strings and numbers, nothing nested); `paulgsc/some-ui`'s
`packages/activity-catalog/src/lib/to-scene-config/__tests__/session-activity-round-trip.test.ts`,
asserting a `SessionActivity` built the same way survives an actual JSON
round trip into a playable scene.
