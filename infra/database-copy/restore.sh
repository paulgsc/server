#!/bin/sh
# Restores the second copy of home's database (docs/database-copy.md) to a new
# file, and says what came out. It changes nothing in the copy.
#
#   restore.sh <the copy's folder> <the file to write> [<one of its folders>]
#
# It takes the newest folder that restores and holds every row listed in the
# newest proven one (rows.sql; or the receipt that a recording or a session was
# deleted), and
# everything in it. Then it warns of every other copy that lists a row this
# lacks. If a
# proven folder does not give that (a file from after the snapshot is
# damaged, or home began again before the disk was lost), it restores that
# folder as it was when it was proven. Then the one before it. A folder named
# is the only one tried.
set -u
export LC_ALL=C
here=$(dirname "$0")
. "$here/rows.sh"
copy=$1
to=$2
named=${3:-}

say() { echo "restore: $1"; }
for file in "$to" "$to-wal" "$to-shm" "$to-txid" "$to.rows"; do
	[ ! -e "$file" ] || { say "$file is there already, and is not written over" && exit 1; }
done
# The newest first, and those dated in the future, by a clock that was wrong,
# last.
now=$(date -u +%Y%m%dT%H%M%SZ)
folders=${named:-$(cd "$copy" && ls -d 2* 2>/dev/null | awk -v now="$now" '{ print (substr($0, 1, 16) > now ? 0 : 1) " " $0 }' | sort -r | cut -d' ' -f2)}
[ -n "$folders" ] || { say "there is no copy in $copy" && exit 1; }

lists() { rm -f "$to.rows" "$to.rows.ask" "$to.rows.unsorted" "$to.rows.lines" "$to.lacks" "$to.lacks.all"; }
clear() { rm -f "$to" "$to-wal" "$to-shm" "$to-txid" && lists; }
# Restores the folder "$1", as "$2" says, if it holds every row in the
# list "$3". A list that can't be read says no.
take() {
	clear
	litestream restore -integrity-check full $2 -o "$to" "file://$copy/$1" &&
		rows_of "$to" "$to.rows" && lacking "$3" "$to.rows" "$to.lacks" && [ ! -s "$to.lacks" ]
}
unlisted() { say "NOTE: all that $1 holds was never listed, so nothing says whether this has it. Look at it too"; }
# The last lines: what came out, and what else there is.
end() {
	say "$to is $1, checked whole: $(sqlite3 "$to" "SELECT count(*) || ' recordings, the newest stored at ' || coalesce(max(stored_at), 'no time') FROM voice_note_audio LEFT JOIN voice_note USING (subject_id, note_id);")"
	for other in "$copy"/2* "$copy"/before-*; do
		# Nothing by that name; one that can't be read is still told.
		case $other in *'*') continue ;; esac
		# Only by the lists' older names (rows.sql).
		if [ "${other##*/}" != "$folder" ] && [ ! -e "$other/rows2" ] && [ ! -e "$other/last2" ] && { [ -e "$other/rows" ] || [ -e "$other/last" ]; }; then
			say "WARNING: what ${other##*/} holds was listed by another version of these scripts, which this one can't read, so nothing says whether this has it. Look at it before you use this"
			continue
		fi
		case ${other##*/} in
		"$folder") ;;
		before-*) [ -e "$other/last2" ] || unlisted "${other##*/}" ;;
		*) [ ! "${other##*/}" \< "$folder" ] || [ -e "$other/last2" ] || unlisted "${other##*/}" ;;
		esac
		# All it is known to have held or, before that was listed, when proven.
		list=$other/last2
		[ -e "$list" ] || list=$other/rows2
		[ -e "$list" ] || continue
		if ! lacking "$list" "$to.rows" "$to.lacks"; then
			say "WARNING: what ${other##*/} holds can't be read"
		elif [ -s "$to.lacks" ]; then
			say "WARNING: ${other##*/} holds $(wc -l <"$to.lacks") rows that this does not, $(grep -c '"voice_note_audio"' "$to.lacks") of them recordings, and no receipt says they were deleted. Look at it before you use this"
		fi
	done
	lists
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
		if [ ! "$older" \> "$folder" ] && [ -e "$copy/$older/proven" ] && [ -e "$copy/$older/rows2" ]; then
			must=$copy/$older/rows2
			break
		fi
	done
	if take "$folder" "" "$must"; then
		[ "$must" != /dev/null ] || say "NOTE: $folder was not proven by this version of these scripts, and no older one looked at was, so nothing says what it should hold"
		end "all that $folder holds, the last of it from $(find "$copy/$folder/ltx" -type f -printf '%TY-%Tm-%TdT%TH:%TM:%.2TS UTC\n' | sort | tail -n 1)"
	fi
	say "$folder does not restore whole, or lacks what one that was proven holds"
	if [ -e "$copy/$folder/proven" ] && take "$folder" "-txid $(cat "$copy/$folder/proven")" "$must"; then
		say "NOTE: what was copied into $folder after that is left out. docs/database-copy.md, \"The hours in between\", says how to look at it"
		end "$folder as it was when it was proven, $(date -u -r "$copy/$folder/proven" +%Y-%m-%dT%H:%M:%SZ)"
	fi
done
clear
say "nothing was restored"
exit 1
