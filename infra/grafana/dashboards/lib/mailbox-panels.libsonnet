// mailbox-panels.libsonnet
//
// The MAILBOX dashboard's panels. The Jobs mailbox (paulgsc/some-ui
// `apps/mailbox`) is where the owner's cloud routine leaves each day's job
// digest; file_host's `mailbox` poller reads it from there so the phone can
// take today's picks from home. Every series here comes from
// apps/servers/file_host/src/metrics/mailbox.rs.
//
// The healthy state is quiet: one digest a day, most passes finding nothing.
// So, as on the NUDGE row, "nothing kept" must not read like "nothing
// running": READING says whether the deployment runs the poller at all,
// SINCE LAST READ says whether it is still asking, and FAILING says whether
// the last pass ended early and why. No data stays grey (panel-defaults).

local ds = { type: 'prometheus', uid: 'prometheus' };

local stat(title, description, target, unit, steps, mappings=[]) = {
  title: title,
  description: description,
  type: 'stat',
  datasource: ds,
  targets: [target { instant: true, refId: 'A' }],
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

local series(title, description, targets, unit) = {
  title: title,
  description: description,
  type: 'timeseries',
  datasource: ds,
  targets: targets,
  fieldConfig: {
    defaults: {
      unit: unit,
      custom: { drawStyle: 'line', lineWidth: 1, fillOpacity: 10, spanNulls: false },
    },
    overrides: [],
  },
  options: { legend: { displayMode: 'list', placement: 'bottom' }, tooltip: { mode: 'multi' } },
};

{
  reading: stat(
    'READING',
    'Whether this home reads the Jobs mailbox at all (MAILBOX_ENABLED). OFF is a choice, not a fault.',
    { expr: 'mailbox_poll_enabled' },
    'none',
    [{ color: 'green', value: null }],
    [{ type: 'value', options: { '0': { text: 'OFF', color: '#8E8E8E' }, '1': { text: 'ON', color: 'green' } } }],
  ),

  archiving: stat(
    'ARCHIVING',
    'Whether this home archives old mailbox files (MAILBOX_ARCHIVE_TOKEN). OFF is a choice: the mailbox then keeps every file live.',
    { expr: 'mailbox_archive_enabled' },
    'none',
    [{ color: 'green', value: null }],
    [{ type: 'value', options: { '0': { text: 'OFF', color: '#8E8E8E' }, '1': { text: 'ON', color: 'green' } } }],
  ),

  // In intervals rather than seconds, so the threshold holds whatever
  // MAILBOX_SECONDS is: a pass is due every interval, and two missed is stuck.
  sinceLastRead: stat(
    'SINCE LAST READ',
    'Intervals since the poller last started a pass. Above 2, it has stopped asking: the task died or a pass hangs.',
    { expr: '(time() - mailbox_poll_last_attempt_timestamp_seconds) / mailbox_poll_interval_seconds' },
    'none',
    [{ color: 'green', value: null }, { color: 'red', value: 2 }],
  ) { fieldConfig+: { defaults+: { decimals: 1 } } },

  failing: stat(
    'FAILING',
    'How many reasons the last pass ended early: 0 is healthy. The panel below names the reason.',
    { expr: 'sum(mailbox_poll_failing)' },
    'none',
    [{ color: 'green', value: null }, { color: 'red', value: 1 }],
  ),

  keptToday: stat(
    'DIGESTS KEPT, 24H',
    'Files home kept from the mailbox in the last 24 hours. One a day is the routine working; zero for a whole day means no digest reached home. What the mail check read and its own records are not counted.',
    { expr: 'sum(increase(mailbox_poll_items_kept_total[24h]))' },
    'none',
    [{ color: 'red', value: null }, { color: 'green', value: 1 }],
  ) { fieldConfig+: { defaults+: { decimals: 0 } } },

  refusedToday: stat(
    'FILES REFUSED, 24H',
    'Files home read and would not keep in the last 24 hours: bytes not as listed, not JSON, or a held name with other bytes. Healthy is 0.',
    { expr: 'sum(increase(mailbox_poll_items_refused_total[24h]))' },
    'none',
    [{ color: 'green', value: null }, { color: 'red', value: 1 }],
  ) { fieldConfig+: { defaults+: { decimals: 0 } } },

  failingByWhy: series(
    'Why the last pass ended early',
    'One line per reason; 1 while the last pass failed for it. no_account means there is no account to keep files for (MAILBOX_SUBJECT names none, or it is unset and home has no account yet, or several); unauthorized, a wrong MAILBOX_TOKEN.',
    [{ expr: 'max by (error) (mailbox_poll_failing)', legendFormat: '{{error}}', refId: 'A' }],
    'none',
  ),

  keptAndRefused: series(
    'Files kept, refused, handed over, archived and put back',
    'Per hour. Kept and refused: digests read from the mailbox; what the mail check read and home kept is left out, on purpose. Handed: the phone\'s voice-free decisions and scouts given to the mailbox, by its answer; a conflict or an unfit file is final and goes by the share sheet instead, and a refusal is handed again hourly until it has had 7 answers. Each but added and unchanged is a failure, in failures_total. Archived: files live in the mailbox for 30 days (what the owner said or wrote, except notes on episodes) or MAILBOX_ARCHIVE_DAYS (the rest), stored home and then dropped there, or why one stayed live. Put back: archived files the routine asked for again; missing means home holds nothing for the ask. Both stay at 0 without MAILBOX_ARCHIVE_TOKEN.',
    [
      { expr: 'sum(increase(mailbox_poll_items_kept_total[1h]))', legendFormat: 'kept', refId: 'A' },
      { expr: 'sum by (why) (increase(mailbox_poll_items_refused_total[1h]))', legendFormat: 'refused: {{why}}', refId: 'B' },
      { expr: 'sum by (answer) (increase(mailbox_poll_items_handed_total[1h]))', legendFormat: 'handed: {{answer}}', refId: 'C' },
      { expr: 'sum by (answer) (increase(mailbox_poll_items_archived_total[1h]))', legendFormat: 'archived: {{answer}}', refId: 'D' },
      { expr: 'sum by (answer) (increase(mailbox_poll_items_restored_total[1h]))', legendFormat: 'put back: {{answer}}', refId: 'E' },
    ],
    'none',
  ),

  // MBP2 (paulgsc/server#500): the bell, home's held connection to the
  // mailbox. DOWN is not a fault in itself: every file still arrives by the
  // backstop timer. It is one while the mailbox has no bell (MBP1 not
  // deployed) or the connection keeps failing; the panel beside it says why.
  bell: stat(
    'BELL',
    'Whether home holds its connection to the mailbox\'s bell. UP: a routine\'s put reaches home in seconds, but for what the mail check read, which takes up to 15 minutes. DOWN: home reads the mailbox on the backstop timer only, every 15 minutes as before the bell, until the bell answers again; MailboxBellDown tells Slack after 30 minutes. While UP the backstop is hourly.',
    { expr: 'mailbox_bell_connected' },
    'none',
    [{ color: 'green', value: null }],
    [{ type: 'value', options: { '0': { text: 'DOWN', color: 'orange' }, '1': { text: 'UP', color: 'green' } } }],
  ),

  passesByCause: series(
    'Why passes ran, rings, and bell failures',
    'Per hour. Passes by cause: ring (the mailbox rang), connect (a catch-up on each connect to the bell), local (home filed something for the mailbox), timer (the backstop: hourly while the bell is held; 15 minutes while it is not, or after a failed pass; and the pass that what the mail check read shares). Rings by folder. What the mail check read rings for no pass of its own: it shares the timer\'s, within 15 minutes, and is not among the rings. Bell failures by kind: not_found means the mailbox has no bell yet; unauthorized, a wrong MAILBOX_TOKEN; closed, silent or dropped, a held connection that ended.',
    [
      { expr: 'sum by (cause) (increase(mailbox_passes_total[1h]))', legendFormat: 'pass: {{cause}}', refId: 'A' },
      { expr: 'sum by (folder) (increase(mailbox_bell_rings_total[1h]))', legendFormat: 'ring: {{folder}}', refId: 'B' },
      { expr: 'sum by (why) (increase(mailbox_bell_failures_total[1h]))', legendFormat: 'bell failed: {{why}}', refId: 'C' },
    ],
    'none',
  ),

  passDuration: series(
    'How long a pass takes',
    "The last pass's duration, its requests to the mailbox included. Each request gives up after 30 seconds.",
    [{ expr: 'mailbox_poll_last_pass_duration_seconds', legendFormat: 'last pass', refId: 'A' }],
    's',
  ),

  // paulgsc/some-ui#4553: the Jobs mail check's own row, from the records it
  // leaves (crate::mail_watch, metrics/mail_run.rs). No count of messages: a
  // small check's could be how many replies were rejections (docs/identity.md,
  // invariant 47). What is not known is NaN, so grey, never 0.
  mailLast: stat(
    'LAST MAIL CHECK',
    'What became of the newest check of the job mail. PARTLY did some of it and the next goes on; STOPPED could not (no mail connection, no index, or files waiting); DIED started over two hours ago and has left no end; OFF is switched off and looked at nothing; UNREADABLE left a record home cannot read. MISSED means no start of the last one due has reached home, half an hour past its time. LATE means none has started for over a day, whatever the newest was. No data means home holds no record of one.',
    // By number, so that one panel shows whichever it is; NaN while not known.
    { expr: '1 * max(mail_run_state{state="done"}) + on () 2 * max(mail_run_state{state="partly"}) + on () 3 * max(mail_run_state{state="stopped"}) + on () 4 * max(mail_run_state{state="off"}) + on () 5 * max(mail_run_state{state="running"}) + on () 6 * max(mail_run_state{state="died"}) + on () 7 * max(mail_run_state{state="unreadable"}) + on () 8 * max(mail_run_state{state="late"}) + on () (9 * max(mail_run_state{state="missed"}) or vector(0))' },
    'none',
    [{ color: '#8E8E8E', value: null }],
    [{ type: 'value', options: {
      '1': { text: 'DONE', color: 'green' },
      '2': { text: 'PARTLY', color: 'orange' },
      '3': { text: 'STOPPED', color: 'red' },
      '4': { text: 'OFF', color: '#8E8E8E' },
      '5': { text: 'RUNNING', color: 'blue' },
      '6': { text: 'DIED', color: 'red' },
      '7': { text: 'UNREADABLE', color: 'red' },
      '8': { text: 'LATE', color: 'red' },
      '9': { text: 'MISSED', color: 'red' },
    } }],
  ),

  mailSinceFinished: stat(
    'SINCE ONE FINISHED',
    'How long since a check that did all of it began. Checks run three times a day; past two days MailUnchecked tells Slack, as it does of a message unread, or something Gmail would not trash, for that long. NEVER means checks are expected and none has finished lately.',
    { expr: '(time() - max(mail_run_finished_timestamp_seconds > 0)) or (0 * max(mail_run_finished_timestamp_seconds == 0) - 1)' },
    's',
    [{ color: 'red', value: null }, { color: 'green', value: 0 }, { color: 'orange', value: 86400 }, { color: 'red', value: 172800 }],
    [{ type: 'value', options: { '-1': { text: 'NEVER', color: 'red' } } }],
  ),

  mailUnreadSince: stat(
    'OLDEST UNREAD',
    'How long the oldest message no check has got to has waited, from the start of the day it came. NONE is healthy; no data means the last check did not say.',
    { expr: '(time() - max(mail_unread_since_timestamp_seconds > 0)) or (0 * max(mail_unread_since_timestamp_seconds == 0) - 1)' },
    's',
    [{ color: 'green', value: null }, { color: 'orange', value: 172800 }, { color: 'red', value: 259200 }],
    [{ type: 'value', options: { '-1': { text: 'NONE', color: 'green' } } }],
  ),

  mailLeft: {
    title: 'What the last check left behind',
    description: 'By the last check that read your mail, one that was stopped or switched off passed over: messages it never reached, messages it could not tell, read or keep, and messages Gmail refused to trash or that it cannot say went. Trash failing is each check that tried the trash, over two days, leaving some. YES or NO alone, never how many. Each check tries again what the last one left. A message you starred is kept out of the trash on purpose and is not here. Grey is not known: no check has read the mail for a day, or its record cannot be read. Trash failing keeps what the last checks to try it said, and is grey only when none did. One never came is about the day, not the last check: YES when no start of a check due in the last day has reached home, though a later one may have; grey when none is expected, or home holds no record of any.',
    type: 'state-timeline',
    datasource: ds,
    targets: [
      { expr: 'max(mail_run_left{what="unreached"})', legendFormat: 'Not reached', refId: 'A' },
      { expr: 'max(mail_run_left{what="unsettled"})', legendFormat: 'Not settled', refId: 'B' },
      { expr: 'max(mail_run_left{what="trash-refused"})', legendFormat: 'Trash refused', refId: 'C' },
      { expr: 'max(mail_run_left{what="trash-unknown"})', legendFormat: 'Trash not known', refId: 'D' },
      { expr: 'max(mail_trash_fails)', legendFormat: 'Trash failing', refId: 'E' },
      { expr: 'max(mail_run_missed)', legendFormat: 'One never came', refId: 'F' },
    ],
    fieldConfig: {
      defaults: {
        color: { mode: 'thresholds' },
        thresholds: { mode: 'absolute', steps: [{ color: 'green', value: null }, { color: 'orange', value: 1 }] },
        mappings: [{ type: 'value', options: { '0': { text: 'NO', color: 'green' }, '1': { text: 'YES', color: 'orange' } } }],
        custom: { fillOpacity: 70, lineWidth: 0, spanNulls: false },
      },
      overrides: [],
    },
    options: { mergeValues: true, showValue: 'auto', legend: { showLegend: false }, tooltip: { mode: 'single' } },
  },
}
