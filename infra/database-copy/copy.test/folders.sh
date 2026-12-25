begin small
config=$dir/between.yml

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
