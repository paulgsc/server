# Home's release: one set of images, by digest

Home runs one release. `deploy/home/release.json` names the image of every
service compose starts there. Each entry is `repo:tag@sha256:…` once it is
published, and a few are held or not yet published (below). Epic #787 holds
the design and its record. Stories R1 (#788), R2 (#789), R3 (#790) and R4
(#793) built what this doc declares; **Planned** marks what is not built yet,
with its issue.

The owner's ask (2026-11-11): "There's only one way to deploy this. We need
all of them to be up". The deploy should know which versions go together,
not let any one image be pulled, built or forgotten on its own.

## Invariants

These are what a change to the release, its workflow, its scripts or the
compose files must keep. A change that would break one stops and is raised,
per CLAUDE.md, "Drift is loud, not silent".

- **RL1. One source.** Every `image:` compose starts on home is
  `${IMAGE_<SERVICE>:?…}`, and envctl sets those variables from the role's
  release and from nothing else: not `compose.sops.env`, and not the shell.
  `envctl check` refuses an `image:` written any other way, a service the
  release does not name, a release entry no service starts, and a malformed
  reference (`apps/envctl/src/release.rs`, R1).
- **RL2. Reconciled, not carried.** CI forms a release only by reconciling it
  with the sources of truth: main's image changesets and Docker Hub's tags
  (`scripts/release_lock.py`). A run holds no images of its own, and what
  started it is only a reason to look. So runs are idempotent and order-free.
  Any run computes the whole set, so a cancelled, dropped or reordered run
  loses nothing (R2). Runs go one at a time, so only main can move under one.
  A run forms the release again if main moved before it finished. When main
  already has the newest set, it closes a release pull request still open. Two review rounds on #804 found images lost by the shape
  that carried them, which is why this is written down.
- **RL3. Newest published, defined per image.** For each image the release
  follows (`SOURCES` in `release_lock.py`), "newest published" means exactly
  one thing:
  - **A server image:** the newest changeset on main that includes it, by its
    `source_sha`'s place in main's history, whose
    `pgathondu/<suffix>:<source_sha>` tag exists. A changeset whose publish
    failed falls back to the one before it.
  - **A some-ui image:** the most recently pushed tag of its release's shape
    (a whole commit for render), never `latest`.
- **RL4. Bytes, not names.** A reference CI writes always carries its digest.
  A tag alone can move under a release. A service that runs another's image
  runs it by the same reference: `file-host-migrate`, file_host's migrate
  step, is `file-host`'s (C1620), and `database-copy` is `litestream`'s
  (#1664). `release_lock.py` follows the first from the same changesets and
  refreshes the second with it, and `envctl check` refuses a release where
  they differ (`release::SAME_IMAGE`).
- **RL5. Held entries do not move.** An entry in `HELD` keeps whatever main
  says. `file-host` was freed by R4 (#793), which pinned it by digest once
  the deploy applies whole releases; www and resume-render, held since R8
  (#853), were freed on 2026-11-20 (C740) once their images wrote the labels
  RL7 needs. An entry the
  release does not follow keeps whatever main says, and a third-party entry
  moves only by RL8, or by hand when home needs a version now: a reviewed
  change like any other, made with `release_lock.py`'s own
  `refresh_third_party` for that name (and any that runs its image, RL4) and
  no other, which says what was wrong and what was tried on the new image
  (Litestream 0.5.21, #1691: the refresh would have come up to 30 days later,
  and moved every other image with it).
- **RL6. No approval of its own.** Forming the set adds no human step
  (C119). Each image keeps the one approval it has where it is published, and
  the release pull request auto-merges once its checks pass. **Planned:**
  until a `RELEASE_BOT_TOKEN` exists, the release pull request's runs wait
  for "Approve workflows to run" (docs/assurance.md), which is the owner's
  call.
- **RL7. A cross-repo image is followed only once its set can be checked.**
  render comes from some-ui and must match what server writes for it (#756:
  a www release without its matching render broke every preview). It is in
  `SOURCES` since R4 (#793): the set check (R3, #790) reads labels by digest,
  and with `file-host` pinned by digest it reads both ends of render's
  requirement, so the release pull request refuses a render that requires
  what its file_host does not provide. www and resume-render are run on
  home since R8 (#853, `infra/compose/www.yml`) and pinned by digest. Since
  2026-11-20 they are in `SOURCES` (www by its `X.Y.Z` tag, resume-render by
  its whole commit; C740): their images write the labels, `resume-api`
  below (some-ui#3275). An image that joins from some-ui later waits in
  `HELD` until it writes its labels, then joins the same way.
- **RL9. Every requirement is met inside the set.** Each image's
  `io.paulgsc.requires` is met by another image's `io.paulgsc.provides` in
  the same release ("Constraints", below). CI checks it from the registry by
  digest (`scripts/check_release.py`, Lint's `Release set` job, on every pull
  request that changes the release). A requirement whose name no readable
  image provides, while a server image has no digest, is a warning naming
  that image, not a failure; since R4 none has. The deploy checks the set
  again from the pulled images before `up`, where every image is read
  (`apps/envctl/src/release/constraints.rs`, called by `deploy.rs`): an
  unmet requirement replaces nothing. The two sides run on the same cases.
  The release's tree is a requirer too (#1433): `infra/compose/requires.txt`,
  read at the commit the deploy applies (RL11), states what its compose files
  need of the images, and the deploy holds the images to it as it holds them
  to each other. CI holds only the server's images as built to it
  (`check_release.py --self-test`), not the release's pinned ones: a tree
  change lands before the image that meets it is published, so until the next
  serial carries that image, the deploy refuses main's tree and home stays on
  the release it runs.
- **RL10. A release's tree holds only what git holds** (C344). The deploy runs
  compose on a worktree of the checkout at the release's commit, where
  `REPO_ROOT` is that worktree. So every `${REPO_ROOT}/…` bind mount is a
  tracked path, mounted read-only. State git does not hold (file_host's
  `data/`, `logs/` and `config/`, Grafana's built dashboards) is mounted
  from `${STATE_ROOT}`, the owner's checkout, which envctl sets for
  `make up` and the deploy alike (`--state-root`). Every `${REPO_ROOT}`
  mount also lies inside a tree the release's key reads (`infra/` or
  `docker-compose.yml`, RL11). The deploy takes a commit whose key it has
  already applied as that release, and restarts nothing, so a mounted file
  outside those trees could change on main and never reach home. The check
  and the key read one list (`mounts::KEYED`), so they cannot drift. A fix
  to a mounted file needs no new serial: the next `make home-deploy` on main
  applies it as a release of its own (#1132). `envctl check` refuses a
  `${REPO_ROOT}` mount that is writable, names an untracked path, or lies
  outside those trees (`apps/envctl/src/mounts.rs`).
- **RL11. Applied whole, or put back whole.** `envctl deploy` brings up a
  release only after every image is pulled and the set checks, and records
  it applied only once every service runs that release's image and is ready
  (`healthy`, or running a minute with no restart). A one-shot is ready once
  it has finished, and only if its restart policy is `no` and it exited 0
  (`dashboard-builder`, `file-host-migrate`; C351); the home guard requires every service to state
  its `restart:`, since one with none reads as `no`. A release whose `up`
  fails, or any of whose services does not come up, is put back: the release
  last applied, its tree and its images, already here, so the rollback pulls
  nothing. A release is its serial and the git trees compose reads
  (`infra/`, `deploy/<role>/`, `docker-compose.yml`), both read at main's
  commit, never at `server_commit`, which records only where CI formed the
  serial. A commit that moves
  either is applied, judged and remembered as a release of its own; one
  that moves neither is the release applied, and restarts nothing. An image
  named by tag alone is not the release's bytes (RL4) and is pulled only
  when absent, so a pass never moves it. A service that was failing before
  the pass, on an image the release keeps, is named but not judged: it is
  not the release's failure. A failed release is skipped by its key until
  one with another key forms. One pass runs at a time (a lock in the state directory). Home
  never runs python (#786). **Gap:** `up` does not remove a service a
  release drops, and a rollback does not stop one the failed release added
  (#861).
- **RL12. One way onto home** (R6, #795). Home starts nothing outside its
  release, and only `envctl deploy` moves it: `make home-deploy`, or the
  on-demand unit, which runs the same pass when a client needs a newer
  contract or the coordinator asks for main's release through the mailbox
  (the relay, below). Each applies main's own release and nothing else. `scripts/check_home_guard.py`
  (Lint's `Home guard`, every PR) reads the home stack as compose itself reads
  it (`docker compose config --no-interpolate`: every include, anchor, merge
  and `extends:` resolved) and refuses a service whose image is not
  `${IMAGE_*}` or that names none, a `build:` (local builds live in
  `infra/compose/dev.build.yml`, which the home role never loads;
  `dashboard-builder` is published since R6a, #868), and any `:latest`;
  then a release entry without a digest, an image a NixOS module names itself
  (C127), and a doc that writes a command the run-time rule refuses (the same
  rule in Python, both tested on `scripts/home_refusal_cases.json`). `envctl
  compose --role home` refuses the same at run time: `pull`, `build`, `watch`,
  a `--build` on any command but `exec`, `up --watch` or `-w`, an `up` that
  names services, and another stack (`-f`, `--project-directory`); a shell's
  `COMPOSE_FILE` is dropped wherever envctl reads or runs compose. Each
  refusal has a test. `make up` and `make compose` on home run the release
  last applied (`applied.json` in the deploy's state directory), from its own
  tree and under the stack's project, never the checkout's
  `deploy/home/release.json`, which `make home-deploy` does not move, and they
  check it against that tree's own schemas. `make preflight` and `make env`
  start nothing, so they read the checkout: that is how a change to
  `deploy/home/` is checked before it is pushed. `make up`, and any
  `make compose` command that may
  create, replace or stop containers, holds the deploy's lock while it runs
  (`logs`, `ps`, `exec` and the other reads do not, nor does a
  `run --no-deps`, which starts none of the stack's, such as `make promo`).
  A change to `deploy/home/` reaches home through commit, push and
  `make home-deploy`. So a
  restart starts what runs and nothing else, and never during a deploy. With
  no release applied they refuse, naming `make home-deploy` (R6d, #870, C350;
  `deploy::applied_stack`). Only the deploy's own `up`, which names its state
  directory, runs on a release's tree under that directory's `releases/` as
  given; any other `up` or `compose` run from such a tree is refused.
- **RL13. A newer render alone does not restart a release's checks** (#1739).
  some-ui publishes render on nearly every merge, often before the release's
  checks finish (13 to 17 minutes), and each new head starts them over: of the
  nine #1737 got in two hours on 2026-12-24, five moved render alone, on a
  main that had not moved. So when the set a run forms differs from the open
  release only in render (`WAITS` in `release_lock.py`), the open one stays,
  and is asked to auto-merge again (RL6), while it can still merge as it is:
  formed on main's current commit (the ruleset merges only an up-to-date
  branch), no check failed, and under 90 minutes old. Any other image that
  moved, a third-party release open (RL8), a main that moved, or a failed or
  stuck release is formed again at once, with the newest render in it. A
  release of render alone gives way: it is not proposed or formed again, and
  one already open is disarmed, while a server image is being published (home
  would deploy twice in a row) or another pull request that is not a draft has
  been armed to auto-merge for under 90 minutes (each merge puts the others
  behind main and restarts their checks). The next pull request is armed a
  minute or two after a merge, so a run about to propose render alone first
  waits until main has been still for 4 minutes, and looks again; other runs
  queue behind it that long. A release that moves anything else never gives
  way. Nothing records what waits (RL2): it is still Docker Hub's newest, and
  each thing it waits on starts a run that reads it again: any merge to main
  (`push`, which also forms again an open release main has passed), a failed
  check of it (`workflow_run`), the publish's end (its `release` job). A
  failed release with nothing newer is left to be re-run, since forming the
  same set again would loop. To send a render that must not wait, close the
  open release, disarm the pull request it gives way to, and dispatch
  `release-lock.yml`, which still lets main settle. **Gaps:** a release
  someone closes, one that is stuck, and one failed by a cancelled check or by
  `PR gate` alone (no workflow run failed) wait for the next publish or
  dispatch, and render's moves the last only once it is 90 minutes old. So
  does a render that waited for a publish someone cancelled, or for a pull
  request then closed, disarmed or stuck. A pull request armed later than
  those 4 minutes can still be put behind main once, unless a run comes first.
  While pull requests are armed back to back, render waits for a release that
  carries a server image, however long that takes. A third-party release is
  still replaced by render alone, armed, whatever is on its way (RL8). Without
  a `RELEASE_BOT_TOKEN` neither the release's merge nor a failed check starts
  a run, so what waited does too.

## Constraints

Each image's Dockerfile writes two labels, last, so no layer depends on
them:

```dockerfile
LABEL io.paulgsc.provides="contract=6,render-folders=1" \
      io.paulgsc.requires="nats-subjects=1,rust-runner-protocol=1"
```

Each is comma-separated `name=value` pairs. A value is an **epoch** (an
integer: a requirement of n is met by a provision of at least n) or a
**commit** (40 hex: met by the same commit only). An image never meets its
own requirement. An image without the labels requires and provides nothing:
third-party images, `:latest` references (a tag can move, so nothing fixed
is read), and images published before R3. A malformed label fails the check
rather than being skipped.

A provision of n promises what any requirement up to n needs. So a change
that drops an older layout or protocol is shipped only where both ends move
together, or with the provider still serving the older one until no
release holds the old requirer.

The edges written down so far, each a constant beside the code that owns
it, which a test holds equal to the Dockerfile's label:

| Edge | Provided by | Required by | Constant |
|---|---|---|---|
| `contract` | file_host | (clients, through `/compat`) | `CONTRACT_EPOCH`, `apps/servers/file_host/src/contract.rs` |
| `render-folders` | file_host | render (some-ui, U2 #792); the tree, for every folder its compose files bind from `${STORAGE}` (#1433) | `RENDER_FOLDERS_EPOCH` and `BOUND_FOLDERS`, same file; the tree's `infra/compose/requires.txt` |
| `file-host-jobs` | file_host | the tree, for every service that runs `file_host --job <name>` (#1664) | `JOBS_EPOCH`, `apps/servers/file_host/src/job.rs`; the tree's `infra/compose/requires.txt` |
| `rust-runner-protocol` | rust-runner | file_host | `protocol::EPOCH`, `crates/rust_rounds_wire/src/protocol.rs` |
| `nats-subjects` (subjects and payloads; only subjects are pinned by a test) | orchestrator | file_host | `NATS_SUBJECTS_EPOCH`, `crates/ws-events/src/events/common/event_type.rs` |
| `resume-api` (since 2026-11-20, some-ui#3275) | resume-render | www (its `/api/resume/` proxy) | some-ui's, beside `packages/ui/resume/scripts/serve.mjs` |

A folder a compose file binds from `${STORAGE}` as a local volume must exist
before compose creates the container that mounts it, and Docker never makes
one: file_host's image does, at start. So a new bound folder is a raise of
`render-folders`, even when no older render reads it, and the tree's
`infra/compose/requires.txt` rises with it (`contract::BOUND_FOLDERS`, whose
test holds the two together). Release 250 (#1433) is why: its tree bound
`conversation-renders`, its file_host image was one that did not make it,
and render could not start, so the release rolled back.

`render-folders` covers the folders render reads and file_host writes:
`call-weeks`, `preview-requests`, `rust-essays` (`playoff-delta-episodes`
left it without a raise when the owner retired Playoff Delta's legacy show,
2026-12-05, paulgsc/some-ui#3598: nothing writes it and `render-calls.sh`
no longer reads it) and `cards-essays` (#854), and `interview-essays`
(#899), and `report-weeks` (#821: a week's engagement counts, read by the
image's `record:report`), and `conversation-renders` (#1344, the raise to 5,
#1433). The first three came without a raise, on the reasoning that a new
folder changes no layout an older render reads. That held for render, but not
for the tree that binds each folder, which is why a bound folder is now a
raise (above). Its job records with
the image's `record:essay`, which tells the kinds apart by the essay's
schema, so, as the call's series is, it is no edge yet: until home's release
pins a render image whose `record:essay` reads `some-ui.interview-essay/1`,
an interview essay given fails to render (`InterviewEssayRenderFailed`) and
is held until the image or the essay changes (RF2). A
call's part let go is marked `<key>.let-go` in `call-weeks` (some-ui#2918),
also without a raise: only server's `render-calls.sh` reads it, never the
image. What the call's series needs of the image (`render call-parts`, and
`record:call --part`) is no edge yet: render requires `render-folders` of
file_host, but nothing states what server's loop requires of render, so the
release that carries the series must pin a render image built from
some-ui at or after its series change. There is no `stage` edge: call-stage was removed (#802), and
render carries its own stage slice. kokoro writes both labels empty.

- **RL8. Third-party images are pinned, and refresh alone, when due**
  (R7, #796; C120, C347). Every image nobody here publishes (`THIRD_PARTY` in
  `release_lock.py`) is `repo:<real tag>@sha256:…`: the current major or
  minor version where its publisher tags one, else the exact version, never
  `latest`. Which tag is a reviewed change to the release. An exact version
  (a publisher with no major or minor tag) never moves by refresh, and
  nothing yet says a newer one is out: its bump is a reviewed change too
  (#857). A refresh moves each to its tag's current digest, and only:
  - **when due:** no commit on main in the last 30 days changed a
    third-party entry, read from main's history (RL2: no run carries it, so
    a cancelled or failed run loses nothing), or a dispatch with
    `third_party` forces it;
  - **alone:** in the one release pull request, only when the app images
    have nothing to move. A release is app moves or third-party moves, never
    both, so a third-party move rolls back whole without an app image, and
    serials never collide. An app move replaces a third-party release not
    yet merged; the refresh is still due, so it is proposed again once the
    app release is on main.

  A daily schedule asks whether one is due by git alone, outside the
  release job's concurrency group, and stops there when it is not: no
  registry read, no pull request, and no queued run cancelled. So a
  scheduled day with nothing due reconciles nothing: the merge that passed an
  open release pull request has already started the run that forms or closes
  it (RL13). A forced refresh made when none is due is closed by the next run
  with no app moves (any merge to main, a publish, a dispatch, or a failed
  check of it starts one, RL13), so force one only to merge it then; one still
  queued when another run starts is dropped, and is forced again by hand.
  "Due" means no third-party line moved, not that no refresh ran: a refresh
  that finds every digest the same commits nothing, so the next runs read the
  registries again until one moves, and an unreadable registry on such a day
  fails the run, as RL2's runs fail loudly. caddy runs at NixOS level and is
  not in the release.

## The relay (RELAY, #787)

The owner (2026-12-05): "When I'm not available, can't reach home, or can't
be bothered to watch for a new release and run `make home-deploy`, have a
relay. The coordinator knows a new release is out and writes it to the
mailbox. Home, on a lazy cron, sees the ask and runs the deploy itself. When
it runs a release, home writes to the mailbox which release it's running,
and the coordinator just checks the mailbox." This moves the epic's earlier
choice of a deploy only the owner starts.

- **The ask.** The coordinator puts `deploy-<serial>.json` (a re-ask of the
  same serial `deploy-<serial>-<n>.json`), `{schema, serial, commit,
  askedAt, by}`, in the Jobs mailbox's `deploy` folder (paulgsc/some-ui
  `apps/mailbox`, some-ui#3677, which holds the shapes). Home reads its
  `serial` only; the commit it applies is main's own.
- **The check.** `envctl relay` (`apps/envctl/src/relay.rs`), a systemd timer
  every 15 minutes (`nix/modules/home-deploy.nix`), its own process, never in
  `file_host`, under the deploy's lock. It reads the asks after the last it
  consumed and acts on the newest: it writes the on-demand marker
  (`${STORAGE}/deploy/wanted`, `{release, ask, at}`) only when the ask is
  main's current release **and** that release is newer than the one home last
  applied (`relay::decide`, held by a table of cases). Anything else consumes
  the ask and does nothing. While a deploy is asked for or running, or a pull
  ran in the last 10 minutes, it keeps the ask for the next tick.
- **The deploy.** The marker starts the on-demand unit, which applies main's
  release whole (RL11) only while main's release is still that serial; it
  reads no contract epoch. A release that failed here is not applied again.
- **The report.** Every pass that applied (or tried to apply) a release, the
  on-demand unit's and `make home-deploy`'s, leaves a report in the state
  directory's outbox (`reports.json`), unless it says what the last one
  said (the same release, the same outcome); the next tick (started at once
  when an on-demand pass ends; a `make home-deploy`'s waits up to 15
  minutes) puts it in `deployed` as `deployed-<serial>.json`
  (later reports of the same release `deployed-<serial>-<n>.json`, n up to
  99), `{schema, serial, commit, at, outcome, reason?}`. `serial` and
  `commit` are the release the pass tried (main's); `outcome` is `ready`
  (home runs it), `rolled-back` (the previous release was put back),
  `refused` (nothing was replaced, or it failed here before) or `stuck`
  (nothing ready: the owner has to look); `reason`, for all but `ready`, is
  the deploy's own words, never a log line, and names what failed where the
  deploy knows it: the service that did not come up, or each requirement the
  set or its tree left unmet (#1433), cut to the mailbox's 500 characters. A pass that could not read main tried no
  release and reports nothing. A report the mailbox will never take (too
  big, or the release has used its 99 names) is dropped and counted;
  one it cannot take yet stays, in order. A deploy never waits on the
  mailbox or fails for it.
- **Loud.** A tick that cannot start (its lock, its host), read the asks,
  its cursor, main or the release applied, or write the marker,
  and a report that cannot be put, are counted in `state.json`
  (`relay_failed`, `report_failed`), exported as
  `home_deploy_relay_failures{step}`; `DeployRelayFailing` fires at 3 in an
  hour. Only the newest five asks are fetched, newest first. One that is
  gone or not what its listing said is counted and passed over, so no one
  item holds the relay; one the mailbox could not give back this tick
  (unreachable, 5xx) holds the cursor, counted, and is read again. A report
  the mailbox refuses (422) stays queued, counted, for a Worker that takes it. Nothing the relay reads is taken as empty when it cannot be read:
  `state.json`, the outbox and the release applied each stop the step,
  counted, never written anew from nothing. `state.json` is read strictly
  everywhere (`Demand::read_state`): a tick that cannot read it fails, ask
  or none, and an on-demand pass that cannot read it is refused, its marker
  cleared and the record left as it is, which file_host's
  `HomeFailuresOpen` (at `read_state`) tells the owner. So a garbled
  record never heals by itself: no on-demand or relayed deploy runs until
  someone repairs it (`make home-deploy` never reads it). An outbox or
  cursor that cannot be written, a report that never reached the outbox,
  and each report dropped past the outbox's 20 are counted
  (`report_failed`, `relay_failed`); `make home-deploy` knows no
  `state.json`, so a report it loses is said to the owner running it, not
  counted. A report that never reached the outbox is never the last
  reported, so the same one is queued again, not
  skipped as a repeat (#1326). The relay's pass counts a release main moved
  past as `superseded` and one already applied as `already_applied`, each
  its own `home_deploy_runs{outcome}`.
- **Its reach.** Whoever holds the token that writes asks can at most have
  home apply main's current release once per ask, the reach `/compat`
  already has: an ask's serial is compared, never followed, and names no
  commit, image or path. The mailbox is reached with `file_host`'s own
  `MAILBOX_URL` and `MAILBOX_TOKEN`, decrypted from the applied release's
  `deploy/home/file_host.sops.env` by sops as the checkout's user, through
  curl with the token on its standard input: no new variable.
- **Its binary.** Every unit the module declares (the relay and the
  on-demand deploy) runs the envctl built from the commit the module itself
  came from: the flake's `packages.envctl` (`nix/envctl`), which
  `nixosModules.home-deploy` sets and asserts, so a host cannot replace it
  (not even with `mkForce`). Built with the dev profile, as `make envctl`
  did: release's `panic = "abort"` would skip the on-demand deploy's crash
  record and leave its marker. The units are not restarted by the upgrade
  that changes them, so no pass is stopped midway. Home builds it
  in the nightly upgrade that installs the module, never on a tick or a
  deploy, and never in the owner's checkout, which the deploy does not move
  (C118): a build there ran whatever the owner last pulled, so the relay,
  newer than that, failed every tick unseen (server#1333). So envctl reaches
  home with the module, when the coordinator bumps paulgsc/dotfiles' `server`
  input, not with main's release; `make home-deploy`, run by the owner,
  still builds in the checkout. Held by `nix/modules/test.nix` ("every unit
  runs the module's own envctl") and Lint's `NixOS modules` build of it.
- **Gaps.** The relay's cursor (`relay.json`) lost reads every ask again,
  which is harmless: only the newest counts, and an applied release is not
  newer. Nothing archives the two folders yet; they grow by one item per ask
  and per deploy.

## What a turned-down release means

A release pull request someone closes is not remembered. The next run
proposes the newest published set again, the turned-down image included if
it is still the newest. To keep an image off home, publish its fix: its newer
changeset replaces it. Remembering refusals would bring back state that runs
carry, against RL2.

## Where each part lives

| Part | File |
|---|---|
| The release | `deploy/home/release.json` |
| Compose reads it | `infra/compose/*.yml` (`${IMAGE_*}`), `apps/envctl/src/release.rs` |
| What the deploy's gate reads: each service's `healthy` (R5, #794; file-host, kokoro, rust-runner, orchestrator, render) | `infra/compose/*.yml` (`healthcheck:`), render's beat in `infra/render/render-calls.sh` |
| CI reconciles it | `scripts/release_lock.py`, `.github/workflows/release-lock.yml` |
| Third-party pins refresh (RL8) | `release_lock.py --third-party` and `--third-party-due`, release-lock.yml's daily `schedule` |
| What a newer render waits for (RL13) | `release_lock.py --leaves-open`, release-lock.yml's `push` and `workflow_run` |
| Called after a server publish | `.github/workflows/publish-image-changesets.yml` (`release`) |
| The set check | `scripts/check_release.py` (CI), `apps/envctl/src/release/constraints.rs` (deploy) |
| Each image's labels | `infra/docker/Dockerfile.*`; render's in some-ui (U2, #792) |
| The deploy applies a release whole | `apps/envctl/src/deploy.rs` (`make home-deploy`, `nix/modules/home-deploy.nix`) |
| The relay: the coordinator's asks, home's reports | `apps/envctl/src/relay.rs` (`envctl relay`, `nix/modules/home-deploy.nix`'s timer), paulgsc/some-ui `apps/mailbox` |
| The envctl home's units run (the module's own commit) | `nix/envctl/default.nix`, `flake.nix` (`packages.envctl`, `nixosModules.home-deploy`) |
| What compose may mount from a release's tree | `apps/envctl/src/mounts.rs` (RL10) |
| The guard (RL12) | `scripts/check_home_guard.py` (Lint's `Home guard`), `apps/envctl/src/compose.rs` (`home_refusal`), `infra/compose/dev.build.yml` |
