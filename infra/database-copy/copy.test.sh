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
# division alone; those of divisions are together below.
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
rm "$copy/$(proven)/rows2"
back "proven with no list"
hour || fail "proven with no list, the hour after"
[ -s "$copy/$(proven)/rows2" ] || fail "it was not proven again"
# The same when another version proved it, which home was put back to: its lists
# have other names, and say other things of the same rows (rows.sql). They are
# not read: every row in them would look lost, or be excused.
sed 's/^[^\t]*\t\["session_deletion"/-\t["session_deletion"/; /\["sessions"/d' "$copy/$(proven)/rows2" | LC_ALL=C sort >"$copy/$(proven)/rows"
grep -q '^-.*"session_deletion"' "$copy/$(proven)/rows" || fail "that list has no receipt, so this case proves nothing"
rm "$copy/$(proven)/rows2"
cp "$copy/$(proven)/rows" "$copy/$(proven)/last"
another=$(proven)
back "proven by another version"
says "all that .* holds"
hour && hour || fail "proven by another version, the hours after"
grep -q '"sessions"' "$copy/$(proven)/rows2" && [ "$(folders)" = "$another" ] && [ -z "$(aside)" ] || fail "it was not proven again with a list of its own: $(folders) $(aside)"
# And one that is closed: restore.sh says that it can't read that list, and it is
# listed again and goes as any other.
another_snapshot
export TEST_KEEP=1000
hour && hour || fail "a day after another version's"
[ "$(proven | wc -l)" = 2 ] && [ -e "$copy/$another/last2" ] || fail "that one did not stay: $(folders)"
rm "$copy/$another/rows2" "$copy/$another/last2" "$copy/$another/listed2"
back "a day after another version's"
says "WARNING: what $another holds was listed by another version"
# A newer one, too, when the older is what is restored.
newer=$(folders | tail -n 1)
mv "$copy/$newer/rows2" "$copy/$newer/rows"
rm -f "$dir/back.db"
sh "$here/restore.sh" "$copy" "$dir/back.db" "$another" >"$dir/said" 2>&1 || fail "the older one does not restore by its name"
says "WARNING: what $newer holds was listed by another version"
mv "$copy/$newer/rows" "$copy/$newer/rows2"
hour || fail "a day after another version's, listed again"
[ -e "$copy/$another/last2" ] && [ -z "$(aside)" ] || fail "that one was not listed again: $(folders) $(aside)"
back "a day after another version's, listed again"
grep -q "WARNING" "$dir/said" && fail "it warns of one that it listed"
unset TEST_KEEP

# A removal cut off half way is finished, and is no loss.
mkdir -p "$copy/gone-20200101T000000Z-1-1/ltx/9"
printf '#!/bin/sh\ncase "$*" in *gone-*) exit 1 ;; esac\nexec /bin/rm "$@"\n' >"$dir/bin/rm"
chmod +x "$dir/bin/rm"
written_after
hour && fail "it did not tell of what would not go"
says "all is copied, but a closed one could not be"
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

# ---------------------------------------------------------------------------
# What does not plainly go on divides the day (call C2943). Each case is one
# that a review of an earlier shape found, or that this one must hold: what
# divides, and what can still be restored. In all of them no file of the copy
# ever changes, and nothing goes: no 71 hours are over here.
config=$dir/between.yml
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
# The large recordings go first, with their receipts: here the whole database
# is written again and again.
sql "BEGIN; INSERT INTO voice_note_deletion SELECT subject_id, note_id FROM voice_note_audio WHERE length(body) > 100000;
	DELETE FROM voice_note WHERE note_id IN (SELECT note_id FROM voice_note_deletion);
	DELETE FROM voice_note_audio WHERE length(body) > 100000; COMMIT; VACUUM;"
record 100 5000
config=$dir/litestream.yml
another_snapshot
settled "without the large recordings"
config=$dir/between.yml

# Nothing was wrong: a VACUUM, or a restart, divides, and nothing is set aside.
case_of "a vacuum"
run "VACUUM;"
passes || fail "a VACUUM"
[ "$(divided)" = 2 ] || fail "a VACUUM did not divide: $(folders)"
now=$(folders | tail -n 1)
[ "$(stat -c %i "$copy/$now/ltx/9/"*)" = "$(stat -c %i "$copy/$day/ltx/9/"*)" ] || fail "the snapshot was copied again, not linked"
# A comparison that fails once takes nothing for a loss, and is told at the end of
# the hour, though the pass begins again after a look and then succeeds.
printf '#!/bin/sh\nrm "$0"\nexit 1\n' >"$dir/bin/comm"
chmod +x "$dir/bin/comm"
passes && fail "a VACUUM, the hour after: it told nothing of a comparison that failed once"
says "could not be held against"
passes || fail "a VACUUM, two hours after"
[ "$(divided)" = 2 ] && [ -e "$copy/$day/last2" ] && [ -z "$(aside)" ] || fail "a VACUUM, the hour after: $(folders) $(aside)"
[ "$(metric database_copy_bytes)" = "$(find "$copy" -type f -printf '%i %s\n' | sort -u | awk '{ sum += $2 } END { print sum }')" ] || fail "what two folders share was counted twice"
gives "a vacuum" || fail "a VACUUM: the line is gone"
grep -q "NOTE" "$dir/said" && fail "it notes what is listed, or is not there"
# A comparison that fails takes nothing for a loss: it is told, and tried again.
# A list that is damaged is made anew.
printf '#!/bin/sh\nexit 1\n' >"$dir/bin/comm"
chmod +x "$dir/bin/comm"
passes && fail "it told nothing of what it could not compare"
says "could not be held against"
[ -z "$(aside)" ] && [ "$(divided)" = 2 ] || fail "a comparison that failed: $(folders) $(aside)"
rm "${dir:?}/bin/comm"
sort -r "$copy/$day/last2" >"$dir/aside/last"
cp "$dir/aside/last" "$copy/$day/last2"
passes || fail "a damaged list"
LC_ALL=C sort -c "$copy/$day/last2" && [ -z "$(aside)" ] || fail "a damaged list was not made anew: $(aside)"
# An hour like any other divides nothing, and restores nothing.
start
sleep 2
hour || fail "before an hour like any other"
hour || fail "before an hour like any other, once more"
was=$(divided)
sql "$(line "as ever")"
sleep 5
passes || fail "an hour like any other"
grep -q integrity "$dir/said" && fail "an hour like any other restored something"
[ "$(divided)" = "$was" ] || fail "an hour like any other divided: $(folders)"
stop
gives "as ever" || fail "an hour like any other: its line is not there"

# An older database put in: it lacks only what came since the proof.
older() {
	rm -f "${db:?}-wal" "${db:?}-shm"
	cp "$dir/older.db" "$db"
	run
}
lost() {
	passes || fail "$1: the hour after"
	[ -n "$(aside)" ] || fail "$1: nothing was set aside: $(folders)"
	gives "$1" && fail "$1: home has the line, so this case proves nothing"
	says "WARNING: before-"
	for one in $(aside); do ! gives "$1" "$one" || return 0; done
	fail "$1: no copy set aside has the line"
}
# In a day not divided yet, as most are.
case_of "before an older one"
config=$dir/litestream.yml
another_snapshot
config=$dir/between.yml
hour || fail "the day of an older one"
folders | tail -n 1 | cut -d- -f4 | grep -q . && fail "that day is divided, so this case proves nothing: $(folders)"
sql "PRAGMA wal_checkpoint(TRUNCATE);"
cp "$db" "$dir/older.db"
run "$(line "an older one")"
passes || fail "the hour before an older one"
older
passes || fail "an older one"
gives "an older one" && fail "home has the line, so this case proves nothing"
says "NOTE: all that $(folders | tail -n 2 | head -n 1) holds was never listed"
passes || fail "an older one, the hour after"
says "SET ASIDE: before-.* holds rows that .* does not"
says "1 written_reflection"
lost "an older one"
# The same with a bare one, whose files are far smaller.
case_of "a bare one"
rm -f "${db:?}" "${db:?}-wal" "${db:?}-shm"
new_database
run
passes || fail "a bare one"
lost "a bare one"
record 100 5000
# In a day not proven yet, and after a VACUUM that no hour could look behind.
case_of "before the proof"
config=$dir/litestream.yml
another_snapshot
config=$dir/between.yml
sql "PRAGMA wal_checkpoint(TRUNCATE);"
cp "$db" "$dir/older.db"
printf '#!/bin/sh\nexit 1\n' >"$dir/bin/sqlite3"
chmod +x "$dir/bin/sqlite3"
run "$(line "unproven")"
passes && fail "it proved a copy it could not list"
day=$(folders | tail -n 1)
run "VACUUM;"
passes && fail "it proved a second copy it could not list"
older
rm "${dir:?}/bin/sqlite3"
passes || fail "an older one in a day not proven"
lost "unproven"

# The whole folder home keeps it in, put back as it was: the replica and
# Litestream's notes too, so numbers are given out again. With its -wal, and
# all that came since merged into one file, as at home the files of level 0 go.
sed 's/interval: 3s/interval: 6s/; 1i l0-retention: 4s\nl0-retention-check-interval: 1s' "$dir/between.yml" >"$dir/lets-go.yml"
put_back() {
	config=$dir/lets-go.yml
	case_of "before $1"
	mkdir "$dir/old/$1"
	# While Litestream has it open: the last to close it takes the -wal away.
	start
	sql "$(line "$1 0")"
	sleep 10
	cp -a "$db" "$db-wal" "$dir/.hopium.db-litestream" "$replica" "$dir/old/$1/"
	stop
	run "$(line "$1")" 14
	passes || fail "$1: the hour before"
	rm -rf "${dir:?}/hopium.db" "${dir:?}/hopium.db-wal" "${dir:?}/hopium.db-shm" "${dir:?}/.hopium.db-litestream" "${dir:?}/replica"
	mv "$dir/old/$1/hopium.db" "$dir/old/$1/.hopium.db-litestream" "$dir/old/$1/replica" "$dir/"
	[ -z "$2" ] || mv "$dir/old/$1/hopium.db-wal" "$dir/"
	start
	for n in 1 2 3 4; do
		sql "$(line "$1 since $n")"
		sleep "$3"
	done
	sleep 14
	stop
	config=$dir/between.yml
	passes || fail "$1: the hour after it was put back"
	lost "$1"
}
put_back "put back" "" 3.5
put_back "put back with the wal" wal 0.2

# The backup is damaged: told, and what came before stays what is restored. Put
# right, the day goes on. A file it needs in two ways, and the snapshot in three.
damaged() {
	case_of "$1"
	bad=$($2)
	cp -p "$bad" "$dir/aside/good"
	$3 "$bad"
	run "$(line "beside $1")"
	passes && fail "$1: it told nothing"
	gives "$1" || fail "$1: what came before is not restored"
	[ -z "$(aside)" ] || fail "$1: a copy was set aside: $(aside)"
	cp -p "$dir/aside/good" "$bad"
	passes || passes || fail "$1: put right, it does not go on"
	gives "beside $1" || fail "$1: put right, it lacks what came meanwhile"
}
needed() { find "$replica/ltx/1" -name '*.ltx' | sort | tail -n 1; }
# As bit rot leaves it: its size and its date as they were.
no_header() {
	dd if=/dev/zero of="$1" bs=100 count=1 conv=notrunc status=none
	touch -r "$dir/aside/good" "$1"
}
damaged "a file cut short" needed "truncate -s 150"
damaged "a file with no header" needed no_header
damaged "a snapshot cut short" newest "truncate -s 5000"
damaged "a snapshot cut to little" newest "truncate -s 3000"
damaged "a snapshot with no header" newest no_header

config=$dir/litestream.yml
another_snapshot
config=$dir/between.yml

# A file of the copy's own is damaged: the next folder takes the backup's.
case_of "damaged here"
own=$(find "$copy/$day/ltx" -name '*.ltx' | sort | tail -n 1)
echo more >>"$own"
hour || fail "a file of its own damaged"
gives "damaged here" || fail "a file of its own damaged: the line is not restored"
says "all that .*-[0-9][0-9] holds"
# It can't be restored to look at it. If its proof lists what the database has
# not, that is a loss, and said so.
cp "$copy/$day/rows2" "$dir/aside/rows"
printf '%s\n' "[\"s\",\"zzz\"]	[\"voice_note\",\"s\",\"zzz\"]" | LC_ALL=C sort -o "$copy/$day/rows2" - "$dir/aside/rows"
for n in 1 2; do hour || fail "a file of its own damaged, hour $n"; done
# In the third hour what it lists can't be compared: that is told and tried
# again, and the folder is not restored a fourth time.
printf '#!/bin/sh\nexit 1\n' >"$dir/bin/comm"
chmod +x "$dir/bin/comm"
for n in 3 4; do
	hour && fail "a list that can't be compared, hour $n: it told nothing"
	says "$day could not be held against"
	[ -z "$(aside)" ] && [ "$(cat "$copy/$day/unseen")" = 3 ] || fail "a list that can't be compared, hour $n: $(aside) $(cat "$copy/$day/unseen")"
done
rm "${dir:?}/bin/comm"
hour || fail "a list that can be compared again"
says "SET ASIDE: before-$day holds rows that .* does not"

# Damage inside a file, past its first bytes, with its size as it was, is not seen
# hour by hour (the guide says so). Litestream runs on in these two, so that no
# whole one comes.
inside() {
	[ "$(stat -c %s "$1")" -gt 8000 ] || fail "$1 is too small to damage past its first bytes"
	printf 'xxxxxxxx' | dd of="$1" bs=1 seek=6000 conv=notrunc 2>/dev/null
}
# The line "$1", and recordings, while Litestream runs on: they come in a file,
# `new`, that is not the whole database. `day` is the folder they belong to.
adds() {
	start
	sleep 2
	hour && hour || fail "$1: before it came"
	day=$(folders | tail -n 1)
	record 5 5000
	sql "$(line "$1")"
	sleep 5
	stop
	new=
	for one in "$replica"/ltx/1/*.ltx; do
		[ -e "$copy/$day/ltx/1/${one##*/}" ] || [ "$(stat -c %s "$one")" -le 8000 ] || new=1/${one##*/}
	done
	[ -n "$new" ] || fail "$1: no new file came, so this case proves nothing"
}
# In the backup, once it was copied: the copy keeps the good one, and goes on.
case_of "before one gone bad in the backup"
adds "one gone bad in the backup"
passes || fail "before one goes bad in the backup"
[ -e "$copy/$day/ltx/$new" ] || fail "that file did not join the day: $(folders)"
was=$(folders)
bad=$replica/ltx/$new
cp -p "$bad" "$dir/aside/good"
inside "$bad"
passes || fail "one gone bad in the backup is told after all: change the guide"
[ "$(folders)" = "$was" ] || fail "one gone bad in the backup divided, and the next folder takes it: $(folders)"
gives "one gone bad in the backup" || fail "one gone bad in the backup: the copy lost its good one"
cp -p "$dir/aside/good" "$bad"
# Before it is copied: it joins the day. What came before it can be restored, as
# the guide says under "The hours in between"; and all of it from the next
# folder, once the backup is right. The same folder stays damaged here because
# Litestream merges into one level in this test. Home has more: there a file put
# right can be merged into a larger one, which the same folder takes.
case_of "before one damaged inside"
adds "one damaged inside"
was=$(folders)
bad=$replica/ltx/$new
cp -p "$bad" "$dir/aside/good"
inside "$bad"
passes || fail "one damaged inside is told after all: change the guide"
[ "$(folders)" = "$was" ] || fail "one damaged inside divided: $(folders)"
from=${new##*/}
upto=$(find "$copy/$day/ltx" -name '*.ltx' -printf '%f\n' | sed 's/.*-//; s/\.ltx$//' | sort | awk -v from="${from%%-*}" '$0 "" < from' | tail -n 1)
rm -f "${dir:?}/back.db"
litestream restore -integrity-check full -txid "$upto" -o "$dir/back.db" "file://$copy/$day" >"$dir/said" 2>&1 || fail "one damaged inside: what came before it does not restore"
[ "$(sqlite3 "$dir/back.db" "SELECT count(*) FROM written_reflection WHERE reflection_id = 'before one damaged inside';")" = 1 ] || fail "one damaged inside: what came before it is not there"
gives "one damaged inside" && fail "it is not damaged, so this case proves nothing"
cp -p "$dir/aside/good" "$bad"
passes || fail "one damaged inside, put right"
gives "one damaged inside" && fail "one damaged inside, put right, is taken anew after all: change the guide"
run "VACUUM;"
passes || fail "one damaged inside, the next folder"
gives "one damaged inside" || fail "one damaged inside, the next folder: its line is not there"

# The data disk dies as it works: the last good copy is what is restored.
case_of "a disk that died"
printf '#!/bin/sh\n/bin/date "$@"\ncame=$?\ncase "$*" in *-r*ltx*) mv "%s" "%s" ;; esac\nexit $came\n' "$replica" "$dir/aside/replica" >"$dir/bin/date"
chmod +x "$dir/bin/date"
passes && fail "it told nothing of a disk that died"
[ -d "$dir/aside/replica" ] || fail "the disk did not die, so this case proves nothing"
rm "${dir:?}/bin/date"
gives "a disk that died" || fail "a disk that died: the line is not restored"
[ -z "$(aside)" ] || fail "a disk that died: $(aside)"
mv "$dir/aside/replica" "$replica"
passes || fail "the disk back"
gives "a disk that died" || fail "the disk back: the line is not restored"

# A file it took, merged since, that is gone from the backup and there again:
# it divides once, and not each time.
case_of "a file that comes and goes"
one=1/0000000000000001-0000000000000001.ltx
cp -p "$(needed)" "$copy/$day/ltx/$one"
passes || fail "a file that went"
[ "$(divided)" = 2 ] || fail "a file that went did not divide: $(folders)"
cp -p "$copy/$day/ltx/$one" "$replica/ltx/$one"
passes || fail "a file that came back"
rm "${replica:?}/ltx/$one"
passes || fail "a file that went again"
[ "$(divided)" = 2 ] && [ -z "$(aside)" ] || fail "a file that comes and goes: $(folders) $(aside)"
# A folder whose rows were listed is closed for good, whatever comes back.
passes || fail "a file that went, the hour after"
rm -r "${copy:?}/$(folders | tail -n 1)"
[ -e "$copy/$day/last2" ] || fail "it was not listed: $(folders)"
passes || fail "a closed folder alone"
[ "$(divided)" = 2 ] || fail "a closed folder took more: $(folders)"
# But for a version from before divisions, which home was put back to: it copies
# into the first folder there is. What it brought is listed too.
last_division
run "VACUUM;"
hour && hour || fail "a closed folder"
day=$(folders | head -n 1)
[ -e "$copy/$day/last2" ] || fail "a closed folder was not listed: $(folders)"
cp -p "$(needed)" "$copy/$day/ltx/1/0000000000000001-0000000000000002.ltx"
# (Its date says nothing.)
touch -d 2020-01-01 "$copy/$day/ltx/1"
passes || fail "a closed folder that another version wrote to"
grep -q integrity "$dir/said" || fail "a closed folder that another version wrote to was not looked at again"
# One of level 0 goes minutes after it was merged: every day has some.
last_division
day=$(folders)
mkdir -p "$copy/$day/ltx/0"
cp -p "$(needed)" "$copy/$day/ltx/0/0000000000000001-0000000000000001.ltx"
passes || fail "a file of level 0 that went"
[ "$(divided)" = 1 ] || fail "a file of level 0 that went divided: $(folders)"
rm "${copy:?}/${day:?}/ltx/0/0000000000000001-0000000000000001.ltx"

# Killed after its first file, and as it divides: the next hour goes on, the
# folder left behind has no gap, and nothing is set aside.
killed() {
	printf '#!/bin/sh\n/bin/mv "$@"\ncame=$?\ncase "$*" in *.part\\ */ltx/*.ltx) kill -KILL $PPID ;; esac\nexit $came\n' >"$dir/bin/mv"
	chmod +x "$dir/bin/mv"
	hour && fail "it was not killed"
	rm "${dir:?}/bin/mv"
}
case_of "killed"
# As it often is: what was written last is not merged yet, so the files are of
# two levels.
n=0
until litestream restore -dry-run -o "$dir/none.db" "file://$replica" | cut -c1 | sort -u | grep -c '^[01]' | grep -qx 2; do
	n=$((n + 1))
	[ "$n" -lt 20 ] || fail "the backup never had files of two levels"
	start
	sql "$(line "killed $n a")"
	sleep 5
	sql "$(line "killed $n b")"
	sleep 1.2
	kill -KILL "$pid"
	wait "$pid" || true
	pid=
done
killed
day=$(folders | tail -n 1)
litestream restore -dry-run -o "$dir/none.db" "file://$copy/$day" >"$dir/said" 2>&1 || fail "a pass cut off left a gap"
run "VACUUM;"
killed
passes || fail "the hour after one cut off as it divided"
passes || fail "two hours after one cut off as it divided"
[ -z "$(aside)" ] || fail "the hour after one cut off: $(folders) $(aside)"
gives "killed $n b" || fail "the hour after one cut off: its line is not there"

# The most folders a snapshot may have: then it stops and tells, removes
# nothing, and goes on with the next snapshot.
case_of "the most"
most=$(folders | cut -d- -f4)
export TEST_MOST=$((${most:-1} + 1))
run "VACUUM;"
passes || fail "the last that may be"
run "VACUUM;"
passes && fail "it passed the most"
says "was divided into $TEST_MOST, so nothing more is copied"
[ "$(divided)" = 2 ] || fail "the most: $(folders)"
gives "the most" || fail "the most: the line is not restored"
config=$dir/litestream.yml
another_snapshot
config=$dir/between.yml
passes || fail "the next snapshot after the most"
unset TEST_MOST

# A disk that can't link: it copies, counts every byte, and refuses if it has
# not the room.
case_of "no links"
printf '#!/bin/sh\nexit 1\n' >"$dir/bin/ln"
chmod +x "$dir/bin/ln"
run "VACUUM;"
has=$(find "$copy" -type f -printf '%i %s\n' | sort -u | awk '{ sum += $2 } END { print sum }')
all=$(litestream restore -dry-run -o "$dir/none.db" "file://$replica" | awk '/^[0-9] / { sum += $5 } END { print sum }')
TEST_LIMIT=$((has + all - $(stat -c %s "$(newest)") / 2)) passes && fail "with no links, it did not count what it copies"
says "no room"
passes || fail "with no links"
[ "$(divided)" = 2 ] && [ "$(stat -c %i "$copy/$(folders | tail -n 1)/ltx/9/"*)" != "$(stat -c %i "$copy/$day/ltx/9/"*)" ] || fail "with no links: $(folders)"
rm "${dir:?}/bin/ln"
gives "no links" || fail "with no links: the line is not there"

# Those of the last two snapshots stay, however many divisions each has: two
# divisions share their files, so they are no two copies.
case_of "two snapshots"
run "VACUUM;"
export TEST_KEEP=0 TEST_LAST=2
hour && hour || fail "two divisions"
[ "$(divided)" = 2 ] || fail "two divisions did not stay: $(folders)"
config=$dir/litestream.yml
another_snapshot
hour && hour || fail "two divisions, the next day"
folders | grep -qx "$day" || fail "two divisions, the next day: $(folders)"
unset TEST_LAST
hour || fail "two divisions, the day they go"
folders | grep -qx "$day" && fail "two divisions, the day they go: $(folders)"
[ -z "$(aside)" ] || fail "two divisions: $(aside)"
unset TEST_KEEP
record 1 3000000
another_snapshot
settled "with a large recording again"
# ---------------------------------------------------------------------------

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
[ ! -s "$copy/$(proven | tail -n 1)/rows2" ] || fail "it is not bare, so this case proves nothing"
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
cp "$copy/$day/rows2" "$dir/aside/rows"
printf '%s\n' "[\"s\",\"zzz\"]	[\"voice_note\",\"s\",\"zzz\"]" | LC_ALL=C sort -o "$copy/$day/rows2" - "$dir/aside/rows"
hour || fail "an older one that holds less than it did"
[ "$(aside)" = "before-$day" ] || fail "an older one that holds less than it did went: $(folders)"
mv "$copy/before-$day" "$copy/$day"
cp "$dir/aside/rows" "$copy/$day/rows2"
rm "$copy/$day/last2"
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
says "could not be restored to see all it holds. Of the rows listed when it was proven, none is missing"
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
list=$copy/$(proven | tail -n 1)/rows2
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
[ "$(folders | tail -n 1)" = "$(proven | tail -n 1)" ] && [ "$(wc -l <"$copy/$(proven | tail -n 1)/rows2")" -gt 30000 ] || fail "many recordings were not listed"

# A list that is not there is a failure, whichever of the two it is.
(
	. "$here/rows.sh"
	list=$copy/$(proven | tail -n 1)/rows2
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
