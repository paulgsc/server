// copy-panels.libsonnet
//
// STORAGE's row on the second copy of home's database, on the other disk
// (docs/database-copy.md). Its series are written by infra/database-copy/copy.sh to a
// file node_exporter reads (infra/compose/database-copy.yml).

local ds = { type: 'prometheus', uid: 'prometheus' };

// A figure that must never read as fine reads so when nothing measured it.
local unmeasured = [{ type: 'value', options: { '-1': { text: 'NOT MEASURED', color: 'red' } } }];

local stat(title, description, expr, unit, steps, mappings=[]) = {
  title: title,
  description: description,
  type: 'stat',
  datasource: ds,
  targets: [{ expr: expr, instant: true, refId: 'A' }],
  fieldConfig: {
    defaults: {
      unit: unit,
      color: { mode: 'thresholds' },
      thresholds: { mode: 'absolute', steps: steps },
      mappings: mappings,
      noValue: 'no data',
    },
    overrides: [],
  },
  options: {
    colorMode: 'value',
    graphMode: 'none',
    justifyMode: 'center',
    orientation: 'horizontal',
    reduceOptions: { calcs: ['lastNotNull'], values: false },
    textMode: 'value',
  },
};

{
  // Red where DatabaseCopyStale tells.
  age: stat(
    'SECOND COPY',
    "How long since the copy on the other disk, proven to restore, held everything the backup did. It is made every hour. Red past 3 hours, and when nothing says.",
    '(time() - max(database_copy_timestamp_seconds)) or vector(-1)',
    's',
    [{ color: 'red', value: null }, { color: 'green', value: -600 }, { color: 'orange', value: 7200 }, { color: 'red', value: 10800 }],
    unmeasured,
  ),

  proven: stat(
    'LAST RESTORE THAT WORKED',
    "How long since a restore from the second copy came out whole. One is tried of each daily snapshot. Red past 50 hours, and when none ever has.",
    '(time() - max(database_copy_proven_timestamp_seconds)) or vector(-1)',
    's',
    [{ color: 'green', value: null }, { color: 'orange', value: 90000 }, { color: 'red', value: 180000 }],
    unmeasured,
  ),

  bytes: stat(
    'WHAT IT TAKES',
    "The second copy's bytes on its disk: about four whole copies, each kept 71 hours, and any set aside. copy.sh's LIMIT bounds it.",
    'max(database_copy_bytes)',
    'bytes',
    [{ color: 'blue', value: null }],
  ),
}
