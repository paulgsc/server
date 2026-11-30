// slack-red-panels.libsonnet
//
// SLACK RED (SR1, the owner 2026-11-29: "no red Slack events 99% of the
// time"): the share of the last 30 days anything that reaches Slack was
// firing, against the 1% it may be (infra/prometheus/rules/slack-red.yml).
// PIPELINES shows it above its graphs, because the graphs are where the red
// came from.
local glance = import 'glance.libsonnet';

// Green up to 1%, red past it, as SlackRedBudgetSpent reads it: the line is
// the promise, not a guess.
local budget = glance.steps([
  { color: glance.green, value: null },
  { color: glance.red, value: 0.0100001 },
]);

local height = 5;

local share = glance.sparkStat(
  'SLACK RED, 30 DAYS',
  'The share of the last 30 days that an alert reaching Slack was firing: any Prometheus alert (home-alerts.yml forwards each) or Grafana\'s ERROR-level events rule. The promise (SR1) is 1% at most; red past it. SlackRedBudgetSpent tells Slack once a day, from the 7th day measured (DAYS MEASURED). Over the days Prometheus has, up to 30. It reads low by what Slack shows red that Prometheus cannot see: Grafana\'s own datasource errors, and each alert\'s minutes until its resolved message (rules/slack-red.yml). No data means the recording rule has not run (rules/slack-red.yml), not that Slack is quiet.',
  'slack:red:ratio30d',
  'percentunit',
  budget,
  decimals=2,
) + {
  fieldConfig+: { defaults+: { min: 0, noValue: 'no data' } },
};

// How many days the share is over: 30 once Prometheus holds them. Fewer
// after 30 days of the rule means the 10 GB size cap dropped the oldest,
// and the share is over less than it says (monitoring.yml).
local days = glance.sparkStat(
  'DAYS MEASURED',
  'The days of slack:red the 30-day share averages: it grows to 30 from when the rule first ran. Fewer than 30 after that means Prometheus no longer holds them (its 10 GB size cap won), so the share covers fewer days than its title says. No data means the recording rule has not run.',
  'count_over_time(slack:red:ratio1h[30d]) / 288',
  'none',
  glance.steps([{ color: glance.amber, value: null }, { color: glance.green, value: 29.9 }]),
  decimals=1,
) + {
  fieldConfig+: { defaults+: { noValue: 'no data' } },
};

local now = glance.sparkStat(
  'SLACK RED NOW',
  'Whether anything that reaches Slack is firing now (1) or not (0), the series the 30-day share averages.',
  'slack:red',
  'none',
  glance.steps([{ color: glance.green, value: null }, { color: glance.red, value: 1 }]),
) + {
  fieldConfig+: { defaults+: { noValue: 'no data', mappings: [{ type: 'value', options: { '0': { text: 'quiet' }, '1': { text: 'red' } } }] } },
};

{
  height:: height,
  // The two tiles, from `y`, ids from `id`.
  row(y, id):: [
    share { id: id, gridPos: { x: 0, y: y, w: 12, h: height } },
    days { id: id + 2, gridPos: { x: 12, y: y, w: 6, h: height } },
    now { id: id + 1, gridPos: { x: 18, y: y, w: 6, h: height } },
  ],
}
