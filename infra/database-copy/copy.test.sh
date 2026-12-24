#!/bin/sh
# Proves copy.sh and restore.sh against the real Litestream (server#1664, part 2). CI runs it
# inside the very image home runs, which has all it needs:
#
#   docker run --rm --read-only --tmpfs /work:exec -e TMPDIR=/work \
#     -v "$PWD/infra/database-copy:/t:ro" --entrypoint sh <image> /t/copy.test.sh
#
# The copy goes to /dev/shm, a filesystem of its own, as home's is a drive of
# its own.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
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
sed -E 's/^LIMIT=.*/LIMIT=${TEST_LIMIT:-40000000}/; s/^SPARE=.*/SPARE=${TEST_SPARE:-1000000}/; s/^KEEP=.*/KEEP=${TEST_KEEP:-0}/; s/^LAST=.*/LAST=${TEST_LAST:-1}/' "$here/copy.sh" >"$dir/copy.sh"
grep -q TEST_LIMIT "$dir/copy.sh" && grep -q TEST_SPARE "$dir/copy.sh" && grep -q TEST_KEEP "$dir/copy.sh" && grep -q TEST_LAST "$dir/copy.sh" || fail "its limits are not where this test looks"
cp "$here/rows.sh" "$here/rows.sql" "$dir/"
# Without this test's own TMPDIR: the container has nowhere of the kind.
hour() { env -u TMPDIR PATH="$dir/bin:$PATH" sh "$dir/copy.sh" "$replica" "$copy" "$metrics" once >"$dir/said" 2>&1; }
says() { grep -q "$1" "$dir/said" || fail "it did not say: $1"; }
metric() { sed -n "s/^$1 //p" "$metrics/database_copy.prom"; }
free() { echo $(($(stat -f -c '%a * %S' "$copy"))); }
folders() { (cd "$copy" && ls -d 2* 2>/dev/null || true); }
proven() { (cd "$copy" && ls -d 2*/proven 2>/dev/null | cut -d/ -f1 || true); }
aside() { (cd "$copy" && ls -d before-* 2>/dev/null || true); }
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
start() {
	# Its files are its own user's alone, as on home.
	(umask 077 && exec litestream replicate -config "$dir/litestream.yml" >"$dir/log" 2>&1) &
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

# No backup yet: nothing is copied, and nothing claims a time.
new_database
hour && fail "it copied a backup that is not there"
says "does not give a whole copy"
[ -z "$(metric database_copy_timestamp_seconds)" ] || fail "it told a time with no copy"
sh "$here/restore.sh" "$copy" "$dir/back.db" >"$dir/said" 2>&1 && fail "it restored from no copy"

# The first hour: the whole database, proven at once.
start
record 1 3000000
record 1 500000
record 300 9
sql "INSERT INTO game_feed_body VALUES ('a', randomblob(400000)); INSERT INTO sessions VALUES ('s', 'a'), ('s', 'b'), ('s', 'c');"
sleep 6
hour || fail "the first copy failed"
[ "$(metric database_copy_timestamp_seconds)" -gt 1000000000 ] || fail "it did not tell when"
[ "$(metric database_copy_proven_timestamp_seconds)" -gt 1000000000 ] || fail "it did not tell that it is proven"
[ ! -e "$copy/tried" ] || fail "it left the restored database behind"
stop

# A new day: a folder of its own. The older one stays its 71 hours, and goes
# then. What the owner or home deletes as it should keeps no copy back and
# tells no one: many takes deleted in a day, more than came; a retake let go at
# the week's close, whose note stays (`voice_repo::delete::let_go_audio`);
# the game feed pruned (#1698), which is not the account's; and a session
# deleted before home left receipts for those (#1717), which it does from the
# next day on. The recordings all left theirs.
first=$(proven)
sql "BEGIN; INSERT INTO voice_note_deletion SELECT subject_id, note_id FROM voice_note WHERE rowid > 1;
	DELETE FROM voice_note WHERE rowid > 2; DELETE FROM voice_note_audio WHERE rowid > 1;
	DELETE FROM game_feed_body; DELETE FROM sessions WHERE id = 'a'; COMMIT;"
sql "CREATE TABLE session_deletion(subject_id TEXT NOT NULL, session_id TEXT NOT NULL, deleted_at TEXT NOT NULL, PRIMARY KEY (subject_id, session_id, deleted_at));
	CREATE TRIGGER session_deletion_is_append_only BEFORE UPDATE ON session_deletion BEGIN SELECT RAISE(ABORT, 'append-only'); END;"
another_snapshot
export TEST_KEEP=1000
hour && hour || fail "the next day failed"
[ "$(proven | wc -l)" = 2 ] && [ "$(proven | head -n 1)" = "$first" ] || fail "the older one did not stay its time: $(folders)"
back "the next day"
unset TEST_KEEP
hour || fail "the day it goes"
[ "$(folders)" = "$(proven)" ] && [ "$(proven)" != "$first" ] && [ -z "$(aside)" ] || fail "it does not hold the newest snapshot alone: $(folders) $(aside)"
back "the day it goes"
grep -q "^database_copy_aside{" "$metrics/database_copy.prom" && fail "it told of an ordinary deletion"
# One take of those it holds deleted, the same, and one session, with its
# receipt: gone at the next day's.
sql "BEGIN; INSERT INTO voice_note_deletion SELECT subject_id, note_id FROM voice_note WHERE rowid = (SELECT max(rowid) FROM voice_note);
	DELETE FROM voice_note_audio WHERE note_id IN (SELECT note_id FROM voice_note_deletion);
	DELETE FROM voice_note WHERE rowid = (SELECT max(rowid) FROM voice_note);
	INSERT INTO session_deletion VALUES ('s', 'b', 'now'); DELETE FROM sessions WHERE id = 'b'; COMMIT;"

# The last two proven stay, however old they are: with no new snapshot, no
# copy follows the last.
another_snapshot
export TEST_LAST=2
hour && hour || fail "the last two"
[ "$(proven | wc -l)" = 2 ] || fail "the last two did not stay: $(folders)"
unset TEST_LAST
hour || fail "the last alone"
[ "$(proven | wc -l)" = 1 ] && [ -z "$(aside)" ] || fail "the last alone: $(folders) $(aside)"
back "the last alone"

# Proven before rows were listed (#1709): restored on a bad day all the same,
# and proven again, with its list, the next hour.
rm "$copy/$(proven)/rows"
back "proven with no list"
hour || fail "proven with no list, the hour after"
[ -s "$copy/$(proven)/rows" ] || fail "it was not proven again"

# A removal cut off half way is finished, and is no loss.
mkdir -p "$copy/gone-20200101T000000Z-1-1/ltx/9"
printf '#!/bin/sh\ncase "$*" in *gone-*) exit 1 ;; esac\nexec /bin/rm "$@"\n' >"$dir/bin/rm"
chmod +x "$dir/bin/rm"
written_after
hour && fail "it did not tell of what would not go"
says "all is copied, but one past its time could not be"
back "with a leftover that would not go"
/bin/rm "$dir/bin/rm"
hour || fail "after a removal cut off"
[ -z "$(ls -d "$copy"/gone-* 2>/dev/null)" ] && [ -z "$(aside)" ] || fail "a removal cut off was not finished: $(ls "$copy")"

# Nothing new: nothing changes, nothing is restored, and the time moves.
held=$(find "$copy"/2* -type f | sort)
before=$(metric database_copy_timestamp_seconds)
sleep 1
hour || fail "an hour with nothing new failed"
grep -q "integrity" "$dir/said" && fail "it proved the same snapshot twice"
[ "$(find "$copy"/2* -type f | sort)" = "$held" ] && [ "$(metric database_copy_timestamp_seconds)" -gt "$before" ] || fail "an hour with nothing new"

# From here each thing that goes wrong leaves the proven copy whole, the time
# where it was, and nothing half-done behind.
keep() {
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
keep
another_snapshot
TEST_LIMIT=4000000 hour && fail "it passed its limit"
says "no room"
kept "over its limit"
TEST_SPARE=$(free) hour && fail "it filled the disk"
says "no room"
kept "a full disk"
# Room for the copy, none to prove it: a bad day comes before there is, and
# restore.sh gives back the newer one all the same.
needs=$(litestream restore -dry-run -o "$dir/none.db" "file://$replica" | awk '/^[0-9] / { sum += $5 } END { print sum }')
tight=$(($(free) - needs - $(stat -c %s "$db") / 2))
TEST_SPARE=$tight hour && fail "it counted a copy it did not prove"
says "no room to restore"
kept "no room to prove it"
[ "$(folders | wc -l)" = 2 ] || fail "no room to prove it: $(folders)"
back "a newer one not proven"
says "there is also $day"
settled "room to prove it"

# A new snapshot that is damaged, its name, size and date as they were.
another_snapshot
new=$(newest)
cp -p "$new" "$dir/aside/new"
printf 'xxxxxxxx' | dd of="$new" bs=1 seek=100000 conv=notrunc 2>/dev/null
touch -r "$dir/aside/new" "$new"
for n in 1 2 3; do
	hour && fail "it took a damaged snapshot"
	says "it does not restore.*try $n of 3"
	kept "a damaged snapshot, hour $n"
done
hour && fail "it took it in the fourth hour"
says "is not tried again"
grep -q "checksum" "$dir/said" && fail "it tried the same snapshot a fourth time"
kept "a damaged snapshot, the fourth hour"
back "a damaged snapshot, on a bad day" "$holds"
# The next day's is whole: it is taken, and the last whole one goes. What the
# damaged one held was not seen in three hours, so it is set aside, not taken
# for nothing.
another_snapshot
hour && hour && hour && hour || fail "the day after a damaged one"
[ "$(folders)" = "$(proven)" ] && [ "$(proven)" != "$day" ] && [ "$(aside | wc -l)" = 1 ] && [ "$(aside)" != "before-$day" ] || fail "the day after a damaged one: $(folders) $(aside)"
rm -r "${copy:?}/$(aside)"
back "the day after a damaged one"
keep

# Its newest snapshot out of sight, as home's drive can have it for a moment,
# and the one before it whole: it never goes back to that.
another_snapshot
sleep 4
settled "the day before"
new=$(newest)
mv "$new" "$dir/aside/hidden"
litestream restore -dry-run -o "$dir/none.db" "file://$replica" >/dev/null 2>&1 || fail "the older one is not whole, so this case proves nothing"
hour && fail "it went back to an older snapshot"
says "is older than the copy's"
kept "its newest snapshot out of sight"
mv "$dir/aside/hidden" "$new"

# A snapshot Litestream has named and not dated yet: read once it has.
another_snapshot
new=$(newest)
touch -r "$new" "$dir/aside/date"
touch "$new"
(sleep 2 && touch -r "$dir/aside/date" "$new") &
hour || fail "a snapshot not dated yet"
sleep 2
settled "a snapshot that has its date now"

# A clock that was ahead when a snapshot was taken: the days after are copied,
# and it waits. The snapshot of that clock is itself the newest for a while,
# and is neither set aside nor copied twice.
mv "$copy/$day" "$copy/29991231T000000Z-${day#*-}"
hour && hour || fail "a snapshot of a clock ahead"
[ "$(folders)" = "29991231T000000Z-${day#*-}" ] && [ -z "$(aside)" ] || fail "a snapshot of a clock ahead: $(folders) $(aside)"
another_snapshot
hour && hour || fail "the day after a clock ahead"
[ "$(folders | wc -l)" = 2 ] && [ "$(folders)" = "$(proven)" ] && [ -z "$(aside)" ] || fail "the day after a clock ahead: $(folders) $(aside)"
back "the day after a clock ahead"
rm -r "${copy:?}/29991231T000000Z-${day#*-}"
keep
another_snapshot

# A file that goes as it is copied: read again, and whole in the end.
cat >"$dir/bin/cp" <<'EOF'
#!/bin/sh
case "$*" in
	*/ltx/9/*) ;;
	*) if [ ! -e "$0.done" ]; then
		: >"$0.done"
		exit 1
	fi ;;
esac
exec /bin/cp "$@"
EOF
chmod +x "$dir/bin/cp"
hour || fail "one file gone under it ended the hour"
[ -e "$dir/bin/cp.done" ] || fail "no file went under it, so this case proves nothing"
settled "a file gone under it"
another_snapshot
printf '#!/bin/sh\ncase "$*" in */ltx/9/*) exec /bin/cp "$@" ;; esac\nexit 1\n' >"$dir/bin/cp"
hour && fail "it counted files it could not copy"
says "could not be copied, 3 times over"
kept "files that cannot be copied"
# A snapshot the drive can't read: once an hour, three times, and no more.
printf '#!/bin/sh\ncase "$*" in */ltx/9/*) echo x >>"%s"; exit 1 ;; esac\nexec /bin/cp "$@"\n' "$dir/reads" >"$dir/bin/cp"
for n in 1 2 3 4 5; do
	hour && fail "it counted a snapshot it could not read"
	kept "a snapshot that cannot be read, hour $n"
done
[ "$(wc -l <"$dir/reads")" = 3 ] || fail "it read a snapshot it can't read $(wc -l <"$dir/reads") times"
back "a snapshot that cannot be read, on a bad day" "$holds"
rm "$dir/bin/cp"
another_snapshot
# A file that came out short, and says it did not.
printf '#!/bin/sh\n/bin/cp "$@" && for last; do :; done && truncate -s -1 "$last"\n' >"$dir/bin/cp"
chmod +x "$dir/bin/cp"
hour && fail "it took a file cut short"
kept "a file cut short"
rm "$dir/bin/cp"
settled "a file cut short, read again the next hour"
another_snapshot

# A write that fails just as it is proven: nothing is taken for proven, and
# nothing goes. A list of recordings cut off as it is written, the same.
for file in proven rows; do
	printf '#!/bin/sh\ncase "$*" in *%s*) exit 1 ;; esac\nexec /bin/sync "$@"\n' "$file" >"$dir/bin/sync"
	chmod +x "$dir/bin/sync"
	hour && fail "it counted what it could not note as proven"
	kept "$file could not be noted"
done
rm "$dir/bin/sync"
# Nor is a list with a line gone, of which sqlite3 says nothing: it is so when
# the disk is full.
real=$(command -v sqlite3)
printf '#!/bin/sh\n%s "$@" | sed "/\\"voice_note_audio\\",/{x;s/^/x/;/^x$/{x;d};x}"\n' "$real" >"$dir/bin/sqlite3"
chmod +x "$dir/bin/sqlite3"
hour && fail "it took a list cut short for whole"
says "it does not restore, or is no database"
kept "a list cut short"
rm "$dir/bin/sqlite3" "$copy/$(folders | tail -n 1)/failed"
# A restore that fails once or twice, for whatever passing reason, is tried
# the next hour.
settled "tried again"
another_snapshot

# A Litestream whose list has a line this script cannot read: refused, not
# half-read.
real=$(command -v litestream)
cat >"$dir/bin/litestream" <<EOF
#!/bin/sh
$real "\$@" | sed '/^9 /a 1      0000000000000002-0000000000000002.ltx  0000000000000002  0000000000000002  3.0 MB  2026-12-23T00:00:00Z'
EOF
chmod +x "$dir/bin/litestream"
hour && fail "it took a list it cannot read"
says "does not read as this script knows it"
rm "$dir/bin/litestream"
kept "another format"
# And one that finds less in the copy than in the backup.
cat >"$dir/bin/litestream" <<EOF
#!/bin/sh
case "\$*" in
	*-dry-run*"file://$copy"*)
		echo '  txid range: 0000000000000001 - 0000000000000001'
		echo 'level  file'
		echo '9      0000000000000001-0000000000000001.ltx  0000000000000001  0000000000000001  100  2026-12-23T00:00:00Z'
		exit
		;;
esac
exec $real "\$@"
EOF
chmod +x "$dir/bin/litestream"
hour && fail "it counted a copy that does not reach as far"
says "does not join up"
kept "a copy that does not reach as far"
rm "$dir/bin/litestream"
settled "put right"

# On the database's own drive it is no second copy.
mkdir "$dir/same"
sh "$dir/copy.sh" "$replica" "$dir/same" "$metrics" once >"$dir/said" 2>&1 && fail "it copied to the same drive"
says "own drive"
[ -z "$(ls "$dir/same")" ] || fail "it wrote to the same drive"
hour || fail "the hour after"
keep

# Two at once: the second does nothing.
exec 8<"$copy"
flock 8
hour && fail "two worked on one copy"
says "another is at work"
exec 8<&-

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
# What was written in the hours after it was proven is in the copy too.
written_after
# Twice: Litestream may have taken a new snapshot in them.
hour && hour || fail "the hours after"
back "the hours after"
keep

# An older backup put back, Litestream's replica left where it was: it has all
# there was when the copy was proven, and not what came in the hours after.
# More came since, so a count would not tell.
sql "PRAGMA wal_checkpoint(TRUNCATE);"
cp "$db" "$dir/older.db"
record 5 9
written_after
hour && hour || fail "what the older backup lacks"
back "what the older backup lacks"
keep
gone first
cp -a "$dir/old/first/replica" "$replica"
cp "$dir/older.db" "$db"
record 50 9
another_snapshot
sleep 4
set_aside "an older backup"

# The same, but all that it lacks is a line of text.
sql "INSERT INTO written_reflection VALUES ('s', 'a', 'kept');"
another_snapshot
settled "before a line is lost"
sql "PRAGMA wal_checkpoint(TRUNCATE);"
cp "$db" "$dir/older.db"
sql "INSERT INTO written_reflection VALUES ('s', 'b', 'lost');"
written_after
hour && hour || fail "the line that the older backup lacks"
back "the line that the older backup lacks"
keep
gone text
cp -a "$dir/old/text/replica" "$replica"
cp "$dir/older.db" "$db"
another_snapshot
sleep 4
hour && hour || fail "a line lost was not copied"
says "1 written_reflection"
grep -q '"s"\|lost' "$dir/said" && fail "it told what the line is"
[ "$(aside)" = "before-$day" ] || fail "the copy with the line went: $(folders) $(aside)"
rm -r "${copy:?}/before-$day"
back "a line lost"
keep

# A session gone with no receipt was lost, not deleted. A note's receipt is
# none of a session's, though both have one id.
sql "INSERT INTO voice_note_deletion VALUES ('s', 'c'); DELETE FROM sessions WHERE id = 'c';"
another_snapshot
hour && hour || fail "a session lost was not copied"
says "1 sessions"
[ "$(aside)" = "before-$day" ] || fail "the copy with the session went: $(folders) $(aside)"
rm -r "${copy:?}/before-$day"
back "a session lost"
keep

# Restored from the copy, the replica moved out of the way as README.md says:
# all of it is there, so nothing is set aside.
gone second
sh "$here/restore.sh" "$copy" "$db" >"$dir/said" 2>&1 || fail "the copy did not restore"
another_snapshot
sleep 4
settled "a restored database"

# Home began again with an empty database, and Litestream went on from where it
# was. In the hours before its next snapshot the new database's files join
# the proven copy: restore.sh sees that, and gives back what was proven.
gone third
cp -a "$dir/old/third/replica" "$replica"
new_database
start
record 1000 9
sleep 4
stop
if [ "$(basename "$(newest)")" = "$(find "$dir/old/third/replica/ltx/9" -name '*.ltx' -printf '%f\n' | sort | tail -n 1)" ]; then
	hour || true
	back "an empty database, the same day" "$holds"
	says "is left out"
fi
another_snapshot
sleep 4
hour || fail "an empty database was not copied"
back "an empty database, that day"
says "WARNING: $day holds"
# Room for the small new one is not room to look at the old.
TEST_SPARE=$(($(free) - 2000000)) hour && fail "it restored the old copy with no room for it"
says "no room to restore $day"
hour || fail "an empty database, the day after"
[ "$(aside)" = "before-$day" ] || fail "an empty database took the copy's place: $(folders) $(aside)"
back "an empty database, the copy before" "$holds" "before-$day"
back "an empty database, its own copy"
rm -r "${copy:?}/before-$day"
keep

# The same, with nothing in the new one yet: a list of nothing lacks
# everything.
gone fourth
cp -a "$dir/old/fourth/replica" "$replica"
new_database
writes=feed
another_snapshot
sleep 4
hour || fail "a bare database was not copied"
[ ! -s "$copy/$(proven | tail -n 1)/rows" ] || fail "it is not bare, so this case proves nothing"
back "a bare database, that day"
says "WARNING: $day holds"
hour || fail "a bare database, the day after"
says "SET ASIDE: before-$day"
[ "$(aside)" = "before-$day" ] || fail "a bare database took the copy's place: $(folders) $(aside)"
[ "$(grep -c '^ *[0-9]* voice_note$' "$dir/said")" = 1 ] || fail "it did not sum up what the bare one lacks"
back "a bare database, the copy before" "$holds" "before-$day"
rm -r "${copy:?}/before-$day"
writes="record 1 1000"
back "a bare database, its own copy"
keep
record 3 9
another_snapshot
settled "after a bare one"

# Audio that went with no receipt, its note left: the copy that has it stays.
sql "DELETE FROM voice_note_audio WHERE rowid = 1;"
another_snapshot
set_aside "audio gone with no receipt"
# The account deleted: its recordings go, and their receipts with them.
sql "BEGIN; DELETE FROM voice_note; DELETE FROM voice_note_audio; DELETE FROM voice_note_deletion; COMMIT;"
record 3 9
another_snapshot
set_aside "an account deleted"

# An older one that no longer restores says nothing of what it held, so it
# stays; while there is no room to look, it stays too, and that is told.
another_snapshot
export TEST_KEEP=1000
hour || fail "the day before it is looked at"
unset TEST_KEEP
before=$(metric database_copy_timestamp_seconds)
TEST_SPARE=$(($(free) - 20000)) hour && fail "it did not tell that an older one is past its time"
says "no room to restore"
[ "$(metric database_copy_timestamp_seconds)" = "$before" ] && [ -d "$copy/$day" ] || fail "with no room to look: $(folders)"
# Nor does one that holds less than when it was proven, as when another
# database's files joined it.
cp "$copy/$day/rows" "$dir/aside/rows"
printf '%s\n' "[\"s\",\"zzz\"]	[\"voice_note\",\"s\",\"zzz\"]" | LC_ALL=C sort -o "$copy/$day/rows" - "$dir/aside/rows"
hour || fail "an older one that holds less than it did"
[ "$(aside)" = "before-$day" ] || fail "an older one that holds less than it did went: $(folders)"
mv "$copy/before-$day" "$copy/$day"
cp "$dir/aside/rows" "$copy/$day/rows"
# A folder that can't be listed is not an empty one.
printf '#!/bin/sh\ncase "$*" in */ltx/9/*) exit 1 ;; esac\nexec /usr/bin/find "$@"\n' >"$dir/bin/find"
chmod +x "$dir/bin/find"
hour && fail "it did not tell of a folder it could not list"
says "could not be looked at"
[ -d "$copy/$day" ] && [ -z "$(aside)" ] || fail "a folder it could not list: $(folders) $(aside)"
rm "$dir/bin/find"
# One of the same name was set aside before: both stay.
mkdir "$copy/before-$day"
# Where it says how many pages there are, so that no disk would hold them.
printf '\377' | dd of="$(find "$copy/$day/ltx" -name '*.ltx' -printf '%f %p\n' | sort -t- -k2 | tail -n 1 | cut -d' ' -f2-)" bs=1 seek=12 conv=notrunc 2>/dev/null
for n in 1 2; do
	hour || fail "an older one that is damaged, hour $n"
	says "try $n of 3"
	[ -d "$copy/$day" ] || fail "an older one was set aside at the first failure"
done
hour || fail "an older one that is damaged"
[ "$(aside)" = "before-$day
before-$day-again" ] || fail "a damaged older one went: $(folders) $(aside)"
rm -r "${copy:?}/before-$day" "${copy:?}/before-$day-again"
back "an older one that is damaged"
keep

# A damaged file from after the snapshot: restore.sh gives back the copy as it
# was proven, and says so.
last=
tries=0
while [ -z "$last" ]; do
	tries=$((tries + 1))
	[ "$tries" -lt 20 ] || fail "nothing was ever copied after the copy was proven"
	written_after
	hour || fail "the last hours"
	upto=$((0x$(cat "$copy/$(proven | tail -n 1)/proven")))
	for file in "$copy/$(proven | tail -n 1)"/ltx/[0-8]/*.ltx; do
		[ ! -e "$file" ] || [ $((0x$(basename "$file" | cut -d- -f1))) -le "$upto" ] || last=$file
	done
done
printf 'xxxx' | dd of="$last" bs=1 seek=120 conv=notrunc 2>/dev/null
rm -f "$dir/back.db"
sh "$here/restore.sh" "$copy" "$dir/back.db" >"$dir/said" 2>&1 || fail "one damaged file kept the whole from being restored"
says "as it was when it was proven"
[ "$(ls "$dir"/back.db*)" = "$dir/back.db" ] || fail "it left its lists behind"
# A copy that gives back less than its proof says: never called good.
list=$copy/$(proven | tail -n 1)/rows
printf '%s\n' "[\"s\",\"zzz\"]	[\"voice_note\",\"s\",\"zzz\"]" | LC_ALL=C sort -o "$list" - "$list"
rm -f "$dir/back.db"
sh "$here/restore.sh" "$copy" "$dir/back.db" "$(proven | tail -n 1)" >"$dir/said" 2>&1 && fail "it called a copy good that lacks a row"
says "nothing was restored"
[ ! -e "$dir/back.db" ] || fail "it left what it does not call good"

# With none proven yet, one that could not be proven stays, and restores.
rm -rf "${copy:?}"
mkdir "$copy"
another_snapshot
needs=$(litestream restore -dry-run -o "$dir/none.db" "file://$replica" | awk '/^[0-9] / { sum += $5 } END { print sum }')
TEST_SPARE=$(($(free) - needs - $(stat -c %s "$db") / 2)) hour && fail "it counted a first copy it did not prove"
says "no room to restore"
[ -n "$(folders)" ] && [ -z "$(proven)" ] || fail "the first copy, not proven: $(folders)"
back "one never proven"
says "NOTE: .* was not proven"
hour || fail "the first proven copy"

# More recordings than SQLite sorts in memory, in a container that can write
# nowhere but its volumes (CI runs this one so).
sql "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30000)
	INSERT INTO voice_note_deletion SELECT hex(randomblob(18)), hex(randomblob(18)) FROM n;"
another_snapshot
hour || fail "many recordings"
[ "$(folders | tail -n 1)" = "$(proven | tail -n 1)" ] && [ "$(wc -l <"$copy/$(proven | tail -n 1)/rows")" -gt 30000 ] || fail "many recordings were not listed"

# A list that is not there is a failure, whichever of the two it is.
(
	. "$here/rows.sh"
	list=$copy/$(proven | tail -n 1)/rows
	lacking "$list" "$list" "$dir/lacks" && [ ! -s "$dir/lacks" ] || fail "a list lacks what is in it"
	lacking "$dir/nowhere" "$list" "$dir/lacks" 2>/dev/null && fail "a list that is not there lacks nothing"
	lacking "$list" "$dir/nowhere" "$dir/lacks" 2>/dev/null && fail "nothing is missing from a list that is not there"
	true
)

# It never writes over a file.
echo mine >"$dir/new-wal"
sh "$here/restore.sh" "$copy" "$dir/new" >"$dir/said" 2>&1 && fail "it restored beside another database's -wal"
[ "$(cat "$dir/new-wal")" = mine ] || fail "it removed another database's -wal"
echo mine >"$dir/there"
sh "$here/restore.sh" "$copy" "$dir/there" >"$dir/said" 2>&1 && fail "it wrote over a file"
[ "$(cat "$dir/there")" = mine ] || fail "it wrote over a file"
echo "copy.sh: every case holds"
