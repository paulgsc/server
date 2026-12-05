# The web study nudge (retired)

**Retired on 2026-12-05.** The owner's call: "Phone only, retire presence and the web nudge"
(paulgsc/some-ui#3690, #3691). This page says what it was and why it went. What home still
serves the study app is in [docs/study-app.md](./study-app.md).

## What it was

Home decided when to interrupt a learner who had drifted from their study, and told the
browser by Web Push:

- **Signals in.** The browser posted study events to `POST /signals` (and `POST /outcomes`
  derived one from a poorly scored block). Each folded into a per-subject engagement charge,
  a decaying vector over presence, momentum, mastery and freshness (`crates/intervention`,
  `crates/study_domain`, `engagement_charge`), and the instant the charge would cross its
  threshold was solved once and written to an index (`engagement_gate.eligible_at`).
- **A waker that discovered rather than decided.** Every five minutes `nudge::waker` read the
  subjects whose instant had passed, checked quiet hours, consent and presence, proposed a
  session when none was prepared (the recommender, provisioning and naming in
  `activity_repo`), and sent the nudge through `push_kit` to each subscribed browser
  (`/push/*`, `push_subscriptions`). New lessons and activities were one epoch
  (`curriculum_publication`), not a fan-out.
- **Presence.** While the dashboard was open the browser renewed a lease
  (`POST /presence/lease`, `presence_leases`), so a learner mid-study was not nudged.
- **Its invariants** held the shape: O(1) work per signal, O(1) state per subject, no
  (signal × subject) table, the waker's only query an indexed range read, and every pass
  bounded by its batch and deadline alone. The ledger tracked them as the study-nudge family
  (NW1-NW3).

## Why it went

The phone schedules its own study notifications (`decideNudge` in paulgsc/some-ui, run on the
device), and the owner almost never studies in the browser. Presence existed only to stop the
web nudge firing mid-study, and nothing on the phone read a lease. So the server's engine, its
web push delivery and presence served a client nobody used. The some-ui half landed first:
some-ui#3693 stopped the browser subscribing to push or posting signals, and #3692 removed the
phone's presence lease.

## What was removed, and what stays

Removed: the `/push/*`, `/signals` and `/presence/lease` routes; `file_host::nudge` and its
waker metrics and alerts; the crates `push_kit`, `push_repo`, `presence_repo`,
`engagement_repo`, `intervention`, `study_domain` and `publication_repo`; `activity_repo`'s
recommender, provisioning and naming, and the `dump-proposed-session` and
`dump-provisioned-session` fixtures; the eight `NUDGE_*`, `VAPID_*`,
`RECOMMENDER_USES_OUTCOMES` and `APP_BASE_URL` variables; and the tables `presence_leases`,
`push_subscriptions`, `engagement_charge`, `engagement_gate` and `curriculum_publication`
(`migrations/20261205000100_retire_web_study_nudge`, a discard ruled by the owner's call; none
held the owner's record).

Stays: `intervention_log`, what the waker decided, kept for good by the owner's earlier call
(2026-11-29, S12 call 1 #492: "Stop deleting, keep all"), with no writer now. `POST /outcomes`
still records each block in `activity_outcome`. Sessions the waker proposed keep
`origin: system`.

The design as it stood is in this file's history, at the commit before the retirement.
