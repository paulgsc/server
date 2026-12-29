#!/usr/bin/env bash
# Home's render worker (GWB10, paulgsc/some-ui#2084), with eight jobs, one
# loop: the weekly call's (paulgsc/some-ui#2635, ST36), a template's preview (SFEED12,
# paulgsc/some-ui#2757), a Rust Rounds essay's (RR16, paulgsc/some-ui#2691),
# a clip's walk (paulgsc/some-ui#2670's clips, C125), a cards essay's
# (CARDS7, #854, paulgsc/some-ui#2979, C327: a public one, or an owner's own
# from their mailbox, paulgsc/some-ui#4472), a week of mock interview's
# essay (IW6, paulgsc/some-ui#2937, #899) and a week's engagement report
# (ENG12, paulgsc/some-ui#2700, #821), and a conversation essay's podcast
# and video (PDG2 d2, paulgsc/some-ui#3599).
# infra/compose/call-render.yml runs it.
#
# Each pass, for each job, for each episode file_host has written for it with
# no video in the job's renders folder, it records the stage (the slice of
# the app its image carries at /opt/stage, which the recorder serves itself,
# #718) with each scene said by home's speaker (`kokoro`), renders it, and
# keeps the result: the video, its takes and stills, its cut list and what it
# was made from. The same episode gives the same files.
#
# | job           | file_host writes (read-only here)      | kept in                     | video       |
# |---------------|----------------------------------------|-----------------------------|-------------|
# | call          | /weeks/<from>.json (call_weeks)        | /renders/call/<part key>/   | call.mp4    |
# | preview       | /previews/<id>.json (previews)         | /renders/preview/<id>/      | preview.mp4 |
# | rust-essay    | /essays/<week>/essay.json (essays)     | /renders/rust-essay/<week>/ | essay.mp4   |
# | clip-walk     | /clip-walks/<clip>-<side>/{sample.json,app} (clips) | /renders/clip-walk/<clip>-<side>/ | walk.json |
# | cards-essay   | /cards-essays/<key>.json (cards_essays) | /renders/cards-essay/<key>/ | cards.mp4   |
# | interview-essay | /interview-essays/<week>/essay.json (essays) | /renders/interview-essay/<week>/ | essay.mp4 |
# | report        | /report-weeks/<week>.json (report_weeks) | /renders/report/<week>/   | report.mp4  |
# | conversation  | /conversation-renders/<key>.json (conversation_renders) | /renders/conversation-essay/<key>/ | podcast.wav, or portrait.mp4 and landscape.mp4 |
#
# A week of the call is one video or a series of parts (template version 5,
# paulgsc/some-ui#2918): each part a video of at most ten minutes, cut at a
# chapter by the recorder's own code. The week's first job asks the
# recorder's `render call-parts` how many, inside the job the lane admitted
# (no work starts outside the lane), and keeps the answer in
# /renders/call/<from>.parts, which file_host reads too
# (`call_weeks::render::parts`); a week with none is one part, as every
# week rendered before parts is. Each part is then its own job, keyed
# (week, part): part 1 by the week's day, as a week of one video always
# was, and part k by <from>-p<k>, each recorded with `--part k`, kept in
# /renders/call/<key>/, resumed from its own step cache, failed and retried
# on its own, and shown on the Renders board as part k of n with the
# recorder's scene count within the part. A part the owner let go while
# another still has its video is marked /weeks/<key>.let-go by file_host,
# and is never rendered again; the week's file goes with its last part. A
# week of one part records exactly as before, with no --part.
# Playoff Delta's job (FEED4, paulgsc/some-ui#2647) was retired with its
# legacy show (owner, 2026-12-05, paulgsc/some-ui#3598): nothing renders a
# fill any more. Its finished episodes stay in /renders/playoff-delta/<key>/
# (episode.mp4), and an asset of one is still made on ask (the asset job).
# A preview's id is <template>-<UTC yyyymmddThhmmssZ> (conference-call-
# 20261108T074500Z): the owner asked home for one of the template's sample
# (`POST /previews/:template`). It records the template's sample week and
# renders its preview's cut. One that fails is never tried again: the owner
# asks for another. file_host removes each preview a day after it is made,
# and an older one of its template once a newer one is ready (`previews`);
# nothing here deletes one.
# A Rust Rounds essay's key is its week (2026-w46). file_host gives the
# worker an essay only once its week is final, and only one that plays
# exactly the takes the week's final record names (`rust_essays`): the
# worker reads no record and no draft. The tutor's lines are said by home's
# speaker as every job's; each answer scene is the owner's take, played
# whole by the recorder. An essay that opens on the owner's conversation
# (paulgsc/some-ui#3269) is given each answer's take it plays as
# opening.<n>.<ext> beside the tickets', the newest kept one of that answer,
# whatever week it was said in.
# A week of mock interview's essay is the same, by the same file_host
# export over its kind (`rust_essays`): keyed by its week, given once the
# interview week is final and only when it plays exactly the answers the
# final names, each take <question>.<webm|ogg|m4a> in its takes/ folder and
# each card read read.<card>.<ext> beside them. The same recorder records
# both kinds (`record:essay` reads the essay's schema).
# A clip's walk is keyed <clip>-<side> (ledger-wake-after): file_host gives
# it the walk's sample and app (`clips`), and the motion replays the app's
# scripted walk over that sample (`motion walk`), its snips and walk.json
# into the finished folder; nothing is said and no video is made. file_host
# checks the walk against the clip index before it keeps a frame of it, so a
# walk this image draws differently is never kept. It is drawn by this
# image's some-ui, not the commit of the change the clip shows: nothing here
# reaches the internet to fetch another.
# A cards essay's key is its slug and its stamp's day
# (nixos-upgrade-2026-11-14): file_host gives the worker each essay
# paulgsc/testing's cards index lists, as first served (`cards_essays`), and
# the recorder draws each card on the stage's burn-ins page and renders it,
# refusing one that isn't a cards essay before anything is drawn
# (`record:cards`). A spoken essay (the cheat-sheet series' v2) has each
# scene said by home's speaker, as the call's are, its chapter's intro
# included (EXPLAIN6, #878, paulgsc/some-ui#3021): a podcast with cards on
# screen, its words mattering more than its picture. An older, silent one
# (v1) still renders, silent. Essays go by their day, oldest first, not by
# name.
# A week's engagement report is keyed by its ISO week (2026-W46): file_host
# gives the worker home's own engagement counts for the week and the three it
# is compared with, once the week has ended (`report_weeks`), and the
# recorder writes the report from them by code under the owner's
# public-safety rule (`record:report`: `reportWeek`, no model), records the
# report's stage with each scene said by home's speaker and renders it. It
# refuses, before anything is drawn, a week still under way or edges other
# than the owner's week. The same file gives the same video.
#
# A conversation essay (PDG2 d2, paulgsc/some-ui#3599, folding in HOST13
# #3555) is a member of the cards essays' family, never one show's: its key
# is <subject>.<conversation>.v<n>.<stage> (file_host's
# `conversation_renders::worker_key`), one plain segment of ids, and its
# file is the record as home holds it, which the recorder steps itself
# (`record:conversation`). Two stages, one job: `podcast`, the version's
# audio alone (the owner's conditioned spans and the agent's lines, laid end
# to end: podcast.wav, podcast.timed.json and turns/), which file_host
# measures and writes back to the record as `heard`; and `video`, once the
# owner green-lights the version, both cuts (portrait.mp4 and
# landscape.mp4, each with its cut list) from the podcast's turns. The
# agent's lines are said in the voice file_host names in <key>.voice, a
# closed choice (CONVERSATION_VOICES): Kokoro is home's speaker; a voice home
# runs no speaker for fails the job by its name, and is never said by
# another. The owner's takes the version plays are given beside it in
# <key>.takes/, as a spoken card's are.
#
# One episode at a time, the call's first, each job's oldest first. An
# episode that fails is left as it was and tried again an hour later; a
# finished one is moved into place whole, so a folder in a job's renders folder is
# always a finished video. Nothing here deletes a finished video: the owner
# lets a week go from My data, once its YouTube link is recorded, and
# file_host deletes it (`call_weeks::videos`), first taking the week's file
# out of /weeks so it is never rendered again (paulgsc/some-ui#2661).
#
# What it reports, per job, for file_host to read (`call_weeks::render`;
# the CALL dashboard and the Call* alerts): <status>/last-pass, the Unix time each pass started (and, while a
# render runs or waits for room, at least every EVERY seconds), and
# <status>/<key>.failed.log, the whole output of an episode's last failed
# attempt, removed once it renders. The owner's Run again (file_host's
# `renders_again`) moves it aside to <key>.again.log, which is then no
# failure: the episode is tried on the next look, and that log goes once
# the attempt ends. The same output is on stdout too, for
# `docker logs render`.
#
# A waiting episode's work, its step cache included, is kept between attempts
# in <work>/<key>, so a recorder that keeps its steps (paulgsc/some-ui#2658)
# reruns only what changed, and leaves with the finished episode. What a
# render may take is policy, shared by the jobs; nothing past it is silent: a
# step not cached (a `cache warning:` line from the recorder) is kept in
# <status>/<key>.cache.log, and an episode's work removed past the total cap
# in <status>/work.cache.log, both read by file_host (CallRenderCacheFull).
#
# **The lane decides when a render runs** (L4c, paulgsc/server#708;
# docs/home-compute.md, "The lane"). No clock starts a render: file_host
# writes the lane's decision to <lane>/lane every five seconds (`verb` run,
# pause or stop; `at`, Unix seconds), and the worker obeys it, each job alike:
#
# - **A job** is one episode's attempt, from its first try until it is
#   rendered, fails, is let go or gives its turn. It gets an id, written to <lane>/job and
#   never reused, and keeps it through every pause and stop, so the lane
#   counts its stops against it alone (LA4) and a resumed job is not
#   admitted as new. Whichever job runs writes the one <lane>/job: the lane
#   admits one batch job at a time. <lane>/job.state says which it is and
#   where it is, for the phone's Renders page (SFEED13, paulgsc/some-ui#2761).
# - **It starts** only on a run decision written after its id was, so the
#   lane has seen it and found room for its peak (LA2). No decision read
#   yet, or one older than STALE_AFTER, is stop (LA7).
# - **Pause** freezes the recorder and everything it started (SIGSTOP, then
#   SIGCONT on run): it keeps its memory and takes no CPU.
# - **Stop** kills them, letting go of their memory; the job waits for room
#   and runs again over the same work, whose step cache keeps every step
#   that had finished, so nothing is paid for twice. An attempt that fails
#   soon after a pause (a page's timeout runs on while frozen) is treated
#   the same way, PAUSE_FAILS times at most. A yield is never a failure: no
#   failed.log. A job that let go of its memory without the lane's stop is
#   taken away and named again, so the lane checks room before it runs.
# - **A turn** (LA6, #1661): a job with no room for its need gives its turn
#   to one waiting that has room for its own, and is asked again on the next
#   pass under a new id, its work and its counts (`keep_counts`) kept.
#   With none to give it to, it waits, first in line.
# - **Its need** (LA5, #1661): the most memory its runs really held, page
#   cache left out, looked at every LANE_POLL while one runs and kept as the
#   most its kind has ever needed, in <status>/need. A job is named beside its
#   kind's need (<lane>/peak, with what the speaker takes), so the lane admits
#   it against a measurement of its own kind; a kind never measured is
#   admitted against the declared ceiling.
#
# A container restart keeps the job: <lane>/job.state names it, it runs
# first, and its work is never removed for WORK_MAX_MB while it waits. The
# first render after a boot waits for the lane's first run, which is never
# sooner than its hold-down: home's own services start first. A restart the
# worker was not asked for (no TERM: the container died under the job, an
# OOM inside it, say) is counted in job.state's `restarts`; at RESTARTS the
# job is taken as failed, as an exit is, so a render that kills its own
# container is not resumed first on every restart for good (#740).
set -uo pipefail

# Policy (paulgsc/some-ui#2635, the owner's caps). The recorder refuses a
# video longer than its job's minutes (`max_minutes`: MAX_VIDEO_MINUTES, or
# ESSAY_MAX_VIDEO_MINUTES for an essay, Rust Rounds, interview or cards; from its words, before
# anything is said) or larger than MAX_VIDEO_MB (removed once made), a
# failed attempt that names the cap; it stops keeping an episode's steps
# past CACHE_MB, with a `cache warning:` line. Each job's waiting work
# together is held to WORK_MAX_MB: past it, the oldest other episode's work
# is removed (its retry starts over).
MAX_VIDEO_MINUTES=15
# The owner, 2026-11-17, asked whether a Rust Rounds essay may run past 15
# minutes: "yes raise the cap to 30 mins" (#927). On 2026-11-19 the owner
# ruled that a length cap is a suggestion an agent moves to meet a moved
# story ("just update the duration limit or retire it altogether"), when
# interview takes went from 2 to 3 minutes (some-ui#3289): a full interview
# week is 10 takes, up to 30 minutes of takes plus its own scenes, about 45.
# So both essays share one cap, 60 minutes (some-ui C780, which moves C500).
# A cards essay shares it since Quickfire's, one a week for every language and
# up to 20 minutes (some-ui#4472): some-ui holds each series to its own length
# (20 for Quickfire, 12 for the others).
# A 60-minute essay fits the other caps: a synthetic minute of busy, moving
# text, encoded as the recorder encodes (2026-11-17), is about 4.7 MB
# finished (CRF 18, AAC 160k: about 280 MB for 60 minutes, under
# MAX_VIDEO_MB) and 16.5 MB as segments (CRF 8: about 990 MB, under CACHE_MB
# and WORK_MAX_MB); its joins are JOIN_BATCH scenes at a time, so its memory
# is the batch's, not the length's.
ESSAY_MAX_VIDEO_MINUTES=60
MAX_VIDEO_MB=500
CACHE_MB=2048
WORK_MAX_MB=4096

# How often the worker looks for an episode with no video. Looking is a
# listing of three folders; what starts a render is the lane, not this.
EVERY=60
# A failed episode is tried again this long after its failure, not on every
# look: a week that fails for a reason that stays would fail every minute.
RETRY_AFTER=3600
# A refusal by the policy (#928): the recorder's own words for a video
# past its length or size (paulgsc/some-ui packages/video-render/src/policy.ts,
# `overLength`, `overSize`). The same input, recorded with the same flags by
# the same recorders and the same speaker over the same brand files, is
# refused the same way, so such a failure is not tried again on
# RETRY_AFTER's clock: <status>/<key>.refused keeps what it was refused for
# (`held_by`), and it is tried again once that changes. Every other failure
# keeps RETRY_AFTER.
# The recorder says minutes to one decimal (`toFixed(1)`) and MB whole
# (`toFixed(0)`); .refused keeps exactly those, for file_host's board (#929).
REFUSED_LONG="the video would run ([0-9]+(\.[0-9])?) min, past the policy's ([0-9]+(\.[0-9])?) min"
REFUSED_LARGE="the video is ([0-9]+) MB, past the policy's ([0-9]+) MB"
# The recorder's refusal of scenes that overflow the frame (#975; some-ui
# apps/www/tests/record/voiced.ts, `recordStills`): this line, then each
# scene's id on a line of its own. Whether a scene fits is the essay's bytes
# and the image's stage and fonts alone, so it is refused the same way on
# every retry: held as the two above are. .refused names at most
# REFUSED_SCENES of them (the failed.log has every one) and how many there
# were. The ids are read up to the first line not of SCENE_ID's shape (the
# end of the recorder's list, whatever follows it), and a refusal naming
# none is no refusal, so it keeps the hourly retry.
REFUSED_FIT="These scenes don't fit the frame, so the video would cut them off:"
SCENE_ID='^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$'
REFUSED_SCENES=12
# The recorder's name for a scene it lists (some-ui#3455, `recordStills`),
# after its ids: `scene <id> is named: <name>`, one line, at most 120
# characters. Kept in .refused as `name.<id>=<name>` for the ids kept, so
# file_host's board says the scene by name (`sceneNames`), never its id.
SCENE_NAMED='^scene ([A-Za-z0-9][A-Za-z0-9._-]{0,63}) is named: (.{1,480})$'

# The asset recorder's own refusal (some-ui's `record:asset`): this line,
# then its reason, printed only when the same folder will always give the
# same answer (a title no size fits, its files not there). Exit 1 alone is
# no refusal: an uncaught throw (a crash, a timeout) exits 1 too.
REFUSED_ASSET='^asset refused: '

# A recorder's refusal of what it was given to record (RF2, #1661): its own
# line, then each problem on a line of its own, printed before anything is
# drawn when the input does not read as what it says it is (some-ui
# apps/www/tests/record/cards.ts, call-recording.ts, conversation.ts,
# essay-recording.ts and report-recording.ts; packages/video-render/src/cli.ts, `call-parts`;
# packages/video-motion/src/cli.ts, `walk`). The
# check is a pure reading of the file, so the same input is refused the same
# way. A whole line, never part of one: a problem's words, which may quote the
# input, are never read as it.
# What home hands beside an input (a take that isn't there, a snip) is not
# this, nor is what a recorder finds only once it has begun: those keep the
# hourly retry.
REFUSED_INPUT="^(/[^ ]+ (isn't (a cards essay|a week of the call|a Rust Rounds essay|an interview essay|home's weeks)|can't make a call|holds no conversation home keeps)|The report of [^ ]+ can't be drawn|The stage's (week|essay|report) can't make a (call|video)):\$|^/[^ ]+ is no essay: its schema is neither |^/[^ ]+ isn't a stage home handed the job\$|^/[^ ]+: the conversation has no topic\$|^the conversation has no version [0-9]+\$|^it is handed for [^ ]+, and its topic names |^the sample: |^there is no walk of [^ ]+; there are: "

# The image the recorders are (deploy/home/release.json's render pin, which
# call-render.yml hands in): a new image may say another length or size.
RENDER_IMAGE=${RENDER_IMAGE:-}
# The speaker's image (its pin, likewise): a take's length, so a video's, is
# the speaker's.
KOKORO_IMAGE=${KOKORO_IMAGE:-}
# home's brand files, the music bed a series names (COMMON's --brand): a
# video's sound, so its size.
BRAND_DIR=/brand
# This worker's own text: it is mounted, not in the image, and how it calls
# the recorders (`record`) decides a video as the image does. Taken once: a
# changed script runs only once the container restarts.
SCRIPT_SUM=$(sha256sum < "${BASH_SOURCE[0]}" | cut -d' ' -f1)
# How often the worker reads the lane's decision while a job waits or runs.
# The lane decides every 5 s (`call_weeks::lane::TICK`).
LANE_POLL=2
# A decision older than this is stop (`call_weeks::lane::STALE_AFTER`).
STALE_AFTER=30
# How often, at most, the worker stamps <lane>/job.alive while a job renders
# or is paused, its sign of life (#739). The Renders read takes a stamp older
# than `feeds::renders::ALIVE_STALE` (60 s) as a worker gone.
ALIVE_EVERY=10
# How long a killed recorder is given to go before the worker goes on.
KILL_WAIT=10
# A recorder that fails this soon after a pause or a resume is taken to have
# failed of the pause (a page's timeout runs on while it is frozen), and runs
# again, at most PAUSE_FAILS times a job; later, or more often, it failed.
PAUSE_GRACE=300
PAUSE_FAILS=3
# A job left by this many restarts it did not ask for is taken as failed.
# A stop asked for (a deploy, a reboot: TERM) is no such restart.
RESTARTS=3
# The render container's own cgroup, whose memory is the render's.
CGROUP=/sys/fs/cgroup
# What the render takes beyond its own container, which its cgroup doesn't
# see: the speaker's room above what it holds between renders (its 3 GiB cap
# less the 1.25 GB it keeps, #691), as file_host's declared peak counts it
# (`call_weeks::lane::DECLARED_PEAK_BYTES`). The stage the recorder serves
# itself is inside this container, so its cgroup sees it (#718).
BESIDE_BYTES=$(( 3 * 1024 * 1024 * 1024 - 1250 * 1000 * 1000 ))
# What a kind's first job here is taken to need of its own container, in
# bytes, before this worker has measured one: the most home's render container
# ever held, inactive page cache left out, over the 30 days to 2026-12-23
# (cAdvisor's container_memory_working_set_bytes; #1661), while the kinds
# FIRST_KINDS names rendered there. It counts the active page cache that
# `holds_now` leaves out, so it is over what they need by that measure. It is
# a measurement, as LA2 asks: with the declared ceiling in its place, home had
# no room for the first job, so nothing was ever measured. A kind that did not
# render in those days is admitted against the declared ceiling.
FIRST_NEED=1507999744
FIRST_KINDS=' call rust-essay cards-essay interview-essay report asset '
# Where the folders below are mounted: the container's root. Only
# render-calls.test.sh moves it, to a temporary folder.
ROOT=
# tsx (a root devDependency of some-ui), not through pnpm: Corepack would fetch
# pnpm at run time, and nothing here reaches the internet.
APP_DIR=/opt/some-ui/apps/www
TSX=/opt/some-ui/node_modules/.bin/tsx
# The renderer's own command line, for how many parts a week of the call is
# (`render call-parts`, paulgsc/some-ui#2918), run with the root's tsx as the
# recorders are: in the published render image beside them, at their commit.
RENDER_DIR=/opt/some-ui/packages/video-render
# The motion, for a clip's walk, with its own tsx: in the published render
# image beside the recorders, built at their commit (#718, some-ui#2866).
MOTION_DIR=/opt/some-ui/packages/video-motion
MOTION_TSX=$MOTION_DIR/node_modules/.bin/tsx
# What both recorders take. /opt/stage is the stage the image carries, built
# at the recorders' own commit, which each recorder serves to itself (#718).
# /brand is home's folder of the owner's files a series names (its music
# bed), read-only (call-render.yml); a series that names none never reads it.
# --max-video-minutes is the job's (`max_minutes`), set by `use_job`.
COMMON=()

# The longest video `job` may make, in minutes.
max_minutes() {
  case $1 in
    rust-essay | interview-essay | cards-essay | conversation) echo "$ESSAY_MAX_VIDEO_MINUTES" ;;
    *) echo "$MAX_VIDEO_MINUTES" ;;
  esac
}

JOBS=(call preview rust-essay clip-walk cards-essay interview-essay report conversation asset)

# An ask for one asset of a finished episode (file_host's `renders_again`):
# <asset>-<feed>-<key> in renders/asks, an empty file written once. The
# feeds are the ones whose episodes have assets; no feed's name is another's
# followed by `-`, so the match is one way only. Today the asset is a
# thumbnail, made alone; a description is made only with its video.
# Playoff Delta's finished episodes still take one, though its own job is
# retired.
ASK_KEY='^(thumbnail)-(call|playoff-delta|rust-essay|interview-essay|cards-essay|report)-([A-Za-z0-9]+(-[A-Za-z0-9]+)*)$'
# The file each asset is, in its episode's folder (`renders_again::THUMBNAIL`).
declare -A ASSET_FILES=([thumbnail]=thumbnail.png)

# The templates a preview may be of (paulgsc/some-ui
# packages/video-render/src/templates.ts, TEMPLATE_IDS; file_host's
# `previews::TEMPLATES`).
PREVIEW_ID='^(conference-call|engagement-report|rust-essay)-[0-9]{8}T[0-9]{6}Z$'

# A clip's walk: <clip>-<side>, the clip's id plain (file_host's
# `clips::pass`), and the app it walks, plain too.
WALK_KEY='^[a-z0-9]+(-[a-z0-9]+)*-(before|after)$'
WALK_APP='^[a-z0-9]+(-[a-z0-9]+)*$'

# A cards essay: a slug of plain words, then its stamp's day (file_host's
# `cards_essays::pass::is_key`, some-ui's CARDS_KEY).
CARDS_KEY='^[a-z0-9]+(-[a-z0-9]+)*-[0-9]{4}-[0-9]{2}-[0-9]{2}$'

# What file_host hands beside a cards essay, one folder <key>.<kind>/ per
# kind it names (`essay_media::Kind::folder`), each handed to the recorder as
# --<kind> <folder> when it is there, and only then: a spoken card's takes,
# a scene's snips, its clip frames, its public pages and its walks.
CARDS_MEDIA=(takes snips clips pages walks)

# A conversation's step: <subject>.<conversation>.v<n>.<stage>, each id a
# showId (file_host's `conversation_renders::worker_key`), so the key is one
# plain segment and never starts with a dot.
CONVERSATION_KEY='^[a-z0-9][a-z0-9-]{0,63}\.[a-z0-9][a-z0-9-]{0,63}\.v[1-9][0-9]{0,8}\.(podcast|video)$'

# The voices a conversation's agent lines may be said in (file_host's
# `conversation_renders::Voice`, some-ui's line voice), and the speaker each
# is said by: this worker's own text, never the environment's (README,
# "Configuration": a switch is policy, not env). Kokoro is home's own
# speaker; Chatterbox-Turbo has none on home until its recipe is pinned and
# its speaker runs (paulgsc/some-ui#3661), so a conversation in it fails by
# name rather than being said by Kokoro. Its speaker's address goes here
# with that change.
CONVERSATION_VOICES=(kokoro chatterbox-turbo)
declare -A CONVERSATION_SPEAKERS=([kokoro]=http://kokoro:8880 [chatterbox-turbo]=)

# A week's engagement report: its ISO week (file_host's `IsoWeek`).
REPORT_KEY='^[0-9]{4}-W[0-9]{2}$'

# The job's folders and video's name, as globals: INPUT, RENDERS, STATUS,
# WORK, VIDEO. The work folder is on the same drive as the videos, not the
# RAM disk: what a render writes on /tmp counts against the container's
# memory cap, beside ffmpeg, and moving a finished episode into RENDERS is
# one rename on the same filesystem.
use_job() {
  case $1 in
    call)
      INPUT=$ROOT/weeks RENDERS=$ROOT/renders/call STATUS=$ROOT/renders/call-worker
      WORK=$ROOT/renders/call-work VIDEO=call.mp4 ;;
    preview)
      INPUT=$ROOT/previews RENDERS=$ROOT/renders/preview STATUS=$ROOT/renders/preview-worker
      WORK=$ROOT/renders/preview-work VIDEO=preview.mp4 ;;
    rust-essay)
      INPUT=$ROOT/essays RENDERS=$ROOT/renders/rust-essay STATUS=$ROOT/renders/rust-essay-worker
      WORK=$ROOT/renders/rust-essay-work VIDEO=essay.mp4 ;;
    clip-walk)
      INPUT=$ROOT/clip-walks RENDERS=$ROOT/renders/clip-walk STATUS=$ROOT/renders/clip-walk-worker
      WORK=$ROOT/renders/clip-walk-work VIDEO=walk.json ;;
    cards-essay)
      INPUT=$ROOT/cards-essays RENDERS=$ROOT/renders/cards-essay STATUS=$ROOT/renders/cards-essay-worker
      WORK=$ROOT/renders/cards-essay-work VIDEO=cards.mp4 ;;
    interview-essay)
      INPUT=$ROOT/interview-essays RENDERS=$ROOT/renders/interview-essay STATUS=$ROOT/renders/interview-essay-worker
      WORK=$ROOT/renders/interview-essay-work VIDEO=essay.mp4 ;;
    report)
      INPUT=$ROOT/report-weeks RENDERS=$ROOT/renders/report STATUS=$ROOT/renders/report-worker
      WORK=$ROOT/renders/report-work VIDEO=report.mp4 ;;
    conversation)
      # Its made file is its stage's (`made`): VIDEO is the podcast's.
      INPUT=$ROOT/conversation-renders RENDERS=$ROOT/renders/conversation-essay STATUS=$ROOT/renders/conversation-essay-worker
      WORK=$ROOT/renders/conversation-essay-work VIDEO=podcast.wav ;;
    asset)
      # Its finished file goes into the episode's own folder, never into
      # RENDERS (`place_asset`): RENDERS is unused.
      INPUT=$ROOT/renders/asks RENDERS=$ROOT/renders/asset STATUS=$ROOT/renders/asset-worker
      WORK=$ROOT/renders/asset-work VIDEO=thumbnail.png ;;
  esac
  # The lane's folder, whichever job runs: file_host reads the job and its
  # peak there, and writes its decision there.
  LANE=$ROOT/renders/call-worker
  COMMON=(--dist /opt/stage --voices kokoro --speaker http://kokoro:8880 --brand /brand
    --max-video-minutes "$(max_minutes "$1")" --max-video-mb "$MAX_VIDEO_MB" --cache-mb "$CACHE_MB")
}

# Each episode the job has been given, one key a line, oldest first: a key
# that is not the job's shape is never read, so it is one plain path segment.
episodes() {
  local entry key
  case $1 in
    call)
      # Each week, then its later parts once its first job has said how
      # many. Within a pass each week's parts are listed in order; a week's
      # later parts first appear in the pass after its first job ran.
      local part of
      for entry in "$INPUT"/*.json; do
        [ -e "$entry" ] || continue
        key=$(basename "$entry" .json)
        [[ "$key" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] || continue
        echo "$key"
        of=$(parts_known "$key")
        for (( part = 2; part <= of; part++ )); do
          echo "$key-p$part"
        done
      done ;;
    preview)
      for entry in "$INPUT"/*.json; do
        [ -e "$entry" ] || continue
        key=$(basename "$entry" .json)
        [[ "$key" =~ $PREVIEW_ID ]] && echo "$key"
      done ;;
    rust-essay | interview-essay)
      for entry in "$INPUT"/*/; do
        [ -d "$entry" ] || continue
        key=$(basename "$entry")
        [[ "$key" =~ ^[0-9]{4}-w[0-9]{2}$ ]] || continue
        [ -e "$entry/essay.json" ] && echo "$key"
      done ;;
    clip-walk)
      for entry in "$INPUT"/*/; do
        [ -d "$entry" ] || continue
        key=$(basename "$entry")
        [[ "$key" =~ $WALK_KEY ]] || continue
        [ -e "$entry/sample.json" ] && [ -e "$entry/app" ] && echo "$key"
      done ;;
    cards-essay)
      # By its day, not its name: a slug-first key's name order isn't its
      # day's (nixos-upgrade-2026-11-14 before zfs-2026-11-02).
      for entry in "$INPUT"/*.json; do
        [ -e "$entry" ] || continue
        key=$(basename "$entry" .json)
        [[ "$key" =~ $CARDS_KEY ]] && echo "${key: -10} $key"
      done | LC_ALL=C sort | cut -d' ' -f2 ;;
    report)
      # A week's name is its order: oldest first.
      for entry in "$INPUT"/*.json; do
        [ -e "$entry" ] || continue
        key=$(basename "$entry" .json)
        [[ "$key" =~ $REPORT_KEY ]] && echo "$key"
      done | LC_ALL=C sort ;;
    conversation)
      # Oldest given first, by its file's time: file_host writes each once.
      for entry in "$INPUT"/*.json; do
        [ -f "$entry" ] || continue
        key=$(basename "$entry" .json)
        [[ "$key" =~ $CONVERSATION_KEY ]] && echo "$(stat -c %Y "$entry") $key"
      done | LC_ALL=C sort -n | cut -d' ' -f2 ;;
    asset)
      # Oldest ask first, by its time (the ask's, file_host's `askedAt`).
      for entry in "$INPUT"/*; do
        [ -f "$entry" ] || continue
        key=$(basename "$entry")
        [[ "$key" =~ $ASK_KEY ]] && echo "$(stat -c %Y "$entry") $key"
      done | LC_ALL=C sort -n | cut -d' ' -f2 ;;
  esac
}

# An ask's parts: its asset, its feed and the episode's key, into ASK_ASSET,
# ASK_FEED and ASK_EPISODE (the episode's folder); false for a name that is
# not an ask's.
ask_of() {
  [[ "$1" =~ $ASK_KEY ]] || return 1
  ASK_ASSET=${BASH_REMATCH[1]} ASK_FEED=${BASH_REMATCH[2]}
  ASK_EPISODE=$ROOT/renders/$ASK_FEED/${BASH_REMATCH[3]}
}

# The video file of a feed's finished episode, as each feed's job names it.
feed_video() {
  case $1 in
    call) echo call.mp4 ;;
    playoff-delta) echo episode.mp4 ;;
    rust-essay | interview-essay) echo essay.mp4 ;;
    cards-essay) echo cards.mp4 ;;
    report) echo report.mp4 ;;
  esac
}

# Whether `job`'s `key` is made: its video in RENDERS, or for an ask, the
# asset in its episode's folder, or for a conversation, its stage's files.
made() {
  if [ "$1" = conversation ]; then
    case $2 in
      *.podcast) [ -e "$RENDERS/$2/podcast.wav" ] ;;
      *.video) [ -e "$RENDERS/$2/portrait.mp4" ] && [ -e "$RENDERS/$2/landscape.mp4" ] ;;
      *) return 1 ;;
    esac
  elif [ "$1" = asset ]; then
    # A plain file, as file_host reads one: a link or a folder is not made.
    ask_of "$2" && [ -f "$ASK_EPISODE/${ASSET_FILES[$ASK_ASSET]}" ] && [ ! -L "$ASK_EPISODE/${ASSET_FILES[$ASK_ASSET]}" ]
  else
    [ -e "$RENDERS/$2/$VIDEO" ]
  fi
}

# An ask that is over (its asset made, or its episode no longer finished):
# the ask goes, with its failed log, its refusal and a partial a killed
# placing left. Nothing else of the episode's is touched.
end_ask() {
  ask_of "$1" || return 0
  rm -f "${INPUT:?}/$1" "${STATUS:?}/$1.failed.log" "${STATUS:?}/$1.refused" "${STATUS:?}/.$1.refused" "${STATUS:?}/$1.again.log" \
    "${ASK_EPISODE:?}/.${ASSET_FILES[$ASK_ASSET]}.partial"
  rm -rf "${WORK:?}/$1"
}

# Puts an ask's made asset in its episode's folder whole, never over one
# there: copied to a partial beside it on the same drive, then linked to
# its name (a link fails where a file is, and is all or nothing), then the
# partial goes. A kill leaves at most that one partial, which `end_ask`
# sweeps; file_host never serves it.
place_asset() {
  local key=$1 made=$2 file partial
  ask_of "$key" || return 1
  file=${ASSET_FILES[$ASK_ASSET]}
  partial=$ASK_EPISODE/.$file.partial
  if [ ! -f "$made/$file" ]; then
    echo "the recorder made no $file for $key"
    return 1
  fi
  rm -f "$partial"
  if ! cp "$made/$file" "$partial"; then
    rm -f "$partial"
    echo "the $file of $key could not be copied beside its video"
    return 1
  fi
  # -T: never into a folder of that name. Done only as `made` reads it: a
  # plain file, not a link, whether this link made it or one was there.
  ln -T "$partial" "$ASK_EPISODE/$file" 2> /dev/null
  rm -f "$partial"
  if ! { [ -f "$ASK_EPISODE/$file" ] && [ ! -L "$ASK_EPISODE/$file" ]; }; then
    echo "the $file of $key could not be put in place as a plain file"
    return 1
  fi
}

# A call's part keys (paulgsc/some-ui#2918): <from> is the week's first
# part, as a week of one video always was, and <from>-p<k> its k-th.
week_of() {
  echo "${1%-p*}"
}

part_of() {
  case $1 in
    *-p*) echo "${1##*-p}" ;;
    *) echo 1 ;;
  esac
}

# How many parts the week of `from` is, as its first job found them
# (<renders>/<from>.parts); 1 while none is kept, as for a week rendered
# before parts or not looked at yet.
parts_known() {
  local of=
  [ -r "$RENDERS/$1.parts" ] && read -r of < "$RENDERS/$1.parts"
  if [[ "$of" =~ ^[1-9][0-9]?$ ]]; then echo "$of"; else echo 1; fi
}

# Whether any part of the week of `from` has its video, or had it: a part
# let go (file_host's <key>.let-go beside the week's file) was made.
week_made() {
  local made
  for made in "$RENDERS/$1/$VIDEO" "$RENDERS/$1"-p*/"$VIDEO" "$INPUT/$1.let-go" "$INPUT/$1"-p*.let-go; do
    [ -e "$made" ] && return 0
  done
  return 1
}

# The week file the call of `from` is recorded from: the revision this
# worker took in (`promote`), or the week as file_host first gave it. A week
# that took one in and has lost its copy names none: falling back to the
# first would record its parts from two revisions. What the worker took in
# of a week stays, a few bytes, as long as anything of the week might.
week_file() {
  if [ -e "$RENDERS/.taken/$1.json" ]; then
    echo "$RENDERS/.taken/$1.json"
  elif [ -e "$RENDERS/$1.served" ]; then
    echo "the week of $1 took in a revision ($RENDERS/$1.served) whose copy is gone; it is not recorded from another" >&2
    return 1
  else
    echo "$INPUT/$1.json"
  fi
}

# A newer revision of the week of `from` (paulgsc/server#879, C380). file_host
# keeps the week's first revision as <from>.json and gives the newest as
# <from>.next beside it, never rewriting a file it gave; this worker alone
# takes it in, at the start of a job of that week, one job at a time, so no
# revision ever changes under a count or a render. It takes it only while no
# part of the week is made: it copies it to <renders>/.taken/<from>.json,
# which the week is recorded from from then on, drops the week's count of
# parts and its work, and records the revision's SHA-256 in
# <renders>/<from>.served. Once a part is made, the week is frozen at the
# revision it was made from (#874: a count is never dropped once a part is
# made), and that is said once, in <status>/<from>.frozen.log.
promote() {
  local from=$1 next="$INPUT/$1.next" sha served=
  [ -e "$next" ] || return 0
  sha=$(sha256sum < "$next" | cut -d' ' -f1) || return 1
  [ -r "$RENDERS/$from.served" ] && read -r served < "$RENDERS/$from.served"
  [ "$sha" != "$served" ] || return 0
  if week_made "$from"; then
    if [ ! -e "$STATUS/$from.frozen.log" ]; then
      mkdir -p "$STATUS" &&
        echo "a newer revision of the week of $from was given after a part of it was made; the week stays at the revision its parts were made from" |
        tee -a "$STATUS/$from.frozen.log"
    fi
    return 0
  fi
  mkdir -p "$RENDERS/.taken" &&
    cp "$next" "$RENDERS/.taken/.$from.json" &&
    [ "$(sha256sum < "$RENDERS/.taken/.$from.json" | cut -d' ' -f1)" = "$sha" ] &&
    rm -f "${RENDERS:?}/$from.parts" &&
    rm -rf "${WORK:?}/$from" &&
    mv -f "$RENDERS/.taken/.$from.json" "$RENDERS/.taken/$from.json" &&
    put_in "$RENDERS" "$from.served" "$sha" || return 1
  # An attempt that failed was of the old revision: the new one is tried now.
  rm -f "${STATUS:?}/$from.failed.log" "${STATUS:?}/$from"-p*.failed.log \
    "${STATUS:?}/$from.refused" "${STATUS:?}/$from"-p*.refused
  echo "the week of $from takes the newer revision file_host gave; its parts are asked again"
}

# How many parts the week of `from` is: kept, or asked of the recorder's
# `render call-parts` (its JSON, `{week, parts: [{part, of, ...}]}`) and
# kept, so a week is asked once. Run inside the week's first job, which the
# lane admitted. Refused (a week that can't make a call) or unreadable, the
# job fails, as a recorder that refuses the week does.
call_parts() {
  local from=$1 said text parts ofs n=0 part of=
  if [ -r "$RENDERS/$from.parts" ]; then
    parts_known "$from"
    return 0
  fi
  local file
  file=$(week_file "$from") || return 1
  if ! said=$(cd "$RENDER_DIR" && "$TSX" src/cli.ts call-parts "$file"); then
    printf '%s\n' "$said" >&2
    echo "render call-parts refused the week of $from" >&2
    return 1
  fi
  # Whatever its spacing: every part's number, and every `of`.
  text=$(printf '%s' "$said" | tr -d ' \t\r\n')
  parts=$(grep -o '"part":[0-9]*' <<< "$text" | cut -d: -f2)
  ofs=$(grep -o '"of":[0-9]*' <<< "$text" | cut -d: -f2 | sort -u)
  for part in $parts; do
    n=$(( n + 1 ))
    [ "$part" = "$n" ] || n=-1000
  done
  [[ "$ofs" =~ ^[1-9][0-9]?$ ]] && of=$ofs
  if [ -z "$of" ] || [ "$n" != "$of" ]; then
    printf '%s\n' "$said" >&2
    echo "render call-parts said no parts this worker reads for the week of $from" >&2
    return 1
  fi
  mkdir -p "$RENDERS" && put_in "$RENDERS" "$from.parts" "$of" || return 1
  echo "the week of $from is $of part(s)" >&2
  echo "$of"
}

# Whether the job still holds `key` (file_host takes an episode out of its
# input once the owner lets it go; a part of a call's week let go while
# another still has its video is marked <key>.let-go).
holds() {
  case $1 in
    call) [ -e "$INPUT/$(week_of "$2").json" ] && [ ! -e "$INPUT/$2.let-go" ] ;;
    preview) [ -e "$INPUT/$2.json" ] ;;
    rust-essay | interview-essay) [ -e "$INPUT/$2/essay.json" ] ;;
    clip-walk) [ -e "$INPUT/$2/sample.json" ] ;;
    cards-essay | report | conversation) [ -e "$INPUT/$2.json" ] ;;
    # An ask whose episode is finished: an asset is made beside a video.
    asset) [ -e "$INPUT/$2" ] && ask_of "$2" && [ -e "$ASK_EPISODE/$(feed_video "$ASK_FEED")" ] ;;
  esac
}

# Records and renders `key` into $WORK.
record() {
  local job=$1 key=$2
  case $job in
    call)
      # How many parts first, then this one. A week of one part is
      # recorded as it always was, with no --part.
      local from part of file
      from=$(week_of "$key") part=$(part_of "$key")
      file=$(week_file "$from") || return 1
      of=$(call_parts "$from") || return 2
      if [ "$part" -gt "$of" ]; then
        echo "the week of $from is $of part(s): it has no part $part"
        return 2
      fi
      if [ "$of" -eq 1 ]; then
        (cd "$APP_DIR" && "$TSX" tests/record/call.ts "${COMMON[@]}" \
          --week-file "$file" --out "$WORK")
      else
        (cd "$APP_DIR" && "$TSX" tests/record/call.ts "${COMMON[@]}" \
          --week-file "$file" --part "$part" --out "$WORK")
      fi ;;
    preview)
      # The template is the id less its stamp.
      (cd "$APP_DIR" && "$TSX" tests/record/preview.ts "${COMMON[@]}" \
        --template "${key%-*}" --out "$WORK/$key") ;;
    rust-essay)
      # The recorder names the finished folder for the essay's week in
      # --out. Each take it plays is <ticket>.<webm|ogg|m4a> in --takes.
      # The week with its rustc runs (RR31, #1049), when file_host gave one
      # (`rust_essays::WEEK_FILE`, what GET /rust-weeks/<week> answers). The
      # render image's recorder takes --week-file from paulgsc/some-ui's
      # RR31 on; this lands after home's render pin carries it.
      local week=()
      if [ -e "$INPUT/$key/week.json" ]; then
        week=(--week-file "$INPUT/$key/week.json")
      fi
      (cd "$APP_DIR" && "$TSX" tests/record/essay.ts "${COMMON[@]}" \
        --essay-file "$INPUT/$key/essay.json" --takes "$INPUT/$key/takes" \
        "${week[@]}" --out "$WORK") ;;
    interview-essay)
      # The Rust Rounds essay's recorder, which reads the essay's kind from
      # its schema; its own --out, so its work and renders are its own. Each
      # take it plays is <question>.<ext> or read.<card>.<ext> in --takes.
      (cd "$APP_DIR" && "$TSX" tests/record/essay.ts "${COMMON[@]}" \
        --essay-file "$INPUT/$key/essay.json" --takes "$INPUT/$key/takes" --out "$WORK") ;;
    clip-walk)
      # The app is file_host's word, read here as one plain name or refused.
      local app=
      read -r app < "$INPUT/$key/app"
      if ! [[ "$app" =~ $WALK_APP ]]; then
        echo "the walk of $key names no app this worker runs"
        return 2
      fi
      (cd "$MOTION_DIR" && "$MOTION_TSX" src/cli.ts walk "$app" \
        --sample "$INPUT/$key/sample.json" --out "$WORK/$key") ;;
    cards-essay)
      # Said by home's speaker, from COMMON's --voices and --speaker, as the
      # call's recorder is (EXPLAIN6, #878); a silent (v1) essay says
      # nothing. It names the finished folder for the essay's key in --out,
      # with description.txt (its chapters) beside the video when it has
      # enough of them (`record:cards`). What the essay names that only home
      # holds is given beside it, each kind in <key>.<kind>/ (CARDS_MEDIA;
      # `cards_essays::pass`, written whole before the essay): a spoken
      # card's takes (WALK7, #1052; each take's audio, word times and
      # transcript), a scene's snips (SNIPS4; snips.json and the pictures),
      # its clip frames (the frames alone, <clip>/<side>/<file>), its
      # public pages (#3395; pages.json and the pictures) and its walks
      # (#3476; walks.json and <run>/<app>/snips/<NN>.png).
      local media=() kind
      for kind in "${CARDS_MEDIA[@]}"; do
        if [ -d "$INPUT/$key.$kind" ]; then
          media+=("--$kind" "$INPUT/$key.$kind")
        fi
      done
      (cd "$APP_DIR" && "$TSX" tests/record/cards.ts "${COMMON[@]}" \
        --cut-list-file "$INPUT/$key.json" "${media[@]}" --out "$WORK") ;;
    conversation)
      # The voice is file_host's word, read here as one of the closed set or
      # refused; one home runs no speaker for fails by its name, never said
      # by another voice (PDG2 d2). The job file is file_host's
      # { stage, voice, feed, version, key?, record } (some-ui's
      # ConversationJobSchema, #3701, C1742); the recorder refuses flags
      # that disagree with it. It writes the stage's files in --out: podcast.wav,
      # podcast.timed.json and turns/ for the podcast; portrait.mp4,
      # landscape.mp4, their cut lists, thumbnail.png and each cut's work
      # folder for the video, which it cuts from the made podcast's turns/
      # in --podcast.
      local voice= stage=${key##*.} known= v takes=() podcast=()
      read -r voice < "$INPUT/$key.voice"
      for v in "${CONVERSATION_VOICES[@]}"; do [ "$v" = "$voice" ] && known=1; done
      if [ -z "$known" ]; then
        echo "the conversation $key names no voice this worker says lines in"
        return 2
      fi
      if [ -z "${CONVERSATION_SPEAKERS[$voice]}" ]; then
        echo "the conversation $key is said in $voice, and home runs no $voice speaker (paulgsc/some-ui#3661)"
        return 2
      fi
      if [ -d "$INPUT/$key.takes" ]; then
        takes=(--takes "$INPUT/$key.takes")
      fi
      if [ "$stage" = video ]; then
        podcast=(--podcast "$RENDERS/${key%.video}.podcast")
        if [ ! -e "$RENDERS/${key%.video}.podcast/podcast.wav" ]; then
          echo "the conversation $key has no podcast to cut its video from"
          return 2
        fi
      fi
      # COMMON's --speaker is Kokoro's: the voice's own speaker takes its place.
      local common=() i
      for (( i = 0; i < ${#COMMON[@]}; i++ )); do
        if [ "${COMMON[i]}" = --speaker ]; then
          common+=(--speaker "${CONVERSATION_SPEAKERS[$voice]}")
          i=$((i + 1))
        else
          common+=("${COMMON[i]}")
        fi
      done
      (cd "$APP_DIR" && "$TSX" tests/record/conversation.ts "${common[@]}" \
        --record-file "$INPUT/$key.json" --stage "$stage" --voice "$voice" \
        "${takes[@]}" "${podcast[@]}" --out "$WORK/$key") ;;
    report)
      # The report is written from home's counts by the recorder itself
      # (`reportWeek`); it names the finished folder for the week in --out,
      # with report.json (the report as drawn) and description.txt (its
      # chapters) beside the video (`record:report`, paulgsc/some-ui#2915).
      (cd "$APP_DIR" && "$TSX" tests/record/report.ts "${COMMON[@]}" \
        --report-file "$INPUT/$key.json" --out "$WORK") ;;
    asset)
      # The asset alone, from the episode's own folder, read-only: drawn
      # into this ask's work folder, never into the episode's. The video is
      # never rendered again (some-ui's `record:asset`).
      ask_of "$key" || return 2
      # Drawn before and not yet put in place (a restart between the two):
      # the recorder writes it whole and refuses to draw over it, so it is
      # kept as a finished step, not drawn again.
      if [ -f "$WORK/$key/${ASSET_FILES[$ASK_ASSET]}" ]; then
        echo "the $ASK_ASSET of $key was drawn before; it is kept"
        return 0
      fi
      # A partial a killed draw left in the work folder (the recorder's own,
      # `.<file>.<pid>.<random>.partial`) is never drawn through: swept.
      rm -f "$WORK/$key/.${ASSET_FILES[$ASK_ASSET]}".*.partial
      if ! mkdir -p "$WORK/$key"; then
        echo "the work folder of $key could not be made"
        return 1
      fi
      (cd "$APP_DIR" && "$TSX" tests/record/asset.ts --asset "$ASK_ASSET" --feed "$ASK_FEED" \
          --root "$ASK_EPISODE" --out "$WORK/$key") ;;
  esac
}

# Which revision of `key` the job was given: an essay's `revision` file
# (file_host's `rust_essays`, C72), empty for every other job.
revision() {
  [ "$1" = rust-essay ] || [ "$1" = interview-essay ] || return 0
  cat "$INPUT/$2/revision" 2> /dev/null
}

# Where `record` leaves `key`'s finished folder: the call's recorder names it
# for the week's first day in --out, and a part of a series part-<k> in
# that, the essay's for its week in --out.
finished() {
  case $1 in
    call)
      if [ "$(parts_known "$(week_of "$2")")" -gt 1 ]; then
        echo "$WORK/$(week_of "$2")/part-$(part_of "$2")"
      else
        echo "$WORK/$2"
      fi ;;
    preview) echo "$WORK/$2" ;;
    rust-essay) echo "$WORK/$2" ;;
    clip-walk) echo "$WORK/$2" ;;
    cards-essay) echo "$WORK/$2" ;;
    interview-essay) echo "$WORK/$2" ;;
    report) echo "$WORK/$2" ;;
    conversation) echo "$WORK/$2" ;;
    asset) echo "$WORK/$2" ;;
  esac
}

# Written whole, so file_host never reads half a file: `put_in <dir> <name>
# <text>`, and `put <name> <text>` in the job's status folder.
put_in() {
  printf '%s\n' "$3" > "$1/.$2" && mv "$1/.$2" "$1/$2"
}

put() {
  put_in "$STATUS" "$1" "$2"
}

# Stamps last-pass, the job's and the lane folder's, at most every EVERY
# seconds while a job waits for room or is paused, so a worker the lane holds
# back for hours is not a worker that stopped (CallRenderWorkerStale): that
# is LaneStuck's. Never while it renders: a render that hangs still goes
# stale.
heartbeat() {
  local now
  now=$(date +%s)
  [ $(( now - ${BEAT:-0} )) -ge "$EVERY" ] || return 0
  BEAT=$now
  put last-pass "$now"
  [ "$STATUS" = "$LANE" ] || put_in "$LANE" last-pass "$now"
}

# The worker's sign of life for Docker's healthcheck (#794): the time, in
# <TMP_BASE>/worker.beat (/tmp/worker.beat, the path call-render.yml's
# healthcheck reads: the container's tmpfs, so a restart starts with no
# beat), at most every ALIVE_EVERY seconds, from every
# loop the worker turns (a pass, a wait for room, a render), so it is never
# stale while the worker runs, whatever the lane decides or however long a
# render takes. Not last-pass, which a render leaves to go stale on purpose,
# and not job.alive, which only a job writes. It says only that the loop
# turns: a recorder that hangs while the worker lives is still
# CallRenderOverdue's. call-render.yml's healthcheck takes a beat older than
# 300 s as a worker gone: the longest silence is a pass's EVERY sleep and the
# listing and tidying around it, since a wait or a render beats every
# LANE_POLL.
beat() {
  local now
  now=$(date +%s)
  [ $(( now - ${BEAT_AT:-0} )) -ge "$ALIVE_EVERY" ] || return 0
  BEAT_AT=$now
  put_in "$TMP_BASE" worker.beat "$now" || true
}

# Now, in Unix seconds, against which a decision's age is read.
# render-calls.test.sh puts its fake lane's own clock here, so a fake lane
# a busy machine runs late is late, not stale.
lane_now() {
  date +%s
}

# The last whole decision `read_lane` read.
LAST_VERB='' LAST_WHY='' LAST_AT='' LAST_ROOM='' LAST_STOPS=''

# The lane's decision now, in LANE_VERB (run, pause or stop), LANE_WHY,
# LANE_AT (Unix seconds; 0 when there is none), LANE_ROOM (the bytes free
# above its floor) and LANE_STOPS (the job's stops, LA4), each of the last two
# empty when it says none. Stale either way, or a verb it
# doesn't know: stop. A look that finds no whole decision (LA7, #1661: home's
# drive is NTFS, where the file is at moments not there while file_host
# renames the next one over it) is that decision's no more than the last one's
# end: the last whole one read stands, all it said with it, until it is stale by
# its own time, as it would had the file been left unchanged. With none read
# yet, stop.
read_lane() {
  local text='' line verb='' why='' at='' room='' stops='' now age
  LANE_VERB=stop LANE_WHY=unknown LANE_AT=0 LANE_ROOM='' LANE_STOPS=''
  { text=$(< "$LANE/lane"); } 2> /dev/null
  while IFS= read -r line; do
    case $line in
      verb=*) verb=${line#verb=} ;;
      why=*) why=${line#why=} ;;
      at=*) at=${line#at=} ;;
      room=*) room=${line#room=} ;;
      stops=*) stops=${line#stops=} ;;
    esac
  done <<< "$text"
  if [ -n "$verb" ] && [ -n "$why" ] && [[ "$at" =~ ^[0-9]{1,12}$ ]]; then
    LAST_VERB=$verb LAST_WHY=$why LAST_AT=$at LAST_ROOM=$room LAST_STOPS=$stops
  elif [ -n "$LAST_AT" ]; then
    verb=$LAST_VERB why=$LAST_WHY at=$LAST_AT room=$LAST_ROOM stops=$LAST_STOPS
  else
    [ -e "$LANE/lane" ] || LANE_WHY=missing
    return 0
  fi
  now=$(lane_now)
  age=$(( now - at ))
  if [ "${age#-}" -gt "$STALE_AFTER" ]; then
    LANE_WHY=stale
    return 0
  fi
  LANE_AT=$at
  LANE_WHY=$why
  if [[ "$room" =~ ^[0-9]{1,18}$ ]]; then LANE_ROOM=$room; fi
  if [[ "$stops" =~ ^[0-9]{1,9}$ ]]; then LANE_STOPS=$stops; fi
  case $verb in
    run | pause) LANE_VERB=$verb ;;
  esac
}

# The job job.state names, left by a restart, in LEFT_ID, LEFT_KIND,
# LEFT_KEY, LEFT_SINCE, LEFT_YIELDS, LEFT_RAN and LEFT_RESTARTS; false when
# there is none, or it can't be read, or <lane>/job names another.
left_job() {
  local line id=
  LEFT_ID='' LEFT_KIND='' LEFT_KEY='' LEFT_SINCE='' LEFT_YIELDS='' LEFT_RAN=0 LEFT_RESTARTS=0
  [ -r "$LANE/job.state" ] || return 1
  # A last line with no newline is read too.
  while IFS= read -r line || [ -n "$line" ]; do
    case $line in
      id=*) LEFT_ID=${line#id=} ;;
      kind=*) LEFT_KIND=${line#kind=} ;;
      key=*) LEFT_KEY=${line#key=} ;;
      since=*) LEFT_SINCE=${line#since=} ;;
      yields=*) LEFT_YIELDS=${line#yields=} ;;
      ran=*) LEFT_RAN=${line#ran=} ;;
      restarts=*) LEFT_RESTARTS=${line#restarts=} ;;
    esac
  done < "$LANE/job.state"
  # Its id is not there while it is taken away for the lane to check room
  # again (`wait_for_room`): a restart then leaves it as any other does.
  if [ -e "$LANE/job" ]; then read -r id < "$LANE/job"; else id=$LEFT_ID; fi
  fits "$LEFT_ID" && [ "$id" = "$LEFT_ID" ] || return 1
  [[ "$LEFT_SINCE" =~ ^[0-9]{1,12}$ ]] && [[ "$LEFT_YIELDS" =~ ^[0-9]{1,9}$ ]] || return 1
  [[ "$LEFT_RAN" =~ ^[0-9]{1,9}$ ]] && [[ "$LEFT_RESTARTS" =~ ^[0-9]{1,9}$ ]] || return 1
  # One plain segment: a conversation's key has dots between its ids
  # (CONVERSATION_KEY), and none starts with one.
  [[ "$LEFT_KEY" =~ ^[0-9A-Za-z][0-9A-Za-z.-]*$ ]] || return 1
  case $LEFT_KIND in
    call | preview | rust-essay | clip-walk | cards-essay | interview-essay | report | conversation | asset) return 0 ;;
    *) return 1 ;;
  esac
}

# Whether `n` is a whole number bash's arithmetic holds (under 2^63).
fits() {
  # Nineteen digits compare as text, which is their order as numbers.
  # shellcheck disable=SC2071
  [[ "$1" =~ ^[0-9]{1,19}$ ]] && { [ "${#1}" -lt 19 ] || [[ "$1" < 9223372036854775807 ]]; }
}

# A job id never given before, in JOB_ID: the time in nanoseconds, or one
# past the last id given when the clock is behind it. job-seq keeps the last.
new_job_id() {
  local last=0 id
  [ -r "$LANE/job-seq" ] && read -r last < "$LANE/job-seq"
  fits "$last" || last=0
  id=$(date +%s%N)
  [ "$id" -gt "$last" ] || id=$(( last + 1 ))
  put_in "$LANE" job-seq "$id" || return 1
  JOB_ID=$id
}

# Where the job is, for the phone's Renders page (SFEED13), written whole:
# `waiting` for room (before its first run, or after it gave way),
# `rendering`, or `paused` (frozen while home's interactive work runs);
# since when; and `ran`, the seconds it has rendered before that, which with
# `took` (below) makes the page's rough bar. `restarts` counts the restarts
# it was left by that the worker was not asked for (RESTARTS).
job_state() {
  local now
  now=$(date +%s)
  if [ "${JOB_STATE:-}" = rendering ]; then
    JOB_RAN=$(( JOB_RAN + now - JOB_STATE_SINCE ))
  fi
  JOB_STATE=$1 JOB_STATE_SINCE=$now
  put_in "$LANE" job.state "$(printf 'id=%s\nkind=%s\nkey=%s\nsince=%s\nstate=%s\nstate_since=%s\nyields=%s\nran=%s\nrestarts=%s' \
    "$JOB_ID" "$JOB_KIND" "$JOB_KEY" "$JOB_SINCE" "$1" "$now" "$JOB_YIELDS" "$JOB_RAN" "$JOB_RESTARTS")"
}

# The job for `job`'s `key`: the one a restart left for it, with its id, or
# a new one. A restart left it without a TERM (no job.termed) is one more of
# its `restarts`. One that gave its turn goes on from the counts it had
# (`take_counts`): its restarts and its failures of a pause here, its stops in
# job.stops, which the lane reads when it first sees the job (LA4).
begin_job() {
  JOB_KIND=$1 JOB_KEY=$2 JOB_YIELDS=0 JOB_RAN=0 JOB_RESTARTS=0 JOB_PAUSE_FAILS=0 JOB_STATE=''
  if left_job && [ "$LEFT_KIND" = "$1" ] && [ "$LEFT_KEY" = "$2" ]; then
    JOB_ID=$LEFT_ID JOB_SINCE=$LEFT_SINCE JOB_YIELDS=$LEFT_YIELDS JOB_RAN=$LEFT_RAN JOB_RESTARTS=$LEFT_RESTARTS
    [ -e "$LANE/job.termed" ] || JOB_RESTARTS=$(( JOB_RESTARTS + 1 ))
    # Left by a restart: whatever it held went with the container.
    LEFT_AFRESH=1
    # A count a power cut left garbled would keep the lane from admitting
    # anything (`job.stops`), and nothing else writes it again.
    [ ! -e "$LANE/job.stops" ] || grep -qxE '[0-9]{1,9}' "$LANE/job.stops" || rm -f "${LANE:?}/job.stops"
  else
    LEFT_AFRESH=0
    new_job_id || return 1
    JOB_SINCE=$(date +%s)
    take_counts "$1" "$2"
    JOB_RESTARTS=$GAVE_RESTARTS JOB_PAUSE_FAILS=$GAVE_PAUSE_FAILS
    # Before the job is named, as its need is (below).
    if [ "$GAVE_STOPS" -gt 0 ]; then
      put_in "$LANE" job.stops "$GAVE_STOPS" || return 1
    else
      rm -f "${LANE:?}/job.stops"
    fi
  fi
  rm -f "${LANE:?}/job.termed"
  # Before the job is named: the lane reads the job, then its peak, so it
  # never sees this job beside another kind's need.
  say_need || return 1
  put_in "$LANE" job "$JOB_ID" && job_state waiting || return 1
  # The job's own now, and it is asked: what it left as it gave its turn is
  # over.
  rm -f "${WORK:?}/.$2.gave"
}

# What `job`'s `key` leaves as it gives its turn (LA6), beside its work and
# out of the recorder's way, in <work>/.<key>.gave: the stops the lane counted
# it (LA4), the restarts it was left by (RESTARTS), the attempts that failed of
# a pause (PAUSE_FAILS), and what its input was. None of these starts again
# with its new id, so a render that never fits is still called stuck, and one
# that kills its container or keeps failing after a pause still fails. While the
# file is there, its work is kept past WORK_MAX_MB (`prune_work`). False when
# it can't be written.
keep_counts() {
  put_in "$WORK" ".$2.gave" "$(printf 'stops=%s\nrestarts=%s\npause_fails=%s\ninput=%s' "$LANE_STOPS" "$JOB_RESTARTS" "$JOB_PAUSE_FAILS" "$(input_sum "$1" "$2")")"
}

# The counts `keep_counts` left for `job`'s `key`, in GAVE_STOPS, GAVE_RESTARTS
# and GAVE_PAUSE_FAILS: zeros when it left none, or its input has changed since, which
# makes it another render.
take_counts() {
  local line stops= restarts= pause_fails= input=
  GAVE_STOPS=0 GAVE_RESTARTS=0 GAVE_PAUSE_FAILS=0
  [ -r "$WORK/.$2.gave" ] || return 0
  while IFS= read -r line; do
    case $line in
      stops=*) stops=${line#stops=} ;;
      restarts=*) restarts=${line#restarts=} ;;
      pause_fails=*) pause_fails=${line#pause_fails=} ;;
      input=*) input=${line#input=} ;;
    esac
  done < "$WORK/.$2.gave"
  [ "$input" = "$(input_sum "$1" "$2")" ] || return 0
  [[ "$stops" =~ ^[0-9]{1,9}$ ]] && [[ "$restarts" =~ ^[0-9]{1,9}$ ]] && [[ "$pause_fails" =~ ^[0-9]{1,9}$ ]] || return 0
  GAVE_STOPS=$stops GAVE_RESTARTS=$restarts GAVE_PAUSE_FAILS=$pause_fails
}

# The job is over: rendered, failed or let go.
end_job() {
  # Its state first: a job.state with no job is one taken away for a moment
  # (`left_job`), which one that is over is not.
  rm -f "${LANE:?}/job.state" "${LANE:?}/job" "${LANE:?}/job.progress" "${LANE:?}/job.termed" "${LANE:?}/job.alive" "${LANE:?}/job.stops"
}

# The worker's sign of life while a job renders or is paused (#739): its id
# and the time, in <lane>/job.alive, at most every ALIVE_EVERY seconds. It
# is the worker's own loop that stamps it, never the recorder's output: a
# scene or the assembly may say nothing for minutes, but the loop looks at
# the lane every LANE_POLL seconds, so a stamp gone stale is a worker gone
# (its container killed or stopped mid-render), and the Renders read stops
# showing that job as rendering. A recorder that hangs while the worker
# lives is still CallRenderOverdue's.
alive() {
  local now
  now=$(date +%s)
  [ $(( now - ${ALIVE:-0} )) -ge "$ALIVE_EVERY" ] || return 0
  ALIVE=$now
  put_in "$LANE" job.alive "$(printf 'id=%s\nat=%s' "$JOB_ID" "$now")" || true
}

# How far the recorder is, for the phone's Renders page (C138), kept whole
# in <lane>/job.progress as it says so: its station (`recording`, then
# `assembling` once it puts the video together), the scenes it has recorded,
# how many there are once it says, and since when it is at its station. It
# reads only the recorder's own count lines (`scenes <n>`, `recorded <file>`,
# `assembling`) and keeps a count, never a file's name or a line's words;
# every line goes on to the worker's output as before. A recorder that says
# none of them (a clip's walk) leaves no progress. Of a cards essay
# those counts are all that goes on, a file's name left off, and of a thumbnail none: an essay can be its
# owner's alone (some-ui#4472), and what a recorder says of one, a scene's name
# or a refusal, may quote it. The attempt's log has every line, and goes with
# the essay.
progress() {
  local job=$1
  local line scene=0 scenes='' station=recording since
  since=$(date +%s)
  while IFS= read -r line; do
    case $job:$line in
      cards-essay:'recorded '*) echo recorded ;;
      cards-essay:assembling) echo assembling ;;
      cards-essay:'scenes '*) [[ "${line#scenes }" =~ ^[0-9]{1,6}$ ]] && printf '%s\n' "$line" ;;
      cards-essay:* | asset:*) ;;
      *) printf '%s\n' "$line" ;;
    esac
    case $line in
      'scenes '*)
        [[ "${line#scenes }" =~ ^[0-9]{1,6}$ ]] || continue
        scenes=${line#scenes } ;;
      'recorded '*) scene=$(( scene + 1 )) ;;
      assembling)
        [ "$station" = assembling ] && continue
        station=assembling since=$(date +%s) ;;
      *) continue ;;
    esac
    put_in "$LANE" job.progress "$(printf 'id=%s\nstation=%s\nscene=%s\nscenes=%s\nsince=%s' \
      "$JOB_ID" "$station" "$scene" "$scenes" "$since")" || true
  done
}

# What the render container holds now that the kernel could not take back at
# once, in HOLDS (bytes): its memory less its page cache (the file lists) and
# the slab it can reclaim. That is what a job takes out of MemAvailable, which
# is what the lane checks it against: MemAvailable counts page cache as free,
# so a need that counted it would ask for the same bytes twice (#740). What is
# on /tmp is not page cache here: tmpfs is on the anonymous lists, and stays
# counted. False when either file can't be read (cgroup v1).
holds_now() {
  local key value current= active= inactive= slab=0
  HOLDS=
  [ -r "$CGROUP/memory.current" ] && [ -r "$CGROUP/memory.stat" ] || return 1
  read -r current < "$CGROUP/memory.current" || return 1
  while read -r key value; do
    case $key in
      active_file) active=$value ;;
      inactive_file) inactive=$value ;;
      slab_reclaimable) slab=$value ;;
    esac
  done < "$CGROUP/memory.stat"
  [[ "$current" =~ ^[0-9]{1,18}$ && "$active" =~ ^[0-9]{1,18}$ && "$inactive" =~ ^[0-9]{1,18}$ && "$slab" =~ ^[0-9]{1,18}$ ]] || return 1
  HOLDS=$(( current - active - inactive - slab ))
  # The two files are read one after the other, so a cache growing between
  # them can pass the total.
  [ "$HOLDS" -gt 0 ] || HOLDS=0
}

# The file the job's need is kept in: its kind's, and for a conversation its
# step's, since a podcast (audio alone) is no measure of a video's two cuts.
need_file() {
  need_of "$JOB_KIND" "$JOB_KEY"
}

# `need_file`, for `job`'s `key`. Two of a kind with the same one have the same
# need: where one has no room, nor has the other.
need_of() {
  case $1 in
    conversation) echo "need.${2##*.}" ;;
    *) echo need ;;
  esac
}

# The most the job's kind has ever needed, in KIND_NEED: what its runs kept,
# or FIRST_NEED for a kind that has it; false when it was never measured.
kind_need() {
  local file
  file="$STATUS/$(need_file)"
  KIND_NEED=
  [ -r "$file" ] && read -r KIND_NEED < "$file"
  [[ "$KIND_NEED" =~ ^[1-9][0-9]{0,17}$ ]] && return 0
  KIND_NEED=
  case $FIRST_KINDS in
    *" $JOB_KIND "*) KIND_NEED=$FIRST_NEED ;;
    *) return 1 ;;
  esac
}

# Says the job's need to the lane: its kind's, and what the speaker takes
# beside it. A kind never measured says none, and the lane takes its declared
# peak (`call_weeks::lane::DECLARED_PEAK_BYTES`), never another kind's need.
say_need() {
  if kind_need; then
    put_in "$LANE" peak "$(( KIND_NEED + BESIDE_BYTES ))"
  else
    rm -f "${LANE:?}/peak"
  fi
}

# One look at what the run holds, the most of the job's kept in JOB_NEED. More
# than its kind ever needed is kept at once, so it outlives a run that is
# stopped, or whose container dies under it: neither is let in again on less.
# A look every LANE_POLL misses a spike shorter than that; the lane's floor is
# what such a spike lands in, and past it LA3 stops the job.
measure() {
  holds_now || return 0
  [ "$HOLDS" -gt "$JOB_NEED" ] || return 0
  JOB_NEED=$HOLDS
  if kind_need && [ "$JOB_NEED" -gt "$KIND_NEED" ]; then
    put "$(need_file)" "$JOB_NEED" && say_need
  fi
}

# A job of a kind never measured has rendered: its need is the kind's first,
# if this job made every step of it (JOB_WHOLE). One that ended sooner, or ran
# over steps an earlier one kept, says less than the kind needs, and the
# declared ceiling stands. Never lowered after, for the same reason.
first_need() {
  if [ "$JOB_NEED" -eq 0 ]; then
    echo "what the render held could not be read; the lane keeps what it had for it"
    return 0
  fi
  kind_need || [ "$JOB_WHOLE" -eq 0 ] || put "$(need_file)" "$JOB_NEED"
}

# `root` and every process under it, one pid a line, from /proc. Not its
# process group: Playwright starts Chromium in a session of its own.
tree_of() {
  local stat rest pid ppid kid
  local -a queue
  local -A kids=()
  for stat in /proc/[0-9]*/stat; do
    read -r rest 2> /dev/null < "$stat" || continue
    pid=${rest%% *}
    # The name, in parentheses, may hold spaces: the fields after it.
    rest=${rest##*) }
    read -r _ ppid _ <<< "$rest"
    kids[$ppid]+=" $pid"
  done
  queue=("$1")
  while [ ${#queue[@]} -gt 0 ]; do
    pid=${queue[0]}
    queue=("${queue[@]:1}")
    echo "$pid"
    for kid in ${kids[$pid]:-}; do
      queue+=("$kid")
    done
  done
}

# Freezes `root` and everything under it. A frozen process starts nothing,
# so a look after the freeze finds only what started during it; it looks
# until it finds nothing new.
freeze_tree() {
  local frozen=" " pid new _round
  for _round in 1 2 3 4 5; do
    new=0
    for pid in $(tree_of "$1"); do
      case $frozen in *" $pid "*) continue ;; esac
      kill -STOP "$pid" 2> /dev/null
      frozen+="$pid "
      new=1
    done
    [ "$new" -eq 1 ] || break
  done
}

thaw_tree() {
  local pid
  for pid in $(tree_of "$1"); do
    kill -CONT "$pid" 2> /dev/null
  done
}

# Kills `root` and everything under it, frozen first so none escapes by
# outliving its parent, and gives `root` KILL_WAIT seconds to go.
kill_tree() {
  local pids waited=0
  freeze_tree "$1"
  pids=$(tree_of "$1")
  # shellcheck disable=SC2086 # one pid a word
  kill -KILL $pids 2> /dev/null
  while kill -0 "$1" 2> /dev/null && [ "$waited" -lt "$KILL_WAIT" ]; do
    sleep 1
    waited=$(( waited + 1 ))
  done
}

# Says `line` on stdout and in the attempt's log.
say() {
  echo "$1" | tee -a "$2"
}

# Whether an episode waits that has room now for its need (`room`, LANE_ROOM),
# other than those with `job`'s `key`'s own need (`need_of`): it would be made
# if it were asked instead. Its own subshell, since it looks through every
# job's folders. One never measured is never said to fit: only the lane knows
# what it takes that for.
another_fits() (
  local job=$1 room=$3 other each need
  need=$(need_of "$1" "$2")
  for other in "${JOBS[@]}"; do
    use_job "$other"
    for each in $(episodes "$other"); do
      [ "$other $(need_of "$other" "$each")" != "$job $need" ] || continue
      JOB_KIND=$other JOB_KEY=$each
      kind_need && [ $(( KIND_NEED + BESIDE_BYTES )) -le "$room" ] || continue
      made "$other" "$each" && continue
      holds "$other" "$each" || continue
      failed_recently "$other" "$each" && continue
      return 0
    done
  done
  return 1
)

# Waits until the lane admits the job: a run decision written after `asked`,
# so the lane has seen the job and found room for its peak (LA2). False when
# the episode is let go meanwhile (1), its job can't be named again (3), or it
# gives its turn (4, LA6): the lane has no room for it, and another waiting
# episode has room for its own need. That is looked for when the lane first
# says so, then every EVERY seconds.
#
# With `afresh`, the job holds no memory though the lane may still count it
# as running (it was killed by a restart, or failed of a pause, or its
# decision went stale): the lane checks room only for a job it has not seen
# run, so the job is first taken away until a decision without it is
# written, then named again under the same id. Its count of stops starts
# again, at what it brought from a turn it gave (LA4); a stop the lane decided never takes this way.
wait_for_room() {
  local job=$1 key=$2 asked=$3 log=$4 afresh=${5:-0} said='' looked=0
  if [ "$afresh" -eq 1 ]; then
    rm -f "${LANE:?}/job"
    asked=$(date +%s)
  fi
  while true; do
    holds "$job" "$key" || return 1
    read_lane
    if [ "$afresh" -eq 1 ] && [ "$LANE_AT" -gt "$asked" ]; then
      put_in "$LANE" job "$JOB_ID" || return 3
      afresh=0
      asked=$(date +%s)
      continue
    fi
    [ "$afresh" -eq 0 ] && [ "$LANE_VERB" = run ] && [ "$LANE_AT" -gt "$asked" ] && return 0
    if [ "$said" != "$LANE_VERB/$LANE_WHY" ]; then
      said="$LANE_VERB/$LANE_WHY"
      say "the $job of $key waits for room on home (the lane: $LANE_VERB, $LANE_WHY)" "$log"
    fi
    # `memory` is the lane's word on this job's own need only once it was
    # written after the job was named.
    if [ "$afresh" -eq 0 ] && [ "$LANE_WHY" = memory ] && [ "$LANE_AT" -gt "$asked" ] && [ -n "$LANE_ROOM" ] && [ -n "$LANE_STOPS" ] &&
      [ $(( $(date +%s) - looked )) -ge "$EVERY" ]; then
      looked=$(date +%s)
      if another_fits "$job" "$key" "$LANE_ROOM"; then
        keep_counts "$job" "$key" && return 4
        say "the $job of $key keeps its place: what the lane counted of it could not be kept beside its work" "$log"
      fi
    fi
    heartbeat
    beat
    sleep "$LANE_POLL"
  done
}

# One run of the recorder over the job's work, in the background, obeying
# the lane until it ends. ATTEMPT is then `done`, `failed` (with
# ATTEMPT_EXIT), or `yielded`: the lane said stop and it was killed, or it
# failed after a pause.
attempt() {
  local job=$1 key=$2 log=$3 paused=0 moved=0 status
  local tmp="$TMP_BASE/render.$JOB_ID"
  ATTEMPT='' ATTEMPT_EXIT=0 AFRESH=0
  # Its own temporary folder, gone after it, killed or not: a killed
  # Chromium leaves its profile behind, and /tmp is held in memory.
  rm -rf "${tmp:?}" && mkdir -p "$tmp"
  # Each run counts afresh: one resumed from its kept steps says each again.
  rm -f "${LANE:?}/job.progress"
  (
    # shellcheck disable=SC2030 # the recorder's alone
    export TMPDIR=$tmp
    record "$job" "$key" 2>&1 | tee -a "$log" | progress "$job"
    exit "${PIPESTATUS[0]}"
  ) &
  RECORDER=$!
  # The sign of life first: a stamp left by this job's last run (it waited
  # for room since) must not be read beside `rendering` as a worker gone.
  ALIVE=0 && alive
  job_state rendering
  while kill -0 "$RECORDER" 2> /dev/null; do
    measure
    sleep "$LANE_POLL"
    kill -0 "$RECORDER" 2> /dev/null || break
    alive
    beat
    [ "$paused" -eq 0 ] || heartbeat
    read_lane
    case $LANE_VERB in
      run)
        if [ "$paused" -eq 1 ]; then
          thaw_tree "$RECORDER"
          paused=0 moved=$(date +%s)
          job_state rendering
          say "resumed the $job of $key" "$log"
        fi ;;
      pause)
        if [ "$paused" -eq 0 ]; then
          freeze_tree "$RECORDER"
          paused=1 moved=$(date +%s)
          job_state paused
          say "paused the $job of $key: home's interactive work goes first (the lane: $LANE_WHY)" "$log"
        fi ;;
      *)
        # What it held as the lane stopped it, before it lets go.
        measure
        kill_tree "$RECORDER"
        ATTEMPT=yielded
        # A decision gone stale is no stop the lane decided.
        [ "$LANE_AT" -gt 0 ] || AFRESH=1
        say "the $job of $key gave way (the lane: stop, $LANE_WHY); it resumes from its kept steps once there is room" "$log"
        break ;;
    esac
  done
  wait "$RECORDER"
  status=$?
  RECORDER=
  rm -rf "${tmp:?}"
  # It finished between the last look and the kill: done, not a yield.
  if [ "$status" -eq 0 ]; then
    ATTEMPT='done'
    return 0
  fi
  [ -n "$ATTEMPT" ] && return 0
  # One that died frozen (killed from outside, its memory gone) is taken the
  # same way, however long it was frozen.
  if [ "$moved" -gt 0 ] && { [ "$paused" -eq 1 ] || [ $(( $(date +%s) - moved )) -le "$PAUSE_GRACE" ]; } &&
    [ "$JOB_PAUSE_FAILS" -lt "$PAUSE_FAILS" ]; then
    ATTEMPT=yielded AFRESH=1
    JOB_PAUSE_FAILS=$(( JOB_PAUSE_FAILS + 1 ))
    say "the recorder exited $status soon after a pause; it runs again from its kept steps, not counted as a failure" "$log"
  else
    ATTEMPT=failed ATTEMPT_EXIT=$status
  fi
}

# Renders `key` of `job`: waits for room, runs, gives way and resumes as
# the lane says, until it renders (0), fails (1), is let go (2), or gives its
# turn (3), its work kept.
render_episode() {
  local job=$1 key=$2
  local log="$STATUS/.$key.log" made asked rev kept
  # Work an earlier job of it left, whose steps this one will not make again.
  kept=$(ls -A "$(finished "$job" "$key")" 2> /dev/null | head -n 1)
  : > "$log" || return 1
  if ! mkdir -p "$WORK" 2>> "$log"; then
    echo "the work folder $WORK could not be made" | tee -a "$log"
    return 1
  fi
  if ! begin_job "$job" "$key" 2>> "$log"; then
    echo "the job could not be written to $LANE" | tee -a "$log"
    return 1
  fi
  if [ "$JOB_RESTARTS" -ge "$RESTARTS" ]; then
    echo "the $job of $key was left by $JOB_RESTARTS restarts the worker was not asked for (its container died under it); taken as failed" | tee -a "$log"
    end_job
    return 1
  fi
  asked=$(date +%s)
  AFRESH=$LEFT_AFRESH
  JOB_NEED=0 JOB_WHOLE=1
  if [ "$LEFT_AFRESH" -eq 1 ] || [ -n "$kept" ]; then JOB_WHOLE=0; fi
  while true; do
    wait_for_room "$job" "$key" "$asked" "$log" "$AFRESH"
    case $? in
      0) ;;
      3)
        echo "the job could not be written to $LANE" | tee -a "$log"
        end_job
        return 1 ;;
      4)
        say "the $job of $key gives its turn: home has no room for it now, and another has room for its own; its work is kept, and it is asked again next pass" "$log"
        end_job
        return 3 ;;
      *)
        end_job
        return 2 ;;
    esac
    rev=$(revision "$job" "$key")
    HELD=$(held_by "$job" "$key")
    # Where this attempt's lines start in the job's log (`refusal`).
    ATTEMPT_FROM=$(stat -c %s "$log" 2> /dev/null || echo 0)
    attempt "$job" "$key" "$log"
    # An essay corrected while it rendered (file_host gave a newer
    # revision, C72): what was made is of the old one, so it is never kept.
    # It runs again over the new essay, its unchanged steps from the cache.
    if [ "$(revision "$job" "$key")" != "$rev" ] && [ "$ATTEMPT" != yielded ]; then
      rm -rf "$(finished "$job" "$key")"
      say "the $job of $key was corrected while it rendered; it runs again over the newer revision" "$log"
      ATTEMPT=yielded
    fi
    case $ATTEMPT in
      done) break ;;
      failed)
        echo "the recorder exited $ATTEMPT_EXIT" | tee -a "$log"
        end_job
        return 1 ;;
    esac
    JOB_YIELDS=$(( JOB_YIELDS + 1 ))
    job_state waiting
    asked=$(date +%s)
  done
  first_need
  # How long it rendered, pauses and waits left out: the next job of this
  # kind's rough bar measures against it.
  job_state 'done'
  put took "$JOB_RAN"
  made=$(finished "$job" "$key")
  # The renderer's intermediates can be made again from what is kept: a
  # conversation's video keeps one per cut, in <cut>/cache.
  rm -rf "${made:?}/cache" "${made:?}/portrait/cache" "${made:?}/landscape/cache"
  if [ "$job" = asset ]; then
    if ! place_asset "$key" "$made" >> "$log" 2>&1; then
      echo "the $key could not be put in its episode's folder" | tee -a "$log"
      end_job
      return 1
    fi
    end_ask "$key"
    end_job
    return 0
  fi
  if ! { mkdir -p "$RENDERS" && mv "$made" "$RENDERS/$key"; } 2>> "$log"; then
    echo "the finished $job of $key could not be moved into $RENDERS" | tee -a "$log"
    end_job
    return 1
  fi
  # A preview's day is counted from its video's time (file_host's
  # `previews`): now, not when an earlier attempt first wrote it.
  [ "$job" != preview ] || touch "$RENDERS/$key/$VIDEO"
  # A part of a call's week leaves its week's folder to the parts still waiting in it,
  # and the last takes the empty folder with it.
  if [ "$job" = call ]; then
    rmdir "${WORK:?}/$(week_of "$key")" 2> /dev/null
  else
    rm -rf "${WORK:?}/$key"
  fi
  end_job
}

# The `cache warning:` lines of `key`'s last attempt, kept where file_host
# reads them; nothing is written when there were none.
keep_cache_warnings() {
  local key=$1 log="$STATUS/.$1.log" warned="$STATUS/.$1.cache.log"
  [ -e "$log" ] || return 0
  if grep '^cache warning: ' "$log" > "$warned"; then
    mv "$warned" "$STATUS/$key.cache.log"
  else
    rm -f "$warned"
  fi
}

# Before `current` renders: the work of an episode that is no longer waiting
# (rendered, or no longer held) goes, and past WORK_MAX_MB the oldest other
# waiting episode's work goes too, each said as a cache warning in
# work.cache.log (an episode's own warnings are rewritten after each attempt).
# A job a restart left (job.state) keeps its work too: the lane holds it,
# and it runs next. So does each that gave its turn (`keep_counts`), until it
# is asked again.
prune_work() {
  local job=$1 current=$2 dir key held= gave
  local -a keep=()
  if left_job && [ "$LEFT_KIND" = "$job" ]; then held=$LEFT_KEY; fi
  # A call's parts share their week's work folder, each in part-<k>.
  if [ "$job" = call ]; then
    current=$(week_of "$current")
    [ -z "$held" ] || held=$(week_of "$held")
  fi
  for gave in "$WORK"/.*.gave; do
    [ -e "$gave" ] || continue
    key=${gave##*/.}
    key=${key%.gave}
    [ "$job" != call ] || key=$(week_of "$key")
    keep+=(-e "$key")
  done
  for dir in "$WORK"/*/; do
    [ -d "$dir" ] || continue
    key=$(basename "$dir")
    if [ "$job" = call ]; then
      prune_week "$key"
    elif made "$job" "$key" || ! holds "$job" "$key"; then
      rm -rf "$dir"
    fi
  done
  while [ "$(du -sm "$WORK" 2>/dev/null | cut -f1)" -gt "$WORK_MAX_MB" ]; do
    key=$(ls -1 "$WORK" | grep -vx -e "$current" -e "${held:-$current}" "${keep[@]}" | sort | head -n1)
    [ -n "$key" ] || break
    rm -rf "${WORK:?}/$key"
    echo "cache warning: removed the waiting work of $key: all of the $job's work passed the policy's $WORK_MAX_MB MB" |
      tee -a "$STATUS/work.cache.log"
    # Its last hundred lines only: a warning is news, not a record.
    tail -n 100 "$STATUS/work.cache.log" > "$STATUS/.work.cache.log" &&
      mv "$STATUS/.work.cache.log" "$STATUS/work.cache.log"
  done
}

# The call's work for the week of `from`: a part's work goes once the part
# has its video or is let go, and the week's folder once the week is no
# longer held, or once nothing of a part is left in it and its video
# (part 1's, or the week's own) is made.
prune_week() {
  local from=$1 part key
  if [ ! -e "$INPUT/$from.json" ]; then
    rm -rf "${WORK:?}/$from"
    return 0
  fi
  for part in "$WORK/$from"/part-*/; do
    [ -d "$part" ] || continue
    key=${part%/}
    key=${key##*/part-}
    [[ "$key" =~ ^[1-9][0-9]?$ ]] || continue
    if [ "$key" -eq 1 ]; then key=$from; else key=$from-p$key; fi
    if [ -e "$RENDERS/$key/$VIDEO" ] || ! holds call "$key"; then
      rm -rf "$part"
    fi
  done
  # A week first worked as one part (by a worker from before parts) and
  # found since to be more: what it left beside the parts is no part's.
  if [ "$(parts_known "$from")" -gt 1 ] && [ -d "$WORK/$from" ]; then
    find "$WORK/$from" -mindepth 1 -maxdepth 1 ! -name 'part-*' -exec rm -rf {} +
  fi
  if ! compgen -G "$WORK/$from/part-*" > /dev/null &&
    { [ -e "$RENDERS/$from/$VIDEO" ] || ! holds call "$from"; } &&
    [ "$(parts_known "$from")" -eq 1 ]; then
    rm -rf "${WORK:?}/$from"
  elif [ -d "$WORK/$from" ]; then
    rmdir "$WORK/$from" 2> /dev/null
  fi
  return 0
}

# The files `job`'s `key` is made from, one path a line (a folder stands for
# everything in it), whether or not each is there.
inputs_of() {
  local from
  case $1 in
    call)
      from=$(week_of "$2")
      printf '%s\n' "$INPUT/$from.json" "$INPUT/$2.let-go" "$RENDERS/.taken/$from.json"
      # A newer revision is taken in only while no part is made (`promote`):
      # one given for a frozen week changes nothing it is made from.
      week_made "$from" || echo "$INPUT/$from.next" ;;
    rust-essay | interview-essay | clip-walk) echo "$INPUT/$2" ;;
    preview | report) echo "$INPUT/$2.json" ;;
    # Its record, its voice and the takes given beside it; a video is made
    # from its podcast's turns too.
    conversation)
      printf '%s\n' "$INPUT/$2.json" "$INPUT/$2.voice" "$INPUT/$2.takes"
      [[ "$2" != *.video ]] || echo "$RENDERS/${2%.video}.podcast" ;;
    # What file_host hands beside it is made from too (#1052), whether given
    # or not.
    cards-essay)
      printf '%s\n' "$INPUT/$2.json"
      local kind
      for kind in "${CARDS_MEDIA[@]}"; do printf '%s\n' "$INPUT/$2.$kind"; done ;;
    # An asset is made from its episode's folder: each of its entries at the
    # top, not the folder itself (whose time a placing moves) nor a hidden
    # one (a partial); an entry that is a folder counts whole. A changed file
    # is a change.
    asset)
      ask_of "$2" || return 0
      find "$ASK_EPISODE" -mindepth 1 -maxdepth 1 ! -name '.*' 2> /dev/null ;;
  esac
}

# What a refusal of `job`'s `key` holds for, as one sum: every flag its
# recorder is handed (COMMON, the job's caps among them), the recorders' and
# the speaker's images, this worker's own text, and each of its inputs' and the brand files' name,
# size and time. Never their bytes: a held essay's takes are not read every
# pass. file_host writes an input whole and new (a revision is a new file),
# so a changed one has a new time. Called after `use_job`.
held_by() {
  {
    printf '%s\n' "${COMMON[@]}"
    printf 'image=%s\nspeaker=%s\nscript=%s\n' "$RENDER_IMAGE" "$KOKORO_IMAGE" "$SCRIPT_SUM"
    { inputs_of "$1" "$2"; echo "$BRAND_DIR"; } | looks_of
  } | sha256sum | cut -d' ' -f1
}

# What `job`'s `key` is made from, as one sum: its inputs' names, sizes and
# times, as `held_by` reads them, and none of the recorders' or the flags. A
# week's newer revision not taken in is left out: one that is taken in changes
# .taken (`promote`), and one that is not changes nothing the part is made of.
input_sum() {
  inputs_of "$1" "$2" | grep -vxF -e "$INPUT/$(week_of "$2").next" | looks_of | sha256sum | cut -d' ' -f1
}

# The name, size and time of each path read, and of all in it.
looks_of() {
  local path
  while IFS= read -r path; do
    [ -e "$path" ] && find "$path" -printf '%p %s %T@\n'
  done | LC_ALL=C sort
}

# The policy's refusal in `log`, as <key>.refused's lines: its reason
# (`too-long` with the minutes and the cap, `too-large` with the MB and the
# cap, `overflow` with the scenes' ids and how many; the recorder's numbers
# and ids, never its words) and `held`, what it holds for.
# Only the last attempt's lines are read, from byte `from` of the job's log:
# an earlier attempt of the same job (one that gave way to a newer revision,
# or after a pause) refused may not be what the last one failed of. A
# recorder's refusal of its input (REFUSED_INPUT) is held the same way, as
# `reason=recorder`. False when the last attempt was refused by neither.
refusal() {
  local log=$1 held=$2 from=${3:-0} line scenes
  line=$(tail -c +"$(( from + 1 ))" "$log" | grep -oE "$REFUSED_LONG|$REFUSED_LARGE|$REFUSED_FIT" | tail -n 1)
  if [ "$line" = "$REFUSED_FIT" ]; then
    # The ids on the lines after the attempt's last line holding it, up to
    # the first that is not one. Matched by bash, as the other refusals are,
    # never by the image's awk.
    local text listing=0 id
    local -A named=()
    scenes=
    while IFS= read -r text; do
      text=${text%$'\r'}
      if [[ "$text" == *"$REFUSED_FIT"* ]]; then
        listing=1 scenes=
        named=()
      elif [ "$listing" = 1 ] && [[ "$text" =~ $SCENE_ID ]]; then
        scenes+=$text$'\n'
      elif [[ "$text" =~ $SCENE_NAMED ]]; then
        listing=0
        named[${BASH_REMATCH[1]}]=${BASH_REMATCH[2]}
      else
        listing=0
      fi
    done < <(tail -c +"$(( from + 1 ))" "$log")
    scenes=${scenes%$'\n'}
    [ -n "$scenes" ] || return 1
    printf 'reason=overflow\nscenes=%s\ncount=%s\nheld=%s\n' \
      "$(head -n "$REFUSED_SCENES" <<< "$scenes" | paste -sd,)" "$(wc -l <<< "$scenes")" "$held"
    # Each kept scene's name, where the recorder gave one.
    while IFS= read -r id; do
      if [ -n "${named[$id]+x}" ]; then
        printf 'name.%s=%s\n' "$id" "${named[$id]}"
      fi
    done < <(head -n "$REFUSED_SCENES" <<< "$scenes")
  elif [[ "$line" =~ ^$REFUSED_LONG$ ]]; then
    printf 'reason=too-long\nminutes=%s\ncap=%s\nheld=%s\n' "${BASH_REMATCH[1]}" "${BASH_REMATCH[3]}" "$held"
  elif [[ "$line" =~ ^$REFUSED_LARGE$ ]]; then
    printf 'reason=too-large\nmb=%s\ncap=%s\nheld=%s\n' "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}" "$held"
  elif grep -qE "$REFUSED_INPUT" < <(tail -c +"$(( from + 1 ))" "$log" | tr -d '\r'); then
    printf 'reason=recorder\nheld=%s\n' "$held"
  else
    return 1
  fi
}

# Whether `job`'s `key` is not to be tried now: a preview that failed stays
# failed (the owner asks for another, under a new id); one the policy or its
# recorder refused waits until what it was refused for changes (`held_by`), then is tried at
# once; any other failure waits RETRY_AFTER.
failed_recently() {
  local job=$1 failed="$STATUS/$2.failed.log" refused="$STATUS/$2.refused" when held=
  [ -e "$failed" ] || return 1
  [ "$job" != preview ] || return 0
  if [ -e "$refused" ]; then
    held=$(sed -n 's/^held=//p' "$refused")
    [ -n "$held" ] && [ "$held" = "$(held_by "$job" "$2")" ]
    return
  fi
  when=$(stat -c %Y "$failed") || return 1
  [ $(( $(date +%s) - when )) -lt "$RETRY_AFTER" ]
}

# `key` of `job`, unless it has its video or failed lately. False only when it
# gave its turn (LA6).
render_one() {
  local job=$1 key=$2 outcome
  if made "$job" "$key"; then
    # Present means done: an ask for an asset already made is over, and so
    # is a Run again's log moved aside.
    [ "$job" != asset ] || end_ask "$key"
    rm -f "${STATUS:?}/$key.again.log"
    return 0
  fi
  # Let go (a part of a call's week marked so) or no longer given: no job is
  # named for it, so the lane never sees one it will not admit.
  if ! holds "$job" "$key"; then
    # An ask whose episode is not finished, or no longer held, is over; so
    # is a Run again's log of an episode let go.
    [ "$job" != asset ] || end_ask "$key"
    rm -f "${STATUS:?}/$key.again.log"
    return 0
  fi
  # A newer revision of a week of the call is taken in first, outside any
  # render (`promote`); one that can't be is tried again next pass.
  if [ "$job" = call ] && ! promote "$(week_of "$key")"; then
    echo "the newer revision of the week of $(week_of "$key") could not be taken in; it is tried again next pass" >&2
    end_job
    return 0
  fi
  # A part the week no longer has, or may not: a revision taken in this pass
  # drops the count its later parts were listed from, and a part past 1 is
  # listed only from a count, so none is named a job until one is asked.
  if [ "$job" = call ] && [ "$(part_of "$key")" -gt "$(parts_known "$(week_of "$key")")" ]; then
    # A job a restart left of it is over too.
    end_job
    return 0
  fi
  if failed_recently "$job" "$key"; then
    # A job a restart left of it is over: a refusal held again (the image it
    # was released for rolled back, say) never runs it.
    if left_job && [ "$LEFT_KIND" = "$job" ] && [ "$LEFT_KEY" = "$key" ]; then end_job; fi
    return 0
  fi
  echo "rendering the $job of $key"
  mkdir -p "$WORK" && prune_work "$job" "$key"
  # What a refusal holds for is taken before each attempt (`render_episode`),
  # after its wait for room: an input that changes while one runs is then a
  # change, and the refusal is not held. None before any attempt.
  HELD= ATTEMPT_FROM=0 ATTEMPT= ATTEMPT_EXIT=0
  render_episode "$job" "$key"
  outcome=$?
  # It gave its turn: it did not end, so its failed.log and a Run again's log
  # stay as they are. What an attempt the lane stopped warned of is kept.
  if [ "$outcome" -eq 3 ]; then
    [ -z "$ATTEMPT" ] || keep_cache_warnings "$key"
    rm -f "${STATUS:?}/.$key.log"
    return 1
  fi
  keep_cache_warnings "$key"
  # Run again (file_host's `renders_again`) moved a failed log aside to
  # <key>.again.log, so this attempt was taken at once rather than
  # RETRY_AFTER after it: whatever this attempt came to, that log is of an
  # older one, and goes.
  rm -f "${STATUS:?}/$key.again.log"
  case $outcome in
    0)
      rm -f "${STATUS:?}/.$key.log" "${STATUS:?}/$key.failed.log" "${STATUS:?}/$key.refused"
      echo "rendered the $job of $key" ;;
    2)
      rm -f "${STATUS:?}/.$key.log" "${STATUS:?}/$key.refused"
      echo "the $job of $key was let go before it rendered" ;;
    *)
      # The last attempt's refusal first: a failed.log is never read beside
      # another attempt's.
      rm -f "${STATUS:?}/$key.refused"
      # The refusal first, read from the attempt's own log, then the log
      # moved into place: a failed.log is never there without the refusal it
      # has, so Run again (which never moves a log beside a .refused) never
      # takes a refused one for a burnt one. A .refused with no failed.log
      # beside it is read by nothing, and swept next pass if the move fails.
      # A refusal by the policy or the recorder is kept as its reason, a preview's too: the
      # phone says why (#929).
      # Not `tail | grep -q`: under pipefail, grep leaving early can fail the
      # tail, and a refusal would read as none.
      if [ "$job" = asset ] && [ -n "$HELD" ] && [ "$ATTEMPT" = failed ] &&
        grep -qE "$REFUSED_ASSET" < <(tail -c +"$(( ATTEMPT_FROM + 1 ))" "$STATUS/.$key.log"); then
        # The recorder's own refusal (REFUSED_ASSET, in this attempt's own
        # lines): the same folder gives the same answer, so it would come out
        # the same (invariant 7), held until what `held_by` sums changes (the
        # render and speaker images, this worker, the recorders' flags, the
        # brand files, the episode's own files). Any other failure (a
        # crash, a timeout, a placing the drive refused) keeps RETRY_AFTER.
        printf 'reason=recorder\nheld=%s\n' "$HELD" > "$STATUS/.$key.refused" &&
          mv -f "$STATUS/.$key.refused" "$STATUS/$key.refused"
      elif [ "$job" != asset ] && [ -n "$HELD" ] && refusal "$STATUS/.$key.log" "$HELD" "$ATTEMPT_FROM" > "$STATUS/.$key.refused"; then
        mv -f "$STATUS/.$key.refused" "$STATUS/$key.refused"
      else
        rm -f "${STATUS:?}/.$key.refused"
      fi
      # Its time is the failure's, which RETRY_AFTER counts from: set before
      # the move, so the log is never made again after it (Run again may
      # move it aside the moment it is there).
      touch "$STATUS/.$key.log"
      # A Run again that moved the previous attempt's log aside as this one
      # ended left a log of no attempt now: it goes, before this one is in
      # place, so a Run again of this one keeps its own.
      rm -f "${STATUS:?}/$key.again.log"
      mv -f "$STATUS/.$key.log" "$STATUS/$key.failed.log"
      if [ "$job" = preview ]; then
        echo "the preview $key did not render; the owner asks for another" >&2
      elif [ -e "$STATUS/$key.refused" ]; then
        echo "the $job of $key was refused; it is tried again once what it was refused for changes (its input, its cap, the recorders, the speaker or the brand files)" >&2
      else
        echo "the $job of $key did not render; it is tried again in an hour" >&2
      fi ;;
  esac
}

# One pass of `job`: each of its episodes with no video, oldest first.
run_job() {
  local job=$1 key need
  local -A gave=()
  use_job "$job"
  mkdir -p "$STATUS" && put last-pass "$(date +%s)"
  # A refusal outlives no failed.log: file_host removes a preview's when it
  # prunes it, and a refusal is the reason of that failure alone.
  local refused
  for refused in "$STATUS"/*.refused; do
    [ -e "$refused" ] && [ ! -e "${refused%.refused}.failed.log" ] && rm -f "$refused"
  done
  # Nor do the counts of a turn given outlive its wait (`keep_counts`).
  local left
  for left in "$WORK"/.*.gave; do
    [ -e "$left" ] || continue
    key=${left##*/.}
    key=${key%.gave}
    # A part its week no longer has is asked no more either.
    if made "$job" "$key" || ! holds "$job" "$key" ||
      { [ "$job" = call ] && [ "$(part_of "$key")" -gt "$(parts_known "$(week_of "$key")")" ]; }; then
      rm -f "$left"
    fi
  done
  for key in $(episodes "$job"); do
    # One that gave its turn takes those of its own need with it: they have no
    # room either, and would only take its place in line.
    need=$(need_of "$job" "$key")
    [ -z "${gave[$need]:-}" ] || continue
    render_one "$job" "$key" || gave[$need]=1
  done
}

# Removes the job's attempt logs, `.<key>.log`: called only between jobs,
# when none runs, so each is left by an attempt that was killed, and would
# read to the lane as batch work in progress for good.
clear_attempt_logs() {
  local log name
  for log in "$STATUS"/.*.log; do
    [ -e "$log" ] || continue
    name=${log##*/}
    case $name in *.cache.log) continue ;; esac
    rm -f "$log"
  done
}

# The job a restart left, first: it is the one the lane was holding. One
# whose episode is gone or rendered is over.
resume_left() {
  local job
  for job in "${JOBS[@]}"; do
    use_job "$job"
    clear_attempt_logs
  done
  use_job call
  if ! left_job; then
    end_job
    return 0
  fi
  local kind=$LEFT_KIND key=$LEFT_KEY
  use_job "$kind"
  if holds "$kind" "$key" && ! made "$kind" "$key"; then
    mkdir -p "$STATUS" && render_one "$kind" "$key"
  else
    end_job
  fi
}

# Stopping the container stops the render; its job stays, and runs first
# when the worker starts again. job.termed says the stop was asked for, so
# the restart is not one of the job's `restarts`.
on_term() {
  [ -n "${RECORDER:-}" ] && kill_tree "$RECORDER"
  [ -n "${LANE:-}" ] && { [ -e "$LANE/job" ] || [ -e "$LANE/job.state" ]; } && touch "$LANE/job.termed"
  exit 143
}

# shellcheck disable=SC2031 # the recorder's own TMPDIR is its subshell's
TMP_BASE=${TMPDIR:-/tmp}
RECORDER=

# The worker: the job a restart left, then a pass of every job each EVERY
# seconds, for good. A failed episode is tried again on this clock alone,
# once RETRY_AFTER has passed since its failure.
serve() {
  local job
  while true; do
    beat
    resume_left
    for job in "${JOBS[@]}"; do
      run_job "$job"
    done
    sleep "$EVERY"
  done
}

# Sourced, it only defines the above: render-calls.test.sh runs one pass at a
# time over a temporary ROOT, with a fake recorder and a fake lane (CW5,
# paulgsc/some-ui#2659; L4c, #708), and `serve` itself on a test's clock.
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  trap on_term TERM INT
  serve
fi
