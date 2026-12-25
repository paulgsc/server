begin small
config=$dir/between.yml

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
