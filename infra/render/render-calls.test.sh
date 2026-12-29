#!/usr/bin/env bash
# The render worker's own guarantees (CW5, CW6; paulgsc/some-ui#2659), for the
# call's job, one pass at a time: render-calls.sh is sourced over a temporary
# ROOT, and tsx is a fake recorder that takes the call's real arguments. CI
# runs it (test.yml, render_worker_ci). Each case says the guarantee it holds:
#
# - a failed attempt leaves no folder in renders/call, keeps its work, and
#   the next pass reuses it;
# - a finished week is moved whole, without its cache, and its work removed;
# - a pass over a finished week leaves its folder untouched;
# - the all-weeks cap removes only another waiting week's work, never a video;
# - a week no longer held loses its waiting work and is not tried again;
# - `cache warning:` lines reach <week>.cache.log, a failed attempt's too;
# - the recorder is handed the render policy's caps, its job's own length
#   (`max_minutes`: 60 for an essay, a cards one too, 15 for every other job,
#   #927), the pinned stage and home's Kokoro speaker; a video it refuses as
#   too long, past MAX_VIDEO_MB or past the frame (#975) fails its attempt,
#   and is held, not tried again on RETRY_AFTER's clock, until what it was
#   refused for changes (RF1, #928); so is an input the recorder does not
#   take (RF2, #1661);
# - the worker's own loop (`serve`) tries a failed week again on its own
#   clock, RETRY_AFTER after the failure, with no pass run by hand;
# - the stage and the speaker are pinned by digest, the recorders by commit,
#   and the stage's pin names the recorders' commit.
#
# And the lane's (L4c, paulgsc/server#708), with a fake lane that rewrites
# renders/call-worker/lane as file_host does, and a recorder whose steps are
# slow enough to be caught half way:
#
# - no render starts on a missing or stale decision, nor before the lane
#   has seen the job; it starts once the lane says run;
# - a decision missing for a moment kills no render (LA7, #1661);
# - a pause freezes the recorder and what it started, and the render then
#   finishes with the same bytes, no failed.log, its steps made once;
# - a stop kills them, keeps the work and the job's id, and the render
#   resumes from its kept steps, with the same bytes as one never stopped;
# - an attempt that fails after a pause is run again, not failed;
# - the job, its state and its need are written where the lane
#   reads them, and the job is gone once it renders, fails or is let go;
# - what a job needs is what its runs held, page cache left out, kept by kind
#   and only ever raised (LA5, #1661);
# - a job with no room for its need gives its turn to one waiting that has
#   room for its own (LA6, #1661);
# - a job a restart left keeps its id and its work, and runs first;
# - a job left by RESTARTS restarts it did not ask for is taken as failed
#   (#740); a TERM's restart is not counted;
# - a failed week waits RETRY_AFTER before it is tried again.
#
# And a template's preview (SFEED12, paulgsc/some-ui#2757): rendered with
# the template its id names and kept whole; a failed one never tried again;
# one a restart left resumed first.
#
# And a clip's walk (paulgsc/some-ui#2670's clips): the motion walks the app
# file_host named over its sample, kept whole in renders/clip-walk; a walk
# naming an app that is not a plain name is never run.
#
# And a cards essay (CARDS7, #854): each key file_host gave is recorded from
# its cut list, oldest day first whatever its name, kept whole in
# renders/cards-essay without its cache, each scene said by home's Kokoro
# speaker as the call's are (EXPLAIN6, #878); a file of another shape is
# never read, and one the recorder refuses keeps its words as its failed.log.
#
# And a conversation (PDG2 d2, paulgsc/some-ui#3599): each step is recorded
# in its stage and its voice, oldest given first, with its takes when given;
# a video is cut from its podcast's turns and never without them; a voice
# home runs no speaker for fails by name and is never said by another.
set -uo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=render-calls.sh
source "$HERE/render-calls.sh"

SCRATCH=$(mktemp -d)
FAKE=$SCRATCH/fake
APP_DIR=$SCRATCH/app
TSX=$FAKE/tsx
MOTION_DIR=$APP_DIR
RENDER_DIR=$APP_DIR
MOTION_TSX=$TSX
mkdir -p "$FAKE" "$APP_DIR"
# The worker's timing, at a test's pace; a failed week is tried again on the
# next pass unless a case says otherwise.
LANE_POLL=0.1
STALE_AFTER=2
# The sign of life on every look, so a case sees the loop stamp it.
ALIVE_EVERY=0
KILL_WAIT=5
RETRY_AFTER=0
TMP_BASE=$SCRATCH/tmp
CGROUP=$SCRATCH/cgroup
mkdir -p "$CGROUP"
# The render container's memory as cgroup v2 says it, at the most a render
# can show: 4 GiB held, its cap, of which 1.5 GiB is the render's own and the
# rest page cache (both file lists) and slab the kernel takes back at once.
# memory.peak is there and at the cap, as home's is after a few renders.
GIB=$(( 1024 * 1024 * 1024 ))
cgroup_holds() {
  echo $(( 4 * GIB )) > "$CGROUP/memory.peak"
  echo $(( 4 * GIB )) > "$CGROUP/.current" && mv "$CGROUP/.current" "$CGROUP/memory.current"
  printf 'anon %s\nfile %s\ninactive_file %s\nactive_file %s\nslab_reclaimable %s\n' \
    "$1" "$(( 4 * GIB - $1 ))" "$(( 2 * GIB ))" "$(( 4 * GIB - 2 * GIB - $1 - 4096 ))" 4096 \
    > "$CGROUP/.stat" && mv "$CGROUP/.stat" "$CGROUP/memory.stat"
}
OWN=$(( 3 * GIB / 2 ))
# The 30-day measurement a kind starts from is a case's own (below).
HOME_FIRST_NEED=${FIRST_NEED:-1507999744}
FIRST_NEED=$(( GIB ))
cgroup_holds "$OWN"

# Written whole, so a reader never sees a half-written file.
whole() {
  printf '%s\n' "$2" > "$1.tmp" && mv "$1.tmp" "$1"
}

# The fake lane: file_host's decision, rewritten whole every 0.1 s into the
# current ROOT's lane folder, saying $SCRATCH/verb (`stale` writes one a
# minute old; `hold` stops writing, as a file_host that stopped would).
#
# Nothing here leans on the machine's pace (#747, #745):
# - **Its own clock.** Each round it stamps $SCRATCH/tick, and the worker
#   reads a decision's age against that tick (`lane_now`, below), not
#   against the wall. A fake lane a busy runner starves is late, never
#   stale. `hold` keeps the tick going and stops the decisions, so a held
#   lane does go stale, as a file_host that stopped would.
# - **Its word, whole.** $SCRATCH/verb is `<n> <verb>`, written whole by
#   `lane_says`, and each round echoes back in $SCRATCH/wrote the `<n>` it
#   has written. `lane_says` waits for that echo, not for a guessed time.
whole "$SCRATCH/verb" "0 run"
(
  while :; do
    now=$(date +%s)
    whole "$SCRATCH/tick" "$now"
    read -r n verb given < "$SCRATCH/verb"
    root=$(cat "$SCRATCH/root" 2> /dev/null) && [ -n "$root" ] && mkdir -p "$root/renders/call-worker" && {
      at=$now
      [ "$verb" = stale ] && verb=run at=$(( now - 60 ))
      if [ "$verb" != hold ]; then
        cat "$root/renders/call-worker/job" 2> /dev/null >> "$SCRATCH/saw" || echo none >> "$SCRATCH/saw"
        why=test room=
        # As the real lane, a job's stops are counted on from what it brings
        # (LA4, LA6); $SCRATCH/stopped is a count the case sets.
        stops=$(cat "$SCRATCH/stopped" 2> /dev/null || cat "$root/renders/call-worker/job.stops" 2> /dev/null || echo 0)
        # `room <bytes>`: as the real lane, it runs a job whose need (its
        # peak) fits, and says memory for one that does not (LA2).
        if [ "$verb" = room ]; then
          room=$given
          peak=$(cat "$root/renders/call-worker/peak" 2> /dev/null || echo 6266192768)
          if [ "$peak" -le "$room" ]; then verb=run why=clear; else verb=stop why=memory; fi
          room="room=$room"
        fi
        printf 'verb=%s\nwhy=%s\nstops=%s\nstuck=false\nat=%s\n%s\n' "$verb" "$why" "$stops" "$at" "$room" > "$root/renders/call-worker/.lane" &&
          mv "$root/renders/call-worker/.lane" "$root/renders/call-worker/lane"
      fi
      whole "$SCRATCH/wrote" "$n"
    }
    sleep 0.1
  done
) &
LANE_WRITER=$!
trap 'kill "$LANE_WRITER" 2> /dev/null; rm -rf "$SCRATCH"' EXIT

# A decision's age, against the fake lane's clock (render-calls.sh's own
# `lane_now` reads the wall).
lane_now() {
  cat "$SCRATCH/tick"
}

SAID=0
lane_said() {
  [ "$(cat "$SCRATCH/wrote" 2> /dev/null)" = "$1" ]
}

# The fake lane says `verb` from now on; back once it has written it.
lane_says() {
  SAID=$(( SAID + 1 ))
  whole "$SCRATCH/verb" "$SAID $1"
  within lane_said "$SAID" || echo "the fake lane did not take $1 within 20 s"
}

# The fake recorder: `tsx tests/record/call.ts … --week-file <f> --out <w>`.
# It writes one step into <w>/<week>/steps (saying `reused step` if the step
# was already there), then fails if $FAKE/fail-<week> exists, else writes the
# video and a cache folder. $FAKE/warn makes it say a cache warning;
# $FAKE/bulk-<week> makes its step that many MB. Each run is counted in
# $FAKE/runs. With $FAKE/steps (a count), it then makes that many steps, each
# kept whole, each taking $FAKE/slow seconds in a child it waits on, and
# saying `cache hit: step <n>` for one already kept; the video is made of
# them; while $FAKE/hold-at holds a number n, it waits before step n + 1,
# in one child that lives as long as the hold, so a case acts on it half
# way without racing it.
# $FAKE/fail-after-pause makes it fail once after its steps. It keeps
# its pid in $FAKE/pid, its latest child's in $FAKE/child, the held child's
# in $FAKE/held-child once it holds, and the job it saw in the lane's folder
# in $FAKE/seen-job. Each pid file is written whole (`keep_pid`): a case
# reads one while the fake runs, and a read between truncate and write saw
# no pid at all (#825).
# Both recorders keep the arguments they were given, one to a line, in
# $FAKE/args-<script> (call, preview), and stamp each run's start and end in
# $FAKE/times (`start <s>`, `end <s>`). While $FAKE/too-large exists, each
# makes its video and then refuses it in the real recorder's words
# (some-ui packages/video-render/src/policy.ts), naming the --max-video-mb it
# was given, and removes it, as the real one does.
cat > "$TSX" <<'FAKE_RECORDER'
#!/usr/bin/env bash
set -u
fake=$(dirname "$0")
script=$(basename "$1" .ts)
# How many parts a week of the call is (paulgsc/some-ui#2918): `tsx
# src/cli.ts call-parts <week file>` prints the renderer's JSON, with
# $FAKE/parts-<week> parts (1 without it), each counted in
# $FAKE/parts-runs; while $FAKE/parts-refuse exists it refuses the week in
# the real renderer's words. It stamps no $FAKE/times: only recorders do.
if [ "$1" = src/cli.ts ] && [ "$2" = call-parts ]; then
  week=$(basename "$3" .json)
  echo "$week" >> "$fake/parts-runs"
  if [ -e "$fake/parts-refuse" ]; then
    echo "$3 can't make a call:" >&2
    echo "the week's template is version 9, which this checkout doesn't hold" >&2
    exit 1
  fi
  of=$(cat "$fake/parts-$week" 2> /dev/null || echo 1)
  printf '{\n "week": {\n  "from": "%s"\n },\n "parts": [' "$week"
  for k in $(seq 1 "$of"); do
    [ "$k" -eq 1 ] || printf ','
    printf '\n  {\n   "part": %s,\n   "of": %s,\n   "scenes": 9,\n   "estimatedMs": 400000\n  }' "$k" "$of"
  done
  printf '\n ]\n}\n'
  exit 0
fi
printf '%s\n' "$@" > "$fake/args-$script"
echo "start $(date +%s)" >> "$fake/times"
trap 'echo "end $(date +%s)" >> "$fake/times"' EXIT
max_mb=
max_min=
prev=
for arg in "$@"; do
  [ "$prev" = --max-video-mb ] && max_mb=$arg
  [ "$prev" = --max-video-minutes ] && max_min=$arg
  prev=$arg
done
# The real recorder's refusal of a video past --max-video-mb, once made.
too_large() {
  if [ -e "$fake/too-large" ]; then
    rm -f "$1"
    echo "the video is 512 MB, past the policy's $max_mb MB" >&2
    exit 1
  fi
}
# The real recorder's refusal of scenes that overflow the frame (#975;
# voiced.ts, `recordStills`), while $FAKE/overflow names them, one a line:
# after every still, before anything is assembled. $FAKE/overflow-prefix, if
# any, comes before its first line on that line.
overflow() {
  if [ -e "$fake/overflow" ]; then
    { echo "$(cat "$fake/overflow-prefix" 2> /dev/null)These scenes don't fit the frame, so the video would cut them off:"; cat "$fake/overflow"; } >&2
    exit 1
  fi
}
# A preview (SFEED12): `tsx tests/record/preview.ts … --template <t> --out
# <w>/<id>` writes preview.mp4, its sample week (naming the template's
# version) and a cache into <w>/<id>, or fails as the real one does for a
# template with no sample fill while $FAKE/no-sample exists. Each run is
# counted in $FAKE/preview-runs as `<template> <out>`.
if [ "$1" = tests/record/preview.ts ]; then
  template= out=
  while [ $# -gt 0 ]; do
    case $1 in
      --template) template=$2; shift ;;
      --out) out=$2; shift ;;
      --week | --week-file) echo "preview.ts takes no $1"; exit 2 ;;
    esac
    shift
  done
  echo "$template $out" >> "$fake/preview-runs"
  if [ -e "$fake/no-sample" ]; then
    echo "$template has no sample fill yet" >&2
    exit 1
  fi
  mkdir -p "$out/cache"
  echo intermediate > "$out/cache/frame"
  printf '{"template":{"id":"%s","version":2}}\n' "$template" > "$out/week.json"
  echo "preview of $template" > "$out/preview.mp4"
  too_large "$out/preview.mp4"
  # As if an earlier attempt had written it: the worker's move dates it.
  touch -d '2 days ago' "$out/preview.mp4"
  exit 0
fi
# A clip's walk: `tsx src/cli.ts walk <app> --sample <f> --out <w>/<key>`
# writes walk.json and a snip into <w>/<key>, as the motion does. Each run is
# counted in $FAKE/walk-runs as `<app> <sample> <out>`.
if [ "$1" = src/cli.ts ]; then
  [ "$2" = walk ] || { echo "not a walk: $2"; exit 2; }
  app=$3 sample= out=
  shift 3
  while [ $# -gt 0 ]; do
    case $1 in
      --sample) sample=$2; shift ;;
      --out) out=$2; shift ;;
    esac
    shift
  done
  echo "$app $sample $out" >> "$fake/walk-runs"
  mkdir -p "$out/snips"
  echo png > "$out/snips/01.png"
  printf '{"schema":"some-ui.walk/1","app":"%s"}\n' "$app" > "$out/walk.json"
  exit 0
fi
# An asset alone (`renders_again`): `tsx tests/record/asset.ts --asset <a>
# --feed <f> --root <episode> --out <w>` writes <w>/thumbnail.png, or fails as
# the real one does while $FAKE/asset-fail exists. Each run is counted in
# $FAKE/asset-runs as `<asset> <feed> <root> <out>`; it writes nothing into
# --root.
if [ "$1" = tests/record/asset.ts ]; then
  asset= feed= root= out=
  while [ $# -gt 0 ]; do
    case $1 in
      --asset) asset=$2; shift ;;
      --feed) feed=$2; shift ;;
      --root) root=$2; shift ;;
      --out) out=$2; shift ;;
    esac
    shift
  done
  echo "$asset $feed $root $out" >> "$fake/asset-runs"
  # The job the lane named while it drew (<root> is <ROOT>/renders/<feed>/<key>).
  cat "$(dirname "$(dirname "$root")")/call-worker/job" > "$fake/seen-job" 2> /dev/null
  if [ -e "$fake/asset-fail" ]; then
    echo "asset refused: the title fits no size that reads at 320x180" >&2
    exit 1
  fi
  # An uncaught throw exits 1 too, without the refusal's line.
  if [ -e "$fake/asset-crash" ]; then
    echo "Error: Target page, context or browser has been closed" >&2
    exit 1
  fi
  echo "thumbnail of $(basename "$root")" > "$out/thumbnail.png"
  exit 0
fi
# An essay (RR16): `tsx tests/record/essay.ts … --essay-file <f> --takes <d>
# --out <w>` writes essay.mp4 and a cache into <w>/<week>, the week being
# the essay file's folder's name, or fails as the real one does for a take
# its folder lacks while $FAKE/no-take exists. Each run is counted in
# $FAKE/essay-runs as `<essay file> <takes> <out>`, and the --week-file it
# was handed (RR31) in $FAKE/essay-weeks, `-` for none. A week of mock
# interview's essay (IW6) is recorded by the same recorder.
if [ "$1" = tests/record/essay.ts ]; then
  essay= takes= out= weekfile=-
  while [ $# -gt 0 ]; do
    case $1 in
      --essay-file) essay=$2; shift ;;
      --takes) takes=$2; shift ;;
      --out) out=$2; shift ;;
      --week) echo "essay.ts takes no $1"; exit 2 ;;
      --week-file) weekfile=$2; shift ;;
    esac
    shift
  done
  echo "$essay $takes $out" >> "$fake/essay-runs"
  echo "$weekfile" >> "$fake/essay-weeks"
  if [ -e "$fake/correct-mid-render" ]; then
    rm -f "$fake/correct-mid-render"
    echo '{"r":2}' > "$essay"
    echo 2 > "$(dirname "$essay")/revision"
  fi
  # $FAKE/refuse-once: this run is refused as too long, in the real
  # recorder's words, and the next is not.
  if [ -e "$fake/refuse-once" ]; then
    rm -f "$fake/refuse-once"
    echo "the video would run 40.0 min, past the policy's $max_min.0 min, by its words; nothing was recorded" >&2
    exit 1
  fi
  if [ -e "$fake/no-take" ]; then
    echo "QM-311 is answered with a take, and $takes has none for it" >&2
    exit 1
  fi
  overflow
  week=$(basename "$(dirname "$essay")")
  # $FAKE/minutes-<week>, in tenths: how long its words would run; past
  # --max-video-minutes it is refused in the real recorder's words
  # (voiced.ts, `refuseLong`), before anything is recorded.
  if [ -e "$fake/minutes-$week" ]; then
    tenths=$(cat "$fake/minutes-$week")
    if [ "$tenths" -gt $(( max_min * 10 )) ]; then
      echo "the video would run $(( tenths / 10 )).$(( tenths % 10 )) min, past the policy's $max_min.0 min, by its words; nothing was recorded" >&2
      exit 1
    fi
  fi
  mkdir -p "$out/$week/cache"
  echo intermediate > "$out/$week/cache/frame"
  cp "$essay" "$out/$week/essay.json"
  echo "essay of $week" > "$out/$week/essay.mp4"
  too_large "$out/$week/essay.mp4"
  exit 0
fi
# A cards essay (CARDS7): `tsx tests/record/cards.ts … --cut-list-file
# <key>.json --out <w>` writes cards.mp4, cut-list.json, shot-times.json and
# a cache into <w>/<key>, the key being the file's name, or refuses it in the
# real recorder's words while $FAKE/not-cards exists. Each run is counted in
# $FAKE/cards-runs as `<file> <out>`, and the --takes, --snips, --clips,
# --pages and --walks it was handed (WALK7, #1052; SNIPS4; #3395; #3476) in
# $FAKE/cards-takes, `-` for none.
if [ "$1" = tests/record/cards.ts ]; then
  file= out= takes=- snips=- clips=- pages=- walks=-
  while [ $# -gt 0 ]; do
    case $1 in
      --cut-list-file) file=$2; shift ;;
      --takes) takes=$2; shift ;;
      --snips) snips=$2; shift ;;
      --clips) clips=$2; shift ;;
      --pages) pages=$2; shift ;;
      --walks) walks=$2; shift ;;
      --out) out=$2; shift ;;
      --week | --week-file) echo "cards.ts takes no $1"; exit 2 ;;
    esac
    shift
  done
  echo "$file $out" >> "$fake/cards-runs"
  echo "$takes $snips $clips $pages $walks" >> "$fake/cards-takes"
  key=$(basename "$file" .json)
  if [ -e "$fake/not-cards" ]; then
    echo "$file isn't a cards essay:" >&2
    echo "C1: its picture is a capture, not a card" >&2
    exit 1
  fi
  mkdir -p "$out/$key/cache"
  echo intermediate > "$out/$key/cache/frame"
  cp "$file" "$out/$key/cut-list.json"
  echo '[]' > "$out/$key/shot-times.json"
  echo 'scenes 1'
  echo 'scenes of the owner'
  echo 'recorded 01-what-the-owner-picked.mp4'
  echo assembling
  echo "cards of $key" > "$out/$key/cards.mp4"
  too_large "$out/$key/cards.mp4"
  exit 0
fi
# A conversation (PDG2 d2): `tsx tests/record/conversation.ts …
# --record-file <key>.json --stage <stage> --voice <voice> [--takes <d>]
# [--podcast <d>] --out <w>/<key>` writes the stage's files into --out:
# podcast.wav, podcast.timed.json and turns/ for a podcast; for a video, cut
# from --podcast's turns/, portrait.mp4, landscape.mp4 and each cut's folder
# with its cache. Each run is counted in $FAKE/conversation-runs as
# `<stage> <voice> <takes> <podcast> <out>`, `-` for none.
if [ "$1" = tests/record/conversation.ts ]; then
  file= out= stage= voice= takes=- podcast=-
  while [ $# -gt 0 ]; do
    case $1 in
      --record-file) file=$2; shift ;;
      --stage) stage=$2; shift ;;
      --voice) voice=$2; shift ;;
      --takes) takes=$2; shift ;;
      --podcast) podcast=$2; shift ;;
      --out) out=$2; shift ;;
    esac
    shift
  done
  echo "$stage $voice $takes $podcast $out" >> "$fake/conversation-runs"
  mkdir -p "$out/cache"
  echo intermediate > "$out/cache/turn"
  if [ "$stage" = podcast ]; then
    mkdir -p "$out/turns"
    echo "turn of $file" > "$out/turns/t1.wav"
    echo "podcast of $file" > "$out/podcast.wav"
    echo '{"turns":[]}' > "$out/podcast.timed.json"
  else
    # It cuts from the made podcast's turns, in --podcast.
    [ -e "$podcast/turns/t1.wav" ] || { echo "no turns/ in $podcast" >&2; exit 1; }
    mkdir -p "$out/portrait/cache" "$out/landscape/cache"
    echo "portrait of $file" > "$out/portrait.mp4"
    echo "landscape of $file" > "$out/landscape.mp4"
  fi
  exit 0
fi
# A week's engagement report (ENG12, #821): `tsx tests/record/report.ts …
# --report-file <week>.json --out <w>` writes report.mp4, report.json and a
# cache into <w>/<week>, the week being the file's name, or refuses a week
# still under way in the real recorder's words while $FAKE/under-way exists.
# Each run is counted in $FAKE/report-runs as `<file> <out>`.
if [ "$1" = tests/record/report.ts ]; then
  file= out=
  while [ $# -gt 0 ]; do
    case $1 in
      --report-file) file=$2; shift ;;
      --out) out=$2; shift ;;
      --week | --week-file) echo "report.ts takes no $1"; exit 2 ;;
    esac
    shift
  done
  echo "$file $out" >> "$fake/report-runs"
  week=$(basename "$file" .json)
  if [ -e "$fake/under-way" ]; then
    echo "$file isn't a report home can make:" >&2
    echo "the week $week is still under way" >&2
    exit 1
  fi
  overflow
  mkdir -p "$out/$week/cache"
  echo intermediate > "$out/$week/cache/frame"
  cp "$file" "$out/$week/report.json"
  echo assembling
  echo "report of $week" > "$out/$week/report.mp4"
  too_large "$out/$week/report.mp4"
  exit 0
fi
[ "$1" = tests/record/call.ts ] || { echo "not the call's recorder: $1"; exit 2; }
week_file= out= part=
while [ $# -gt 0 ]; do
  case $1 in
    --week-file) week_file=$2; shift ;;
    --out) out=$2; shift ;;
    --part) part=$2; shift ;;
  esac
  shift
done
# A part of a series (--part k) records into <out>/<week>/part-<k>, and is
# named as the worker names it: its week for part 1, <week>-p<k> after. The
# real recorder refuses a series recorded without --part.
week=$(basename "$week_file" .json)
of=$(cat "$fake/parts-$week" 2> /dev/null || echo 1)
if [ -z "$part" ] && [ "$of" -gt 1 ]; then
  echo "the week of $week is $of parts: record each with --part 1 to --part $of" >&2
  exit 1
fi
root=$out/$week
if [ -n "$part" ]; then
  root=$out/$week/part-$part
  [ "$part" -eq 1 ] || week=$week-p$part
fi
echo "$week" >> "$fake/runs"
echo "recording $week: no cache warning here"
overflow
# A pid file is written beside and moved into place, so a case reading it
# meanwhile sees the old pid or the new, never an empty file (#825).
keep_pid() {
  echo "$2" > "$fake/.$1" && mv "$fake/.$1" "$fake/$1"
}
keep_pid pid $$
cat "$(dirname "$out")/call-worker/job" > "$fake/seen-job" 2> /dev/null
dir=$root
mkdir -p "$dir/steps"
if [ -e "$dir/steps/said" ]; then
  echo "reused step said"
else
  echo said > "$dir/steps/said"
fi
if [ -e "$fake/bulk-$week" ]; then
  head -c "$(( $(cat "$fake/bulk-$week") * 1048576 ))" /dev/urandom > "$dir/steps/bulk"
fi
[ -e "$fake/warn" ] && echo "cache warning: step said was not kept: past the policy's cache"
if [ -e "$fake/fail-$week" ]; then
  echo "the stage did not answer"
  [ -e "$fake/silent" ] && sleep "$(cat "$fake/silent")"
  exit 1
fi
if [ -e "$fake/steps" ]; then
  # The real recorder's count lines (voiced.ts), which job.progress reads.
  echo "scenes $(cat "$fake/steps")"
  for i in $(seq 1 "$(cat "$fake/steps")"); do
    if [ -e "$dir/steps/step-$i" ]; then
      echo "cache hit: step $i"
      echo "recorded 0$i-scene-name"
      continue
    fi
    # Held in one child that lives as long as the hold, so the child a case
    # looks at is never one that has just ended between two short sleeps.
    if [ -e "$fake/hold-at" ] && [ "$i" -gt "$(cat "$fake/hold-at" 2> /dev/null || echo 99)" ]; then
      (
        while [ -e "$fake/hold-at" ] && [ "$i" -gt "$(cat "$fake/hold-at" 2> /dev/null || echo 99)" ]; do
          sleep 0.05
        done
      ) &
      keep_pid child $!
      # The child a case acts on, named once it exists: after a step is
      # made, $FAKE/child still names that step's ended child for a moment.
      keep_pid held-child $!
      wait $!
    fi
    sleep "$(cat "$fake/slow" 2> /dev/null || echo 0)" &
    keep_pid child $!
    wait $!
    echo "step $i of $week" > "$dir/steps/.step-$i" && mv "$dir/steps/.step-$i" "$dir/steps/step-$i"
    echo "made step $i"
    echo "recorded 0$i-scene-name"
  done
  echo assembling
  if [ -e "$fake/fail-after-pause" ]; then
    rm "$fake/fail-after-pause"
    echo "a page timed out"
    exit 1
  fi
fi
mkdir -p "$dir/cache"
echo intermediate > "$dir/cache/frame"
echo "video of $week" > "$dir/call.mp4"
if [ -e "$fake/steps" ]; then
  cat "$dir"/steps/step-* >> "$dir/call.mp4"
fi
too_large "$dir/call.mp4"
FAKE_RECORDER
chmod +x "$TSX"

failures=0
check() {
  local what=$1
  shift
  if "$@"; then
    echo "ok: $what"
  else
    echo "FAILED: $what"
    # What the worker said, so a failure on a runner can be read from its log.
    [ -e "$SCRATCH/pass.out" ] && sed 's/^/  pass.out: /' "$SCRATCH/pass.out" | tail -n 40
    failures=$((failures + 1))
  fi
}

# A fresh home: ROOT with one or more weeks file_host has written.
fresh() {
  ROOT=$SCRATCH/root.$1
  shift
  mkdir -p "$ROOT/weeks"
  local week
  for week in "$@"; do
    echo '{}' > "$ROOT/weeks/$week.json"
  done
  rm -f "$FAKE"/fail-* "$FAKE"/bulk-* "$FAKE/warn" "$FAKE/runs" "$FAKE/steps" "$FAKE/slow" "$FAKE/hold-at" "$FAKE/silent" \
    "$FAKE/pid" "$FAKE/child" "$FAKE/held-child" "$FAKE/seen-job" "$FAKE/no-sample" "$FAKE/preview-runs" "$FAKE/no-take" "$FAKE/essay-runs" "$FAKE/essay-weeks" "$FAKE/correct-mid-render" \
    "$FAKE"/args-* "$FAKE/times" "$FAKE/too-large" "$FAKE/walk-runs" "$FAKE/cards-runs" "$FAKE/cards-takes" "$FAKE/conversation-runs" "$FAKE/not-cards" "$FAKE/report-runs" "$FAKE/under-way" \
    "$FAKE"/parts-* "$FAKE/parts-refuse" "$FAKE"/minutes-* "$FAKE/refuse-once" "$FAKE/overflow" "$FAKE/overflow-prefix" \
    "$FAKE/asset-runs" "$FAKE/asset-fail" "$FAKE/asset-crash"
  echo "$ROOT" > "$SCRATCH/root"
  : > "$SCRATCH/saw"
  lane_says run
}

pass() {
  run_job call > "$SCRATCH/pass.out" 2>&1
}

# The lane saw the job taken away, then `id` named again after it.
taken_away_then() {
  grep -n . "$SCRATCH/saw" | awk -F: -v id="$1" '$2 == "none" { gone = 1 } gone && $2 == id { found = 1 } END { exit !found }'
}

runs_of() {
  if [ -e "$FAKE/runs" ]; then
    grep -cx "$1" "$FAKE/runs" || true
  else
    echo 0
  fi
}

# A pass in the background, for a case to act on half way.
pass_behind() {
  run_job call > "$SCRATCH/pass.out" 2>&1 &
  PASS=$!
}

# Waits up to 20 s for `cmd` to hold.
within() {
  local tries=0
  until "$@"; do
    tries=$(( tries + 1 ))
    [ "$tries" -lt 200 ] || return 1
    sleep 0.1
  done
}

steps_made() {
  ls "$ROOT/renders/call-work/2026-10-30/steps/" 2> /dev/null | grep -c '^step-' || true
}

has_steps() {
  [ "$(steps_made)" -ge "$1" ]
}

# A process's state letter: T when stopped; nothing when it is gone; `nopid`
# when what it was given is no pid: an empty one would read /proc//stat,
# which is /proc/stat, and look alive as `cpu` (#825).
state_of() {
  local stat
  case $1 in '' | *[!0-9]*) echo nopid; return 0 ;; esac
  read -r stat 2> /dev/null < "/proc/$1/stat" || return 0
  stat=${stat##*) }
  echo "${stat%% *}"
}

# Gone, or a zombie: killed, holding no memory, waiting only to be reaped by
# whichever process inherited it, which on a busy runner may not be at once.
gone() {
  local state
  state=$(state_of "$1")
  [ -z "$state" ] || [ "$state" = Z ]
}

# `within gone`, and when the process outlives the wait, what it is: its
# stat line (state and parent), its command line, and the children the fake
# recorder names now. Kept from #825, whose cause was a pid read as empty.
gone_or_say() {
  within gone "$1" && return 0
  case $1 in '' | *[!0-9]*) echo "  no pid to look at: [$1]"; return 1 ;; esac
  echo "  still there, pid $1: $(cat "/proc/$1/stat" 2> /dev/null || echo gone by now)"
  echo "  its command line: $(tr '\0' ' ' 2> /dev/null < "/proc/$1/cmdline")"
  echo "  the fake names as its child now: $(cat "$FAKE/child" 2> /dev/null)," \
    "as its held child: $(cat "$FAKE/held-child" 2> /dev/null)"
  return 1
}

job_state_is() {
  grep -qx "state=$1" "$ROOT/renders/call-worker/job.state" 2> /dev/null
}

video_of() {
  cat "$ROOT/renders/call/2026-10-30/call.mp4" 2> /dev/null
}

# The video of 2026-10-30 rendered with six steps and never held back: what
# every case that holds it back must give, byte for byte.
fresh reference 2026-10-30
echo 6 > "$FAKE/steps"
pass
REFERENCE=$(video_of)

# A failed week, then the same week once its cause is gone.
fresh failed 2026-10-30
touch "$FAKE/fail-2026-10-30"
pass
check "a failed attempt leaves no folder in renders/call" test ! -e "$ROOT/renders/call/2026-10-30"
check "a failed attempt's output is its failed.log" grep -q "the stage did not answer" "$ROOT/renders/call-worker/2026-10-30.failed.log"
check "a failed attempt keeps its work" test -e "$ROOT/renders/call-work/2026-10-30/steps/said"
check "the pass stamped last-pass" test -s "$ROOT/renders/call-worker/last-pass"
pass
check "a failed week is tried again on the next pass" test "$(runs_of 2026-10-30)" -eq 2
rm "$FAKE/fail-2026-10-30"
pass
check "the next attempt reuses the kept work" grep -q "reused step said" "$SCRATCH/pass.out"
check "a finished week is moved into renders/call whole" test -e "$ROOT/renders/call/2026-10-30/call.mp4" -a -e "$ROOT/renders/call/2026-10-30/steps/said"
check "a finished week leaves its cache behind" test ! -e "$ROOT/renders/call/2026-10-30/cache"
check "a finished week's work is removed" test ! -e "$ROOT/renders/call-work/2026-10-30"
check "a finished week's failed.log is removed" test ! -e "$ROOT/renders/call-worker/2026-10-30.failed.log"

# A pass over a finished week.
# Name, size, change time to the nanosecond, inode, and the bytes of each file.
snapshot() {
  (cd "$ROOT/renders/call" && find . -exec stat -c '%n %s %z %i' {} + && find . -type f -exec md5sum {} +) | sort
}
before=$(snapshot)
pass
after=$(snapshot)
check "a pass over a finished week does not record it" test "$(runs_of 2026-10-30)" -eq 3
check "a pass over a finished week leaves its folder untouched" test "$before" = "$after"

# The all-weeks cap: two weeks waiting and a finished one, over a 1 MB cap.
# The oldest renders first, so the work removed is the other one's, and the
# finished week (2 MB, over the cap itself) is never counted or touched.
fresh cap 2026-10-16 2026-10-23 2026-10-30
WORK_MAX_MB=1
mkdir -p "$ROOT/renders/call/2026-10-30"
head -c 2097152 /dev/urandom > "$ROOT/renders/call/2026-10-30/call.mp4"
echo 2 > "$FAKE/bulk-2026-10-23"
touch "$FAKE/fail-2026-10-16" "$FAKE/fail-2026-10-23"
pass
check "both failed weeks keep their work" test -e "$ROOT/renders/call-work/2026-10-16/steps/said" -a -e "$ROOT/renders/call-work/2026-10-23/steps/bulk"
video_before=$(md5sum < "$ROOT/renders/call/2026-10-30/call.mp4")
rm "$FAKE/bulk-2026-10-23"
pass
check "past the cap, another waiting week's work is removed" test ! -e "$ROOT/renders/call-work/2026-10-23/steps/bulk"
check "past the cap, the week being rendered keeps its work" grep -q "reused step said" "$SCRATCH/pass.out"
check "the removal is said in work.cache.log" grep -q "^cache warning: removed the waiting work of 2026-10-23" "$ROOT/renders/call-worker/work.cache.log"
check "the cap never removes a video" test "$(md5sum < "$ROOT/renders/call/2026-10-30/call.mp4")" = "$video_before"
WORK_MAX_MB=4096

# A waiting week the owner lets go: file_host takes it out of /weeks, and its
# work goes before the next week renders.
fresh let-go 2026-10-23 2026-10-30
touch "$FAKE/fail-2026-10-30"
pass
rm "$ROOT/weeks/2026-10-30.json"
echo '{}' > "$ROOT/weeks/2026-11-06.json"
pass
check "a week no longer held loses its waiting work" test ! -e "$ROOT/renders/call-work/2026-10-30"
check "a week no longer held is not tried again" test "$(runs_of 2026-10-30)" -eq 1

# Cache warnings.
fresh warned 2026-10-30
touch "$FAKE/warn"
pass
check "a cache warning reaches <week>.cache.log" grep -qx "cache warning: step said was not kept: past the policy's cache" "$ROOT/renders/call-worker/2026-10-30.cache.log"
check "only the warning lines do" test "$(wc -l < "$ROOT/renders/call-worker/2026-10-30.cache.log")" -eq 1
fresh warned-failed 2026-10-30
touch "$FAKE/warn" "$FAKE/fail-2026-10-30"
pass
check "a failed attempt's cache warning reaches <week>.cache.log" grep -qx "cache warning: step said was not kept: past the policy's cache" "$ROOT/renders/call-worker/2026-10-30.cache.log"

# The lane: no render on a missing or stale decision.
fresh no-lane 2026-10-30
lane_says stale
pass_behind
sleep 1
check "a stale decision starts no render" test "$(runs_of 2026-10-30)" -eq 0
check "a job waiting for room is named where the lane reads it" test -s "$ROOT/renders/call-worker/job"
check "and its state says it waits" job_state_is waiting
check "and its log is an attempt in progress, so home is not called idle" test -e "$ROOT/renders/call-worker/.2026-10-30.log"
lane_says stop
rm -f "$ROOT/renders/call-worker/lane"
lane_says hold
rm -f "$ROOT/renders/call-worker/lane"
sleep 0.3
check "a missing decision starts no render" test "$(runs_of 2026-10-30)" -eq 0
waiting_id=$(cat "$ROOT/renders/call-worker/job")
lane_says run
wait "$PASS"
check "the render starts once the lane says run" test "$(runs_of 2026-10-30)" -eq 1
check "the job it ran under is the one the lane was shown" test "$(cat "$FAKE/seen-job")" = "$waiting_id"
check "a rendered job is no longer named" test ! -e "$ROOT/renders/call-worker/job" -a ! -e "$ROOT/renders/call-worker/job.state"
check "how long it rendered is kept for the next one's bar" grep -qx '[0-9]\+' "$ROOT/renders/call-worker/took"
check "LA5: its need is what it held, page cache left out, and what runs beside it" test "$(cat "$ROOT/renders/call-worker/peak" 2> /dev/null || echo 0)" -eq $(( OWN + BESIDE_BYTES ))
# Home as it was on 2026-12-23 (#1661): 6.1 GiB available, a 2 GiB floor
# (`call_weeks::lane::POLICY`). Counted with its page cache, this render asked
# for 7.8 GiB and home could never start another.
check "LA5: so home's 6.1 GiB is room for the next one above the floor" \
  test $(( $(cat "$ROOT/renders/call-worker/peak" 2> /dev/null || echo $(( 99 * GIB ))) + 2 * GIB )) -le $(( 61 * GIB / 10 ))

# A run decision written before the job was is not the lane's word on it.
fresh unseen 2026-10-30
lane_says hold
pass_behind
sleep 1.5
check "a run decision older than the job starts no render" test "$(runs_of 2026-10-30)" -eq 0
lane_says run
wait "$PASS"
check "the next decision does" test "$(runs_of 2026-10-30)" -eq 1

# A decision that goes stale while a render runs is stop.
fresh went-stale 2026-10-30
echo 6 > "$FAKE/steps"
echo 1 > "$FAKE/hold-at"
pass_behind
check "the recorder reaches its first step" within has_steps 1
recorder=$(cat "$FAKE/pid")
id=$(cat "$ROOT/renders/call-worker/job")
lane_says hold
check "a decision gone stale stops a running render" within gone "$recorder"
check "and says why" within grep -q "gave way (the lane: stop, stale)" "$SCRATCH/pass.out"
rm "$FAKE/hold-at"
: > "$SCRATCH/saw"
lane_says run
wait "$PASS"
check "and it resumes with the same bytes" test "$(video_of)" = "$REFERENCE"
check "after the lane saw it taken away and named again, so it checked room" taken_away_then "$id"

# LA7 (#1661): the decision's file is not there for a moment, as on home's
# NTFS drive while the next one is renamed over it. The last decision stands
# until it is stale by its own time: no render is killed for the moment, and
# one that lasts is still stop.
fresh went-missing 2026-10-30
echo 6 > "$FAKE/steps"
echo 1 > "$FAKE/hold-at"
# Long enough that a slow runner does not turn the moment into a stale one.
STALE_AFTER=5
pass_behind
check "the recorder reaches its first step" within has_steps 1
recorder=$(cat "$FAKE/pid")
lane_says hold
rm -f "$ROOT/renders/call-worker/lane"
sleep 0.5
# Not `kill -0`, which a killed process nobody has reaped yet still answers.
still_runs() {
  ! gone "$1"
}
check "LA7: a decision not there for a moment kills no render" still_runs "$recorder"
check "LA7: one missing past STALE_AFTER does" within gone "$recorder"
check "LA7: as stale" within grep -q "gave way (the lane: stop, stale)" "$SCRATCH/pass.out"
rm "$FAKE/hold-at"
lane_says run
wait "$PASS"
STALE_AFTER=2
check "and it resumes with the same bytes" test "$(video_of)" = "$REFERENCE"

# The room a decision named goes with it (LA6): it stands as long as the
# decision does, and a decision that names none is never given an older one's.
room_read() {
  (
    LANE=$SCRATCH/room-read LAST_VERB='' LAST_WHY='' LAST_AT='' LAST_ROOM=''
    lane_now() { echo "$clock"; }
    clock=100
    mkdir -p "$LANE"
    printf 'verb=stop\nwhy=memory\nat=100\nroom=7\n' > "$LANE/lane"
    read_lane
    if [ "$1" = older ]; then
      printf 'verb=stop\nwhy=memory\nat=100\n' > "$LANE/lane"
    else
      rm "$LANE/lane"
    fi
    [ "$1" = stale ] && clock=$(( 101 + STALE_AFTER ))
    read_lane
    echo "$LANE_WHY:$LANE_ROOM"
  )
}
check "LA7: a decision not there for a moment keeps its room" test "$(room_read gone)" = memory:7
check "LA7: until it is stale" test "$(room_read stale)" = stale:
check "LA6: a decision that names no room is given no older one's" test "$(room_read older)" = memory:

# A pause: frozen, then finished with the same bytes.
fresh paused 2026-10-30
echo 6 > "$FAKE/steps"
echo 2 > "$FAKE/hold-at"
pass_behind
check "the recorder reaches its second step" within has_steps 2
check "and holds before its third" within test -s "$FAKE/held-child"
lane_says pause
check "the job says it is paused" within job_state_is paused
progress_is() {
  grep -qx "$1" "$ROOT/renders/call-worker/job.progress" 2> /dev/null
}
check "its progress counts the scenes recorded" progress_is "scene=2"
check "and how many there are" progress_is "scenes=6"
check "and its station" progress_is "station=recording"
check "and never a scene's name" sh -c '! grep -q scene-name "$1"' _ "$ROOT/renders/call-worker/job.progress"
alive="$ROOT/renders/call-worker/job.alive"
check "the worker stamps its sign of life with the job's id" grep -qx "id=$(cat "$ROOT/renders/call-worker/job")" "$alive"
check "and the time, while the job is paused" grep -qx "at=[0-9]\+" "$alive"
stamped=$(sed -n 's/^at=//p' "$alive")
alive_moved() {
  [ "$(sed -n 's/^at=//p' "$alive")" -gt "$stamped" ]
}
check "the paused worker's own loop stamps it again" within alive_moved
# The healthcheck's beat (#794), from the same loop: a render that waits on
# the lane for hours is a worker alive.
beat="$TMP_BASE/worker.beat"
check "the paused worker beats for its healthcheck" grep -qx "[0-9]\+" "$beat"
beaten=$(cat "$beat")
beat_moved() {
  [ "$(cat "$beat")" -gt "$beaten" ]
}
check "and beats again" within beat_moved
held=$(steps_made)
rm "$FAKE/hold-at"
sleep 1
check "a pause makes no more steps, even with nothing holding it" test "$(steps_made)" -eq "$held"
check "a pause stops the recorder" test "$(state_of "$(cat "$FAKE/pid")")" = T
check "and what the recorder started" test "$(state_of "$(cat "$FAKE/held-child")")" = T
lane_says run
wait "$PASS"
check "a paused render finishes once the lane says run" test "$(video_of)" = "$REFERENCE"
check "a paused render made each step once" test "$(runs_of 2026-10-30)" -eq 1
check "a pause is no failure" test ! -e "$ROOT/renders/call-worker/2026-10-30.failed.log"
check "the pause is said in the log" grep -q "^paused the call of 2026-10-30" "$SCRATCH/pass.out"
check "the recorder's lines still reach the worker's output" grep -q "^made step 6" "$SCRATCH/pass.out"
check "a finished job leaves no progress" test ! -e "$ROOT/renders/call-worker/job.progress"
check "nor a sign of life" test ! -e "$ROOT/renders/call-worker/job.alive"

# A stop: killed, the work and the id kept, resumed from the kept steps.
fresh stopped 2026-10-30
echo 6 > "$FAKE/steps"
echo 2 > "$FAKE/hold-at"
pass_behind
check "the recorder reaches its second step" within has_steps 2
check "and holds before its third" within test -s "$FAKE/held-child"
id=$(cat "$ROOT/renders/call-worker/job")
recorder=$(cat "$FAKE/pid") child=$(cat "$FAKE/held-child")
: > "$SCRATCH/saw"
lane_says stop
check "a stop kills the recorder" gone_or_say "$recorder"
check "and what the recorder started" gone_or_say "$child"
check "the job says it waits" within job_state_is waiting
kept=$(steps_made)
check "a stop keeps the finished steps" test "$kept" -eq 2
rm "$FAKE/hold-at"
check "a stop keeps the job's id" test "$(cat "$ROOT/renders/call-worker/job")" = "$id"
check "a job that gave way counts it" grep -qx "yields=1" "$ROOT/renders/call-worker/job.state"
check "and the time it rendered before it did" grep -qx "ran=[0-9]\+" "$ROOT/renders/call-worker/job.state"
check "a stop is no failure" test ! -e "$ROOT/renders/call-worker/2026-10-30.failed.log"
sleep 0.5
check "a stopped render waits for room" test "$(runs_of 2026-10-30)" -eq 1
check "while the job stays named: a stop the lane decided keeps its count" bash -c '! grep -qx none "$1"' _ "$SCRATCH/saw"
lane_says run
wait "$PASS"
check "a stopped render resumes" test "$(runs_of 2026-10-30)" -eq 2
check "the resumed run ran under the same job" test "$(cat "$FAKE/seen-job")" = "$id"
check "it hits the cache for every step it had finished" test "$(grep -c '^cache hit: step' "$SCRATCH/pass.out")" -eq "$kept"
check "it makes each step once" test "$(grep -c '^made step' "$SCRATCH/pass.out")" -eq 6
check "a resumed render has the same bytes as one never stopped" test "$(video_of)" = "$REFERENCE"
check "a resumed render is no failure" test ! -e "$ROOT/renders/call-worker/2026-10-30.failed.log"

# An attempt that fails after a pause is run again, not failed.
fresh timed-out 2026-10-30
echo 3 > "$FAKE/steps"
echo 1 > "$FAKE/hold-at"
touch "$FAKE/fail-after-pause"
pass_behind
check "the recorder reaches its first step" within has_steps 1
id=$(cat "$ROOT/renders/call-worker/job")
lane_says pause
check "the job says it is paused" within job_state_is paused
rm "$FAKE/hold-at"
: > "$SCRATCH/saw"
lane_says run
wait "$PASS"
check "a failure soon after a pause is run again" test "$(runs_of 2026-10-30)" -eq 2
check "and is no failure" test ! -e "$ROOT/renders/call-worker/2026-10-30.failed.log"
check "and renders" test -e "$ROOT/renders/call/2026-10-30/call.mp4"
check "after the lane saw it taken away and named again" taken_away_then "$id"

# Past PAUSE_FAILS, a failure after a pause is a failure: a real one never
# loops.
fresh pause-fails 2026-10-30
echo 3 > "$FAKE/steps"
echo 1 > "$FAKE/hold-at"
touch "$FAKE/fail-after-pause"
PAUSE_FAILS=0
pass_behind
check "the recorder reaches its first step" within has_steps 1
lane_says pause
check "the job says it is paused" within job_state_is paused
rm "$FAKE/hold-at"
lane_says run
wait "$PASS"
PAUSE_FAILS=3
check "past the cap a failure after a pause is a failure" test -e "$ROOT/renders/call-worker/2026-10-30.failed.log"
check "and is not run again" test "$(runs_of 2026-10-30)" -eq 1

# LA6: that cap is the job's across the turns it gives, so one that keeps
# failing after a pause fails though it gave its turn between.
fresh pause-fails-turn 2026-10-30
echo 3 > "$FAKE/steps"
echo 1 > "$FAKE/hold-at"
touch "$FAKE/fail-after-pause"
PAUSE_FAILS=1
use_job call
mkdir -p "$WORK"
JOB_RESTARTS=0 LANE_STOPS=0 JOB_PAUSE_FAILS=1
keep_counts call 2026-10-30
pass_behind
check "the recorder reaches its first step" within has_steps 1
lane_says pause
check "the job says it is paused" within job_state_is paused
rm "$FAKE/hold-at"
lane_says run
wait "$PASS"
PAUSE_FAILS=3
check "LA6: a failure after a pause counts those before it gave its turn" test -e "$ROOT/renders/call-worker/2026-10-30.failed.log"
check "LA6: so it is not run again" test "$(runs_of 2026-10-30)" -eq 1

# A failed job is over; a need that can't be read is not written.
fresh failed-job 2026-10-30
touch "$FAKE/fail-2026-10-30"
mv "$CGROUP/memory.stat" "$CGROUP/stat.away"
pass
check "a failed job is no longer named" test ! -e "$ROOT/renders/call-worker/job" -a ! -e "$ROOT/renders/call-worker/job.state"
rm "$FAKE/fail-2026-10-30"
pass
check "an unreadable memory.stat measures nothing" test ! -e "$ROOT/renders/call-worker/need"
mv "$CGROUP/stat.away" "$CGROUP/memory.stat"

# LA5: a kind's need is its own, and only grows. The most of a run is kept,
# not its last look, and a run the lane stopped counts too.
fresh need-grows 2026-10-30
echo 2 > "$FAKE/steps"
echo 1 > "$FAKE/hold-at"
need_is() {
  [ "$(cat "$ROOT/renders/$1-worker/need" 2> /dev/null)" = "$2" ]
}
peak_is() {
  [ "$(cat "$ROOT/renders/call-worker/peak" 2> /dev/null)" = "$(( $1 + BESIDE_BYTES ))" ]
}
pass_behind
check "the recorder reaches its first step" within has_steps 1
cgroup_holds $(( GIB * 7 / 4 ))
sleep 0.5
lane_says stop
check "LA5: a run the lane stopped says what it held" within need_is call $(( GIB * 7 / 4 ))
check "LA5: and the lane reads it before that job starts again" within peak_is $(( GIB * 7 / 4 ))
cgroup_holds "$OWN"
rm "$FAKE/hold-at"
lane_says run
wait "$PASS"
check "LA5: a run over kept steps, that took less, does not lower it" need_is call $(( GIB * 7 / 4 ))

# LA5: a kind is never admitted on another's need. One home measured before
# this worker did starts from that; one it never did is named with no peak, so
# the lane takes the declared one.
mkdir -p "$ROOT/report-weeks" "$ROOT/previews"
echo '{}' > "$ROOT/report-weeks/2026-W46.json"
echo '{}' > "$ROOT/previews/conference-call-20261108T090000Z.json"
lane_says stop
run_job preview > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
check "a preview waits for room" within job_state_is waiting
check "LA5: a kind never measured is named with no peak, never the call's" test ! -e "$ROOT/renders/call-worker/peak"
lane_says run
wait "$PASS"
check "LA5: and once rendered has its own need" need_is preview "$OWN"
# One that ends early, or is a conversation's lighter step, is no measure of
# what the kind takes: the declared peak stands.
rm "$ROOT/renders/preview-worker/need"
touch "$FAKE/no-sample"
echo '{}' > "$ROOT/previews/conference-call-20261108T091000Z.json"
run_job preview > "$SCRATCH/pass.out" 2>&1
check "LA5: a first run that failed says no need" test ! -e "$ROOT/renders/preview-worker/need"
rm "$FAKE/no-sample"
use_job conversation
JOB_KIND=conversation JOB_KEY=subject-a.talk.v1.podcast JOB_NEED=$GIB JOB_WHOLE=1
mkdir -p "$STATUS"
first_need
JOB_KEY=subject-a.talk.v1.video
check "LA5: a conversation's podcast says nothing of its video's need" bash -c '! "$@"' _ test -e "$STATUS/need"
check "LA5: which stays unmeasured" test "$(kind_need && echo measured)" = ""
use_job call
lane_says stop
FIRST_NEED=$HOME_FIRST_NEED
run_job report > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
check "a report waits for room" within job_state_is waiting
check "LA5: its first job here is named with what home measured" peak_is "$HOME_FIRST_NEED"
check "LA5: which home's 6.1 GiB has room for, so a first job starts" \
  test $(( $(cat "$ROOT/renders/call-worker/peak" 2> /dev/null || echo $(( 99 * GIB ))) + 2 * GIB )) -le $(( 61 * GIB / 10 ))
lane_says run
wait "$PASS"
FIRST_NEED=$GIB
check "LA5: the call's need is still its own" need_is call $(( GIB * 7 / 4 ))
use_job call

# LA6: a job with no room gives its turn to one waiting that has room for its
# own need, and is asked again next pass; one that no other can use keeps it.
# Its kind's next episode is not asked in its place, nor takes its kept work,
# however little work is allowed to wait.
fresh turns 2026-10-30 2026-11-06
WORK_MAX_MB=1
mkdir -p "$ROOT/report-weeks" "$ROOT/renders/call-worker" "$ROOT/renders/report-worker" "$ROOT/renders/call-work/2026-10-30/steps"
echo kept > "$ROOT/renders/call-work/2026-10-30/steps/said"
head -c 2097152 /dev/zero > "$ROOT/renders/call-work/2026-10-30/steps/bulk"
echo '{}' > "$ROOT/report-weeks/2026-W46.json"
echo $(( 3 * GIB )) > "$ROOT/renders/call-worker/need"
echo "$GIB" > "$ROOT/renders/report-worker/need"
lane_says "room $(( 2 * GIB + BESIDE_BYTES ))"
one_pass() {
  local job
  for job in call report; do run_job "$job"; done
}
one_pass > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
check "LA6: the report renders though the call before it has no room" within test -e "$ROOT/renders/report/2026-W46/report.mp4"
# Only where the turn was never given does the pass still wait.
kill "$PASS" 2> /dev/null
wait "$PASS" 2> /dev/null
check "LA6: the call said why it gave its turn" grep -q "^the call of 2026-10-30 gives its turn" "$SCRATCH/pass.out"
check "LA6: that is no failure, and leaves no attempt's log" \
  test ! -e "$ROOT/renders/call-worker/2026-10-30.failed.log" -a ! -e "$ROOT/renders/call-worker/.2026-10-30.log"
check "LA6: its kind's next was not asked in its place" bash -c '! grep -q 2026-11-06 "$1"' _ "$SCRATCH/pass.out"
check "LA6: and it keeps its work" test -e "$ROOT/renders/call-work/2026-10-30/steps/said"
one_pass > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
within job_state_is waiting
sleep 2
check "with nothing left that fits, it keeps its place and waits" \
  bash -c 'kill -0 "$1" && grep -qx kind=call "$2"' _ "$PASS" "$ROOT/renders/call-worker/job.state"
check "and is not made without room" test "$(runs_of 2026-10-30)" -eq 0
lane_says "room $(( 3 * GIB + BESIDE_BYTES ))"
wait "$PASS"
check "LA6: once there is room for it, it renders first" test -e "$ROOT/renders/call/2026-10-30/call.mp4"
WORK_MAX_MB=4096
use_job call

# LA6: a conversation's video, never measured, does not hold back another's
# podcast that has room: they are one kind and two needs.
fresh turns-steps
mkdir -p "$ROOT/conversation-renders" "$ROOT/renders/conversation-essay-worker"
for step in a.talk.v1.video b.talk.v1.podcast; do
  echo '{}' > "$ROOT/conversation-renders/$step.json"
  echo kokoro > "$ROOT/conversation-renders/$step.voice"
done
touch -d '1 hour ago' "$ROOT/conversation-renders/a.talk.v1.video.json"
echo "$GIB" > "$ROOT/renders/conversation-essay-worker/need.podcast"
lane_says "room $(( 2 * GIB + BESIDE_BYTES ))"
run_job conversation > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
check "LA6: a podcast renders though the older video before it has no room" \
  within test -e "$ROOT/renders/conversation-essay/b.talk.v1.podcast/podcast.wav"
kill "$PASS" 2> /dev/null
wait "$PASS" 2> /dev/null
check "LA6: the video gave its turn" grep -q "^the conversation of a.talk.v1.video gives its turn" "$SCRATCH/pass.out"

# LA6: with neither of a conversation's needs fitting, one of each gives, the
# rest are not asked in its place, and past WORK_MAX_MB the first's kept work
# stays though another gave after it.
fresh turns-both
mkdir -p "$ROOT/conversation-renders" "$ROOT/renders/conversation-essay-worker" "$ROOT/report-weeks" "$ROOT/renders/report-worker"
age=9
for step in a.talk.v1.video b.talk.v1.podcast c.talk.v1.video d.talk.v1.podcast; do
  echo '{}' > "$ROOT/conversation-renders/$step.json"
  echo kokoro > "$ROOT/conversation-renders/$step.voice"
  touch -d "$age hours ago" "$ROOT/conversation-renders/$step.json"
  age=$(( age - 1 ))
done
mkdir -p "$ROOT/renders/conversation-essay-work/a.talk.v1.video"
head -c 2097152 /dev/zero > "$ROOT/renders/conversation-essay-work/a.talk.v1.video/bulk"
echo $(( 3 * GIB )) > "$ROOT/renders/conversation-essay-worker/need.podcast"
echo '{}' > "$ROOT/report-weeks/2026-W46.json"
echo "$GIB" > "$ROOT/renders/report-worker/need"
lane_says "room $(( 2 * GIB + BESIDE_BYTES ))"
use_job conversation
WORK_MAX_MB=1
{ run_job conversation; prune_work conversation c.talk.v1.video; } > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
within bash -c '! kill -0 "$1" 2> /dev/null' _ "$PASS"
kill "$PASS" 2> /dev/null
wait "$PASS" 2> /dev/null
WORK_MAX_MB=4096
check "LA6: one of each need gave its turn, and no other was asked" \
  test "$(grep -o '^rendering the conversation of .*' "$SCRATCH/pass.out" | sed 's/.* //' | tr '\n' ' ')" = "a.talk.v1.video b.talk.v1.podcast "
check "LA6: and the first's work is kept past the cap" test -e "$ROOT/renders/conversation-essay-work/a.talk.v1.video/bulk"
use_job call

# LA6: one that gave its turn keeps its work until it is asked again, though
# an older one of the same need, back in line since, gave after it.
fresh turns-twice
mkdir -p "$ROOT/conversation-renders" "$ROOT/renders/conversation-essay-worker" "$ROOT/report-weeks" "$ROOT/renders/report-worker"
gives() {
  echo '{}' > "$ROOT/conversation-renders/$1.json"
  echo kokoro > "$ROOT/conversation-renders/$1.voice"
  touch -d "$2 hours ago" "$ROOT/conversation-renders/$1.json"
}
gives b.talk.v1.podcast 1
mkdir -p "$ROOT/renders/conversation-essay-work/b.talk.v1.podcast"
head -c 2097152 /dev/zero > "$ROOT/renders/conversation-essay-work/b.talk.v1.podcast/bulk"
echo $(( 3 * GIB )) > "$ROOT/renders/conversation-essay-worker/need.podcast"
echo '{}' > "$ROOT/report-weeks/2026-W46.json"
echo "$GIB" > "$ROOT/renders/report-worker/need"
lane_says "room $(( 2 * GIB + BESIDE_BYTES ))"
use_job conversation
WORK_MAX_MB=1
{
  run_job conversation
  gives a.talk.v1.podcast 2
  run_job conversation
  prune_work conversation a.talk.v1.podcast
} > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
within bash -c '! kill -0 "$1" 2> /dev/null' _ "$PASS"
kill "$PASS" 2> /dev/null
wait "$PASS" 2> /dev/null
WORK_MAX_MB=4096
check "LA6: each of one need gave its turn, one a pass" \
  test "$(grep -o '^the conversation of .* gives its turn' "$SCRATCH/pass.out" | sed 's/^the conversation of //; s/ gives.*//' | tr '\n' ' ')" = "b.talk.v1.podcast a.talk.v1.podcast "
check "LA6: and the first to give still has its work" test -e "$ROOT/renders/conversation-essay-work/b.talk.v1.podcast/bulk"
use_job call

# LA6: a job that gives its turn goes on from its counts of stops and of
# restarts under its new id, though the worker itself restarted between, so
# one that kills its container is failed at RESTARTS and one that never fits is
# called stuck (LA4; the lane's half is file_host's own test).
fresh turns-counts 2026-10-30
mkdir -p "$ROOT/report-weeks" "$ROOT/renders/call-worker" "$ROOT/renders/report-worker" "$ROOT/renders/call-work/2026-10-30/steps"
echo kept > "$ROOT/renders/call-work/2026-10-30/steps/said"
echo '{}' > "$ROOT/report-weeks/2026-W46.json"
echo $(( 3 * GIB )) > "$ROOT/renders/call-worker/need"
echo "$GIB" > "$ROOT/renders/report-worker/need"
lane=$ROOT/renders/call-worker
killed_under() {
  echo "$1" > "$lane/job"
  printf 'id=%s\nkind=call\nkey=2026-10-30\nsince=1794000000\nstate=rendering\nstate_since=1794000000\nyields=0\nran=0\nrestarts=%s\n' "$1" "$2" > "$lane/job.state"
}
in_the_job() {
  grep -qx "$1" "$lane/job.state" 2> /dev/null
}
# Its container dies under it for the first time; it is stopped twice, and
# gives its turn.
killed_under 42 0
echo 2 > "$SCRATCH/stopped"
lane_says "room $(( 2 * GIB + BESIDE_BYTES ))"
resume_left > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
within bash -c '! kill -0 "$1" 2> /dev/null' _ "$PASS"
kill "$PASS" 2> /dev/null
wait "$PASS" 2> /dev/null
rm "$SCRATCH/stopped"
check "LA6: the call gave its turn" grep -q "^the call of 2026-10-30 gives its turn" "$SCRATCH/pass.out"
check "LA6: and left no job in the lane" test ! -e "$lane/job" -a ! -e "$lane/job.stops"
# The worker is started again, and with nothing that fits it waits in place.
rm "$ROOT/report-weeks/2026-W46.json"
use_job call
render_one call 2026-10-30 > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
check "LA6: under its new id it was left by the one restart it had" within in_the_job restarts=1
check "LA6: that id is new" bash -c '! grep -qx id=42 "$1"' _ "$lane/job.state"
check "LA6: and it brings the lane its two stops" test "$(cat "$lane/job.stops" 2> /dev/null)" = 2
within job_state_is waiting
check "LA6: what it left is over once it is asked again" test ! -e "$ROOT/renders/call-work/.2026-10-30.gave"
kill -9 "$PASS"
wait "$PASS" 2> /dev/null
# Killed under it again, it gives its turn a second time.
echo '{}' > "$ROOT/report-weeks/2026-W46.json"
resume_left > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
within bash -c '! kill -0 "$1" 2> /dev/null' _ "$PASS"
kill "$PASS" 2> /dev/null
wait "$PASS" 2> /dev/null
check "LA6: it gave its turn again" grep -q "^the call of 2026-10-30 gives its turn" "$SCRATCH/pass.out"
rm "$ROOT/report-weeks/2026-W46.json"
use_job call
render_one call 2026-10-30 > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
check "LA6: left by two now" within in_the_job restarts=2
kill -9 "$PASS"
wait "$PASS" 2> /dev/null
resume_left > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
within bash -c '! kill -0 "$1" 2> /dev/null' _ "$PASS"
kill "$PASS" 2> /dev/null
wait "$PASS" 2> /dev/null
check "LA6: the third restart across two turns is a failure (#740)" \
  grep -q "was left by 3 restarts the worker was not asked for" "$lane/2026-10-30.failed.log"
use_job call
# An input that changed since is another render: neither count is its.
JOB_RESTARTS=2 LANE_STOPS=2 JOB_PAUSE_FAILS=2
mkdir -p "$WORK"
keep_counts call 2026-10-30
take_counts call 2026-10-30
check "LA6: what a job left as it gave its turn is read back" test "$GAVE_STOPS/$GAVE_RESTARTS/$GAVE_PAUSE_FAILS" = 2/2/2
echo '{"changed":true}' > "$ROOT/weeks/2026-10-30.json"
take_counts call 2026-10-30
check "LA6: never for an input that changed since" test "$GAVE_STOPS/$GAVE_RESTARTS/$GAVE_PAUSE_FAILS" = 0/0/0
# A week's newer revision is in the sum only once it is taken in: a sibling
# part being made changes nothing this one is made from.
echo '{"newer":true}' > "$ROOT/weeks/2026-10-30.next"
keep_counts call 2026-10-30-p2
mkdir -p "$ROOT/renders/call/2026-10-30" && touch "$ROOT/renders/call/2026-10-30/call.mp4"
take_counts call 2026-10-30-p2
check "LA6: a part's counts stay though another part is made" test "$GAVE_STOPS/$GAVE_RESTARTS/$GAVE_PAUSE_FAILS" = 2/2/2
rm -r "$ROOT/renders/call/2026-10-30" "$ROOT/weeks/2026-10-30.next"
lane_says stop
run_job call > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
within job_state_is waiting
check "LA6: and go with a part its week no longer has" test ! -e "$WORK/.2026-10-30-p2.gave"
kill -9 "$PASS"
wait "$PASS" 2> /dev/null
# A restart while the job is taken away for the lane to check room again.
killed_under 43 1
rm "$lane/job"
echo 2 > "$lane/job.stops"
render_one call 2026-10-30 > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
check "a job a restart left while it was taken away is that job still, one restart more" within in_the_job restarts=2
check "with its id" in_the_job id=43
check "and the stops it brought" test "$(cat "$lane/job.stops")" = 2
kill -9 "$PASS"
wait "$PASS" 2> /dev/null
# A count a power cut left empty, of a job still far from RESTARTS.
killed_under 44 0
: > "$lane/job.stops"
render_one call 2026-10-30 > "$SCRATCH/pass.out" 2>&1 &
PASS=$!
check "a count left garbled is dropped, so the lane is not held by it" within test ! -e "$lane/job.stops"
check "and the job waits still" within in_the_job restarts=1
check "under its id" in_the_job id=44
kill -9 "$PASS"
wait "$PASS" 2> /dev/null
end_job
JOB_RESTARTS=2 LANE_STOPS=2 JOB_PAUSE_FAILS=2
keep_counts call 2026-10-30
rm "$ROOT/weeks/2026-10-30.json"
run_job call > "$SCRATCH/pass.out" 2>&1
check "LA6: and it goes with an episode no longer held" test ! -e "$WORK/.2026-10-30.gave"

# A week let go while it waits for room.
fresh let-go-waiting 2026-10-30
lane_says stop
pass_behind
within job_state_is waiting
rm "$ROOT/weeks/2026-10-30.json"
wait "$PASS"
check "a week let go while it waits is never recorded" test "$(runs_of 2026-10-30)" -eq 0
check "and is no failure" test ! -e "$ROOT/renders/call-worker/2026-10-30.failed.log"
check "and its job is over" test ! -e "$ROOT/renders/call-worker/job"

# A job a restart left: its id and work are kept, and it runs first.
fresh restart 2026-10-16 2026-10-23
mkdir -p "$ROOT/renders/call-worker" "$ROOT/renders/call-work/2026-10-23/steps"
head -c 2097152 /dev/zero > "$ROOT/renders/call-work/2026-10-23/steps/bulk"
echo 42 > "$ROOT/renders/call-worker/job"
printf 'id=42\nkind=call\nkey=2026-10-23\nsince=1794000000\nstate=rendering\nstate_since=1794000000\nyields=0\n' \
  > "$ROOT/renders/call-worker/job.state"
WORK_MAX_MB=1
touch "$FAKE/fail-2026-10-16"
use_job call
render_one call 2026-10-16 > "$SCRATCH/pass.out" 2>&1
check "past the cap, a job a restart left keeps its work" test -e "$ROOT/renders/call-work/2026-10-23/steps/bulk"
WORK_MAX_MB=4096
rm "$FAKE/fail-2026-10-16"
echo 42 > "$ROOT/renders/call-worker/job"
printf 'id=42\nkind=call\nkey=2026-10-23\nsince=1794000000\nstate=rendering\nstate_since=1794000000\nyields=0\n' \
  > "$ROOT/renders/call-worker/job.state"
: > "$FAKE/runs"
sleep 0.3
: > "$SCRATCH/saw"
resume_left > "$SCRATCH/pass.out" 2>&1
check "a job a restart left runs first" test "$(head -n1 "$FAKE/runs")" = 2026-10-23
check "after the lane saw it taken away and named again, so it checked room" taken_away_then 42
check "under the id it had" test "$(cat "$FAKE/seen-job")" = 42
check "and renders" test -e "$ROOT/renders/call/2026-10-23/call.mp4"

# A job restarts that nobody asked for (#740): each restart without a TERM
# is counted, and at RESTARTS the job is taken as failed, not resumed first
# for good. A restart that was asked for (job.termed) is not counted.
left_with_restarts() {
  mkdir -p "$ROOT/renders/call-worker"
  echo 43 > "$ROOT/renders/call-worker/job"
  printf 'id=43\nkind=call\nkey=2026-10-23\nsince=1794000000\nstate=rendering\nstate_since=1794000000\nyields=0\nran=0\n%s\n' "$1" \
    > "$ROOT/renders/call-worker/job.state"
}
fresh restarts 2026-10-23
left_with_restarts "restarts=$(( RESTARTS - 1 ))"
: > "$FAKE/runs"
resume_left > "$SCRATCH/pass.out" 2>&1
check "a job left by its RESTARTS-th unasked restart is not run again" test ! -s "$FAKE/runs"
check "it is taken as failed" test -e "$ROOT/renders/call-worker/2026-10-23.failed.log"
check "which says why" grep -q "restarts the worker was not asked for" "$ROOT/renders/call-worker/2026-10-23.failed.log"
check "and its job is over" test ! -e "$ROOT/renders/call-worker/job" -a ! -e "$ROOT/renders/call-worker/job.state"

fresh restarts-asked 2026-10-23
left_with_restarts "restarts=$(( RESTARTS - 1 ))"
touch "$ROOT/renders/call-worker/job.termed"
: > "$FAKE/runs"
resume_left > "$SCRATCH/pass.out" 2>&1
check "a restart that was asked for (TERM) is not counted: the job renders" test -e "$ROOT/renders/call/2026-10-23/call.mp4"
check "and its stop mark goes with the job" test ! -e "$ROOT/renders/call-worker/job.termed"

fresh restarts-old 2026-10-23
left_with_restarts ""
resume_left > "$SCRATCH/pass.out" 2>&1
check "a job.state written before restarts were counted is read as none" test -e "$ROOT/renders/call/2026-10-23/call.mp4"

fresh restarts-counted 2026-10-23
left_with_restarts "restarts=0"
use_job call
begin_job call 2026-10-23 > /dev/null 2>&1
check "an unasked restart is one more in job.state" grep -qx 'restarts=1' "$ROOT/renders/call-worker/job.state"
check "under the id it had" test "$JOB_ID" = 43
end_job
left_with_restarts "restarts=0"
touch "$ROOT/renders/call-worker/job.termed"
begin_job call 2026-10-23 > /dev/null 2>&1
check "an asked one is not" grep -qx 'restarts=0' "$ROOT/renders/call-worker/job.state"
end_job

fresh termed 2026-10-23
mkdir -p "$ROOT/renders/call-worker"
echo 44 > "$ROOT/renders/call-worker/job"
( use_job call; RECORDER=; on_term ) > /dev/null 2>&1
check "a TERM marks the job's stop as asked for" test -e "$ROOT/renders/call-worker/job.termed"
rm "$ROOT/renders/call-worker/job.termed"
mv "$ROOT/renders/call-worker/job" "$ROOT/renders/call-worker/job.state"
( use_job call; RECORDER=; on_term ) > /dev/null 2>&1
check "and one taken away for a moment" test -e "$ROOT/renders/call-worker/job.termed"
rm -rf "$ROOT/renders/call-worker"
mkdir -p "$ROOT/renders/call-worker"
( use_job call; RECORDER=; on_term ) > /dev/null 2>&1
check "and marks nothing with no job" test ! -e "$ROOT/renders/call-worker/job.termed"

# Attempt logs a killed attempt left are cleared between jobs; cache logs stay.
fresh stale-logs 2026-10-30
mkdir -p "$ROOT/renders/call-worker" "$ROOT/renders/rust-essay-worker"
touch "$ROOT/renders/call-worker/.2026-10-23.log" "$ROOT/renders/rust-essay-worker/.2026-w46.log" \
  "$ROOT/renders/call-worker/.2026-10-23.cache.log" "$ROOT/renders/call-worker/2026-10-23.cache.log"
resume_left > /dev/null 2>&1
check "an attempt log left by a killed attempt is cleared" test ! -e "$ROOT/renders/call-worker/.2026-10-23.log" -a ! -e "$ROOT/renders/rust-essay-worker/.2026-w46.log"
check "cache logs are not" test -e "$ROOT/renders/call-worker/.2026-10-23.cache.log" -a -e "$ROOT/renders/call-worker/2026-10-23.cache.log"

# A new job's id is never one given before.
fresh ids 2026-10-30
mkdir -p "$ROOT/renders/call-worker"
echo 9000000000000000000 > "$ROOT/renders/call-worker/job-seq"
use_job call
new_job_id
check "a job's id is past the last one given, whatever the clock says" test "$JOB_ID" = 9000000000000000001
echo 5 > "$ROOT/renders/call-worker/job-seq"
new_job_id
first=$JOB_ID
new_job_id
check "two jobs never share an id" test "$JOB_ID" -gt "$first"
echo 9999999999999999999 > "$ROOT/renders/call-worker/job-seq"
new_job_id
check "a job-seq past what bash holds is not read" test "$JOB_ID" -gt 0

# A failed week waits RETRY_AFTER before it is tried again.
fresh retry 2026-10-30
RETRY_AFTER=3600
touch "$FAKE/fail-2026-10-30"
pass
pass
check "a failed week is not tried again within RETRY_AFTER" test "$(runs_of 2026-10-30)" -eq 1
touch -d '2 hours ago' "$ROOT/renders/call-worker/2026-10-30.failed.log"
pass
check "and is, RETRY_AFTER after its failure" test "$(runs_of 2026-10-30)" -eq 2

# Run again (file_host's `renders_again`): a failed log moved aside to
# <key>.again.log is no failure, so the week is tried on the next look, not
# RETRY_AFTER after it, and the aside log goes once that attempt ends.
fresh again 2026-10-30
RETRY_AFTER=3600
touch "$FAKE/fail-2026-10-30"
pass
mv "$ROOT/renders/call-worker/2026-10-30.failed.log" "$ROOT/renders/call-worker/2026-10-30.again.log"
rm -f "$FAKE/fail-2026-10-30"
pass
check "a failed log moved aside is tried again at once" test "$(runs_of 2026-10-30)" -eq 2
check "and the aside log goes once the attempt ends" test ! -e "$ROOT/renders/call-worker/2026-10-30.again.log"
check "and the week renders" test ! -e "$ROOT/renders/call-worker/2026-10-30.failed.log"
RETRY_AFTER=0

# RETRY_AFTER counts from the failure, not from the log's last line: a
# recorder silent for a while before it fails is not tried again at once.
# It is read from the log's own time, not from how soon the next pass
# comes, so a slow runner can't make it pass or fail.
fresh silent 2026-10-30
RETRY_AFTER=5
touch "$FAKE/fail-2026-10-30"
echo 6 > "$FAKE/silent"
began=$(date +%s)
pass
check "a failure's time is when it failed, not its log's last line" \
  test "$(stat -c %Y "$ROOT/renders/call-worker/2026-10-30.failed.log")" -ge $(( began + 6 ))
touch -d '1 second ago' "$ROOT/renders/call-worker/2026-10-30.failed.log"
pass
check "so a failure is not tried again within RETRY_AFTER of it" test "$(runs_of 2026-10-30)" -eq 1
RETRY_AFTER=0

# A template's preview (SFEED12, paulgsc/some-ui#2757): the owner's request
# file_host wrote is rendered with the template its id names, moved whole
# into renders/preview without its cache, and a request of another shape is
# never read.
fresh preview
mkdir -p "$ROOT/previews"
ID=conference-call-20261108T074500Z
echo '{}' > "$ROOT/previews/$ID.json"
echo '{}' > "$ROOT/previews/not-a-template-20261108T074500Z.json"
run_job preview > "$SCRATCH/pass.out" 2>&1
check "a preview is recorded with its template, into its own work folder" \
  test "$(cat "$FAKE/preview-runs")" = "conference-call $ROOT/renders/preview-work/$ID"
check "and kept whole in renders/preview" test -e "$ROOT/renders/preview/$ID/preview.mp4" -a -e "$ROOT/renders/preview/$ID/week.json"
check "without its cache, and its work gone" test ! -e "$ROOT/renders/preview/$ID/cache" -a ! -e "$ROOT/renders/preview-work/$ID"
check "a request of a template there is none of is never read" test "$(wc -l < "$FAKE/preview-runs")" -eq 1
check "its job is over" test ! -e "$ROOT/renders/call-worker/job"
run_job preview > "$SCRATCH/pass.out" 2>&1
check "a ready preview is not made again" test "$(wc -l < "$FAKE/preview-runs")" -eq 1
check "its video's time is when it was moved into place" test "$(( $(date +%s) - $(stat -c %Y "$ROOT/renders/preview/$ID/preview.mp4") ))" -lt 60
echo '{}' > "$ROOT/previews/rust-essay-20261110T050000Z.json"
run_job preview > "$SCRATCH/pass.out" 2>&1
check "the essay's template is previewed too (RR16)" test -e "$ROOT/renders/preview/rust-essay-20261110T050000Z/preview.mp4"

# A preview that fails stays failed, RETRY_AFTER or not: the owner asks for
# another, under a new id.
fresh preview-failed
mkdir -p "$ROOT/previews"
ID=engagement-report-20261108T074500Z
echo '{}' > "$ROOT/previews/$ID.json"
touch "$FAKE/no-sample"
run_job preview > "$SCRATCH/pass.out" 2>&1
check "a failed preview's output is its failed.log" grep -q "has no sample fill yet" "$ROOT/renders/preview-worker/$ID.failed.log"
check "and it leaves no folder in renders/preview" test ! -e "$ROOT/renders/preview/$ID"
run_job preview > "$SCRATCH/pass.out" 2>&1
check "a failed preview is never tried again" test "$(wc -l < "$FAKE/preview-runs")" -eq 1

# A Rust Rounds essay (RR16): each week file_host gave with its essay.json is
# recorded from it and its takes, kept whole in renders/rust-essay without
# its cache; a folder of another shape, or without its essay, is never read.
fresh essay
mkdir -p "$ROOT/essays/2026-w46/takes" "$ROOT/essays/2026-w47" "$ROOT/essays/not-a-week"
echo '{}' > "$ROOT/essays/2026-w46/essay.json"
echo '{}' > "$ROOT/essays/not-a-week/essay.json"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an essay is recorded from its file and its takes, into its job's work folder" \
  test "$(cat "$FAKE/essay-runs")" = "$ROOT/essays/2026-w46/essay.json $ROOT/essays/2026-w46/takes $ROOT/renders/rust-essay-work"
check "and kept whole in renders/rust-essay" test -e "$ROOT/renders/rust-essay/2026-w46/essay.mp4" -a -e "$ROOT/renders/rust-essay/2026-w46/essay.json"
check "without its cache, and its work gone" test ! -e "$ROOT/renders/rust-essay/2026-w46/cache" -a ! -e "$ROOT/renders/rust-essay-work/2026-w46"
check "with the speaker and the caps every job has" grep -qx -- --max-video-mb "$FAKE/args-essay"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a rendered essay is not made again, and no other folder is read" test "$(wc -l < "$FAKE/essay-runs")" -eq 1

# An essay's week (RR31, #1049): file_host gives week.json beside the essay,
# and the recorder is handed it as --week-file when it is there, and only
# then.
fresh essay-week
mkdir -p "$ROOT/essays/2026-w47/takes" "$ROOT/essays/2026-w48/takes"
echo '{}' > "$ROOT/essays/2026-w47/essay.json"
echo '{}' > "$ROOT/essays/2026-w47/week.json"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an essay's recorder is handed the week beside it" \
  test "$(sed -n 1p "$FAKE/essay-weeks")" = "$ROOT/essays/2026-w47/week.json"
check "and renders it" test -e "$ROOT/renders/rust-essay/2026-w47/essay.mp4"
echo '{}' > "$ROOT/essays/2026-w48/essay.json"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an essay given no week is recorded without one" test "$(sed -n 2p "$FAKE/essay-weeks")" = -
check "and renders it" test -e "$ROOT/renders/rust-essay/2026-w48/essay.mp4"

# An essay corrected while it renders (C72): what was made of the old
# revision is never kept, and it runs again over the new one.
fresh essay-corrected
mkdir -p "$ROOT/essays/2026-w46/takes"
echo '{"r":1}' > "$ROOT/essays/2026-w46/essay.json"
echo 1 > "$ROOT/essays/2026-w46/revision"
# The fake recorder's first run finds the correction given meanwhile.
touch "$FAKE/correct-mid-render"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a render of a superseded revision is run again" test "$(wc -l < "$FAKE/essay-runs")" -eq 2
check "and the kept essay is the newer revision's" grep -q '"r":2' "$ROOT/renders/rust-essay/2026-w46/essay.json"
check "and that is said" grep -q "corrected while it rendered" "$SCRATCH/pass.out"

# An essay that fails keeps its output for the owner and is tried again.
fresh essay-failed
mkdir -p "$ROOT/essays/2026-w46/takes"
echo '{}' > "$ROOT/essays/2026-w46/essay.json"
touch "$FAKE/no-take"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a failed essay's output is its failed.log" grep -q "has none for it" "$ROOT/renders/rust-essay-worker/2026-w46.failed.log"
check "and it leaves no folder in renders/rust-essay" test ! -e "$ROOT/renders/rust-essay/2026-w46"
check "and the job is over" test ! -e "$ROOT/renders/call-worker/job"

# A week of mock interview's essay (IW6, #899): the Rust Rounds essay's job,
# by the same recorder, from its own folders into its own; a folder of another shape, or
# without its essay, is never read, and the Rust Rounds essay's job never
# reads it.
fresh interview-essay
mkdir -p "$ROOT/interview-essays/2026-w47/takes" "$ROOT/interview-essays/2026-w48" "$ROOT/interview-essays/not-a-week"
echo '{}' > "$ROOT/interview-essays/2026-w47/essay.json"
echo 1 > "$ROOT/interview-essays/2026-w47/revision"
echo '{}' > "$ROOT/interview-essays/not-a-week/essay.json"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "the Rust Rounds essay's job never reads an interview essay" test ! -e "$FAKE/essay-runs"
run_job interview-essay > "$SCRATCH/pass.out" 2>&1
check "an interview essay is recorded by the essay's recorder from its file and its takes" \
  test "$(cat "$FAKE/essay-runs")" = "$ROOT/interview-essays/2026-w47/essay.json $ROOT/interview-essays/2026-w47/takes $ROOT/renders/interview-essay-work"
check "and kept whole in renders/interview-essay" \
  test -e "$ROOT/renders/interview-essay/2026-w47/essay.mp4" -a -e "$ROOT/renders/interview-essay/2026-w47/essay.json"
check "without its cache, and its work gone" \
  test ! -e "$ROOT/renders/interview-essay/2026-w47/cache" -a ! -e "$ROOT/renders/interview-essay-work/2026-w47"
check "with the speaker and the caps every job has" grep -qx -- --max-video-mb "$FAKE/args-essay"
run_job interview-essay > "$SCRATCH/pass.out" 2>&1
check "a rendered interview essay is not made again, and no other folder is read" test "$(wc -l < "$FAKE/essay-runs")" -eq 1
fresh interview-essay-failed
mkdir -p "$ROOT/interview-essays/2026-w47/takes"
echo '{}' > "$ROOT/interview-essays/2026-w47/essay.json"
touch "$FAKE/no-take"
run_job interview-essay > "$SCRATCH/pass.out" 2>&1
check "a failed interview essay's output is its failed.log" grep -q "has none for it" "$ROOT/renders/interview-essay-worker/2026-w47.failed.log"
check "and it leaves no folder in renders/interview-essay" test ! -e "$ROOT/renders/interview-essay/2026-w47"

# A clip's walk: each folder file_host gave with its sample and app is
# walked by the motion, kept whole in renders/clip-walk; a folder of another
# shape, or naming an app that is not plain, is never walked.
fresh walk
mkdir -p "$ROOT/clip-walks/ledger-wake-after" "$ROOT/clip-walks/bad-app-after" "$ROOT/clip-walks/not-a-side"
for key in ledger-wake-after bad-app-after not-a-side; do echo '{}' > "$ROOT/clip-walks/$key/sample.json"; done
echo suspender-ledger > "$ROOT/clip-walks/ledger-wake-after/app"
echo '../x' > "$ROOT/clip-walks/bad-app-after/app"
echo suspender-ledger > "$ROOT/clip-walks/not-a-side/app"
run_job clip-walk > "$SCRATCH/pass.out" 2>&1
check "a walk is the motion's, over its sample, into its key's work folder" \
  test "$(cat "$FAKE/walk-runs")" = "suspender-ledger $ROOT/clip-walks/ledger-wake-after/sample.json $ROOT/renders/clip-walk-work/ledger-wake-after"
check "and kept whole in renders/clip-walk" test -e "$ROOT/renders/clip-walk/ledger-wake-after/walk.json" -a -e "$ROOT/renders/clip-walk/ledger-wake-after/snips/01.png"
check "a walk naming no plain app fails, unwalked" grep -q "names no app" "$ROOT/renders/clip-walk-worker/bad-app-after.failed.log"
run_job clip-walk > "$SCRATCH/pass.out" 2>&1
check "a walk is not made again, and no other folder is read" test "$(wc -l < "$FAKE/walk-runs")" -eq 1

# A cards essay (CARDS7, #854): each <key>.json file_host gave is recorded
# from its cut list, by its stamp's day, oldest first, not by name; kept
# whole in renders/cards-essay without its cache. A file whose name is not
# a key is never read.
fresh cards
mkdir -p "$ROOT/cards-essays"
for key in nixos-upgrade-2026-11-14 zfs-2026-11-02 NotAKey-2026-11-01 nixos-2026-11; do
  echo "{\"key\":\"$key\"}" > "$ROOT/cards-essays/$key.json"
done
check "essays go by their day, not their name" \
  test "$(INPUT=$ROOT/cards-essays episodes cards-essay | tr '\n' ' ')" = "zfs-2026-11-02 nixos-upgrade-2026-11-14 "
mkdir -p "$SCRATCH/same-day"
for key in zfs-2026-11-14 btrfs-2026-11-14 ext4-2026-11-13; do echo '{}' > "$SCRATCH/same-day/$key.json"; done
check "essays of one day go by their key" \
  test "$(INPUT=$SCRATCH/same-day episodes cards-essay | tr '\n' ' ')" = "ext4-2026-11-13 btrfs-2026-11-14 zfs-2026-11-14 "
run_job cards-essay > "$SCRATCH/cards.out" 2>&1
check "an essay is recorded from its cut list, into its job's work folder, the older day first" \
  test "$(head -n 1 "$FAKE/cards-runs")" = "$ROOT/cards-essays/zfs-2026-11-02.json $ROOT/renders/cards-essay-work"
check "and kept whole in renders/cards-essay" \
  test -e "$ROOT/renders/cards-essay/zfs-2026-11-02/cards.mp4" -a -e "$ROOT/renders/cards-essay/zfs-2026-11-02/cut-list.json" \
  -a -e "$ROOT/renders/cards-essay/zfs-2026-11-02/shot-times.json"
check "without its cache, and its work gone" \
  test ! -e "$ROOT/renders/cards-essay/zfs-2026-11-02/cache" -a ! -e "$ROOT/renders/cards-essay-work/zfs-2026-11-02"
check "its counts go on to the container's log, and no word or file's name of it (some-ui#4472)" \
  bash -c 'grep -qx "scenes 1" "$1" && grep -qx recorded "$1" && grep -qx assembling "$1" && ! grep -q owner "$1"' _ "$SCRATCH/cards.out"
check "with the caps every job has" grep -qx -- --max-video-mb "$FAKE/args-cards"
# Said by home's speaker, as the call is (EXPLAIN6, #878): a spoken cards
# essay's scenes, its chapters' intros included, are Kokoro's, so its
# recorder is handed Kokoro (a silent v1 essay just says nothing).
check "and said by home's Kokoro speaker, as the call is (EXPLAIN6)" \
  test "$(grep -A1 -xF -- --voices "$FAKE/args-cards" | sed -n 2p) $(grep -A1 -xF -- --speaker "$FAKE/args-cards" | sed -n 2p)" \
  = "kokoro http://kokoro:8880"
run_job cards-essay > "$SCRATCH/pass.out" 2>&1
check "both essays are made, once each, and no other file is read" test "$(wc -l < "$FAKE/cards-runs")" -eq 2 \
  -a -e "$ROOT/renders/cards-essay/nixos-upgrade-2026-11-14/cards.mp4"

# RF2 (#1661): an essay the recorder refuses keeps its words for the owner,
# and is held until it changes: with no wait between tries (RETRY_AFTER 0), a
# second pass neither records it nor names it a job, so it never takes the
# lane from what can be made. On home one such essay stood at the head of the
# line for days.
fresh cards-refused
mkdir -p "$ROOT/cards-essays"
echo '{}' > "$ROOT/cards-essays/zfs-2026-11-02.json"
touch "$FAKE/not-cards"
run_job cards-essay > "$SCRATCH/pass.out" 2>&1
check "a refused essay's words are its failed.log" grep -q "not a card" "$ROOT/renders/cards-essay-worker/zfs-2026-11-02.failed.log"
check "and stay out of the container's log, which outlives an owner's own (some-ui#4472)" \
  bash -c 'grep -q "did not render\|was refused" "$1" && ! grep -q "not a card" "$1"' _ "$SCRATCH/pass.out"
check "and it leaves no folder in renders/cards-essay" test ! -e "$ROOT/renders/cards-essay/zfs-2026-11-02"
check "RF2: its refusal is kept as the recorder's" grep -qx "reason=recorder" "$ROOT/renders/cards-essay-worker/zfs-2026-11-02.refused"
seq_before=$(cat "$ROOT/renders/call-worker/job-seq")
run_job cards-essay > "$SCRATCH/pass.out" 2>&1
check "RF2: it is not recorded again while it is the same essay" test "$(wc -l < "$FAKE/cards-runs")" -eq 1
check "RF2: nor named a job the lane would hold for it" test "$(cat "$ROOT/renders/call-worker/job-seq")" = "$seq_before"
rm "$FAKE/not-cards"
sleep 0.01
echo '{"fixed":true}' > "$ROOT/cards-essays/zfs-2026-11-02.json"
run_job cards-essay > "$SCRATCH/pass.out" 2>&1
check "RF2: once it is fixed it renders, and its failed.log and refusal go" \
  test ! -e "$ROOT/renders/cards-essay-worker/zfs-2026-11-02.refused" -a \
  -e "$ROOT/renders/cards-essay/zfs-2026-11-02/cards.mp4" -a ! -e "$ROOT/renders/cards-essay-worker/zfs-2026-11-02.failed.log"

# What a cards essay names that only home holds (WALK7, #1052; SNIPS4):
# file_host gives each kind in <key>.<kind>/ beside the essay (takes, snips,
# clips, pages, walks), and the recorder is handed each folder as --<kind> when it is
# there, and only then; no folder is read as an essay of its own, and what
# the essay is made from includes each.
fresh cards-takes
mkdir -p "$ROOT/cards-essays/zfs-2026-11-02.takes" "$ROOT/cards-essays/zfs-2026-11-02.snips" "$ROOT/cards-essays/zfs-2026-11-02.pages" \
  "$ROOT/cards-essays/zfs-2026-11-02.walks"
echo '{}' > "$ROOT/cards-essays/zfs-2026-11-02.json"
echo '{}' > "$ROOT/cards-essays/ext4-2026-11-03.json"
check "a media folder is no essay of its own" \
  test "$(INPUT=$ROOT/cards-essays episodes cards-essay | tr '\n' ' ')" = "zfs-2026-11-02 ext4-2026-11-03 "
use_job cards-essay
check "what an essay is made from names each kind's folder" \
  test "$(inputs_of cards-essay zfs-2026-11-02 | tr '\n' ' ')" = "$ROOT/cards-essays/zfs-2026-11-02.json $ROOT/cards-essays/zfs-2026-11-02.takes $ROOT/cards-essays/zfs-2026-11-02.snips $ROOT/cards-essays/zfs-2026-11-02.clips $ROOT/cards-essays/zfs-2026-11-02.pages $ROOT/cards-essays/zfs-2026-11-02.walks "
run_job cards-essay > "$SCRATCH/pass.out" 2>&1
run_job cards-essay > "$SCRATCH/pass.out" 2>&1
check "an essay given its takes, snips, pages and walks is handed each, and no clips" \
  test "$(sed -n 1p "$FAKE/cards-takes")" = "$ROOT/cards-essays/zfs-2026-11-02.takes $ROOT/cards-essays/zfs-2026-11-02.snips - $ROOT/cards-essays/zfs-2026-11-02.pages $ROOT/cards-essays/zfs-2026-11-02.walks"
check "an essay given none is handed none" test "$(sed -n 2p "$FAKE/cards-takes")" = "- - - - -"
check "and both render" \
  test -e "$ROOT/renders/cards-essay/zfs-2026-11-02/cards.mp4" -a -e "$ROOT/renders/cards-essay/ext4-2026-11-03/cards.mp4"

# A week's engagement report (ENG12, #821): each <week>.json file_host gave
# is recorded from home's counts, oldest week first; kept whole in
# renders/report without its cache. A file whose name is not a week is never
# read.
fresh report
mkdir -p "$ROOT/report-weeks"
for key in 2026-W46 2026-W45 2026-w47 notes; do
  echo "{\"week\":\"$key\"}" > "$ROOT/report-weeks/$key.json"
done
check "reports go by their week, oldest first, and only a week is read" \
  test "$(INPUT=$ROOT/report-weeks episodes report | tr '\n' ' ')" = "2026-W45 2026-W46 "
run_job report > "$SCRATCH/pass.out" 2>&1
check "a report is recorded from home's counts, into its job's work folder, the older week first" \
  test "$(head -n 1 "$FAKE/report-runs")" = "$ROOT/report-weeks/2026-W45.json $ROOT/renders/report-work"
check "and kept whole in renders/report" \
  test -e "$ROOT/renders/report/2026-W45/report.mp4" -a -e "$ROOT/renders/report/2026-W45/report.json"
check "without its cache, and its work gone" \
  test ! -e "$ROOT/renders/report/2026-W45/cache" -a ! -e "$ROOT/renders/report-work/2026-W45"
check "with the caps every job has" grep -qx -- --max-video-mb "$FAKE/args-report"
check "and said by home's Kokoro speaker, as the call is" \
  test "$(grep -A1 -xF -- --voices "$FAKE/args-report" | sed -n 2p) $(grep -A1 -xF -- --speaker "$FAKE/args-report" | sed -n 2p)" \
  = "kokoro http://kokoro:8880"
run_job report > "$SCRATCH/pass.out" 2>&1
check "both weeks are made, once each, and no other file is read" test "$(wc -l < "$FAKE/report-runs")" -eq 2 \
  -a -e "$ROOT/renders/report/2026-W46/report.mp4"
# A week the owner let go leaves the input (file_host's let go), and is
# never made again.
rm "$ROOT/report-weeks/2026-W45.json" && rm -r "$ROOT/renders/report/2026-W45"
run_job report > "$SCRATCH/pass.out" 2>&1
check "a week let go is never made again" test "$(wc -l < "$FAKE/report-runs")" -eq 2 -a ! -e "$ROOT/renders/report/2026-W45"

# A week the recorder refuses keeps its words for the owner and is tried
# again, as any episode.
fresh report-refused
mkdir -p "$ROOT/report-weeks"
echo '{}' > "$ROOT/report-weeks/2026-W46.json"
touch "$FAKE/under-way"
run_job report > "$SCRATCH/pass.out" 2>&1
check "a refused report's words are its failed.log" grep -q "still under way" "$ROOT/renders/report-worker/2026-W46.failed.log"
check "and it leaves no folder in renders/report" test ! -e "$ROOT/renders/report/2026-W46"
rm "$FAKE/under-way"
run_job report > "$SCRATCH/pass.out" 2>&1
check "and once it can be made it renders, and its failed.log goes" \
  test -e "$ROOT/renders/report/2026-W46/report.mp4" -a ! -e "$ROOT/renders/report-worker/2026-W46.failed.log"

# A preview a restart left runs first, as any job does.
fresh preview-left
mkdir -p "$ROOT/previews" "$ROOT/renders/call-worker"
ID=conference-call-20261108T080000Z
echo '{}' > "$ROOT/previews/$ID.json"
echo 77 > "$ROOT/renders/call-worker/job"
printf 'id=77\nkind=preview\nkey=%s\nsince=1\nstate=rendering\nstate_since=1\nyields=0\nran=0' "$ID" > "$ROOT/renders/call-worker/job.state"
resume_left > "$SCRATCH/pass.out" 2>&1
check "a preview a restart left is resumed" test -e "$ROOT/renders/preview/$ID/preview.mp4"

# A cards essay a restart left runs first, as any job does (CARDS7).
fresh cards-left
mkdir -p "$ROOT/cards-essays" "$ROOT/renders/call-worker"
echo '{}' > "$ROOT/cards-essays/zfs-2026-11-02.json"
echo 78 > "$ROOT/renders/call-worker/job"
printf 'id=78\nkind=cards-essay\nkey=zfs-2026-11-02\nsince=1\nstate=rendering\nstate_since=1\nyields=0\nran=0' > "$ROOT/renders/call-worker/job.state"
resume_left > "$SCRATCH/pass.out" 2>&1
check "a cards essay a restart left is resumed" test -e "$ROOT/renders/cards-essay/zfs-2026-11-02/cards.mp4"

# What every recorder is handed (CW5, paulgsc/some-ui#2659): the render
# policy's caps, the pinned stage, and home's Kokoro speaker. Read from what
# the fake recorders were given, written out, not from the script's variables,
# so a cap changed without the ledger moving fails here.
HANDED=(--dist /opt/stage --voices kokoro --speaker http://kokoro:8880 --brand /brand
  --max-video-minutes 15 --max-video-mb 500 --cache-mb 2048)
# Whether `args` (one to a line) gives `flag` exactly `value`.
gives() {
  grep -A1 -xF -- "$2" "$1" | sed -n 2p | grep -qxF -- "$3"
}
# Whether `args` (one to a line) has each of HANDED's flags followed by its value.
handed() {
  local i
  for (( i = 0; i < ${#HANDED[@]}; i += 2 )); do
    grep -A1 -xF -- "${HANDED[i]}" "$1" | sed -n 2p | grep -qxF -- "${HANDED[i + 1]}" || return 1
  done
}
fresh handed 2026-10-30
mkdir -p "$ROOT/previews"
echo '{}' > "$ROOT/previews/conference-call-20261108T090000Z.json"
pass
run_job preview > "$SCRATCH/pass.out" 2>&1
mkdir -p "$ROOT/cards-essays"
echo '{}' > "$ROOT/cards-essays/zfs-2026-11-02.json"
run_job cards-essay > "$SCRATCH/pass.out" 2>&1
check "the call's recorder is handed the policy's caps, the pinned stage and home's speaker" handed "$FAKE/args-call"
check "and a preview's recorder the same" handed "$FAKE/args-preview"
check "a cards essay's recorder is handed 60 minutes (some-ui#4472)" gives "$FAKE/args-cards" --max-video-minutes 60

# Each job's own length cap (#927, C780): an essay, Rust Rounds, mock
# interview or cards, may run ESSAY_MAX_VIDEO_MINUTES, 60; every other job keeps
# MAX_VIDEO_MINUTES, 15. Read from what the recorders were given.
fresh caps
mkdir -p "$ROOT/essays/2026-w46/takes" "$ROOT/interview-essays/2026-w47/takes"
echo '{}' > "$ROOT/essays/2026-w46/essay.json"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a Rust Rounds essay's recorder is handed 60 minutes" gives "$FAKE/args-essay" --max-video-minutes 60
# Every other flag as every job's (HANDED, above), the length at 60.
ESSAY_HANDED=(--dist /opt/stage --voices kokoro --speaker http://kokoro:8880 --brand /brand
  --max-video-minutes 60 --max-video-mb 500 --cache-mb 2048)
essay_handed() {
  local -a HANDED=("${ESSAY_HANDED[@]}")
  handed "$1"
}
check "and the rest of the policy's caps, the stage and the speaker as every job" essay_handed "$FAKE/args-essay"
echo '{}' > "$ROOT/interview-essays/2026-w47/essay.json"
rm -f "$FAKE/args-essay" # so the check reads the interview run's own
run_job interview-essay > "$SCRATCH/pass.out" 2>&1
check "and a mock interview's essay the same 60 (C780)" gives "$FAKE/args-essay" --max-video-minutes 60

# A Rust Rounds essay of 24.4 minutes, week 46's (#927): refused at a cap of
# 15, made once the cap is raised (30 here, a test value; the shipped cap is
# 60, C780).
fresh essay-cap
mkdir -p "$ROOT/essays/2026-w46/takes"
echo '{}' > "$ROOT/essays/2026-w46/essay.json"
echo 244 > "$FAKE/minutes-2026-w46"
ESSAY_MAX_VIDEO_MINUTES=15
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an essay past its job's length is refused in the recorder's words" \
  grep -qF "the video would run 24.4 min, past the policy's 15.0 min" "$ROOT/renders/rust-essay-worker/2026-w46.failed.log"
ESSAY_MAX_VIDEO_MINUTES=30
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "and the same essay is made at 30, with no new one" test -e "$ROOT/renders/rust-essay/2026-w46/essay.mp4"

# RF1: a refusal by the policy is not tried again until what it was refused for
# changes (#928): its input, its cap or the image. Week 46's essay, whose
# words run 24.4 minutes, refused at 15: held on every pass, RETRY_AFTER or
# not, with its reason kept for file_host to read (#929); tried again once the
# image changes, and rendered once the cap is 30, with no new essay.
fresh refused
RETRY_AFTER=0
ESSAY_MAX_VIDEO_MINUTES=15
mkdir -p "$ROOT/essays/2026-w46/takes"
echo '{"r":1}' > "$ROOT/essays/2026-w46/essay.json"
echo 1 > "$ROOT/essays/2026-w46/revision"
echo 244 > "$FAKE/minutes-2026-w46"
essay_runs() {
  wc -l < "$FAKE/essay-runs"
}
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an essay past its length is refused, its failed.log the recorder's words" \
  grep -qF "the video would run 24.4 min, past the policy's 15.0 min" "$ROOT/renders/rust-essay-worker/2026-w46.failed.log"
check "its refusal is kept as a reason, the minutes and the cap, never its words" \
  test "$(grep -v '^held=' "$ROOT/renders/rust-essay-worker/2026-w46.refused")" = "$(printf 'reason=too-long\nminutes=24.4\ncap=15.0')"
check "and it is said so" grep -qF "was refused; it is tried again once what it was refused for changes" "$SCRATCH/pass.out"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
touch -d '2 hours ago' "$ROOT/renders/rust-essay-worker/2026-w46.failed.log"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "it is not tried again while nothing it was refused for changes, RETRY_AFTER or not" test "$(essay_runs)" -eq 1
RENDER_IMAGE=pgathondu/render@sha256:next
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a new image is tried once" test "$(essay_runs)" -eq 2
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "and, refused again, held again" test "$(essay_runs)" -eq 2
KOKORO_IMAGE=pgathondu/kokoro@sha256:next
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a new speaker is tried once too: a take's length is its" test "$(essay_runs)" -eq 3
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "and held again" test "$(essay_runs)" -eq 3
# This worker's own text is what it holds for too: it is mounted, not
# imaged, and `record` decides a video as the image does.
SCRIPT_SUM_WAS=$SCRIPT_SUM # put back where this case ends
SCRIPT_SUM=changed
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a changed worker script is tried once" test "$(essay_runs)" -eq 4
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "and held again" test "$(essay_runs)" -eq 4
# A job a restart left of a refusal held again (the image it was released
# for rolled back) never runs, and is over.
mkdir -p "$ROOT/renders/call-worker"
echo 81 > "$ROOT/renders/call-worker/job"
printf 'id=81\nkind=rust-essay\nkey=2026-w46\nsince=1\nstate=rendering\nstate_since=1\nyields=0\nran=0' > "$ROOT/renders/call-worker/job.state"
resume_left > "$SCRATCH/pass.out" 2>&1
check "a job a restart left of a held refusal is over, not run" \
  test "$(essay_runs)" -eq 4 -a ! -e "$ROOT/renders/call-worker/job" -a ! -e "$ROOT/renders/call-worker/job.state"
ESSAY_MAX_VIDEO_MINUTES=30
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "once the cap is 30 the same essay renders, with no new one" \
  test "$(essay_runs)" -eq 5 -a -e "$ROOT/renders/rust-essay/2026-w46/essay.mp4"
check "and its failed.log and its refusal are gone" \
  test ! -e "$ROOT/renders/rust-essay-worker/2026-w46.failed.log" -a ! -e "$ROOT/renders/rust-essay-worker/2026-w46.refused"
# A new revision of a held essay is tried at once.
mkdir -p "$ROOT/essays/2026-w47/takes"
echo '{"r":1}' > "$ROOT/essays/2026-w47/essay.json"
echo 1 > "$ROOT/essays/2026-w47/revision"
echo 400 > "$FAKE/minutes-2026-w47"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an essay of 40 minutes is held at 30" test "$(essay_runs)" -eq 6
echo 290 > "$FAKE/minutes-2026-w47"
sleep 0.01
echo '{"r":2}' > "$ROOT/essays/2026-w47/.essay.json" && mv "$ROOT/essays/2026-w47/.essay.json" "$ROOT/essays/2026-w47/essay.json"
echo 2 > "$ROOT/essays/2026-w47/revision"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "and its newer revision is tried at once, and renders" \
  test "$(essay_runs)" -eq 7 -a -e "$ROOT/renders/rust-essay/2026-w47/essay.mp4"
# Any other failure keeps RETRY_AFTER, and keeps no refusal.
RETRY_AFTER=3600
mkdir -p "$ROOT/essays/2026-w48/takes"
echo '{}' > "$ROOT/essays/2026-w48/essay.json"
touch "$FAKE/no-take"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a failure that is not the policy's keeps no refusal" test ! -e "$ROOT/renders/rust-essay-worker/2026-w48.refused"
check "and is said to be tried again in an hour" grep -qF "the rust-essay of 2026-w48 did not render; it is tried again in an hour" "$SCRATCH/pass.out"
rm -f "$FAKE/no-take"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "and is not tried again within RETRY_AFTER" test ! -e "$ROOT/renders/rust-essay/2026-w48/essay.mp4"
RETRY_AFTER=0
# A test value, not the shipped 60: refused-brand below refuses a 40-minute
# essay at 30.
ESSAY_MAX_VIDEO_MINUTES=30
RENDER_IMAGE=
KOKORO_IMAGE=
SCRIPT_SUM=$SCRIPT_SUM_WAS

# RF1, what a refusal is and holds for, attempt by attempt (#928).
# - The brand files are what it holds for too: a new one is tried once.
fresh refused-brand
RETRY_AFTER=0
BRAND_DIR=$SCRATCH/brand
mkdir -p "$BRAND_DIR" "$ROOT/essays/2026-w46/takes"
echo '{}' > "$ROOT/essays/2026-w46/essay.json"
echo 400 > "$FAKE/minutes-2026-w46"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a refused essay is held while the brand files are as they were" test "$(wc -l < "$FAKE/essay-runs")" -eq 1
echo bed > "$BRAND_DIR/bed.ogg"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "and tried once a brand file changes" test "$(wc -l < "$FAKE/essay-runs")" -eq 2
BRAND_DIR=/brand
# - What it holds for is the last attempt's: one corrected while it rendered
#   runs again over the newer revision, and that run's refusal is held, not
#   tried again on the next pass.
fresh refused-corrected
mkdir -p "$ROOT/essays/2026-w46/takes"
echo '{"r":1}' > "$ROOT/essays/2026-w46/essay.json"
echo 1 > "$ROOT/essays/2026-w46/revision"
echo 400 > "$FAKE/minutes-2026-w46"
touch "$FAKE/correct-mid-render"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an essay corrected while it rendered runs again over the newer one, refused" \
  test "$(wc -l < "$FAKE/essay-runs")" -eq 2 -a -e "$ROOT/renders/rust-essay-worker/2026-w46.refused"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "and that refusal holds for the newer revision: not tried on the next pass" test "$(wc -l < "$FAKE/essay-runs")" -eq 2
# - A refusal is the last attempt's alone: an earlier attempt of the job
#   refused, then corrected, and the run over the newer revision failing of
#   something else, keeps the hourly retry, with no refusal.
fresh refused-then-other
mkdir -p "$ROOT/essays/2026-w46/takes"
echo '{"r":1}' > "$ROOT/essays/2026-w46/essay.json"
echo 1 > "$ROOT/essays/2026-w46/revision"
touch "$FAKE/correct-mid-render" "$FAKE/refuse-once" "$FAKE/no-take"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an attempt refused, then a run of the newer revision failing of another thing, keeps no refusal" \
  test "$(wc -l < "$FAKE/essay-runs")" -eq 2 -a ! -e "$ROOT/renders/rust-essay-worker/2026-w46.refused"
check "and is tried again in an hour" grep -qF "the rust-essay of 2026-w46 did not render; it is tried again in an hour" "$SCRATCH/pass.out"
rm -f "$FAKE/no-take"
# - A week of the call frozen at the revision its parts were made from
#   (`promote`) is not made from a newer one file_host gives: that is no
#   input a refusal holds for.
fresh frozen-next 2026-11-06
use_job call
echo '{"r":2}' > "$ROOT/weeks/2026-11-06.next"
check "a week with no part made is made from its newer revision" grep -qx "$ROOT/weeks/2026-11-06.next" <(inputs_of call 2026-11-06-p2)
mkdir -p "$ROOT/renders/call/2026-11-06" && echo video > "$ROOT/renders/call/2026-11-06/call.mp4"
check "a week a part of which is made is not" bash -c '! grep -qx "$1" "$2"' _ "$ROOT/weeks/2026-11-06.next" <(inputs_of call 2026-11-06-p2)

# RF1 widened (#975): scenes that don't fit the frame are the policy's
# refusal too, for every job that records stills (the call, a Rust Rounds
# essay, a mock interview's essay, a week's engagement report). Each is refused, its scenes
# kept, held past RETRY_AFTER, and tried again once its input changes.
fresh overflow 2026-10-30
RETRY_AFTER=0
printf 'dive-2\nbeside-2\ndive-3\n' > "$FAKE/overflow"
mkdir -p "$ROOT/essays/2026-w46/takes" "$ROOT/interview-essays/2026-w47/takes"
echo '{}' > "$ROOT/essays/2026-w46/essay.json"
echo '{}' > "$ROOT/interview-essays/2026-w47/essay.json"
mkdir -p "$ROOT/report-weeks"
echo '{}' > "$ROOT/report-weeks/2026-W46.json"
# job, key, its runs so far
overflow_runs() {
  case $1 in
    call) runs_of "$2" ;;
    rust-essay) grep -c "/essays/$2/" "$FAKE/essay-runs" ;;
    interview-essay) grep -c "/interview-essays/$2/" "$FAKE/essay-runs" ;;
    report) grep -c "/report-weeks/$2.json " "$FAKE/report-runs" ;;
  esac
}
for job_key in call:2026-10-30 rust-essay:2026-w46 interview-essay:2026-w47 report:2026-W46; do
  job=${job_key%%:*} key=${job_key#*:}
  run_job "$job" > "$SCRATCH/pass.out" 2>&1
  use_job "$job"
  check "the $job of $key, its scenes past the frame, is refused in the recorder's words" \
    grep -qF "These scenes don't fit the frame" "$STATUS/$key.failed.log"
  check "and its refusal names its scenes, never its words" \
    test "$(grep -v '^held=' "$STATUS/$key.refused")" = "$(printf 'reason=overflow\nscenes=dive-2,beside-2,dive-3\ncount=3')"
  touch -d '2 hours ago' "$STATUS/$key.failed.log"
  run_job "$job" > "$SCRATCH/pass.out" 2>&1
  check "and it is held past RETRY_AFTER, not recorded again" test "$(overflow_runs "$job" "$key")" -eq 1
done
# Its input changed: tried at once, and made once its scenes fit.
rm -f "$FAKE/overflow"
sleep 0.01
echo '{"r":2}' > "$ROOT/essays/2026-w46/.essay.json" && mv "$ROOT/essays/2026-w46/.essay.json" "$ROOT/essays/2026-w46/essay.json"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a corrected essay is tried at once, and renders" \
  test "$(overflow_runs rust-essay 2026-w46)" -eq 2 -a -e "$ROOT/renders/rust-essay/2026-w46/essay.mp4" -a ! -e "$ROOT/renders/rust-essay-worker/2026-w46.refused"
# The recorder's names for its scenes (some-ui#3455), after its ids: kept
# as name.<id>= for the ids kept, and none for a scene it named none of or
# one not among them.
fresh overflow-named
mkdir -p "$ROOT/essays/2026-w50/takes"
echo '{}' > "$ROOT/essays/2026-w50/essay.json"
printf 'dive-2\nbeside-2\nscene dive-2 is named: How a round opens, scene 3\nscene other-9 is named: Not one of them\n' > "$FAKE/overflow"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a refusal keeps the recorder's name for each scene it named, and only those" \
  test "$(grep -v '^held=' "$ROOT/renders/rust-essay-worker/2026-w50.refused")" = "$(printf 'reason=overflow\nscenes=dive-2,beside-2\ncount=2\nname.dive-2=How a round opens, scene 3')"
rm -f "$FAKE/overflow"
# At most REFUSED_SCENES are named, with how many there were; an id of
# another shape is not one, and a refusal naming none keeps the hourly retry.
fresh overflow-many
mkdir -p "$ROOT/essays/2026-w48/takes" "$ROOT/essays/2026-w49/takes"
echo '{}' > "$ROOT/essays/2026-w48/essay.json"
seq -f 'scene-%g' 1 14 > "$FAKE/overflow"
# As if what threw it said its own words first.
printf 'Error: ' > "$FAKE/overflow-prefix"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an essay of 14 scenes past the frame names its first 12, and that there were 14, whatever comes before its line" \
  test "$(grep -v '^held=' "$ROOT/renders/rust-essay-worker/2026-w48.refused")" = "$(printf 'reason=overflow\nscenes=%s\ncount=14' "$(seq -f 'scene-%g' 1 12 | paste -sd,)")"
echo '{}' > "$ROOT/essays/2026-w49/essay.json"
echo 'a scene, of words' > "$FAKE/overflow"
RETRY_AFTER=3600
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "a refusal naming no scene of an id's shape keeps no refusal, and the hourly retry" \
  bash -c 'test -e "$1.failed.log" -a ! -e "$1.refused"' _ "$ROOT/renders/rust-essay-worker/2026-w49"
RETRY_AFTER=0
# Every scene named: only the 12 ids kept keep their names, so the board
# names the scenes it lists and the phone (some-ui#3449) counts the rest.
fresh overflow-many-named
mkdir -p "$ROOT/essays/2026-w51/takes"
echo '{}' > "$ROOT/essays/2026-w51/essay.json"
{ seq -f 'scene-%g' 1 14; seq 1 14 | sed 's/.*/scene scene-& is named: Chapter, &/'; } > "$FAKE/overflow"
run_job rust-essay > "$SCRATCH/pass.out" 2>&1
check "an essay of 14 named scenes keeps the names of its first 12 only" \
  test "$(grep '^name\.' "$ROOT/renders/rust-essay-worker/2026-w51.refused")" = "$(seq 1 12 | sed 's/.*/name.scene-&=Chapter, &/')"
rm -f "$FAKE/overflow"

# A video past MAX_VIDEO_MB (#752; PV2, CW5): the recorder refuses it once
# made and removes it, and the worker takes that as a refusal by the policy
# (RF1, #928). A week keeps no folder and is held until what it was refused
# for changes, not tried again on RETRY_AFTER's clock; a preview keeps none
# and is never tried again.
fresh too-large 2026-10-30
RETRY_AFTER=3600
touch "$FAKE/too-large"
pass
check "a video past MAX_VIDEO_MB fails its week's attempt, with the cap named" \
  grep -qF "the video is 512 MB, past the policy's 500 MB" "$ROOT/renders/call-worker/2026-10-30.failed.log"
check "and leaves no folder in renders/call" test ! -e "$ROOT/renders/call/2026-10-30"
check "nor the video it refused" test ! -e "$ROOT/renders/call-work/2026-10-30/call.mp4"
pass
check "and is not tried again within RETRY_AFTER" test "$(runs_of 2026-10-30)" -eq 1
check "its refusal is kept, the MB and the cap (C501)" \
  test "$(grep -v '^held=' "$ROOT/renders/call-worker/2026-10-30.refused")" = "$(printf 'reason=too-large\nmb=512\ncap=500')"
touch -d '2 hours ago' "$ROOT/renders/call-worker/2026-10-30.failed.log"
pass
check "and, refused by the policy, it is held past RETRY_AFTER until what it was refused for changes" \
  test "$(runs_of 2026-10-30)" -eq 1
echo '{"r":2}' > "$ROOT/weeks/2026-10-30.next"
pass
check "a newer revision of the week is tried at once" test "$(runs_of 2026-10-30)" -eq 2
RETRY_AFTER=0
mkdir -p "$ROOT/previews"
ID=conference-call-20261108T100000Z
echo '{}' > "$ROOT/previews/$ID.json"
run_job preview > "$SCRATCH/pass.out" 2>&1
check "a preview past MAX_VIDEO_MB fails, with the cap named" \
  grep -qF "the video is 512 MB, past the policy's 500 MB" "$ROOT/renders/preview-worker/$ID.failed.log"
check "and keeps its refusal, for the phone to say why" grep -qx 'reason=too-large' "$ROOT/renders/preview-worker/$ID.refused"
check "and leaves no folder in renders/preview" test ! -e "$ROOT/renders/preview/$ID"
run_job preview > "$SCRATCH/pass.out" 2>&1
check "and is never tried again" test "$(wc -l < "$FAKE/preview-runs")" -eq 1
# file_host prunes it, its request first (`previews::remove`).
rm "$ROOT/previews/$ID.json" "$ROOT/renders/preview-worker/$ID.failed.log"
run_job preview > "$SCRATCH/pass.out" 2>&1
check "and its refusal goes once file_host prunes its failed.log" test ! -e "$ROOT/renders/preview-worker/$ID.refused"

# A week that is a series of parts (paulgsc/some-ui#2918): its first job asks
# `render call-parts` how many, once, and keeps the answer where file_host
# reads it; each part is then its own job, keyed (week, part), recorded with
# --part k into its own folder in renders/call, failed, retried and resumed
# from its own work on its own; a part let go is never rendered again; and
# a week of one part records exactly as before, with no --part.
fresh series 2026-11-06
echo 3 > "$FAKE/parts-2026-11-06"
# Work a worker from before parts left, flat, for the week: no part's.
mkdir -p "$ROOT/renders/call-work/2026-11-06/steps" && echo said > "$ROOT/renders/call-work/2026-11-06/steps/said"
pass
check "a series' first pass asks how many parts, once, and keeps it" \
  test "$(cat "$ROOT/renders/call/2026-11-06.parts")" = 3 -a "$(grep -cx 2026-11-06 "$FAKE/parts-runs")" -eq 1
check "and records part 1 with --part 1 into the week's own folder" \
  test "$(cat "$ROOT/renders/call/2026-11-06/call.mp4" 2> /dev/null)" = "video of 2026-11-06"
check "its arguments name the part" grep -qx -- --part "$FAKE/args-call"
check "its later parts wait for their own jobs" test ! -e "$ROOT/renders/call/2026-11-06-p2"
touch "$FAKE/fail-2026-11-06-p2"
pass
check "a part that fails fails alone" test -e "$ROOT/renders/call-worker/2026-11-06-p2.failed.log"
check "and keeps its own work in its week's folder" test -e "$ROOT/renders/call-work/2026-11-06/part-2/steps/said"
check "while the next part renders into its own folder" \
  test "$(cat "$ROOT/renders/call/2026-11-06-p3/call.mp4" 2> /dev/null)" = "video of 2026-11-06-p3"
check "and the parts are never asked for again" test "$(grep -cx 2026-11-06 "$FAKE/parts-runs")" -eq 1
check "and no part's work is moved with another's" test ! -e "$ROOT/renders/call-work/2026-11-06/part-3"
rm -f "$FAKE/fail-2026-11-06-p2"
pass
check "the failed part resumes from its own kept steps" grep -q "reused step said" "$SCRATCH/pass.out"
check "and renders, its failed.log gone" \
  test -e "$ROOT/renders/call/2026-11-06-p2/call.mp4" -a ! -e "$ROOT/renders/call-worker/2026-11-06-p2.failed.log"
check "the week's work is gone once every part is made" test ! -e "$ROOT/renders/call-work/2026-11-06"
check "the job is gone once the parts are made" test ! -e "$ROOT/renders/call-worker/job"
runs=$(wc -l < "$FAKE/runs")
pass
check "a pass over a series made whole records nothing" test "$(wc -l < "$FAKE/runs")" -eq "$runs"

fresh series-let-go 2026-11-06
echo 2 > "$FAKE/parts-2026-11-06"
pass
touch "$ROOT/weeks/2026-11-06-p2.let-go"
pass
check "a part let go is never rendered" test ! -e "$ROOT/renders/call/2026-11-06-p2"
check "nor tried" test "$(runs_of 2026-11-06-p2)" -eq 0
seq_before=$(cat "$ROOT/renders/call-worker/job-seq")
pass
check "nor named a job the lane would see" \
  test "$(cat "$ROOT/renders/call-worker/job-seq")" = "$seq_before" -a ! -e "$ROOT/renders/call-worker/job"

fresh series-refused 2026-11-06
touch "$FAKE/parts-refuse"
pass
check "a week call-parts refuses fails as its recorder's refusal does, with its words" \
  grep -qF "can't make a call:" "$ROOT/renders/call-worker/2026-11-06.failed.log"
check "and keeps no count of parts, so the next attempt asks again" test ! -e "$ROOT/renders/call/2026-11-06.parts"
check "and records nothing" test "$(runs_of 2026-11-06)" -eq 0
asked=$(wc -l < "$FAKE/parts-runs")
pass
check "RF2: and is not asked again while it is the same week" test "$(wc -l < "$FAKE/parts-runs")" -eq "$asked"

# RF2: the recorders' own words for an input they do not take (some-ui, the
# files REFUSED_INPUT names; copied from them, not from it), and nothing
# that only quotes them, is a refusal of the input.
for words in "/cards-essays/zfs-2026-11-02.json isn't a cards essay:" "/weeks/2026-11-06.json isn't a week of the call:" \
  "/essays/2026-w46/essay.json isn't a Rust Rounds essay:" "/interview-essays/2026-w47/essay.json isn't an interview essay:" \
  "/report-weeks/2026-W46.json isn't home's weeks:" "The report of 2026-W46 can't be drawn:" \
  "/conversation-renders/a.t.v1.podcast.json isn't a stage home handed the job" "/conversation-renders/a.t.v1.podcast.json holds no conversation home keeps:" \
  "/conversation-renders/a.t.v1.podcast.json: the conversation has no topic" "the conversation has no version 2" \
  "it is handed for cards-essay, and its topic names call" "the sample: week is required" "there is no walk of clocks; there are: ledger, topik" \
  "/essays/2026-w46/essay.json is no essay: its schema is neither some-ui.rust-essay/1 nor some-ui.interview-essay/1" \
  "/weeks/2026-11-06.json can't make a call:" "The stage's week can't make a call:" \
  "The stage's essay can't make a video:" "The stage's report can't make a video:"; do
  printf 'recording\n%s\nP5: a problem\nthe recorder exited 1\n' "$words" > "$SCRATCH/words.log"
  check "RF2: refused: $words" test "$(refusal "$SCRATCH/words.log" ab12 0)" = "$(printf 'reason=recorder\nheld=ab12')"
done
printf 'P5: it says "/a.json isn'"'"'t a cards essay:"\n/a.json isn'"'"'t a PNG\nthe page timed out\n' > "$SCRATCH/words.log"
check "words that quote one, or another failure, are no refusal" bash -c '! "$@"' _ grep -qE "$REFUSED_INPUT" "$SCRATCH/words.log"

# A newer revision file_host gave of a week no part of which is made
# (paulgsc/server#879, C380): the week of 2026-11-06 on home, counted one
# part at template version 4. The worker takes it in at the start of the
# week's job, drops the count and the work, asks the parts of it, and
# records the series from it; it records the revision it took.
fresh series-revised 2026-11-06
mkdir -p "$ROOT/renders/call" "$ROOT/renders/call-work/2026-11-06/steps"
echo 1 > "$ROOT/renders/call/2026-11-06.parts"
echo said > "$ROOT/renders/call-work/2026-11-06/steps/said"
echo '{"template":5}' > "$ROOT/weeks/2026-11-06.next"
echo 3 > "$FAKE/parts-2026-11-06"
pass
check "a newer revision of a week with no part made is taken in" \
  cmp -s "$ROOT/weeks/2026-11-06.next" "$ROOT/renders/call/.taken/2026-11-06.json"
check "and its parts asked of it" \
  test "$(cat "$ROOT/renders/call/2026-11-06.parts")" = 3 -a "$(grep -cx 2026-11-06 "$FAKE/parts-runs")" -eq 1
check "and recorded from it, as a series" \
  grep -qx -- "$ROOT/renders/call/.taken/2026-11-06.json" "$FAKE/args-call"
check "and the revision taken recorded" \
  test "$(cat "$ROOT/renders/call/2026-11-06.served")" = "$(sha256sum < "$ROOT/weeks/2026-11-06.next" | cut -d' ' -f1)"
pass
pass
check "it is taken in once" test "$(grep -cx 2026-11-06 "$FAKE/parts-runs")" -eq 1 -a ! -e "$ROOT/renders/call-worker/2026-11-06.frozen.log"
check "and the series is made from it" test -e "$ROOT/renders/call/2026-11-06-p3/call.mp4"

# A newer revision of fewer parts: the parts it no longer has are named no
# job, and a newer revision's old work goes with its count. A week no
# longer given takes what the worker took in of it with it.
fresh series-fewer 2026-11-06
mkdir -p "$ROOT/renders/call" "$ROOT/renders/call-work/2026-11-06/steps"
echo 3 > "$ROOT/renders/call/2026-11-06.parts"
echo said > "$ROOT/renders/call-work/2026-11-06/steps/said"
echo '{"template":5}' > "$ROOT/weeks/2026-11-06.next"
echo 1 > "$FAKE/parts-2026-11-06"
pass
check "a revision of one part is recorded as one, from fresh work" \
  test -e "$ROOT/renders/call/2026-11-06/call.mp4" -a "$(grep -c "reused step said" "$SCRATCH/pass.out")" -eq 0
check "and the parts it no longer has are never tried" \
  test "$(runs_of 2026-11-06-p2)" -eq 0 -a "$(runs_of 2026-11-06-p3)" -eq 0 -a ! -e "$ROOT/renders/call-worker/2026-11-06-p3.failed.log"

# A week that took a revision in and lost its copy is never recorded from
# another file: its next part fails, saying so.
fresh series-copy-lost 2026-11-06
mkdir -p "$ROOT/renders/call/2026-11-06"
echo 2 > "$ROOT/renders/call/2026-11-06.parts"
echo made > "$ROOT/renders/call/2026-11-06/call.mp4"
echo 0000 > "$ROOT/renders/call/2026-11-06.served"
pass
check "a week whose revision taken in is lost records nothing from another file" \
  test "$(runs_of 2026-11-06-p2)" -eq 0 -a ! -e "$ROOT/renders/call/2026-11-06-p2/call.mp4"
check "and says so" grep -q "whose copy is gone" "$ROOT/renders/call-worker/2026-11-06-p2.failed.log"

# A revision whose parts can't be asked: its first part fails, and the later
# parts listed from the old count are never named a job.
fresh series-uncounted 2026-11-06
mkdir -p "$ROOT/renders/call"
echo 3 > "$ROOT/renders/call/2026-11-06.parts"
echo '{"template":9}' > "$ROOT/weeks/2026-11-06.next"
touch "$FAKE/parts-refuse"
pass
check "a revision the parts can't be asked of fails its first part" test -e "$ROOT/renders/call-worker/2026-11-06.failed.log"
check "and names no job for a part of the old count" \
  test ! -e "$ROOT/renders/call-worker/2026-11-06-p2.failed.log" -a ! -e "$ROOT/renders/call-worker/2026-11-06-p3.failed.log"

# A newer revision of a week a part of which is made, or was and was let go:
# never taken in, said once, and the rest of the series recorded from the
# file its made parts were.
for made in video let-go; do
  fresh "series-frozen-$made" 2026-11-06
  mkdir -p "$ROOT/renders/call/2026-11-06"
  echo 3 > "$ROOT/renders/call/2026-11-06.parts"
  # Part 3 fails, so a second pass takes its job, and looks at the
  # revision, again.
  touch "$FAKE/fail-2026-11-06-p3"
  if [ "$made" = video ]; then
    echo made > "$ROOT/renders/call/2026-11-06/call.mp4"
  else
    touch "$ROOT/weeks/2026-11-06.let-go"
  fi
  echo '{"template":5}' > "$ROOT/weeks/2026-11-06.next"
  echo 3 > "$FAKE/parts-2026-11-06"
  pass
  check "a newer revision of a week with a part $made is never taken in" \
    test ! -e "$ROOT/renders/call/.taken/2026-11-06.json" -a "$(cat "$ROOT/renders/call/2026-11-06.parts")" = 3
  pass
  check "and that is said, once, though its waiting part is tried again" \
    test "$(runs_of 2026-11-06-p3)" -eq 2 \
    -a "$(grep -c "stays at the revision its parts were made from" "$ROOT/renders/call-worker/2026-11-06.frozen.log")" -eq 1 \
    -a "$(grep -c "stays at the revision its parts were made from" "$SCRATCH/pass.out")" -eq 0
  check "and its other part recorded from the file it was" \
    test -e "$ROOT/renders/call/2026-11-06-p2/call.mp4" -a -n "$(grep -x -- "$ROOT/weeks/2026-11-06.json" "$FAKE/args-call")"
done

fresh series-of-one 2026-10-30
pass
check "a week of one part records as before, with no --part" \
  test -e "$ROOT/renders/call/2026-10-30/call.mp4" -a -z "$(grep -x -- --part "$FAKE/args-call")"
check "into the week's folder, its work gone" test ! -e "$ROOT/renders/call-work/2026-10-30"

# The worker's own loop retries a failed week on its own clock (CW5): `serve`
# runs unattended, every EVERY seconds, and the week's second attempt starts
# no sooner than RETRY_AFTER after its first one ended, and does start.
# Times are the fake recorder's own stamps, whole seconds as the worker
# counts them, so a slow runner can only make the gap longer.
fresh serve 2026-10-30
EVERY=0.2
RETRY_AFTER=3
touch "$FAKE/fail-2026-10-30"
tried_twice() {
  [ "$(runs_of 2026-10-30)" -ge 2 ]
}
( serve ) > "$SCRATCH/pass.out" 2>&1 &
SERVE=$!
within tried_twice
kill "$SERVE" 2> /dev/null
wait "$SERVE" 2> /dev/null
check "serve tries a failed week again by itself" tried_twice
ended=$(awk '$1 == "end" { print $2; exit }' "$FAKE/times")
again=$(awk '$1 == "start" { n++ } n == 2 { print $2; exit }' "$FAKE/times")
check "no sooner than RETRY_AFTER after its failure" test "$(( again - ended ))" -ge "$RETRY_AFTER"
RETRY_AFTER=0

# The render's image and the speaker are pinned by digest. The render's image
# carries the recorders, the motion and the stage they record, all built at
# one some-ui commit (#718), so the pages the recorders drive are the ones
# they were written for (CW5: "from the pinned stage with each scene said by
# home's Kokoro speaker"); its tag is that whole commit. The pin is home's
# release's (deploy/home/release.json, #788), which compose reads as
# ${IMAGE_RENDER}.
COMPOSE=$HERE/../compose/call-render.yml
RELEASE=$HERE/../../deploy/home/release.json
image=$(grep -oE '"render": \{"image": "[^"]+"' "$RELEASE" | cut -d'"' -f6)
check "the render's image is pinned by its some-ui commit and digest" \
  grep -qE '^pgathondu/render:[0-9a-f]{40}@sha256:[0-9a-f]{64}$' <<< "$image"
check "and compose takes it from the release" \
  grep -qE '^    image: \$\{IMAGE_RENDER:\?' "$COMPOSE"
check "the speaker is built from a base pinned by digest" \
  grep -qE '^FROM [^ ]+@sha256:[0-9a-f]{64}$' "$HERE/../docker/Dockerfile.kokoro"
# Every job waits on the speaker alike (EXPLAIN6, #878): the render
# container, whose loop runs the call's job and the cards essay's, starts
# only once `kokoro` has, so no job is recorded before its speaker is there.
check "the render waits on the speaker, for every job alike" \
  test "$(awk '/^  render:/ { r = 1; next } r && /^  [a-z]/ { r = 0 }
    r && /^    depends_on:/ { d = 1; next } r && d && /^    [a-z]/ { d = 0 }
    r && d' "$COMPOSE" | grep -A1 -xF '      kokoro:' | sed -n 2p | tr -d ' ')" = "condition:service_started"
# 1 is that no line matches; a file that is not there is 2.
grep -qE '^  call-stage:|"call-stage"|--app ' "$COMPOSE" "$RELEASE" "$HERE/render-calls.sh"
check "the stage is the image's own, never a container beside it" test $? -eq 1

# Promise RA1, with renders_again's tests. An asset alone (`renders_again`):
# file_host's ask for a finished episode's
# thumbnail is drawn into the job's own work folder and put beside the video
# whole, by a link that never replaces a file, under the lane as every job;
# the video is never rendered again. Present means done; an ask whose
# episode has no video, or an asset already there, is over; one the
# recorder could not draw is held until its episode's folder (or the image,
# or this worker) changes; a partial a kill left is swept; and a name that is
# not an ask's is never read.
fresh asset
asks=$ROOT/renders/asks episode=$ROOT/renders/cards-essay/zfs-2026-11-02
mkdir -p "$asks" "$episode"
echo video > "$episode/cards.mp4"
echo '{}' > "$episode/cut-list.json"
touch -d '1 hour ago' "$episode/cards.mp4"
video_time=$(stat -c %Y "$episode/cards.mp4")
: > "$asks/thumbnail-cards-essay-zfs-2026-11-02"
asset_runs() { grep -c . "$FAKE/asset-runs" 2> /dev/null || echo 0; }
run_job asset > "$SCRATCH/pass.out" 2>&1
check "an asset is drawn from its episode's folder, into its own work folder" \
  grep -qx "thumbnail cards-essay $episode $ROOT/renders/asset-work/thumbnail-cards-essay-zfs-2026-11-02" "$FAKE/asset-runs"
check "and put beside the video" test "$(cat "$episode/thumbnail.png")" = "thumbnail of zfs-2026-11-02"
check "whole: no partial is left" test ! -e "$episode/.thumbnail.png.partial"
check "the video is not rendered again, nor touched" \
  test ! -e "$FAKE/cards-runs" -a "$(stat -c %Y "$episode/cards.mp4")" = "$video_time"
check "the ask is over" test ! -e "$asks/thumbnail-cards-essay-zfs-2026-11-02"
check "and its work folder goes" test ! -e "$ROOT/renders/asset-work/thumbnail-cards-essay-zfs-2026-11-02"
check "the lane held it as every job: one job at a time" grep -q . "$SCRATCH/saw"
: > "$asks/thumbnail-cards-essay-zfs-2026-11-02"
run_job asset > "$SCRATCH/pass.out" 2>&1
check "asked again once made, nothing is drawn: present means done" test "$(asset_runs)" -eq 1
check "and the ask is over" test ! -e "$asks/thumbnail-cards-essay-zfs-2026-11-02"
# An ask for an episode with no video is over, and draws nothing.
mkdir -p "$ROOT/renders/cards-essay/later-2026-11-09"
: > "$asks/thumbnail-cards-essay-later-2026-11-09"
run_job asset > "$SCRATCH/pass.out" 2>&1
check "an ask before its video draws nothing and is over" \
  test "$(asset_runs)" -eq 1 -a ! -e "$asks/thumbnail-cards-essay-later-2026-11-09"
# A name that is not an ask's is never read nor removed.
for odd in thumbnail-nope-zfs-2026-11-02 .thumbnail-cards-essay-zfs-2026-11-02 thumbnail-cards-essay-zfs--x poster-cards-essay-zfs-2026-11-02; do
  : > "$asks/$odd"
done
run_job asset > "$SCRATCH/pass.out" 2>&1
check "a name that is not an ask's is never read" test "$(asset_runs)" -eq 1 -a -e "$asks/thumbnail-nope-zfs-2026-11-02"
rm -f "$asks"/thumbnail-nope-* "$asks"/.thumbnail-* "$asks"/thumbnail-cards-essay-zfs--x "$asks"/poster-*
# One it could not draw: held, never on the hour's clock; drawn again once
# its episode's folder changes.
other=$ROOT/renders/report/2026-W46
mkdir -p "$other" && echo video > "$other/report.mp4"
: > "$asks/thumbnail-report-2026-W46"
touch "$FAKE/asset-fail"
run_job asset > "$SCRATCH/pass.out" 2>&1
check "an asset not drawn leaves its log and holds" \
  test -e "$ROOT/renders/asset-worker/thumbnail-report-2026-W46.failed.log" -a \
  "$(sed -n 's/^reason=//p' "$ROOT/renders/asset-worker/thumbnail-report-2026-W46.refused")" = recorder
check "and nothing half made beside the video" test ! -e "$other/thumbnail.png" -a ! -e "$other/.thumbnail.png.partial"
check "its ask stands, for file_host to say failed" test -e "$asks/thumbnail-report-2026-W46"
run_job asset > "$SCRATCH/pass.out" 2>&1
check "it is not drawn again while nothing it is made from changed, RETRY_AFTER or not" test "$(asset_runs)" -eq 2
rm -f "$FAKE/asset-fail"
echo '{"title":"shorter"}' > "$other/report.json"
run_job asset > "$SCRATCH/pass.out" 2>&1
check "and is, once its episode's folder changes" test "$(asset_runs)" -eq 3 -a -e "$other/thumbnail.png"
check "and its log and hold go with its ask" \
  test ! -e "$ROOT/renders/asset-worker/thumbnail-report-2026-W46.failed.log" -a ! -e "$ROOT/renders/asset-worker/thumbnail-report-2026-W46.refused" -a ! -e "$asks/thumbnail-report-2026-W46"
# A crash is not the recorder's refusal: no hold, tried again on
# RETRY_AFTER's clock like any failure.
crash=$ROOT/renders/report/2026-W47
mkdir -p "$crash" && echo video > "$crash/report.mp4"
: > "$asks/thumbnail-report-2026-W47"
touch "$FAKE/asset-crash"
RETRY_AFTER=3600
before=$(asset_runs)
run_job asset > "$SCRATCH/pass.out" 2>&1
check "a crash drawing an asset (exit 1, no refusal's line) is no refusal: nothing holds it" \
  test -e "$ROOT/renders/asset-worker/thumbnail-report-2026-W47.failed.log" -a ! -e "$ROOT/renders/asset-worker/thumbnail-report-2026-W47.refused"
run_job asset > "$SCRATCH/pass.out" 2>&1
check "and it waits RETRY_AFTER" test "$(asset_runs)" -eq $(( before + 1 ))
rm -f "$FAKE/asset-crash"
mv "$ROOT/renders/asset-worker/thumbnail-report-2026-W47.failed.log" "$ROOT/renders/asset-worker/thumbnail-report-2026-W47.again.log"
run_job asset > "$SCRATCH/pass.out" 2>&1
check "moved aside by Run again, it is drawn on the next look, and the aside log goes" \
  test "$(asset_runs)" -eq $(( before + 2 )) -a -e "$crash/thumbnail.png" -a ! -e "$ROOT/renders/asset-worker/thumbnail-report-2026-W47.again.log"
RETRY_AFTER=0
# The hold is of the episode's files, not its folder's time: a placing that
# failed, or a hidden file in it, never lifts it.
touch "$FAKE/asset-fail"
held_ep=$ROOT/renders/report/2026-W48
mkdir -p "$held_ep" && echo video > "$held_ep/report.mp4"
: > "$asks/thumbnail-report-2026-W48"
before=$(asset_runs)
run_job asset > "$SCRATCH/pass.out" 2>&1
touch "$held_ep" && : > "$held_ep/.thumbnail.png.partial"
run_job asset > "$SCRATCH/pass.out" 2>&1
check "a hold is not lifted by its folder's time or a hidden file in it" test "$(asset_runs)" -eq $(( before + 1 ))
rm -f "$FAKE/asset-fail" "$held_ep/.thumbnail.png.partial" "$asks/thumbnail-report-2026-W48"
# A kill mid-placing leaves one partial at most; the next pass sweeps it.
third=$ROOT/renders/cards-essay/third-2026-11-16
mkdir -p "$third" "$ROOT/renders/asset-work/thumbnail-cards-essay-third-2026-11-16" && echo video > "$third/cards.mp4" && echo half > "$third/.thumbnail.png.partial"
echo half > "$ROOT/renders/asset-work/thumbnail-cards-essay-third-2026-11-16/.thumbnail.png.123.abc.partial"
: > "$asks/thumbnail-cards-essay-third-2026-11-16"
run_job asset > "$SCRATCH/pass.out" 2>&1
check "a draw's partial a kill left in its work folder is swept" \
  test -z "$(ls -A "$ROOT/renders/asset-work" 2> /dev/null | grep partial)"
check "a partial a kill left is swept, and the asset is put whole" \
  test ! -e "$third/.thumbnail.png.partial" -a "$(cat "$third/thumbnail.png")" = "thumbnail of third-2026-11-16"
# A restart after it was drawn and before it was put in place: the drawn
# file is kept as a finished step (the recorder draws over none), and put in
# place without drawing again.
fourth=$ROOT/renders/cards-essay/fourth-2026-11-23
mkdir -p "$fourth" "$ROOT/renders/asset-work/thumbnail-cards-essay-fourth-2026-11-23" && echo video > "$fourth/cards.mp4"
echo "drawn before" > "$ROOT/renders/asset-work/thumbnail-cards-essay-fourth-2026-11-23/thumbnail.png"
: > "$asks/thumbnail-cards-essay-fourth-2026-11-23"
before=$(asset_runs)
run_job asset > "$SCRATCH/pass.out" 2>&1
check "an asset drawn before a restart is kept, not drawn again" \
  test "$(asset_runs)" -eq "$before" -a "$(cat "$fourth/thumbnail.png")" = "drawn before"
# A job a restart left is an ask too: resumed first under its id, and at
# RESTARTS unasked restarts taken as failed (not held: a crash is no
# refusal), as every job (#740).
left_asset() {
  echo 44 > "$ROOT/renders/call-worker/job"
  printf 'id=44\nkind=asset\nkey=%s\nsince=1794000000\nstate=rendering\nstate_since=1794000000\nyields=0\nran=0\nrestarts=%s\n' "$1" "$2" \
    > "$ROOT/renders/call-worker/job.state"
}
fifth=$ROOT/renders/cards-essay/fifth-2026-11-24
mkdir -p "$fifth" "$ROOT/renders/call-worker" && echo video > "$fifth/cards.mp4"
: > "$asks/thumbnail-cards-essay-fifth-2026-11-24"
left_asset thumbnail-cards-essay-fifth-2026-11-24 0
rm -f "$FAKE/seen-job"
before=$(asset_runs)
resume_left > "$SCRATCH/pass.out" 2>&1
check "an asset job a restart left is resumed first, and put in place" \
  test "$(asset_runs)" -eq $(( before + 1 )) -a "$(cat "$fifth/thumbnail.png")" = "thumbnail of fifth-2026-11-24"
check "under the id it had" test "$(cat "$FAKE/seen-job" 2> /dev/null)" = 44
sixth=$ROOT/renders/cards-essay/sixth-2026-11-25
mkdir -p "$sixth" && echo video > "$sixth/cards.mp4"
: > "$asks/thumbnail-cards-essay-sixth-2026-11-25"
left_asset thumbnail-cards-essay-sixth-2026-11-25 $(( RESTARTS - 1 ))
before=$(asset_runs)
resume_left > "$SCRATCH/pass.out" 2>&1
check "an asset job left by its RESTARTS-th unasked restart is not drawn again" test "$(asset_runs)" -eq "$before"
check "it is taken as failed, not held" \
  test -e "$ROOT/renders/asset-worker/thumbnail-cards-essay-sixth-2026-11-25.failed.log" -a ! -e "$ROOT/renders/asset-worker/thumbnail-cards-essay-sixth-2026-11-25.refused"
# Putting one in place never replaces a file there.
use_job asset
mkdir -p "$SCRATCH/made" && echo new > "$SCRATCH/made/thumbnail.png" && echo good > "$third/thumbnail.png"
place_asset thumbnail-cards-essay-third-2026-11-16 "$SCRATCH/made" > /dev/null 2>&1
check "putting an asset in place never replaces one there" \
  test "$(cat "$third/thumbnail.png")" = good -a ! -e "$third/.thumbnail.png.partial"
# Nor counts a folder or a link of its name as placed.
rm -f "$third/thumbnail.png" && mkdir "$third/thumbnail.png"
check "a folder of its name is no asset placed" \
  test "$(place_asset thumbnail-cards-essay-third-2026-11-16 "$SCRATCH/made" > /dev/null 2>&1; echo $?)" = 1 -a -z "$(ls -A "$third/thumbnail.png")"
rmdir "$third/thumbnail.png" && ln -s "$SCRATCH/made/thumbnail.png" "$third/thumbnail.png"
check "nor a link of its name" \
  test "$(place_asset thumbnail-cards-essay-third-2026-11-16 "$SCRATCH/made" > /dev/null 2>&1; echo $?)" = 1 -a ! -e "$third/.thumbnail.png.partial"

# A conversation (PDG2 d2, paulgsc/some-ui#3599): each step file_host gave
# (<subject>.<conversation>.v<n>.<stage>.json beside its <key>.voice) is
# recorded with its stage and its voice, its takes when given, and kept
# whole; a video is cut from its podcast's turns, and never made without
# them; a voice home runs no speaker for fails by its name and is never
# said by another; a file of another shape is never read.
# The worker's own pace again: `serve`'s case above sped it up.
EVERY=60
fresh conversation
mkdir -p "$ROOT/conversation-renders/subject-a.why-a-log.v1.podcast.takes"
for key in subject-a.why-a-log.v1.podcast subject-a.other.v2.podcast subject-a.why-a-log.v1.video Subject.x.v1.podcast subject-a.x.v0.podcast; do
  echo '{}' > "$ROOT/conversation-renders/$key.json"
  echo kokoro > "$ROOT/conversation-renders/$key.voice"
done
echo chatterbox-turbo > "$ROOT/conversation-renders/subject-a.other.v2.podcast.voice"
touch -d '2026-12-06 10:00' "$ROOT/conversation-renders/subject-a.why-a-log.v1.podcast.json"
touch -d '2026-12-06 10:01' "$ROOT/conversation-renders/subject-a.other.v2.podcast.json"
touch -d '2026-12-06 10:02' "$ROOT/conversation-renders/subject-a.why-a-log.v1.video.json"
check "steps go oldest given first, and a file of another shape is never listed" \
  test "$(INPUT=$ROOT/conversation-renders episodes conversation | tr '\n' ' ')" \
  = "subject-a.why-a-log.v1.podcast subject-a.other.v2.podcast subject-a.why-a-log.v1.video "
run_job conversation > "$SCRATCH/pass.out" 2>&1
check "a podcast is recorded in its voice with its takes, into its key's work folder" \
  test "$(head -n 1 "$FAKE/conversation-runs")" \
  = "podcast kokoro $ROOT/conversation-renders/subject-a.why-a-log.v1.podcast.takes - $ROOT/renders/conversation-essay-work/subject-a.why-a-log.v1.podcast"
check "and kept whole, without its cache" \
  test -e "$ROOT/renders/conversation-essay/subject-a.why-a-log.v1.podcast/podcast.wav" \
  -a ! -e "$ROOT/renders/conversation-essay/subject-a.why-a-log.v1.podcast/cache"
check "said by home's Kokoro speaker" \
  test "$(grep -A1 -xF -- --speaker "$FAKE/args-conversation" | sed -n 2p)" = "http://kokoro:8880"
check "a voice home runs no speaker for fails by its name, unsaid" \
  grep -q "home runs no chatterbox-turbo speaker" "$ROOT/renders/conversation-essay-worker/subject-a.other.v2.podcast.failed.log"
check "and is never said by another: its recorder never runs" \
  test "$(grep -c 'subject-a.other.v2' "$FAKE/conversation-runs")" -eq 0
check "a video is cut from its made podcast's turns" \
  grep -qxF "video kokoro - $ROOT/renders/conversation-essay/subject-a.why-a-log.v1.podcast $ROOT/renders/conversation-essay-work/subject-a.why-a-log.v1.video" "$FAKE/conversation-runs"
check "and kept whole with both cuts, without either cut's cache" \
  test -e "$ROOT/renders/conversation-essay/subject-a.why-a-log.v1.video/portrait.mp4" \
  -a -e "$ROOT/renders/conversation-essay/subject-a.why-a-log.v1.video/landscape.mp4" \
  -a ! -e "$ROOT/renders/conversation-essay/subject-a.why-a-log.v1.video/portrait/cache" \
  -a ! -e "$ROOT/renders/conversation-essay/subject-a.why-a-log.v1.video/landscape/cache"
check "and its podcast stays as it was" \
  test -e "$ROOT/renders/conversation-essay/subject-a.why-a-log.v1.podcast/turns/t1.wav"
runs=$(wc -l < "$FAKE/conversation-runs")
run_job conversation > "$SCRATCH/pass.out" 2>&1
check "a made step is not made again" test "$(grep -vc chatterbox "$FAKE/conversation-runs")" -eq "$runs"
fresh conversation-no-podcast
mkdir -p "$ROOT/conversation-renders"
echo '{}' > "$ROOT/conversation-renders/subject-a.c.v1.video.json"
echo kokoro > "$ROOT/conversation-renders/subject-a.c.v1.video.voice"
run_job conversation > "$SCRATCH/pass.out" 2>&1
check "a video with no podcast is never cut" \
  grep -q "has no podcast" "$ROOT/renders/conversation-essay-worker/subject-a.c.v1.video.failed.log"

if [ "$failures" -ne 0 ]; then
  echo "$failures of the render worker's guarantees failed"
  exit 1
fi
echo "the render worker's guarantees hold"
