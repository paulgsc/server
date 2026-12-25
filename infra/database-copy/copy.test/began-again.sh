begin large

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
