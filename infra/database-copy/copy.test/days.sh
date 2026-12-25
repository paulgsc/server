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
sql "INSERT INTO game_feed_body VALUES ('a', randomblob(400000)); INSERT INTO sessions VALUES ('s', 'a'), ('s', 'b');"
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
