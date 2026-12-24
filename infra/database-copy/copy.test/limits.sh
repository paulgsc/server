begin small
config=$dir/between.yml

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
