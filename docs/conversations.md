# Conversation records: home's half (HOST16-S)

A conversation essay is settled as a podcast and then signed as a video (paulgsc/some-ui epic
#3521). Its record is one append-only log of `some-ui.conversation/2` events (paulgsc/some-ui
`packages/video-render/src/conversation.ts`, #3573), and its state is the log replayed through
`stepConversation`, a pure function. Home keeps the log (paulgsc/some-ui C1535) and the
previews the owner approves from (#3558). paulgsc/server#1243 is the story.

```text
GET  /api/v1/conversations                                       { conversations: [{ id, topic, phase, offers, standing }], unreadable }, newest first, at most 50
GET  /api/v1/conversations/:id                                   the record: { schema, id, events }
GET  /api/v1/conversations/:id/previews                          { previews: [{ preview, about, recommended, variants: [{ variant, title, rule, callouts, video }], approved }], unreadable }
GET  /api/v1/conversations/:id/previews/:preview/:variant/video  a variant's muted loop, with ranges
POST /api/v1/conversations/:id/events                            201 { kept, events } | 200 the same, a resend | 409 { refused, at } | 422
```

- **The log** is `conversation_event` (`conversation_repo`), one row per event, numbered from 1
  per conversation and subject. Its body is the event as sent.
- **The step** is `conversation_repo::step`: home's replay of the record's rules, under the
  record's own names for phases, events and refusals, so the phone reads a `409`'s `refused`
  with `refusalLine`.
- **The previews** are the record's own (C1582): the agent's `offer` event holds a preview's
  heading, its two or three variants (each a title, its callouts and the rule picking it sets)
  and the one recommended; the owner's `approve` names the preview and the variant, or says
  something else. Only the clips are files, at
  `renders/conversation/<subject>/<id>/<preview>/<variant>.mp4` (`file_host::conversations`),
  and home keeps an offer only once every one of its clips is there.

## Its renders: the podcast, then the video (PDG2 d2)

A conversation becomes a video in the cards essays' family, whichever feed
its topic names (`feed`: `cards-essay`, the default, or `playoff-delta`;
paulgsc/some-ui#3599), never one show's. `file_host::conversation_renders`
reads the record each minute and hands the render worker each step once,
keeping a `conversation_render` row per step:

- **the podcast** of each newest version (HOST13, some-ui#3555): the
  worker's `conversation` job lays the owner's conditioned spans and the
  agent's lines end to end (`podcast.wav`, `podcast.timed.json`, `turns/`),
  and home writes the file's measured length back as the record's `heard`,
  which the green light needs;
- **the video** of the green-lit version: both cuts, `portrait.mp4` and
  `landscape.mp4`, from the podcast's turns, keyed for the feed
  `<conversation>-<YYYY-MM-DD>` by the green light's day on home's clock.

The agent's lines are said in a closed choice of voice, `kokoro` or
`chatterbox-turbo`, home's policy (`conversation_renders::VOICE`), never the
environment's.

**In its feed** (PDG2 d2b, paulgsc/server#1343): the green-lit version's
video is an episode of the feed its topic names (`feeds::conversation`):
`playoff-delta` beside the legacy weeks, `cards-essay` beside the cut-list
essays. Each of those two feeds' episodes says its `origin` (`weekly-legacy`,
`cut-list` or `conversation`) and its `cuts` (`portrait`, `landscape`, each
with its bytes and length), and `GET /feeds/:feed/videos/:key/video?cut=…`
serves one. Its link is `conversation_render_link` and, in Playoff Delta's
feed, its let go's receipts are `conversation_render_deletion`; a cards
essay's feed lets nothing go.



No existing log takes it. `studio_sitting_event` and `leetype_session_event` are per-record
logs, but ordered by their events' own ids and times and holding a sitting's or session's own
columns. `app_event` keys an event by id within a family, with no record and no order.
`studio_take_move` is ordered by number, as this is, but its columns are a conveyor move's. A
conversation's order is its log's position, which the step reads, so generalizing any of them
means rebuilding an append-only table to change what its order means. That rebuild would be a
discard site (docs/schema.md). The table takes the conveyor's shape instead: a number per
record, from 1, with no gap.

## Invariants

1. **The log is append-only, and a refused event is never kept.** `POST …/events` replays the
   kept log with the new event in one `BEGIN IMMEDIATE` transaction, and writes only when the
   step takes it. Its trigger aborts every `UPDATE` of a row, and rows leave only with the
   account. *Enforced by* `conversation_repo`'s `a_refused_event_changes_nothing`,
   `the_table_is_append_only_gapless_and_leaves_with_the_account` and
   `the_migration_round_trips_and_refuses_to_drop_a_record`, and by `handlers::conversations`'
   `a_refused_event_answers_why_and_writes_nothing`.
2. **An event's place is its number, never a clock** (paulgsc/some-ui C1580, as
   docs/conveyor.md invariant 2). `seq` is the next in its log (a trigger refuses any other),
   and the replay reads events in that order. An event's `at` is its writer's clock, kept and
   never compared, since the log's writers (the phone, Studio, the agent in the cloud) each
   have their own. A writer that names `basis`, how many events the log held when it wrote,
   is refused `stale` (`{ why, basis, seq }`) when the log has moved since: a pick made on an
   old read is refused, never kept after an event it did not see. *Enforced by*
   `the_table_is_append_only_gapless_and_leaves_with_the_account`,
   `an_event_written_against_an_older_log_is_stale`,
   `order_is_the_logs_and_a_writers_clock_is_never_compared` and
   `a_refused_event_answers_why_and_writes_nothing`.
3. **A resend keeps nothing twice.** An event equal to the log's last is answered `200` at its
   index, and nothing is written. So a pick the phone sends again after a lost answer is not
   refused as a second approval. *Enforced by*
   `a_retried_event_is_kept_once_and_a_second_approval_is_refused`.
4. **Home holds the log's structural rules exactly, and only those** (to C1581). Home holds
   `basis` (`stale`), each kind's author (`EVENT_AUTHORS`: the owner's topic, points, flags,
   withdrawals, green light and approvals, the agent's versions, notes and offers, home's measure),
   which events each phase takes, and points once and at most eighty. It holds each version
   numbered next and answering every kind of every open flag once, and each flag once, on the
   version the owner heard and on a turn or speaker it has. It holds a withdrawal of an open
   flag only, the measure and green light of the newest version, at most thirty minutes, notes
   only once green-lit, on the newest version's turns whose words the record holds, within
   them and following at least one approved rule, each offer made once and only once green-lit, and
   each pick naming an offer made and one of its variants, changing a standing pick only by
   moving it (`moves`), and setting a rule another preview's pick set only by moving that one.
   Home does not port the content rules that rest on some-ui's closed vocabularies: the cast
   and its roles, each character's emotions, the flag kinds' voices, scopes and answers,
   Kokoro's voices, and how one version's turns differ from the last's. The one
   closed vocabulary home does hold is the topic's `feed` (invariant 14),
   because home routes on it: which feed lists the episode. Home keeps `/2`
   records only, so a `/1` record's lift (`lifted`) is never one of its rules. A second copy of those
   lists would drift from the first. Every writer runs `stepConversation` before it sends, and
   home trusts it for those. So an event home refuses is one `stepConversation` refuses, with
   the same `why`, while an event home keeps may still break a content rule a writer skipped.
   *Enforced by* `conversation_repo::step`'s tests, one per rule, and by
   `home_answers_the_records_step_as_it_does_wherever_home_holds_the_rule`. That test
   replays some-ui's refusal corpus (`conversationCorpus`, `pnpm dump:conversation-refusals`:
   every state an alphabet of events reaches, to a depth, and the TS step's answer to every
   event there). For each case, what the TS step takes home takes, and a refusal under a rule
   home holds is home's refusal field for field; a refusal under a rule home trusts the
   writers for may be taken. Home keeps a copy (`crates/db/conversation/testdata/`), and
   `scripts/check_client_fixtures.py` (routes.yml) fails a copy that is not some-ui's dump,
   so a rule changed on either side fails here. *Not enforced:* a rule the corpus's alphabet
   never reaches (eighty points, a flag on a speaker no version has), which only this repo's
   own tests hold.
5. **An offer names clips home holds.** Beyond the step, home answers `409`
   `offer-unrendered` (`{ offer, variant }`) for an offer whose variant's clip is not under the
   subject's folder, so an approval can never name a video home cannot play. The renderer
   writes the clips; the agent offers after. Nothing prunes a clip, and a clip gone since is
   named in the list's `unreadable`, never shown broken. *Enforced by*
   `an_offer_needs_every_clip_on_home_and_one_gone_is_named` and
   `an_offer_is_kept_only_once_its_clips_are_on_home_and_a_pick_names_it`.
6. **Previews are the subject's, and every name that reaches a path is one plain segment.** A
   conversation's id is unique only within its subject, so its previews live under the
   subject's folder, and every read (the list, an approval's check, a video) takes the caller's
   subject: another subject's are a `404`. The subject's, a conversation's, a preview's and a
   variant's id on home are each a `showId` (`^[a-z0-9][a-z0-9-]{0,63}$`); any other is `404`,
   or is not listed. *Enforced by* `another_subjects_clips_are_none_of_the_callers` and
   `a_video_is_only_ever_one_plain_segment_per_name`.
7. **Nothing of a record reaches a log line.** Each handler records only `otel.kind`. A
   drive error logs its kind, never a path.
8. **An offer reads as the card's `PreviewOfferSchema` reads it.** Its bounds are that
   schema's: a heading of at most 80 characters, a title of 60, 1 to 12 distinct callouts of
   80, rules of 64, each trimmed first, and 2 or 3 variants, each id and each rule once, with
   the recommended one among them; preview and variant ids are each a `showId`, since they
   name folders. *Enforced by* `home_reads_an_offer_as_the_cards_schema_does`, which reads each
   of the refusal corpus's offer probes (at and past every bound) as `PreviewOfferSchema` does.
9. **A write holds no file open under its lock.** An offer's clips are looked for before
   `BEGIN IMMEDIATE`; nothing prunes a clip, so one found then is there when it is kept.
10. **Home keeps `/2` records only.** `POST` takes one `/2` event at a time, so a `/1` record
    lifted into `/2` (`lifted`) never comes through home, and `GET` never answers one.
11. **The list is the subject's, newest by the log's order, and bounded** (paulgsc/server#1249).
    `GET /conversations` answers the caller's conversations only, at most `LIST_MOST` (50),
    ordered by when each one's newest event was kept: SQLite's `rowid`, which grows with each
    insert, never an event's `at` (invariant 2). Each is its replayed log's phase, the
    previews offered and how many have a standing pick, and its topic trimmed and cut to 80
    characters with `…`. A conversation whose kept log does not replay is left out and its id
    named in `unreadable`, logged at error by where it stops (never its id or words, invariant
    7), so one broken log never hides the rest. It reads and writes nothing else. *Enforced by*
    `conversation_repo`'s `a_subjects_conversations_are_listed_newest_first_by_the_logs_order`,
    `the_list_is_bounded` and `a_log_that_does_not_replay_is_named_and_hides_no_other`, and `handlers::conversations`' `the_list_is_the_callers_own_newest_first`.
12. **Home's `heard` is the podcast it made, measured, kept through the step.**
    `conversation_renders` writes a version's `heard` only once the render
    worker's `podcast.wav` for that version is on home, its `ms` read from the
    file's header (`pass::wav_ms`, never estimated from words), and keeps it
    through `conversation_repo::append` in a `BEGIN IMMEDIATE` transaction,
    as `POST …/events` keeps an event: the step refuses a measure of any
    version but the newest, or a second one (invariant 1). A `podcast.wav`
    that does not parse as a WAV is never measured: home records it as the worker's
    failed attempt (`<key>.failed.log`) and takes its folder away, so the
    worker renders it again on its retry clock from the takes kept until its
    `heard` (C1980). A read that fails otherwise (the drive) removes nothing
    and is tried again next pass. *Enforced by*
    `conversation_renders::pass`'
    `a_made_podcast_is_measured_and_kept_as_homes_heard_through_the_records_step`,
    `a_podcast_that_does_not_read_is_never_measured_and_is_made_again_from_its_takes`,
    `a_podcast_that_cannot_be_opened_is_kept_and_tried_again` (which only runs
    as a user that cannot read the file it makes unreadable, as CI's is)
    and `a_wavs_length_is_its_data_over_its_byte_rate`.
13. **Each step is given to the render worker once, and no input outlives
    its row.** A step's files are written whole, then its
    `conversation_render` row is kept (append-only, leaving with the
    account); a step with a row is never given again. Before the pass gives
    anything it takes out an input with no row and every half a stopped
    write left, the copy of a podcast's takes once its `heard` is kept or a
    newer version supersedes it, the whole input of a superseded podcast not
    yet made (so it is never rendered) and the worker log of any step whose
    input is gone, and a deleted account's renders, work and worker logs.
    *Enforced by* `a_versions_podcast_is_given_once_in_the_jobs_voice_with_its_record`,
    `a_green_lit_version_is_given_for_its_video_keyed_by_the_green_lights_day_on_homes_clock`,
    `nothing_is_given_or_heard_for_a_deleted_account_and_its_inputs_go`,
    `a_write_for_an_account_gone_since_the_read_keeps_nothing`,
    `an_input_without_its_row_or_half_written_goes_and_a_made_podcasts_takes_go`,
    `a_superseded_versions_takes_go_and_its_unmade_podcast_is_never_rendered`,
    `a_superseded_podcast_already_made_keeps_its_input_and_a_failed_one_its_log_goes`,
    `only_a_failed_log_of_a_step_still_given_counts_as_a_failed_render` and
    `the_table_is_append_only_takes_a_video_key_of_its_conversations_shape_and_leaves_with_the_account`.
14. **A topic's feed is a closed union both repos hold.** `cards-essay` or
    `playoff-delta`; a topic without one is a cards essay, so every record
    kept before it replays as it did, and any other value is a `422`.
    *Enforced by* `conversation_repo`'s
    `a_topic_names_its_feed_and_one_without_is_a_cards_essay`.
15. **A version that plays a take that went is withdrawn, once, and never
    given again** (rule (c) of the recording exception, docs/identity.md;
    the owner's "go with 1", C1980; paulgsc/server#1426). Each pass first
    reads the versions given and not withdrawn, and the newest version before
    it is given: one whose takes include a note with a deletion receipt
    (`voice_note_deletion`, deleted from My data or its recording let go) is
    withdrawn, its receipt kept in the append-only
    `conversation_render_withdrawal` (one a version, cause `take-deleted`,
    naming the note), and the pass's tidy then takes every file of the
    version, its podcast's and its video's, made, under way or not. A
    withdrawn version is no candidate and is never given again; its record is
    left as it is, since a refused event is never kept and the record is the
    owner's. *Enforced by*
    `a_deleted_take_withdraws_the_given_version_that_plays_it_and_its_files_go_whatever_its_render`,
    `a_green_lit_versions_video_is_withdrawn_with_its_podcast_and_never_given_again`,
    `a_version_whose_take_went_before_it_was_given_is_withdrawn_not_refused_each_pass`
    and `a_withdrawal_is_kept_once_is_append_only_and_leaves_with_the_account`.
16. **A conversation episode is its subject's, in its topic's feed only, and
    never takes a cut-list essay's key.** The feeds list and serve it only
    to its subject, only in the feed its topic names, and never once its
    version is withdrawn; its files are found from its own row
    (`conversation_render`), never from a path the caller gave. A cards
    essay's key has a video episode's shape, and the feed's routes name an
    episode by key alone, so one holds a key (a call by claude, the coordinator's
    (a), 2026-12-09): the pass never gives a video a key a cards essay
    holds (`key-taken`, a failed step each pass, which
    `ConversationRendersFailing` says). Its let go removes its own
    input first, so the worker never renders it again. *Enforced by*
    `feeds::conversation`'s
    `a_conversation_episode_is_listed_in_its_topics_feed_with_its_origin_and_both_cuts`,
    `each_cut_is_served_by_its_name_and_a_cut_it_lacks_or_another_subject_is_not_found`,
    `a_conversation_episode_is_linked_and_let_go_both_cuts_and_its_input_first`,
    `a_cards_essay_feeds_conversation_is_listed_by_its_day_beside_the_essays_and_never_let_go`,
    `a_withdrawn_versions_episode_is_not_listed_or_served` and
    `the_link_and_deletion_tables_are_append_only_ordered_and_leave_with_the_account`,
    and `conversation_renders::pass`'
    `a_video_is_never_given_a_key_a_cards_essay_holds_and_says_so`, and
    `cards_essays::pass`'
    `an_essay_whose_key_a_conversation_episode_holds_is_refused_and_said_until_it_is_withdrawn`:
    a cut-list essay whose key a conversation episode holds is refused and
    said as every refused essay is (`reason=key-taken`) until that episode is
    withdrawn, and the feed lists the conversation's. *Not enforced:* a
    conversation episode's thumbnail, Generate and Run again, which address
    an episode in its feed's own folder (paulgsc/server#1435).
