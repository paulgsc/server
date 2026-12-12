# clock_repo

Clock's records (paulgsc/some-ui#3705, CLK2): each thing the owner told Clock
on the phone (a check-in, a skipped practice, a corrected shift, an event),
each plan Clock made or guess it dropped, and each tune the owner accepted
or declined (paulgsc/some-ui#3714, CLK11: a predictor's parameter moved after
a bias held for weeks; the phone measures and proposes, home only keeps),
each mode the owner set on the phone's dial (paulgsc/some-ui#3845), each
step of a routine they marked done (with no time of its own) or skipped, and
each answer they gave to a change Clock learned and proposed (a context made
its own case, a standing nudge on the dial), as
`clock_record` keeps them.
One table for every kind; append-only, one record per id, per subject; read
back by a range of days.

The phone's own rule for a record (`apps/www/src/lib/clock/record.ts`,
`isClockRecord`) is held here too, kind by kind, as closed types: home keeps
nothing the phone would refuse to read back. The record is stored as
canonical JSON, nothing in it normalised, so the answer is the record the
phone sent (which it compares canonically), and "the same record" is the same
canonical text, whatever order its keys came in.

The rules are in `src/lib.rs` and in
`migrations/20261207000200_create_clock_record.up.sql`, which
`migrations/20261207000800_add_tune_to_clock_record.up.sql` rebuilt to
add `tune` and `migrations/20261211000100_add_mode_to_clock_record.up.sql`
to add `mode`; `migrations/20261212000100_hold_clock_record_kinds_in_the_type.up.sql`
dropped the kind CHECK (#1451), so `step`, `answer` and any later kind is a `Kind`
variant and no migration. The one caller is
`file_host`'s `handlers::clock`.
