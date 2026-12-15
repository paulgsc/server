# CLAUDE.md

## First, every session: sweep `priority: high`

Before starting on the task, list this repo's open issues labelled `priority: high` (GitHub MCP
`list_issues` on `paulgsc/server` with `labels: ["priority: high"]` and `state: OPEN`). If any
are open, name each one in a line (number, title, and why it's high) and ask the user one
question: fix them first, fold the relevant ones into this task, or leave them. Don't start on
them unasked, and don't let the sweep hold up the task the user brought. If none are open, say
nothing.

**What earns the label:** a finding that is cheap to fix but costs something silently each time
it's left, such as a flaky check on `main` or a process gap that loses work between sessions.
Not "important" in general: a large feature is not `priority: high` however much it matters.
The label is `priority: high` rather than `P1` because issue titles here already use `P0.1`,
`P4.2` and so on for delivery phases.

This is an instruction, not a SessionStart hook, because cloud sessions reach GitHub only
through the MCP tools, which a hook can't call. The sweep reads back what
`.claude/skills/steward/SKILL.md`'s "File an issue for every non-trivial finding" rule files.

## Pre-commit verification

This repo has no git hooks: nothing runs on `git commit` or `git push`, in any environment
(the Node tooling that installed a husky hook was removed; the repo has no JavaScript or
TypeScript). A clean, quiet commit is not evidence the Rust side is formatted, compiles,
passes clippy, or has an up-to-date `.sqlx/` cache — run `cargo fmt --all -- --check` (CI's
`lint.yml` runs the same), `cargo check --workspace`, `cargo test --workspace`,
**`cargo clippy` on every package your diff actually touches or adds** (see flags below —
this is not optional; `cargo check` passing
is not evidence `cargo clippy` will, verified directly: `cargo check -p enum-name-derive`
succeeded while `cargo clippy -p enum-name-derive --keep-going --no-deps` reported real
denied-lint errors in that crate's own non-test code, before #375 deleted the crate), and
`cargo sqlx prepare --workspace` yourself before every push, regardless of environment.
`sqlx::query!`/`query_as!` verify SQL against a real database at compile time, so
`DATABASE_URL` must point at a migrated throwaway database, not be unset.

**Clippy is a ratchet, not a clean gate.** The workspace carries pre-existing clippy debt
(1,255 findings across 127 files when the ratchet landed, mostly pedantic doc lints), so a
plain `cargo clippy --workspace -- -D warnings` can never pass regardless of what you changed.
`lint.yml` instead compares every finding against `scripts/clippy_baseline.json`, a count per
(file, lint, enclosing item, the source text it points at): a new finding fails, and so does a
*fixed* one until the baseline is regenerated. The source text and enclosing `fn`/`impl`/… are
part of the identity, so **editing a line that carries recorded debt — or renaming the item
containing it — means fixing it**: it is a new finding. `--update` refuses to
record growth, and CI also fails if the committed baseline exceeds the base branch's, so recording
your own findings is not a way through; only a clippy toolchain bump may grow it. Run exactly
what CI runs, before every push that touches Rust:

```sh
cargo clippy --workspace --all-targets --all-features --keep-going --message-format=json \
  -- --cap-lints=warn -A unknown-lints > clippy.json
python3 scripts/check_clippy_baseline.py clippy.json            # add --update after fixing debt
cargo clippy --workspace --all-targets --all-features --keep-going --message-format=json \
  -- $(python3 scripts/check_erasures.py --clippy-args) > erasures.json
python3 scripts/check_erasures.py erasures.json                 # the same, for erasures
```

The erasure lints (`Result::ok`/`unwrap_or*` in `clippy.toml`'s `disallowed-methods`,
`let_underscore_must_use`, `map_err_ignore`) are not in that baseline: `check_erasures.py`
holds them to `scripts/erasure_baseline.json`, which only shrinks, with no toolchain exception
(#1189). It reads the second pass, which forces those lints (`--force-warn`), so clippy reports
an erasure through any `#[allow]` or `#[expect]`, with a `reason` or without (#1202, the
owner's "no excuses"). A new erasure is returned or counted (`file_host::failure::Failure::record`);
no attribute makes it pass. The second pass reuses the first one's build of the dependencies.

Why those flags, since each one's absence fails silently: `--cap-lints=warn` because under the
config's `-D warnings` a crate with any finding fails to build and every crate depending on it
is then never linted at all. `--keep-going` for the same truncation across independent crates.
`--all-targets` because without it `#[cfg(test)]` code is never compiled, so clippy never sees
test modules (verified directly: `cargo clippy -p activity_repo --no-deps` compiles clean with a
real `.expect()` in its test module; `--all-targets` surfaces 27 findings in that crate).
`--all-features` likewise, or feature-gated code no consumer enables is never compiled at all
(`some-transport`'s `inmem` carried 13 unseen findings). Redirect
with `>`, never pipe through `| tail`: a pipeline reports the last command's exit code, not
clippy's. The baseline depends on the clippy version, so `lint.yml` pins its toolchain — bump
the pin and regenerate the baseline in the same change.

**Commit messages** are conventional: `type(scope): subject`, a header of at most 100
characters, body and footer lines of at most 100, and a `type` of `build`, `chore`, `ci`,
`docs`, `feat`, `impr`, `fix`, `perf`, `refactor`, `revert`, `style` or `test` (`impr` is this
repo's own, for an improvement to an existing feature). `commitlint` used to check this in a
local hook; with the hook gone, nothing enforces it, so the convention holds only if you keep it.

## Cross-repo coupling with `paulgsc/some-ui`

This repo's generated route snapshot (`dump-routes`, `apps/servers/file_host/docs/route-inventory.md`)
is consumed read-only by `paulgsc/some-ui` as `packages/contract-harness/routes.server.json`
and `packages/server-routes/src/generated/routes.ts` — both are copies of an artifact this
repo generates about itself, not files `some-ui` owns the content of. `RouteDescriptor` only
carries method, path, the versioning flag, and module — it proves a route exists and where,
nothing about its request/response shape. When a change here adds, removes, renames, or moves
a route, the snapshot changes with it and CI hands it off (below) so `some-ui`'s contract
harness catches the diff; a payload-only change won't show up in this artifact at all, so don't treat a clean
route-snapshot diff as proof a payload change made it across. What does catch one is the same
CI job running `some-ui`'s contracts against this PR's own `file_host`, and only on routes that
have a contract — see that repo's own `CLAUDE.md` for how it consumes the snapshot.

The hand-off is CI's job, not yours: `.github/workflows/routes.yml` runs `some-ui`'s
`scripts/sync-server-routes.sh --verify` against every PR that touches what `file_host` is built
from (so a route change that breaks a `some-ui` contract goes red *here*), runs `some-ui`'s
contracts against that PR's `file_host` and compares the fixtures each repo keeps of the other
(`scripts/check_client_fixtures.py`), and opens the sync PR in `some-ui` on merge. A red `Routes / Check some-ui against it` is a real client break, not a flake: fix the
route, or, if the break is intended, label the PR `client-breaking-route` and say so. Routes are
registered on a `RouteTable` (`src/routes/table.rs`), never with `Router::route` directly — that
is a `clippy::disallowed_methods` error, because a route registered any other way would be served
but missing from the snapshot.

The Jobs mailbox the `mailbox` poller reads is a Cloudflare Worker in `some-ui`
(`apps/mailbox`). A server change that needs a mailbox change (a new folder, a new role) ships
after that Worker: home's pass fails every cycle against a mailbox that lacks what it reads.
The Worker is not the owner's to deploy by hand. A session whose environment carries
`CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` applies its migrations and deploys it
(`some-ui`'s `apps/mailbox/README.md`, "Deploy"). A session started before those were
added doesn't have them, so check `[ -n "$CLOUDFLARE_API_TOKEN" ]` (never print it) first.

`some-ui`'s assurance ledger names files here as the proofs of its promises
(`server:<file>#<name>`). `Assurance ledger` (`.github/workflows/assurance.yml`) reads it from
`some-ui`'s `main` on every PR and fails one that is gone, a `server:` path that is gone, a
task file_host spawns that no family covers, or a table the migrations leave standing that the
ledger's `stores` does not list (so a new table needs its store there first);
`docs/assurance.md` says which side to fix. `PR gate`
(`gate.yml` opens it, `gate-verdict.yml` decides it) is judged again each time another check of
the head commit finishes, so a re-run of a failed check updates it by itself (#762).

## Workflow storage

Everything a workflow stores costs GitHub space for as long as it lives, so the default is
the shortest life that works, and nothing recreated leaves its old copy behind.

- **Artifacts live one day.** Every `actions/upload-artifact` and
  `actions/upload-pages-artifact` step sets `retention-days: 1`. Anything else is written
  as an explicit number with a `Retention:` line in the unbroken `#` comment block
  directly above the step, saying who reads the artifact after that day and why that
  path is one we want taken. A step with no `retention-days` fails either way: the repo
  default (90 days) is not a period anyone chose. So does a value that is not a literal
  number of days (`0`, empty, a `${{ }}` expression), since each can resolve to that
  default. The two artifacts here, `routes.yml`'s `route-snapshot` and `contract-run`, keep
  one day, and the comment above each names the recovery for a run whose artifact has
  expired: that is the shape to follow. Artifacts cannot be overwritten across runs, so a short
  `retention-days` is how a recreated one leaves no tail.
- **Enforced by `scripts/check_artifact_retention.py`** (stdlib, with `--self-test`),
  the `Artifact retention` job in `lint.yml`, which runs on every PR. It reads the value
  only as a direct child of the step's block-style `with:` map, where the action gets it;
  anywhere else it does not count, and a flow-style `with: {...}` or `- {uses: ...}` step
  fails as unreadable. It finds steps by their `uses:` line, so another publisher's
  upload action is not seen: add it to the rule when one appears. `paulgsc/some-ui` runs
  the same rule as `pnpm check:workflows`.
- **What stays, and why** (not artifacts, so no `retention-days` applies):
  - Actions caches: the detector binary (`detect.yml`) and the
    Docker `type=gha,mode=max` layer caches in `.github/actions/docker-build` (every PR
    and `main` push that touches an image) and `docker-push`. GitHub evicts an entry
    unused for 7 days and caps the repo at 10 GB; keys that change with their inputs
    churn that cap but cannot grow past it.
  - Docker Hub images: each publish pushes `:latest` and `:<sha>`, and nothing prunes old
    SHA tags. That is Docker Hub's storage, not this repo's.
  - `.github/docker-changesets/<sha>.json`: one per image-affecting merge, consumed by
    `publish-image-changesets.yml` and never deleted afterwards, so they accumulate on
    `main` (54 files in October; 256 files and 80 KB on 2026-11-21; 295 and 89 KB on
    2026-11-29). Small, but a tail; removing consumed ones would add a writer to `main`, so it
    is left as it is until that is
    decided.
  - Bot branches (`bot/server-route-snapshot` in some-ui,
    `automation/docker-image-changesets` here) are opened with `create-pull-request`'s
    `delete-branch: true`, so each deletes itself once its base carries the content.
- **Repo setting, not code:** Settings → Actions → General → "Artifact and log
  retention" sets the default for any upload without `retention-days` and caps any
  explicit value above it. It also sets how long run logs are kept.

## Drafts run no CI

A pull request stays a draft until a fresh review and Codex (`@codex review` on the draft) are
clean, is marked ready once, and the full CI runs then (#1407 ran it on 23 draft pushes). So every
`pull_request` workflow lists `ready_for_review` in its `types` and guards each job a draft could
start with `if: github.event.pull_request.draft != true`, and `PR gate` fails a draft outright, so
a skip never reads as a pass. A new workflow or root job needs both:
**`scripts/check_draft_guard.py`** (stdlib, with `--self-test`, `lint.yml`'s `Draft guard`) fails
one that lacks either. The rule and why: `docs/assurance.md`, "Drafts". `paulgsc/some-ui`'s
`pr.yml` does the same (#2823).

## Drift is loud, not silent

Before implementing a story, and again before fixing any review finding, check the change
against the written invariants of the subsystem it touches. For the study nudge that is
`docs/study-nudge.md`, "Scaling invariants": O(1) work per signal, O(1) state per subject, no
(signal × subject) table, the waker's only query being an indexed range read, and every pass
bounded by `BATCH` and the pass deadline alone — no mechanism-specific cap, cursor or deadline
checks. For identity, peer addresses and anything logged or stored about a person it is
`docs/identity.md`, "Privacy invariants" — including that `SubjectId` is the only identity and a
`PeerKey`/`ClientId` never is. For anything that runs on home or changes what a service
takes of it (a new service, a cap, a worker loop), it is `docs/home-compute.md`, "Invariants":
one batch job at a time, interactive work first, no clock; every service has a class, and its
class sets who is killed first. For which images home runs and how they move
(compose `image:` lines, `deploy/home/release.json`, the image publish and release workflows), it
is `docs/release.md`, "Invariants": one source, reconciled rather than carried, by digest. For any
environment variable a binary or compose reads (a new one, or a class change) it is README.md,
"Configuration", ENV-CLASS: env holds deployment constants only, and a switch is policy, not env
(`infra/env-classes.json` only shrinks). For a new table, a table rebuild, or SQL that rewrites
or deletes rows, it is `docs/schema.md`, "Invariants": every table has a lifecycle, an
append-only table keeps its trigger, and nothing rewrites one outside a listed discard site. For
a shared stage (`crate::stage`, a node other pipelines wait on) it is `docs/shared-stages.md`,
"Invariants": read over the whole queue, never the batch, a time not an age, the bound is
policy. For Studio takes on the conveyor (`studio_take_move`, `voice_repo::conveyor`) it is
`docs/conveyor.md`, "Invariants": moves are ordered by their number, never by a clock. For a
conversation essay's record and its previews (`conversation_event`, `conversation_repo::step`)
it is `docs/conversations.md`, "Invariants": a refused event is never kept, and home holds
the record's structural rules exactly and only those. Those
sections are the source of truth;
this list is only a pointer to them. If the change
would break one, **stop and raise it** on the issue or PR. Name the invariant and the shape that
breaks it, and wait for a decision instead of building it or patching around it. Two things
also count as drift and should be raised the same way:

- **A spec is not an exemption.** #273's original spec asked for a per-subject fan-out, and it
  was built exactly as written, which is how the drift got in.
- **Findings clustering in one mechanism across review rounds** (#362: a deadline inside the
  fan-out, then the cursor, then the audience snapshot) mean the shape is wrong, not that
  another fix is due. Check them against the invariants before the next push, not only when
  `steward/SKILL.md`'s review cap forces the question.

If the decision on a raised break is to defer it, it also gets an issue, per
`steward/SKILL.md`'s "File an issue for every non-trivial finding" rule: a comment alone is lost
when the session ends.

If you notice you're relying on an invariant a subsystem doesn't have written down, write it in
that subsystem's doc as part of the change. An invariant that exists only in someone's head
drifts without anyone noticing.

## One job per file, one job per process

The owner (2026-11-28, close paraphrase): "This should be a general standing rule: we cannot
have any God file or any God process. File host drifted silently into becoming a database, a
server and other things. That pattern is an anti-pattern." It came from home's deploy of
release 186 rolling back: file_host's own start, with migrations pending, copied the whole
database (`migrate`'s VACUUM INTO, then an integrity check) before it could serve, and that
outran the healthcheck's window.

- **A process or service has one job,** named in one sentence without "and". Work with a
  lifetime, schedule or failure mode of its own (a backup, a migration, a poller, a render, a
  scheduled pass) runs as its own process, compose service or one-shot step, which the one it
  serves waits on or reads from, never inside another's start, request path or loop. A job
  that has to run inside an existing process instead says why in its PR.
- **A file or module has one job** the same way. A change that would give one a second job
  splits it first; a file that already holds several is split when a change next adds to one
  of them, or the PR says why not.
- **The drift is silent, so say it.** A PR that adds a job to a process or a file names the job.
  Before building a job inside the nearest process, look for an existing tool or job that
  already does it. paulgsc/some-ui's `CLAUDE.md` carries the same rule, and its `REVIEW.md` the
  review text.

This rule reverses one earlier choice: AS16 (#563) put the backup and the migration in
`file_host`'s start on purpose, "so no deploy, restart or reboot can serve a schema behind its
build" (`apps/servers/file_host/src/main.rs`; the same design in `README.md`, "Deploying to
home", and `docs/fault-conditions.md`). That guarantee stays when the backup and the migration
move into their own processes, which the owner chose on 2026-11-28 (#1276). Today's
`file_host` holds several other jobs too. Splitting them is the owner's call, one job at a time;
check this rule before adding another to it.

## Cold-start footguns worth not re-discovering

These bite during ordinary implementation work, **before any PR exists** — read this at the
start of a session, not only once you're driving a PR's CI/review cycle (that part is
`.claude/skills/steward/SKILL.md`, which only fires once a PR is open).

This section — and `steward/SKILL.md` and `babysit/SKILL.md` — is living, not archival. A
future session may add a footgun once it's actually recurred or bitten, and may remove one
that turns out to be stale, wrong, or not worth the bloat it costs every session that reads
this file. Hold every change to the bar the current entries meet: recurs across more than
one session, or is a single incident with a silent failure mode and a near-free guard —
never "sounds like good practice."

- **No `sqlite3` CLI installed.** Use Python's built-in `sqlite3` module for manual
  inspection of a throwaway/migrated database instead.
- **`.expect()` in test code is not covered by `clippy.toml`'s `allow-unwrap-in-tests`** —
  that setting exempts `.unwrap()` only, and `.cargo/config.toml`'s trailing `-D warnings`
  does promote the `-W clippy::expect_used` flag on that same list to a hard error (verified
  directly against a real crate — see the `--all-targets` note in "Pre-commit verification"
  above for why this only shows up with that flag). Use `.unwrap()`, never `.expect()`, in
  test code — only a run with `--all-targets` (which `lint.yml`'s ratchet uses) sees it.
- **A database migrated with Python's `sqlite3` lacks sqlx's own `_sqlx_migrations` table**,
  and `outcome_repo`'s tests query it — so `cargo clippy/test --all-targets` fails to compile
  that crate with `no such table: _sqlx_migrations` plus two `E0282`s that look like real type
  errors. CI migrates with `sqlx-cli`, which creates it. Locally, create it after applying the
  `migrations/*.up.sql` files: `CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY,
  description TEXT NOT NULL, installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
  success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)`.
- **A tool call can be denied by this environment's permission classifier independent of
  whether the action itself is valid.** Scheduling and cleanup calls in particular
  (`send_later`/`create_trigger`, `unsubscribe_pr_activity`, `delete_trigger`) have each been
  denied in some sessions and succeeded immediately in others — no call is reliably
  always-blocked or always-unblocked. Retry a denied call at most once or twice; if a closely
  related tool does functionally the same thing, try that once before concluding the
  capability is unavailable this session. If a blocked call actually matters, say so rather
  than silently working around it.
- **Before your first commit on a designated branch, check whether that branch's most recent
  PR already merged.** If so, restart the branch from a freshly fetched default branch
  (`git fetch origin main && git checkout -B <branch> origin/main`) before adding new
  commits — never stack new work on already-merged history. Fetch fresh; a stale local
  `origin/main` ref produces false alarms in both directions.
- **Never share one `CARGO_TARGET_DIR` (or `target/`) between two worktrees of this repo.**
  Cargo leaves a path dependency's location out of its artifact hash, so one worktree's build
  of a local crate (`fcm_kit`, `notice_repo`, …) overwrites the other's, and the next build
  compiles against the wrong one: a phantom "cannot find function" from `cargo check` while
  `cargo test` passes (verified directly, CONS-NEXT, 2026-11-25). Give each worktree its own
  target dir, and its own migrated `DATABASE_URL` when their migrations differ.
- **Run `git diff --cached --stat` before every commit, not only `git status`.** Run it
  after staging (`git add`) — plain `git diff --stat` only shows the unstaged worktree, so
  it can miss binary corruption in content that's already staged and about to be committed.
  A `Bin ... -> ... bytes` line on a file you expect to be text source is the tell for
  embedded-NUL or other binary corruption that no lint, typecheck, or test will catch.

## Multi-session relay work

Some stories in this repo span many sessions. A new session has no memory of earlier ones, so
the record that carries a story between them lives where any session can search it, never in a
handoff document (owner, 2026-10-25). It lives in two places, for two readers:

- **The epic issue holds the detail, for the next session.** Each story has an epic issue titled
  `[EPIC][<TAG>] …`, labelled `epic`, whose sub-issues are its stories (`[<TAG>] <ID>: …`), each
  closed by the PR that lands it. The epic opens with a `**Search words:**` line (the plain
  words someone might use to ask for it, the paths it touches, the tag) and a "Where we are"
  section (what landed, what is next, what waits on the owner). An issue says everything a cold
  session needs: why, what is decided and by whom, the files, what done means. What a handoff
  used to carry goes there too: the gaps a PR disclosed and left, and what a session working on
  the story should know (a fixture's quirk, a check that misleads). Keep them current while you
  work, not only at the end. The epic closes once its stories have landed and nothing in "Where
  we are" still waits on the owner.
- **The Residual Ledger is the owner's index, for the owner.** It is a private artifact,
  https://claude.ai/artifact/Ktc1i8JtBGQVdXEraobxgA, and its database's `items` collection
  holds one item per epic (`kind: "epic"`). Each item has:

  - a `summary` of a few sentences the owner reads to get back into it;
  - a `status`: `decide` while something waits on the owner, with `flag: "Waits on you"`;
    otherwise `open`, `doing` or `done`, and no `flag`;
  - a `first_step`: the next step, the owner's first when there is one;
  - `issues` linking the epic and its stories, and `keywords` matching the search words.

  Read and write it with `ArtifactData`; add notes to its `log` collection rather than
  rewriting history. The detail never goes in the ledger.

- **Starting from a vague ask** ("the jobs thing", "where were we on voice notes"): list the
  ledger's items and match their `keywords`, then search issues by the same words, then read
  the epic's "Where we are" and re-check it against the live code and PRs before trusting it.
  An open epic with no ledger item (one filed before 2026-10-25, say) gets one from the first
  session that touches it, and the epic gets a `**Search words:**` line and a "Where we are"
  if it lacks them.
- **Winding down,** whether the work is done or too large for one session: open and merge the
  PR for what you did (`.claude/skills/steward/SKILL.md`), then amend every issue you touched
  and its epic's "Where we are", then the ledger item (`summary`, `status`, `flag`,
  `first_step`, `issues`, `keywords`), then distill the session, then archive it. Nothing about
  the story may live only in the session that is ending.
- **A session is archived only by its own agent, once distilled** (SFEED9, paulgsc/some-ui#2753):
  a note for the weekly call in `paulgsc/testing`'s `sessions/` (paulgsc/some-ui's
  `packages/video-render/src/session-note.ts`; `render session-check` checks the folder), pushed
  to testing's `main` before the session is archived. A resumed session's later note covers what
  it did since its last. A coordinating session asks another to wind down, never archives it. A
  session that can't write its note stays unarchived and says why, unless it never started work
  and so has nothing to distill.
- **A session that coordinates other sessions (a choir)** reads paulgsc/some-ui's
  `.claude/skills/coordinate/SKILL.md` before it spawns or messages any of them.

Cloud sessions keep no files between them, so the issues and the ledger are the only memory.
A footgun that recurs across sessions belongs promoted into this file (the section above) rather
than left in one epic.

See `.claude/skills/steward/SKILL.md` for how to drive an already-open PR (auto-merge
mechanics, bot-review handling, the re-review-request idiom) and
`.claude/skills/babysit/SKILL.md` for the separate polling-cadence policy — both are
consulted automatically when acting on CI or review events, not just on request.
