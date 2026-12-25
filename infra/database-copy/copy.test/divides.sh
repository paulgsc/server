begin large

# What does not plainly go on divides the day (call C2943). Each case is one
# that a review of an earlier shape found, or that this one must hold: what
# divides, and what can still be restored. In all of them no file of the copy
# ever changes, and nothing goes: no 71 hours are over here.
config=$dir/between.yml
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
