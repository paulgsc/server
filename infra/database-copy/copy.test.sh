#!/bin/sh
# Proves copy.sh and restore.sh against the real Litestream (server#1664, part 2). CI runs it
# inside the very image home runs, which has all it needs:
#
#   infra/database-copy/run-tests.sh <image>          every part, side by side
#   infra/database-copy/run-tests.sh <image> days     one of them
#
# This file is what the parts share. The cases are in copy.test/<part>.sh, each
# part a container of its own, since most of the time is Litestream's own clock
# (server#1741). Within a part each case goes on from the one before.
#
# The copy goes to /dev/shm, a filesystem of its own, as home's is a drive of
# its own.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
part=$here/copy.test/${1:?name one of the parts in copy.test}.sh
[ -f "$part" ] || { echo "there is no part $1" >&2 && exit 1; }
dir=$(mktemp -d)
copy=$(mktemp -d /dev/shm/copy.XXXXXX)
pid=
trap '[ -z "$pid" ] || kill -9 "$pid" 2>/dev/null || true; rm -rf "${dir:?}" "${copy:?}"' EXIT
fail() {
	echo "FAIL: $1" >&2
	[ ! -f "$dir/said" ] || cat "$dir/said" >&2
	exit 1
}
db=$dir/hopium.db
replica=$dir/replica
metrics=$dir/metrics
mkdir "$metrics" "$dir/bin" "$dir/aside" "$dir/old"
# It puts commands that fail in the way of the real ones, which a folder
# Docker mounts takes only if it is told `:exec`: without, they are passed over
# and every case here would try nothing.
printf '#!/bin/sh\n' >"$dir/bin/stand-in"
chmod +x "$dir/bin/stand-in"
"$dir/bin/stand-in" 2>/dev/null || fail "nothing can be run from $dir: mount it with exec"
# Its limits fit a disk of home's; the test's is 64 MB. And 71 hours are none
# here, and the last proven one alone stays, unless a case says so.
sed -E 's/^LIMIT=.*/LIMIT=${TEST_LIMIT:-40000000}/; s/^SPARE=.*/SPARE=${TEST_SPARE:-1000000}/; s/^KEEP=.*/KEEP=${TEST_KEEP:-0}/; s/^LAST=.*/LAST=${TEST_LAST:-1}/; s/^MOST=.*/MOST=${TEST_MOST:-12}/' "$here/copy.sh" >"$dir/copy.sh"
grep -q TEST_LIMIT "$dir/copy.sh" && grep -q TEST_SPARE "$dir/copy.sh" && grep -q TEST_KEEP "$dir/copy.sh" && grep -q TEST_LAST "$dir/copy.sh" && grep -q TEST_MOST "$dir/copy.sh" || fail "its limits are not where this test looks"
cp "$here/rows.sh" "$here/rows.sql" "$dir/"
# Without this test's own TMPDIR: the container has nowhere of the kind.
hour() { env -u TMPDIR PATH="$dir/bin:$PATH" sh "$dir/copy.sh" "$replica" "$copy" "$metrics" once >"$dir/said" 2>&1; }
says() { grep -q "$1" "$dir/said" || fail "it did not say: $1"; }
metric() { sed -n "s/^$1 //p" "$metrics/database_copy.prom"; }
free() { echo $(($(stat -f -c '%a * %S' "$copy"))); }
folders() { (cd "$copy" && ls -d 2* 2>/dev/null || true); }
proven() { (cd "$copy" && ls -d 2*/proven 2>/dev/null | cut -d/ -f1 | sort || true); }
aside() { (cd "$copy" && ls -d before-* 2>/dev/null || true); }
# Litestream writes the whole database once more at some of its restarts, which
# divides a day. Most cases here are of days, so they begin with the last
# division alone; those of divisions are parts of their own.
last_division() {
	for one in $(folders | sort -r | tail -n +2); do
		[ "$(echo "$one" | cut -d- -f1-3)" != "$(folders | tail -n 1 | cut -d- -f1-3)" ] || rm -r "${copy:?}/$one"
	done
}
rows() { sqlite3 "$1" "SELECT count(*) || ' ' || coalesce(sum(length(body)), 0) FROM voice_note_audio;"; }
# restore.sh, as the guide has it, gives back "$2", by default what the
# database holds, from "$3" if it is named. Another user can read it all.
back() {
	rm -f "$dir/back.db"
	sh "$here/restore.sh" "$copy" "$dir/back.db" ${3:+"$3"} >"$dir/said" 2>&1 || fail "$1: the copy does not restore"
	[ "$(rows "$dir/back.db")" = "${2:-$(rows "$db")}" ] || fail "$1: the copy restores $(rows "$dir/back.db"), not ${2:-$(rows "$db")}"
	[ -z "$(find "$copy" -name '*.ltx' ! -perm -o=r)" ] || fail "$1: another user could not read it"
}
sql() { sqlite3 -cmd ".timeout 5000" "$db" "$1" >/dev/null; }
new_database() {
	sql "PRAGMA journal_mode=wal;
		CREATE TABLE voice_note(subject_id TEXT, note_id TEXT, stored_at DEFAULT CURRENT_TIMESTAMP, PRIMARY KEY (subject_id, note_id));
		CREATE TABLE voice_note_audio(subject_id TEXT, note_id TEXT, body BLOB, PRIMARY KEY (subject_id, note_id));
		CREATE TABLE voice_note_deletion(subject_id TEXT, note_id TEXT, PRIMARY KEY (subject_id, note_id));
		CREATE TABLE written_reflection(subject_id TEXT, reflection_id TEXT, line TEXT, PRIMARY KEY (subject_id, reflection_id));
		CREATE TABLE sessions(subject_id TEXT, id TEXT PRIMARY KEY);
		CREATE TABLE game_feed_body(sha256 TEXT PRIMARY KEY, body BLOB);"
	# Only ever added to, as the migrations say it (docs/schema.md, invariant 2).
	for table in voice_note voice_note_audio voice_note_deletion written_reflection game_feed_body; do
		sql "CREATE TRIGGER ${table}_is_append_only BEFORE UPDATE ON $table BEGIN SELECT RAISE(ABORT, 'append-only'); END;"
	done
}
# "$1" recordings of "$2" bytes, in one transaction.
record() {
	sql "BEGIN; WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < $1)
		INSERT INTO voice_note_audio SELECT 's', hex(randomblob(8)), randomblob($2) FROM n;
		INSERT INTO voice_note(subject_id, note_id) SELECT subject_id, note_id FROM voice_note_audio
			EXCEPT SELECT subject_id, note_id FROM voice_note; COMMIT;"
}
# What keeps Litestream at work meanwhile: a recording, or what is not the
# account's.
writes="record 1 1000"
feed() { sql "INSERT INTO game_feed_body VALUES (hex(randomblob(8)), randomblob(1000));"; }
# A snapshot every 10 s, so seconds stand for hours. Level 1 every 3: merging
# each second, Litestream was at times too busy to take its snapshot.
cat >"$dir/litestream.yml" <<EOF
levels:
  - interval: 3s
snapshot: {interval: 10s, retention: 30s}
dbs:
  - path: $db
    replica: {type: file, path: $replica}
EOF
# And one that takes no snapshot while a case runs, for what happens between
# two. They come by the clock, so one an hour would come at the full hour.
sed 's/interval: 10s/interval: 87600h/; s/retention: 30s/retention: 87600h/' "$dir/litestream.yml" >"$dir/between.yml"
config=$dir/litestream.yml
start() {
	# Its files are its own user's alone, as on home.
	(umask 077 && exec litestream replicate -config "$config" >"$dir/log" 2>&1) &
	pid=$!
	# It ends if the database is being written as it opens it (0.5.21), so it
	# is let in first.
	sleep 1.5
	kill -0 "$pid" 2>/dev/null || { cat "$dir/log" >&2 && fail "Litestream did not start"; }
}
stop() {
	kill -TERM "$pid"
	wait "$pid" || true
	pid=
}
newest() { find "$replica/ltx/9" -name '*.ltx' 2>/dev/null | sort | tail -n 1; }
# How many files a whole copy of the backup takes.
parts() { litestream restore -dry-run -o "$dir/none.db" "file://$replica" 2>/dev/null | grep -c '^[0-9] ' || true; }
# Runs Litestream until something is written after its newest snapshot, which
# it may have taken as the last of it was.
written_after() {
	tries=0
	while :; do
		start
		$writes
		sleep 1.5
		stop
		[ "$(parts)" -lt 2 ] || return 0
		tries=$((tries + 1))
		[ "$tries" -lt 20 ] || fail "nothing was ever written after a snapshot"
	done
}
# Runs Litestream until it has taken a snapshot past the one it had, and
# something is written after it.
another_snapshot() {
	had=$(newest)
	start
	tries=0
	while $writes && [ "$(newest)" = "$had" ]; do
		tries=$((tries + 1))
		[ "$tries" -lt 150 ] || { tail -n 5 "$dir/log" >&2 && fail "no new snapshot in 75 s"; }
		sleep 0.5
	done
	sleep 1
	stop
	[ "$(parts)" -ge 2 ] || written_after
}
# The database, its replica and Litestream's own notes, moved out of the way.
gone() {
	mkdir "$dir/old/$1"
	for file in "$db" "$db-wal" "$db-shm" "$dir/.hopium.db-litestream" "$replica"; do
		[ ! -e "$file" ] || mv "$file" "$dir/old/$1/"
	done
}

# Between these two, each thing that goes wrong leaves the proven copy whole, the time
# where it was, and nothing half-done behind.
keep() {
	last_division
	day=$(proven)
	[ "$(folders)" = "$day" ] && [ "$(echo "$day" | wc -l)" = 1 ] || fail "there is not one copy to go by: $(folders)"
	holds=$(rows "$dir/back.db")
	before=$(metric database_copy_timestamp_seconds)
}
kept() {
	[ "$(proven)" = "$day" ] || fail "$1: the proven copy went: $(folders)"
	[ "$(metric database_copy_timestamp_seconds)" = "$before" ] || fail "$1: the time moved"
	[ -z "$(find "$copy" -name '*.part')" ] && [ ! -e "$copy/tried" ] || fail "$1: it left something half-done"
	[ -z "$(aside)" ] || fail "$1: it set a copy aside: $(aside)"
	back "$1" "$holds" "$day"
}
# A new day's copy, and the one before gone: the hour that proves the one, and
# the next.
settled() {
	hour && hour || fail "$1"
	[ "$(folders)" = "$(proven)" ] && [ "$(proven)" != "$day" ] && [ -z "$(aside)" ] || fail "$1: $(folders) $(aside)"
	back "$1"
	keep
}
# A copy of an earlier database is set aside, told by name, and restores.
set_aside() {
	hour && hour || fail "$1: it was not copied"
	says "SET ASIDE: before-$day"
	grep -qx "database_copy_aside{copy=\"before-$day\"} 1" "$metrics/database_copy.prom" || fail "$1: it does not tell which copy is set aside"
	[ "$(aside)" = "before-$day" ] && [ "$(folders)" = "$(proven)" ] || fail "$1: $(folders) $(aside)"
	back "$1, the copy before" "$holds" "before-$day"
	back "$1, its own copy"
	says "there is also before-$day"
	# The days after leave it where it is.
	another_snapshot
	hour && hour || fail "$1: the day after"
	[ "$(aside)" = "before-$day" ] || fail "$1: it went the day after"
	# Let go by hand, as the guide says.
	rm -r "${copy:?}/before-$day"
	hour || fail "$1: the hour after it was let go"
	grep -q "^database_copy_aside{" "$metrics/database_copy.prom" && fail "$1: it still tells of what was let go"
	back "$1, the hour after it was let go"
	keep
}

reaches() { litestream restore -dry-run -o "$dir/none.db" "file://$replica" 2>/dev/null | sed -n 's/^ *txid range: .* - //p'; }
# Litestream at work until the backup has what was written before it, or what
# "$1" writes; and "$2" seconds more.
run() {
	at=$(reaches)
	start
	if [ -n "${1:-}" ]; then
		sleep 1
		at=$(reaches)
		sql "$1"
	fi
	tries=0
	while now=$(reaches) && [ -z "$now" ] || [ "$now" = "$at" ]; do
		tries=$((tries + 1))
		[ "$tries" -lt 60 ] || { tail -n 5 "$dir/log" >&2 && fail "nothing reached the backup in 30 s"; }
		sleep 0.5
	done
	sleep "${2:-3}"
	stop
}
line() { echo "INSERT INTO written_reflection VALUES ('s', '$1', 'a line');"; }
files() { (cd "$copy" && find . -path '*/ltx/*' -name '*.ltx' -exec sha1sum {} + | sed 's/ \.\/before-/ .\//' | sort); }
divided() { folders | wc -l; }
passes() {
	files >"$dir/files"
	ended=0
	hour || ended=1
	files >"$dir/files.now"
	[ -z "$(comm -23 "$dir/files" "$dir/files.now")" ] || fail "a file that was copied changed, or went"
	return "$ended"
}
# Whether the copy, or its folder "$2", gives back the line "$1".
gives() {
	rm -f "${dir:?}/back.db"
	sh "$here/restore.sh" "$copy" "$dir/back.db" ${2:+"$2"} >"$dir/said" 2>&1 || return 1
	[ "$(sqlite3 "$dir/back.db" "SELECT count(*) FROM written_reflection WHERE reflection_id = '$1';")" = 1 ]
}
# The case "$1" begins with one folder, that has the line "$1". What never proved
# is left of the case before: a snapshot damaged in its first bytes reads as
# another one, and a disk that dies leaves a folder just begun.
case_of() {
	for one in $(folders); do [ -e "$copy/$one/proven" ] || rm -r "${copy:?}/${one:?}"; done
	for one in $(aside); do rm -r "${copy:?}/${one:?}"; done
	run "$(line "$1")"
	unset TEST_KEEP
	hour && hour || fail "before $1"
	keep
	export TEST_KEEP=100000
	gives "$1" || fail "before $1: the copy has not the line"
}
lost() {
	passes || fail "$1: the hour after"
	[ -n "$(aside)" ] || fail "$1: nothing was set aside: $(folders)"
	gives "$1" && fail "$1: home has the line, so this case proves nothing"
	says "WARNING: before-"
	for one in $(aside); do ! gives "$1" "$one" || return 0; done
	fail "$1: no copy set aside has the line"
}
# An older database put in: it lacks only what came since the proof.
older() {
	rm -f "${db:?}-wal" "${db:?}-shm"
	cp "$dir/older.db" "$db"
	run
}
# The newest file of the backup that is not a snapshot.
needed() { find "$replica/ltx/1" -name '*.ltx' | sort | tail -n 1; }

# How a part begins that is not about the first days: one proven copy, of a
# database of recordings, a "large" one among them or "small" ones alone.
begin() {
	new_database
	if [ "$1" = large ]; then
		record 1 3000000
		record 300 9
	else
		record 100 5000
	fi
	# The first snapshot is taken at once, of the first write or two. The cases
	# put files of transactions 1 and 2 in by hand, which must be long past.
	another_snapshot
	another_snapshot
	hour && hour || fail "the first copy"
	back "the first copy"
	keep
}

. "$part"
echo "copy.sh, $1: every case holds"
