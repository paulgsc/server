# Fault conditions (#213)

## The question, and why it needed a strict definition

"Is my server in a fault state" doesn't compile as a dashboard panel until
it's broken into predicates — each one either true or not, each separately
observable and separately falsifiable. Before this epic, the only thing
claiming to answer this question was `/health`, and it answered with a
string literal that consulted nothing. A service in any of the six states
below looked identical to a healthy one.

**Resource pressure is not a fault state.** High CPU, high RSS, and a
growing disk footprint are *sizing* facts, not fault conditions — a service
at 90% of its memory limit and serving every request correctly is not
faulted, it is expensive. The only overlap with sizing is condition #4
below, and only where saturation is *observed as refused work*, never
inferred from a resource ceiling.

## The six conditions

### 1. Unreachable {#unreachable}

`up{job=...} == 0`. The process is gone or the scrape path broke.
Distinguishable from every other row *only* because the others require a
live scrape to even be false — this is the one that fires when nothing else
can be evaluated at all.

### 2. Dependency down {#dependency-down}

`/ready` non-200, per-dependency gauge. SQLite pool exhausted, NATS
disconnected, Redis unreachable — before #221 (F1), all three were invisible
until a request happened to fail. `handlers::readiness` checks each with a
bounded timeout and exports
`dependency_up{dependency="sqlite"|"nats"|"redis"|"schema"}`.

`schema` is the one that isn't a connection: the database is reachable but
hasn't applied every migration this binary embeds (`crate::schema`) —
before AS16, typically a local SQLite file nobody ran `sqlx migrate run` on after pulling.
`cargo check` and CI can't see it, because both check queries against a
database they just migrated themselves. `/ready`'s body names the pending
migrations; DEPS renders it as `schema down`.

Its migrate step applies them (AS16, #563; C1620; `file_host::migrate`):
`file_host --migrate`, home's `file-host-migrate`, which compose runs to
completion before it starts the server. It backs the database up first
(on home, Litestream's replica, caught up to the database before anything
is applied; under `make dev`, a verified `VACUUM INTO` copy), then applies
the pending migrations with the embedded `MIGRATOR`. On any failure it
exits non-zero with the reason as its last log line, and compose does not
start the server; on home the deploy runs the step alone before it
replaces anything (C1626), so the previous release still serves
(`envctl deploy`, AS18 #564; README.md, "Deploying to home"), and a
database ahead of its binary is one that binary serves. It refuses, rather
than migrates, a database file that is missing or never migrated, since
that is what an unmounted volume looks like; a new host passes
`--init-database` once. The server never migrates, and its start refuses
a database missing, never migrated or behind its build, naming the step
(`migrate::require_current`). So a running `file_host` with `schema` down
means the database changed under it (a restore by hand, say).

`/ready` answers in three levels, not one bit: its `status` is `ready`,
`degraded` (only a non-critical dependency is down; today that is `schema`
alone, and only for a migrated database behind its build) or `unavailable`
(a critical one is, a database never migrated or whose migrations can't be
read included). Each dependency says whether it
is `critical`. The status code stays 503 for anything short of `ready`, but
the container healthcheck (`file_host --health-check`) reads `status` and
fails only on `unavailable`, so a database behind its build leaves the
container healthy and serving, with DEPS red. Nothing in the monitoring
stack waits on a health check either (`scripts/check_scrape_inventory.py`),
so the dashboard and the alerts stay up to say what is wrong.

Since a degraded home stays up, red DEPS alone would let it sit for days, so
a schema down for 5 minutes is an alert, `DatabaseBehindBuild` in
`infra/prometheus/rules/home.yml` (AS19, #565), sent to the owner like the
watchers' alerts. It does not depend on anyone asking `/ready`:
`metrics::periodic` re-checks every dependency and sets `dependency_up`
every 10 s, and the container healthcheck's asks set the same gauges from
the same checks.

Two cases look like schema drift and aren't, and both are named as what
they are. A database with no `_sqlx_migrations` table at all reads "never
migrated … empty or wrong database file (is its volume mounted?)": with
`create_if_missing`, an unmounted volume at boot yields a fresh empty file,
not an error. And when `sqlite` itself is down, `schema` reports "not
checked" and DEPS shows only `sqlite down` — one cause, one red.

### 3. Rejecting {#rejecting}

Elevated 5xx rate. `main.rs`'s tower stack already sheds and times out
(`LoadShedLayer`, `TimeoutLayer`) — before #222 (F2), both outcomes were
indistinguishable from success in every aggregate that existed.
`http_requests_total{status=~"5.."}` is what makes them visible.

### 4. Saturated {#saturated}

Admission-control refusals: load shedding, WS `ConnectionGuard` 503s,
permit-acquire timeouts. This is the fault state that *looks* healthiest
from every other angle — every request that *is* served stays fast, because
the slow ones were never admitted. `refusals_total{stage,reason}` (#223/F3)
is the only place this was ever counted.

An HTTP request is never kept waiting instead (AD4,
`apps/servers/file_host/src/admission.rs`): it is answered within 8 s, and
one home has no room for (every slot of the concurrency limit taken, no
database connection within 3 s, or the 8 s reached) is answered `503`
`service_overloaded` with `Retry-After` at once, counted as `load_shed`,
`pool_timeout` or `timeout`. Silence is what a phone reads as home away.

### 5. Stalled {#stalled}

No background pass has *started* within 3× its interval, or the last one to
finish failed. The `nudge` waker (see the [PUSH] epic, #236) is designed so
a quiet day and a dead loop produce byte-identical output: nothing. A
last-attempt timestamp gauge turns "nothing happened" into a comparison
against a known interval instead of a silence nobody can distinguish from
correctness.

Those are two different faults, and LOOPS names which: `STALLED` means
nothing is running to fail (the task died, or a pass is hung), while
`FAILING · <class>` means passes run and error, with the class
(`schema`/`locked`/`io`/`pool`/`other`, from
`nudge_waker_pass_failing{error}`) naming what to go and fix. A single
last-*success* timestamp read the same for both, so a database missing a
migration once looked exactly like a dead loop.

Not every deployment has a loop to judge. Nudges are off by default
(`NUDGE_ENABLED=false`), and a waker that was never started exports none of
its gauges — which LOOPS used to render as a blank tile and SIGNAL as
BLIND, on a perfectly healthy server. `nudge_waker_enabled` (0 or 1, set at
boot either way) makes "switched off" a stated fact: LOOPS reads `off` in
blue, neither green nor red, and SIGNAL stops expecting the waker's series.

### 6. Blind {#blind}

A series the dashboard depends on has no data. Established by the [GLANCE]
epic (#212, `docs/dashboard-honesty.md`). Listed here because being unable
to evaluate conditions #1–#5 is itself a fault state — and, before #212, was
the one this repo was actually in. A monitoring system that cannot
distinguish "nothing is wrong" from "I cannot tell" is not a monitoring
system.

## Where this is enforced

The HEALTH row at the top of `infra/grafana/dashboards/dashboard.jsonnet`
(#225/F5) renders all six as one row of stat panels: UP (#1), DEPS (#2),
ERRORS (#3), REFUSALS (#4), LOOPS (#5), SIGNAL (#6 — red the instant any of
the other five goes grey, so "five greens" and "five greys" can never be
mistaken for each other at a glance, and naming the first signal it lost —
`BLIND · deps` — rather than only that it lost one). Each panel links back to
its condition's anchor on this page.

Two rules keep the row legible rather than merely complete. **One cause, one
red:** ERRORS excludes `/ready`, whose 503 is DEPS's finding repeated to the
container healthcheck — counting it turned one down dependency into two red
panels. **The red names the cause:** DEPS and LOOPS render their finding as
text (`schema down`, `FAILING · schema`) rather than a count or a bare
STALLED, so the row answers "what", not only "whether". A text-mode tile has
one more obligation: Grafana hides its own "no data" placeholder in that
mode, so each one returns an explicit grey `no data` row when its source is
absent rather than rendering blank.
