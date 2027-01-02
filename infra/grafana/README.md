# Grafana dashboards

Sources live in `dashboards/*.jsonnet` (plus `dashboards/lib/`), built by
`scripts/build.sh` into `generated/*.json`, which Grafana loads read-only
via `infra/compose/monitoring.yml`'s `dashboard-builder` + `grafana`
services. The builder runs on every `up`, and Grafana starts only once it
has succeeded (`depends_on: dashboard-builder: service_completed_successfully`),
so `generated/*.json` is build output and is not checked in
(`generated/.gitignore`): the sources are the only copy, and nothing can
drift from them. To see a dashboard's JSON without the stack, run the
builder: `make compose ARGS="run --rm dashboard-builder"`.

Every panel's query is checked against what this workspace actually emits
by `scripts/check_metric_contract.py` (#217) — see
`docs/dashboard-honesty.md` for the rule that check exists to enforce, and
why "no data" and "healthy" have to be visually different states.
`docs/fault-conditions.md` (#213) is the companion definition for the six
conditions `dashboard.jsonnet`'s HEALTH row renders a verdict on.

## Active dashboards

| Dashboard | Answers | Backed by | Owning epic |
|---|---|---|---|
| `dashboard.jsonnet` | First screen: is file_host in a fault state (six conditions, `docs/fault-conditions.md`); what are its traffic, real WS clients, p95 latency, availability and restarts (golden signals, with trend sparklines); are the other services up, and when weren't they (a per-service timeline). Below: traffic/latency/errors, what each service costs the host (CPU and memory vs its limit, disk I/O, disk space), and the WebSocket internals. Collapsed drill-downs: connection lifecycle, rate limiting, the nudge waker, cache/storage. Panel layer: `lib/health-panels`, `lib/overview-panels` (+ `lib/glance` constructors). | `up`, `dependency_up`, `http_requests_total`/`http_request_duration_seconds`, `refusals_total`, `service_info`, `process_start_time_seconds`, `ws_connections`/`ws_connection_lifecycle_total`/`ws_connection_duration_seconds`/`ws_client_connections{client_type="probe"\|...}`, `sqlite_pool_size`/`sqlite_pool_idle`, `rate_limit_decisions_total`/`rate_limit_tokens_available`/`rate_limit_active_clients`/`rate_limit_capacity_per_minute` (file_host, `metrics` facade), `nudge_waker_due_subjects`/`nudge_waker_verdicts_total`/`nudge_waker_enabled` (file_host `nudge::waker`, `metrics` facade), `container_*` (cadvisor) and `namedprocess_*` (process-exporter) for the Metal row, `node_filesystem_*` (node_exporter), `redis_up` (redis_exporter), `gnatsd_varz_*` (nats-exporter), `cache_hits_total`/`cache_misses_total` (some-cache), `probe_success`/`probe_duration_seconds` (blackbox-exporter), `operation_duration_seconds` | #212 (G2/G3), #213 (F1–F5), #214 (C1–C4), #215 (A1–A3) |
| `pipelines.jsonnet` ("PIPELINES") | How long has Slack been red over 30 days, against the 1% it may be (SLACK RED, SR1; `lib/slack-red-panels`)? Is any step of a chained process broken, and which one? Each process of the assurance ledger as a node graph (`lib/pipelines.json`, drawn by `lib/pipeline-panels`): red while one of a step's alerts fires, orange while one is pending, green while none is, gray for a step someone else runs. Click a node for the alerts it reads and its dashboard. `scripts/check_pipeline_graph.py` holds the graphs to the ledger's segments and to the alert rules. | `ALERTS`, `slack:red`/`slack:red:ratio30d` (`rules/slack-red.yml`) | server#692 |
| `sys-dashboard.jsonnet` | Is the host itself healthy — CPU, memory, disk, network? | `node_*` (node_exporter) | #212 (G2/G3) |
| `processor.jsonnet` ("WHO DUNNIT") | Mechanical sympathy: is any resource busy (utilisation) or making anything wait (PSI, throttling), who is responsible (ranked per process and per container), and can the process numbers be trusted (CPU ACCOUNTED). AT REST: what home and each container cost while nothing is being worked on, its idle footprint (`docs/home-compute.md`, "At rest"). Collapsed: the original hang forensics. Panel layer: `lib/sympathy-panels` (+ `lib/glance`), `lib/idle-panels`, `lib/forensic-panels`. | `namedprocess_*` (process-exporter), `container_*` (cadvisor), `node_*` incl. `node_pressure_*`, `lane_idle` (file_host `call_weeks::lane`), `up`, `ALERTS` | #212 (G2/G3) |
| `cache-dashboard.jsonnet` | Is `some-cache`'s hit rate healthy, and is the dedup guard absorbing thundering herds? | `cache_hits_total`, `cache_misses_total`, `cache_fetch_duration_seconds`, `cache_dedup_waiters_total` (some-cache, `metrics` facade, namespace-labeled) | #212 (G2/G3/G4 — rewritten from a 14-fake-name version) |
| `mailbox.jsonnet` ("MAILBOX") | Is home reading the Jobs mailbox: is the poller on, still asking, failing (and why), and did a digest arrive in the last day? And how the Jobs mail check goes, never in counts. Panel layer: `lib/mailbox-panels`. | `mailbox_poll_enabled`/`mailbox_poll_interval_seconds`/`mailbox_poll_last_attempt_timestamp_seconds`/`mailbox_poll_failing`/`mailbox_poll_items_kept_total`/`mailbox_poll_items_refused_total`/`mailbox_poll_items_handed_total`/`mailbox_poll_last_pass_duration_seconds` (file_host `mailbox`, `metrics` facade); `mail_run_state`/`mail_run_missed`/`mail_run_left`/`mail_run_finished_timestamp_seconds`/`mail_trash_fails`/`mail_unread_since_timestamp_seconds` (file_host `mail_watch`) | paulgsc/some-ui#1984 (the mailbox), Stage 3 |
| `transcribe.jsonnet` ("TRANSCRIBE") | Is home hearing the owner's voice notes: is the worker on, still looking, failing on storage, and how many notes were heard or not in the last day, and how long each takes? Panel layer: `lib/transcribe-panels`. | `transcribe_enabled`/`transcribe_last_attempt_timestamp_seconds`/`transcribe_pass_failing`/`transcribe_attempts_total`/`transcribe_attempt_seconds` (file_host `transcribe`, `metrics` facade) | #460 (voice notes), VOICE2 |
| `game-feed.jsonnet` ("GAME FEED") | Is home following the week's NFL games: is the worker on, still waking, failing on storage, how many games it follows, whether the scoreboard is asleep between games and until when, how many teams are chosen, how many plays it added in the last day, and what each fetch came back as? Panel layer: `lib/game-feed-panels`. | `game_feed_enabled`/`game_feed_last_attempt_timestamp_seconds`/`game_feed_pass_failing`/`game_feed_games_followed`/`game_feed_asleep`/`game_feed_next_fetch_timestamp_seconds`/`game_feed_teams_chosen`/`game_feed_plays_added_total`/`game_feed_fetches_total` (file_host `game_feed`, `metrics` facade) | paulgsc/some-ui#2076 (GWB2) |
| `outbound.jsonnet` ("OUTBOUND") | What does home call on the outside, how often, and how did it go: requests per minute by caller and by host, what was refused or got no answer (by outcome), how long an answer takes, and the bytes; and, as the catch-all for the containers that are not file_host (render, kokoro, the orchestrator...), every container's network sent and received. Panel layer: `lib/outbound-panels`. | `outbound_requests_total{caller,host,outcome}`/`outbound_request_duration_seconds`/`outbound_sent_bytes_total`/`outbound_received_bytes_total` (`crates/outbound`, the one constructor every HTTP client in file_host and its crates is built by; `metrics` facade), `container_network_transmit_bytes_total`/`container_network_receive_bytes_total` (cadvisor) | paulgsc/some-ui#3330 |
| `storage.jsonnet` ("STORAGE") | What home's database keeps and how fast it grows: its size, free pages and WAL now; its growth per day over 7 days against 90 days (the ratio is the regime-change signal); each table's share of the week's growth; the largest tables; free disk ÷ the 7-day rate (runway); and whether the daily sample is still being taken and what it costs; and how long since its backup last held its newest transaction. The 90-day window outlasts Prometheus's 32 days, so the server reads them from its own `storage_sample` table and exports them as gauges (`docs/storage.md`). Panel layer: `lib/storage-panels`. | `sqlite_db_bytes`/`sqlite_freelist_bytes`/`sqlite_wal_bytes` (file_host `metrics::periodic`, 10 s), `storage_sample_bytes`/`storage_table_growth_7d_bytes`/`storage_growth_bytes_per_day`/`storage_growth_span_days`/`storage_runway_days`/`storage_sample_timestamp_seconds`/`storage_sample_failing`/`storage_sample_last_pass_duration_seconds`/`storage_sample_pass_deadline_seconds` (file_host `storage`, `metrics` facade), `database_backup_current_timestamp_seconds` (file-host-backup-watch, `backup_watch`), `up` | #541 (STORAGE), STORAGE1 #542 |
| `upgrades.jsonnet` ("UPGRADES") | Did last night's NixOS + home-manager upgrade land: is it GOOD (both units succeeded, system and home both on `main`, capture working), which check failed, what it printed, how many hours since a run and since a good one, and how many of the last 7/30/90 nights were good? Panel layer: `lib/upgrade-panels`. | `upgrade_*` — node_exporter's textfile collector (`--collector.textfile.directory`, `infra/compose/monitoring.yml`), from a file paulgsc/dotfiles `nixos/auto-upgrade/report.sh` writes after each run; `node_textfile_scrape_error`, `up` | paulgsc/dotfiles `docs/auto-upgrade.md` |

**OUTBOUND and the game feed's own fetch counts.** Every game feed request is
on OUTBOUND as `outbound_requests_total{caller="game_feed"}`, by status class.
GAME FEED's `game_feed_fetches_total{kind}` is kept beside it as a narrower view,
not a duplicate. Its kinds say what the answer *meant* to the feed (a
`scoreboard`, `summary` or `schedule` kept and read; an answer kept but
`rate_limited`, `status`, `not_json`, `not_an_object` or `not_asked`), which a status class cannot; and its
no-answer kinds (`timeout`, `connect`, `transport`) cover the whole read, body
included, where OUTBOUND's outcome ends at the answer's headers, so a body
that stalls is a `timeout` there and `ok` on OUTBOUND. It is also what the feed
backs off on. Read OUTBOUND for how much home asks ESPN; read GAME FEED for
whether the answers were any use. The mailbox's `mailbox_poll_*` and its bell's
`mailbox_bell_*` stay on MAILBOX for the same reason. The bell is a WebSocket,
not an HTTP request, so it is not on OUTBOUND's `outbound_*` series; its bytes
are in the container row.

Every dashboard above binds to the one provisioned Prometheus datasource —
`infra/grafana/provisioning/datasources/datasources.yml` pins `uid:
prometheus`, and `dashboards/lib/config.libsonnet` is the single jsonnet-side
definition every panel takes it from (#218).

## Alerts

Two paths reach the owner, both through the Slack contact point in
`provisioning/alerting/file-host-errors.yml` (`FILE_HOST_ALERT_SLACK_WEBHOOK_URL`):

- **ERROR-level events**, counted by target (`file-host-errors.yml`).
- **What home owes and did not do** (AS7, #525): a stopped mailbox poller,
  nudge waker or game feed, a watcher whose stamp is gone, a watcher whose
  every pass fails (the voice-note transcriber's too), a routine run that
  never came, something the owner sent a routine left three days with no answer (`SentUnanswered`), something
  that has waited on a phone through an opening of the app (`PhoneStuck`) or that home has refused for a day (`PhoneRefused`), file_host not answering, and a host that has stopped answering
  one of home's workers (`OutboundNoAnswer`) or keeps refusing the game feed
  (`OutboundRefused`), both from the OUTBOUND series. Prometheus evaluates
  `infra/prometheus/rules/home.yml`, which `rules/home*.test.yml` prove with
  `promtool test rules` in CI. Prometheus has no Alertmanager, so
  `provisioning/alerting/home-alerts.yml` reads what fires from `ALERTS`
  and sends one message per alert.

**How long Slack is red** (SR1, the owner 2026-11-29: "no red Slack events
99% of the time"): `infra/prometheus/rules/slack-red.yml` records `slack:red`,
1 while either path above has anything firing, and its share of the last 30
days, `slack:red:ratio30d`, shown as SLACK RED at the top of PIPELINES against
the 1% it may be. `SlackRedBudgetSpent` fires once the share passes 1%, and
its own route here sends it once a day, not every 4 hours, and leaves it out
of the share. The Grafana path's condition is restated in that rule file:
change one, change both. Prometheus keeps 32 days for it
(`infra/compose/monitoring.yml`); DAYS MEASURED says how many it holds. The
share reads low by red Slack shows that Prometheus cannot see: Grafana's own
datasource errors while Prometheus is down, and each alert's minutes between
resolving and its resolved message.

**Delivery is not tested by CI.** Whether a message reaches the owner depends
on the webhook set on home. Test it once after deploying, and again whenever
the contact point changes: in Grafana, Alerting → Contact points →
`file-host-operations` → Test. Record the date on paulgsc/some-ui's ledger
(MI3, NW2, GA4, RR2): until then, those promises can't say an alert reaches
the owner.

## Parked

`dashboards/parked/` holds designs whose queries assume metrics that don't
exist yet — `scripts/build.sh`'s own `find . -maxdepth 1 -name '*.jsonnet'`
already skips anything not directly under `dashboards/`, so parking is
"excluded from the build, kept for the epic that will finish it," not
"deleted." `scripts/check_metric_contract.py` skips `parked/` for the same
reason: a parked dashboard's query isn't a claim Grafana is currently making.

| Dashboard | Assumes | Returns via |
|---|---|---|
| `ws-dashboard.jsonnet` | `ws_connection_*`/`ws_client_*` — registered in `apps/servers/file_host/src/websocket/connection/instrument.rs` via the raw `prometheus` crate, but every recording macro has zero call sites, so nothing ever dereferences the `lazy_static` | superseded: #214 (C1) moved the surviving families onto the `metrics` facade and #214 (C4) reclaimed this file's panel designs into `lib/clients-panels.libsonnet`. Kept parked rather than deleted — `client_type_distribution`/`message_rate`/etc. are already dashboarded, but this file is the record of the original mock-up. |

## Removed

`lib/health.libsonnet`, `lib/latency.libsonnet`, `lib/alerts.libsonnet` — all
three imported `grafonnet/grafana.libsonnet`, a library not vendored
anywhere in this repo, so none of them could have compiled if referenced.
Zero dashboards imported them. `alerts.libsonnet` additionally defined
Grafana alert rules with no provisioning directory to load them into. See
#220.

`forensic-panels.libsonnet`'s `requestRateInvariant` panel (queried
`http_requests_total`, same missing premise `parked/rate-limit.jsonnet` had)
was removed rather than parked — it has no dashboard of its own to park
into, and `processor.jsonnet`'s other 17 panels are real.

`parked/rate-limit.jsonnet` and `parked/rate-limiting/rate-limit.libsonnet`
— #215 (A3/#232) is the "[ABUSE] epic" this file's own header said it was
waiting for. Unlike `ws-dashboard.jsonnet` above, nothing here was worth
keeping as a record: every panel's design (the four-stat refusal row, the
contradiction/invariant panel) is reclaimed into `lib/abuse-panels.libsonnet`
and wired into `dashboard.jsonnet`'s ABUSE row, on the metrics this epic
actually shipped rather than the client-IP-labelled ones the parked queries
assumed (`http_requests_total_by_client` is still unbounded cardinality, per
#222's own non-goals — the reclaimed `topClients` panel is gone for that
reason, not an oversight).
