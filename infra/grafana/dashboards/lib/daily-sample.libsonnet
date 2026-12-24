// daily-sample.libsonnet
//
// SZ3 (paulgsc/server#1665): a STORAGE figure read from home's daily
// storage_sample is drawn only while that sample is at most 50 hours old. One
// missed UTC day leaves it about 49 hours old at most while home is up, so past
// 50 a second went unmeasured too, or the machine slept, and the panel says "no
// data", never an old number as today's.
//
// Asked of Prometheus, not of file_host, so it holds whatever stopped the
// measuring or the gauges. StorageSampleStale (infra/prometheus/rules/home.yml)
// tells the owner an hour later. home.test.yml tests a copy of this
// expression: change one, change both.
{
  guard: ' and on() (time() - max(storage_sample_timestamp_seconds)) <= 180000',

  // A panel's target, drawn only from a sample that is not old.
  sampled(target):: target { expr: '(' + target.expr + ')' + $.guard },
}
