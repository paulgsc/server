#!/bin/sh
# Restores the second copy of home's database (docs/database-copy.md) to a new
# file, and says what came out. It changes nothing in the copy.
#
#   restore.sh <the copy's folder> <the file to write> [<one of its folders>]
#
# It takes the newest folder that restores and holds every recording listed
# in the newest proven one (or its receipt), and everything in it. Then it
# warns of every other copy that lists a recording this lacks. If a
# proven folder does not give that (a file from after the snapshot is
# damaged, or home began again before the disk was lost), it restores that
# folder as it was when it was proven. Then the one before it. A folder named
# is the only one tried.
set -u
export LC_ALL=C
copy=$1
to=$2
named=${3:-}

say() { echo "restore: $1"; }
for file in "$to" "$to-wal" "$to-shm" "$to-txid" "$to.unsorted" "$to.recordings"; do
	[ ! -e "$file" ] || { say "$file is there already, and is not written over" && exit 1; }
done
# The newest first, and those dated in the future, by a clock that was wrong,
# last.
now=$(date -u +%Y%m%dT%H%M%SZ)
folders=${named:-$(cd "$copy" && ls -d 2* 2>/dev/null | awk -v now="$now" '{ print (substr($0, 1, 16) > now ? 0 : 1) " " $0 }' | sort -r | cut -d' ' -f2)}
[ -n "$folders" ] || { say "there is no copy in $copy" && exit 1; }

clear() { rm -f "$to" "$to-wal" "$to-shm" "$to-txid" "$to.unsorted" "$to.recordings"; }
# Restores the folder "$1", as "$2" says, if it holds every recording in the
# list "$3". A list that can't be read says no.
take() {
	clear
	litestream restore -integrity-check full $2 -o "$to" "file://$copy/$1" &&
		sqlite3 "$to" "SELECT quote(subject_id) || ' ' || quote(note_id) FROM voice_note_audio
			UNION SELECT quote(subject_id) || ' ' || quote(note_id) FROM voice_note_deletion;" >"$to.unsorted" &&
		sort "$to.unsorted" >"$to.recordings" &&
		missing=$(comm -23 "$3" "$to.recordings") && [ -z "$missing" ]
}
# The last lines: what came out, and what else there is.
end() {
	say "$to is $1, checked whole: $(sqlite3 "$to" "SELECT count(*) || ' recordings, the newest stored at ' || coalesce(max(stored_at), 'no time') FROM voice_note_audio LEFT JOIN voice_note USING (subject_id, note_id);")"
	for other in "$copy"/2* "$copy"/before-*; do
		[ -e "$other/recordings" ] || continue
		if ! missing=$(comm -23 "$other/recordings" "$to.recordings"); then
			say "WARNING: which recordings ${other##*/} holds can't be read"
		elif [ -n "$missing" ]; then
			say "WARNING: ${other##*/} holds $(echo "$missing" | wc -l) recordings that this does not, and no receipt says they were deleted. Look at it before you use this"
		fi
	done
	rm -f "$to.unsorted" "$to.recordings"
	for other in "$copy"/2* "$copy"/before-*; do
		[ ! -d "$other" ] || [ "${other##*/}" = "$folder" ] || say "there is also ${other##*/}: name it to restore it"
	done
	exit 0
}

for folder in $folders; do
	[ -d "$copy/$folder/ltx" ] || { say "there is no copy $folder" && continue; }
	# What it must hold: what the newest proven one from here back did.
	must=/dev/null
	for older in $folders; do
		if [ ! "$older" \> "$folder" ] && [ -e "$copy/$older/proven" ]; then
			must=$copy/$older/recordings
			break
		fi
	done
	if take "$folder" "" "$must"; then
		[ "$must" != /dev/null ] || say "NOTE: $folder was not proven, and no older one looked at was, so nothing says which recordings it should hold"
		end "all that $folder holds, the last of it from $(find "$copy/$folder/ltx" -type f -printf '%TY-%Tm-%TdT%TH:%TM:%.2TS UTC\n' | sort | tail -n 1)"
	fi
	say "$folder does not restore whole, or holds fewer recordings than one that was proven"
	if [ -e "$copy/$folder/proven" ] && take "$folder" "-txid $(cat "$copy/$folder/proven")" "$must"; then
		say "NOTE: what was copied into $folder after that is left out. docs/database-copy.md, \"The hours in between\", says how to look at it"
		end "$folder as it was when it was proven, $(date -u -r "$copy/$folder/proven" +%Y-%m-%dT%H:%M:%SZ)"
	fi
done
clear
say "nothing was restored"
exit 1
