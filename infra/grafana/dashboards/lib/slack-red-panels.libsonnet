// slack-red-panels.libsonnet
//
// SLACK RED (SR1, the owner 2026-11-29: "no red Slack events 99% of the
// time"): the share of the last 30 days anything that reaches Slack was
// firing, against the 1% it may be (infra/prometheus/rules/slack-red.yml).
// PIPELINES shows it above its graphs, because the graphs are where the red
// came from.
local glance = import 'glance.libsonnet';

// Green under 1%, red at it: the line is the promise, not a guess.
local budget = glance.steps([
  { color: glance.green, value: null },
  { color: glance.red, value: 0.01 },
]);

local height = 5;

local share = glance.sparkStat(
  'SLACK RED, 30 DAYS',
  'The share of the last 30 days that an alert reaching Slack was firing: any Prometheus alert (home-alerts.yml forwards each) or Grafana\'s ERROR-level events rule. The promise (SR1) is under 1%; red at 1% and over, when SlackRedBudgetSpent tells Slack once a day. Over the days Prometheus has, until it has 30. No data means the recording rule has not run (rules/slack-red.yml), not that Slack is quiet.',
  'slack:red:ratio30d',
  'percentunit',
  budget,
  decimals=2,
) + {
  fieldConfig+: { defaults+: { min: 0, noValue: 'no data' } },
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
    share { id: id, gridPos: { x: 0, y: y, w: 16, h: height } },
    now { id: id + 1, gridPos: { x: 16, y: y, w: 8, h: height } },
  ],
}
