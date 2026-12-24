begin small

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
cp "$copy/$day/rows" "$dir/aside/rows"
printf '%s\n' "[\"s\",\"zzz\"]	[\"voice_note\",\"s\",\"zzz\"]" | LC_ALL=C sort -o "$copy/$day/rows" - "$dir/aside/rows"
hour || fail "an older one that holds less than it did"
[ "$(aside)" = "before-$day" ] || fail "an older one that holds less than it did went: $(folders)"
mv "$copy/before-$day" "$copy/$day"
cp "$dir/aside/rows" "$copy/$day/rows"
rm "$copy/$day/last"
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
says "could not be restored to see all it holds. Of the rows listed when it was proven, if any, none is missing"
[ "$(aside)" = "before-$day
before-$day-again" ] || fail "a damaged older one went: $(folders) $(aside)"
rm -r "${copy:?}/before-$day" "${copy:?}/before-$day-again"
back "an older one that is damaged"
keep
