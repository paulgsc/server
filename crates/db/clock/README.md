# clock_repo

Clock's records (paulgsc/some-ui#3705, CLK2): each thing the owner told Clock
on the phone (a check-in, a skipped practice, a corrected shift, an event)
and each plan Clock made or guess it dropped, as `clock_record` keeps them.
One table for every kind; append-only, one record per id, per subject; read
back by a range of days.

The phone's own rule for a record (`apps/www/src/lib/clock/record.ts`,
`isClockRecord`) is held here too, kind by kind, as closed types: home keeps
nothing the phone would refuse to read back. The record is stored as
canonical JSON, nothing in it normalised, so the answer is the record the
phone sent (which it compares canonically), and "the same record" is the same
canonical text, whatever order its keys came in.

The rules are in `src/lib.rs` and in
`migrations/20261207000200_create_clock_record.up.sql`. The one caller is
`file_host`'s `handlers::clock`.
