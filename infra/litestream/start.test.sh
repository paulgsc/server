#!/bin/sh
# Proves start.sh against the real Litestream (server#1675): what a killed
# one left is removed before it starts again, nothing else is, and the backup
# restores. CI runs it inside the very image home runs, which has all it
# needs (litestream, sqlite3, flock, setpriv, find, sh):
#
#   docker run --rm -v "$PWD/infra/litestream:/t:ro" --entrypoint sh <image> /t/start.test.sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dir=$(readlink -f "$(mktemp -d)")
pid=
trap '[ -z "$pid" ] || kill -9 "$pid" 2>/dev/null || true; rm -rf "$dir"' EXIT
fail() {
	echo "FAIL: $1" >&2
	[ ! -f "$dir/log" ] || tail -n 20 "$dir/log" >&2
	exit 1
}

replica=$dir/replica
snapshots=$replica/ltx/9
shared=$dir/run
cp "$here/start.sh" "$dir/start.sh"
mkdir "$shared" "$dir/stub" "$dir/stuck" "$dir/stays"
# A Litestream that only says how it was called, to see the clearing alone.
printf '#!/bin/sh\necho "called: $*"\n' >"$dir/stub/litestream"
printf '#!/bin/sh\necho "find: cannot delete" >&2\nexit 1\n' >"$dir/stuck/find"
# And one that runs until it is stopped.
printf '#!/bin/sh\nexec sleep 300\n' >"$dir/stays/litestream"
chmod +x "$dir/stub/litestream" "$dir/stuck/find" "$dir/stays/litestream"
stubbed() { PATH="$dir/stub:$PATH" sh "$dir/start.sh" "$@" >"$dir/log" 2>&1 && grep -q "^called: " "$dir/log" || fail "it did not go on to start Litestream"; }
# Snapshots every 3 s, so one can be caught while finished ones stand.
cat >"$dir/litestream.yml" <<EOF
snapshot: {interval: 3s, retention: 1h}
dbs:
  - path: $dir/a.db
    replica: {type: file, path: $replica}
EOF

start() {
	sh "$dir/start.sh" "$shared" "$replica" replicate -config "$dir/litestream.yml" >"$dir/log" 2>&1 &
	pid=$!
}
# Up to 60 s for "$1" to hold.
until_true() {
	tries=600
	until eval "$1"; do
		tries=$((tries - 1))
		[ "$tries" -gt 0 ] || fail "waited 60 s for: $1"
		sleep 0.1
	done
}
# "$1" is how it sums up what it looked at.
summed_up() { grep -qx "start.sh: looked in $replica/ltx for unfinished copies: $1" "$dir/log" || fail "it did not say: $1"; }
finished() { find "$replica/ltx" -name '*.ltx' | sort; }

unfinished() { find "$replica/ltx" -name '*.ltx.tmp' | sort; }

# A finished snapshot of a small database, then 200 MB more, and Litestream
# killed in the middle of the snapshot that takes them.
sqlite3 "$dir/a.db" "PRAGMA journal_mode=wal; CREATE TABLE t(x);" >/dev/null
start
until_true '[ -n "$(find "$snapshots" -name "*.ltx" 2>/dev/null)" ]'
sqlite3 "$dir/a.db" "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200) INSERT INTO t SELECT randomblob(1000000) FROM n;" >/dev/null
tries=6000
until [ -n "$(find "$snapshots" -name '*.ltx.tmp' -size +1000k 2>/dev/null)" ]; do
	tries=$((tries - 1))
	[ "$tries" -gt 0 ] || fail "no snapshot was seen being written"
	sleep 0.01
done
kill -9 "$pid"
wait "$pid" 2>/dev/null || true
left=$(unfinished)
case $left in *"$snapshots/"*) ;; *) fail "the snapshot finished before the kill, so this run proves nothing" ;; esac

# Beside it: finished files, and what only looks like an unfinished copy.
other=$dir/elsewhere
mkdir -p "$other" "$snapshots/0" "$replica/ltx/xx"
echo keep >"$replica/ltx/xx/0000000000000001-00000000000000aa.ltx.tmp"
echo keep >"$snapshots/0/0000000000000001-00000000000000aa.ltx.tmp"
echo keep >"$other/kept"
echo keep >"$snapshots/0000000000000001-00000000000000aa.ltx.tmp.bak"
echo keep >"$snapshots/notes.ltx.tmp"
echo keep >"$replica/0000000000000001-00000000000000aa.ltx.tmp"
ln -s "$other/kept" "$snapshots/0000000000000001-00000000000000ab.ltx.tmp"
before=$(finished)
[ -n "$before" ] || fail "no finished file stands beside the unfinished one"
# Not for another command: `compose run litestream restore ...`.
stubbed "$shared" "$replica" restore -o "$dir/none.db" "$dir/a.db"
[ "$(unfinished)" != "" ] && [ -e "$(echo "$left" | head -n 1)" ] || fail "a restore cleared"

# The unfinished copies go and are named, and nothing else does.
stubbed "$shared" "$replica" replicate -config a
grep -qx "called: replicate -config a" "$dir/log" || fail "Litestream was not given its arguments"
said=$(sed -n 's/^start.sh: removing an unfinished copy, [0-9][0-9]* bytes: //p' "$dir/log" | sort)
[ "$said" = "$left" ] || fail "it said it removed: $said, not $left"
summed_up "$(echo "$left" | wc -l) found, 0 left"
for gone in $left; do
	[ ! -e "$gone" ] || fail "an unfinished copy is still there: $gone"
done
[ "$(finished)" = "$before" ] || fail "a finished file went"
for kept in "$other/kept" "$replica/ltx/xx/0000000000000001-00000000000000aa.ltx.tmp" "$snapshots/0/0000000000000001-00000000000000aa.ltx.tmp" "$snapshots/0000000000000001-00000000000000aa.ltx.tmp.bak" "$snapshots/notes.ltx.tmp" \
	"$replica/0000000000000001-00000000000000aa.ltx.tmp" "$snapshots/0000000000000001-00000000000000ab.ltx.tmp"; do
	[ "$(cat "$kept")" = keep ] || fail "it removed $kept"
done

# And Litestream takes the backup up again, to what was written since.
sqlite3 "$dir/a.db" "INSERT INTO t VALUES ('after the kill');"
start
until_true 'grep -q "snapshot complete" "$dir/log"'

# Beside a running one, a second start takes nothing: that one may be writing it.
mv "$dir/log" "$dir/running.log"
: >"$snapshots/0000000000000001-00000000000000ff.ltx.tmp"
stubbed "$shared" "$replica" replicate
[ -e "$snapshots/0000000000000001-00000000000000ff.ltx.tmp" ] || fail "it cleared beside a running Litestream"
grep -q "another Litestream is running?" "$dir/log" || fail "it did not say another runs"

# Stopped as Docker stops it: the shell became Litestream, so it is told.
sleep 2
kill -TERM "$pid"
wait "$pid" || fail "Litestream did not stop when asked"
pid=
litestream restore -config "$dir/litestream.yml" -o "$dir/restored.db" "$dir/a.db" >/dev/null 2>&1 || fail "it does not restore"
[ "$(sqlite3 "$dir/restored.db" "SELECT count(*) || ' ' || max(x = 'after the kill') FROM t;")" = "201 1" ] || fail "what was restored is not what was written"

# Reached through a link: nothing is touched.
ln -s "$replica" "$dir/linked"
stubbed "$shared" "$dir/linked" replicate
[ -e "$snapshots/0000000000000001-00000000000000ff.ltx.tmp" ] || fail "it removed through a link"
grep -q "not a plain path" "$dir/log" || fail "it did not say it looked for none"

# Nothing to lock: nothing is touched.
stubbed "$dir/none" "$replica" replicate
[ -e "$snapshots/0000000000000001-00000000000000ff.ltx.tmp" ] || fail "it cleared without the lock"

# A folder to lock that cannot be opened: nothing is touched, and Litestream
# starts all the same. Root opens any, so CI's root asks as another user.
mkdir -m 0000 "$dir/shut"
chmod 755 "$dir"
as=
[ "$(id -u)" != 0 ] || as="setpriv --reuid=10000 --regid=10001 --clear-groups"
PATH="$dir/stub:$PATH" $as sh "$dir/start.sh" "$dir/shut" "$replica" replicate >"$dir/log" 2>&1 || fail "a folder it cannot open stopped the start"
grep -q "^called: replicate" "$dir/log" || fail "a folder it cannot open kept Litestream from starting"
grep -q "could not be opened to lock" "$dir/log" || fail "it did not say the folder cannot be opened"
[ -e "$snapshots/0000000000000001-00000000000000ff.ltx.tmp" ] || fail "it cleared without the lock"

# Two run, and the first is stopped: the second still keeps it from clearing.
PATH="$dir/stays:$PATH" sh "$dir/start.sh" "$shared" "$dir/none" replicate 2>/dev/null &
pid=$!
until_true '! flock --nonblock --exclusive "$shared" true'
PATH="$dir/stays:$PATH" sh "$dir/start.sh" "$shared" "$dir/none" replicate 2>"$dir/second.log" &
second=$!
until_true 'grep -q "another Litestream is running?" "$dir/second.log"'
until_true '[ "$(cat "/proc/$second/comm")" = sleep ]'
kill "$pid"
wait "$pid" 2>/dev/null || true
pid=$second
stubbed "$shared" "$replica" replicate
[ -e "$snapshots/0000000000000001-00000000000000ff.ltx.tmp" ] || fail "it cleared beside the second Litestream"
kill "$pid"
wait "$pid" 2>/dev/null || true
pid=

# A removal that fails is said, and Litestream starts all the same.
PATH="$dir/stuck:$PATH" stubbed "$shared" "$replica" replicate
grep -q "not every unfinished copy could be" "$dir/log" || fail "a failed removal was not said"
grep -q "but not all of it could be read" "$dir/log" || fail "it summed up what it could not read as all there is"
# One that can be read and not removed is still there, and it says so.
printf '#!/bin/sh\ncase "$*" in *-delete) exit 1 ;; esac\nexec /usr/bin/find "$@"\n' >"$dir/stuck/find"
PATH="$dir/stuck:$PATH" stubbed "$shared" "$replica" replicate
summed_up "1 found, 1 left"

# The one that ran has stopped, so its lock is free again.
stubbed "$shared" "$replica" replicate
[ ! -e "$snapshots/0000000000000001-00000000000000ff.ltx.tmp" ] || fail "an unfinished copy was left once it stopped"
summed_up "1 found, 0 left"
# None there: it says that it looked.
stubbed "$shared" "$replica" replicate
summed_up "0 found, 0 left"

# No replica yet, a first start: it says so.
stubbed "$shared" "$dir/none" replicate
[ "$(cat "$dir/log")" = "start.sh: $dir/none/ltx is not there, or can't be reached, so no unfinished copy was looked for
called: replicate" ] || fail "a first start did not say there is no replica yet"
echo "start.sh: every case holds"
