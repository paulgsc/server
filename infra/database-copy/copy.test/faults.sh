# Each thing that goes wrong with an hour, and the hour after.
begin large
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

# What was written in the hours after it was proven is in the copy too.
written_after
# Twice: Litestream may have taken a new snapshot in them.
hour && hour || fail "the hours after"
back "the hours after"
keep
