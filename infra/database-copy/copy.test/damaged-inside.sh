begin small
config=$dir/between.yml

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
