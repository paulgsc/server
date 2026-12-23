#!/bin/sh
# Proves that Litestream loses nothing across its own restart (server#1691):
# stopped or killed while the database is written, and back just after
# SQLite's write-ahead log has started over, its replica restores every row.
# 0.5.18 left rows out, with a restore that worked and nothing in a log.
#
# CI runs it inside the very image home runs, which has all it needs
# (litestream, sqlite3, od, sh):
#
#   docker run --rm -v "$PWD/infra/litestream:/t:ro" --entrypoint sh <image> /t/restart.test.sh
#
# restart.test.sh [runs]: 16 by default, 4 at a time, a bit over a minute.
# One run finds 0.5.18's loss about two times in five.
set -eu
runs=${1:-16}
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT

# The log's salts change when it starts over.
salts() { od -An -tx1 -j16 -N8 "$1/a.db-wal"; }

# Up to 60 s for "$1" to hold.
until_true() {
	tries=600
	until eval "$1"; do
		tries=$((tries - 1))
		[ "$tries" -gt 0 ] || { echo "waited 60 s for: $1"; return 1; }
		sleep 0.1
	done
}

once() {
	d=$dir/$1
	mkdir "$d"
	printf 'dbs:\n  - path: %s/a.db\n    replica: {type: file, path: %s/replica}\n' "$d" "$d" >"$d/litestream.yml"
	sqlite3 "$d/a.db" "PRAGMA journal_mode=wal; CREATE TABLE t(i INTEGER PRIMARY KEY, b BLOB);" >/dev/null
	litestream replicate -config "$d/litestream.yml" >"$d/log" 2>&1 &
	pid=$!
	trap 'kill -9 "$pid" 2>/dev/null || true' EXIT
	# It has a first copy, so what follows is a restart, not a first start.
	until_true '[ -n "$(find "$d/replica" -name "*.ltx" 2>/dev/null)" ]'
	# The app: one connection, as file_host opens it, about 50 commits a
	# second. It stops, too, once a failed run's folder is gone.
	{
		while [ -d "$d" ] && [ ! -e "$d/stop" ]; do
			echo "INSERT INTO t(b) VALUES (randomblob(1500));"
			sleep 0.02
		done
		# Said by sqlite3 itself, so once the rows before it are in.
		echo ".shell touch '$d/written'"
		# Open until Litestream is done, as an app is.
		while [ -d "$d" ] && [ ! -e "$d/close" ]; do sleep 0.1; done
	} | sqlite3 -cmd ".timeout 5000" -cmd "PRAGMA synchronous=NORMAL;" "$d/a.db" &
	app=$!
	# Each run at another moment of Litestream's second.
	sleep "6.$(($1 * 50 + 100))"
	signal=TERM
	[ $(($1 % 2)) = 0 ] || signal=KILL
	kill -"$signal" "$pid"
	wait "$pid" 2>/dev/null || true
	before=$(salts "$d")
	tries=0
	while [ "$(salts "$d")" = "$before" ]; do
		tries=$((tries + 1))
		[ "$tries" -lt 6000 ] || { echo "run $1: the log never started over, so it proves nothing"; return 1; }
		sleep 0.01
	done
	litestream replicate -config "$d/litestream.yml" >>"$d/log" 2>&1 &
	pid=$!
	sleep 4
	touch "$d/stop"
	until_true '[ -e "$d/written" ]'
	sleep 3
	kill -TERM "$pid"
	wait "$pid" 2>/dev/null || true
	touch "$d/close"
	wait "$app"
	litestream restore -config "$d/litestream.yml" -o "$d/restored.db" "$d/a.db" >>"$d/log" 2>&1
	lost=$(sqlite3 "$d/a.db" "ATTACH '$d/restored.db' AS r; SELECT count(*) FROM t WHERE i NOT IN (SELECT i FROM r.t);")
	rows=$(sqlite3 "$d/a.db" "SELECT count(*) FROM t;")
	echo "run $1 ($signal): $lost of $rows rows missing"
	[ "$rows" -gt 100 ] && [ "$lost" = 0 ]
}

failed=0
run=0
while [ "$run" -lt "$runs" ]; do
	batch=
	for _ in 1 2 3 4; do
		[ "$run" -lt "$runs" ] || break
		run=$((run + 1))
		once "$run" &
		batch="$batch $run:$!"
	done
	for one in $batch; do
		wait "${one#*:}" && continue
		failed=$((failed + 1))
		echo "run ${one%%:*} failed; the last of its Litestream's log:"
		tail -n 4 "$dir/${one%%:*}/log" || true
	done
done
[ "$failed" = 0 ] || { echo "FAIL: $failed of $runs runs" >&2; exit 1; }
echo "restart: all $runs runs restored every row"
