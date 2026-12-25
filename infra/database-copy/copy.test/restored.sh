begin small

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
