#!/bin/sh
# The second copy of home's database, on the computer's other disk
# (server#1664, part 2). The owner, 2026-12-23: "yes, set up the second copy
# on the other disk".
#
#   copy.sh <Litestream's replica> <the copy's folder> <metrics folder> [once]
#
# Every hour it copies what Litestream's replica holds: the newest snapshot
# and what was written after it, which is the whole database, recordings
# included. It never opens the database, and those files never change once
# they are written. Litestream says itself which files make a whole copy
# (`restore -dry-run`), and refuses if one is missing.
#
# Each of Litestream's daily snapshots gets a folder of its own here, and in it
# nothing is ever removed or written over. A new one is proven: the whole of
# it is restored to a file, SQLite checks that, and its rows are listed.
#
# It never judges what comes, only divides (call C2943). A folder takes what
# plainly goes on from it (`goes_on`). Anything else, whatever the reason,
# leaves it closed as it is, and a new folder begins, with links to the files
# the two share. So another database put in place of home's joins no copy of
# the one before, and where nothing was wrong a division costs two restores.
#
# A closed folder never changes, so it is restored once more, its rows are
# listed (`last2`), and the newest proven one must hold each of them that is of
# the account's records only ever added to, or a study session (rows.sql), or
# the receipt that the recording or the session was deleted. If a row is
# missing, or it can't be told, the folder is set aside and stays until a
# person lets it go. Otherwise it goes after KEEP, the 71 hours the owner gave
# the backup itself, but those of the last LAST snapshots stay however old. So
# neither a home that began again with an empty database nor an older backup
# put back takes a recording or a written word with it.
#
# THIS IS A DISCARD SITE (docs/schema.md, "Discard sites").
#
# It writes only to the copy's folder and refuses, loudly, rather than fill
# the disk home itself runs from: LIMIT is the most the copies may take, and
# SPARE is what it leaves free. docs/database-copy.md says what is told, and
# restore.sh restores.
set -u
replica=$1
copy=$2
metrics=$3
once=${4:-}

GIB=1073741824
LIMIT=$((60 * GIB))
SPARE=$((20 * GIB))
KEEP=$((71 * 3600))
# While Litestream takes no new snapshot, no copy follows the last: those of
# two snapshots stay, which share no file.
LAST=2
# The most folders of one snapshot. Then nothing more is copied until the next,
# and that is told; none is removed to make way.
MOST=12
EVERY=3600
# How often one snapshot is read or proven that would not be: once an hour,
# this many times, and then no more until the next (docs/home-compute.md,
# invariant 7).
TRIES=3
# A pass is started again when Litestream merged a small file away under it.
AGAIN=3

say() { echo "database-copy: $1"; }
size() { stat -c %s "$1"; }
free() { echo $(($(stat -f -c '%a * %S' "$copy"))); }
# A file that folders share counts once. Full, if it can't be read.
used() { sizes=$(find "$copy" -type f -printf '%i %s + \n') && echo $(($(echo "$sizes" | sort -u | cut -d' ' -f2- | tr -d '\n')0)) || echo "$LIMIT"; }
# One folder of the copy's own, by its name, and nothing else. Under another
# name first, so that one cut off half gone is not taken for a loss: the next
# pass takes the rest.
let_go() {
	case ${1##*/} in
		2[0-9][0-9][0-9][0-9][0-9][0-9][0-9]T*) mv "$copy/${1##*/}" "$copy/gone-${1##*/}" && rm -rf "${copy:?}/gone-${1##*/}" ;;
	esac
}
# A small file, whole or as it was.
note() {
	printf '%s\n' "$2" >"$1.part" && sync "$1.part" && mv "$1.part" "$1" && return 0
	rm -f "$1.part"
	return 1
}
# The files a whole restore from "$1" needs, into "$2" as "<level> <name>
# <bytes>" lines, the snapshot first, and how far it reaches into `reached`.
# Refused unless every line of Litestream's own list was read: one missed is
# one not copied.
plan() {
	litestream restore -dry-run -o "$copy/none.db" "file://$1" >"$copy/plan" || return 1
	sed -nE 's/^([0-9]) +([0-9a-f]{16}-[0-9a-f]{16}\.ltx) +[0-9a-f]{16} +[0-9a-f]{16} +([0-9]+) +[0-9]{4}-.*/\1 \2 \3/p' "$copy/plan" >"$2" || return 1
	reached=$(sed -nE 's/^ *txid range: [0-9a-f]{16} - ([0-9a-f]{16})$/\1/p' "$copy/plan")
	[ "$(sed -n '1s/ .*//p' "$2")" = 9 ] &&
		[ "$(wc -l <"$2")" = "$(sed '1,/^level /d; /^$/d' "$copy/plan" | wc -l)" ] &&
		[ -n "$reached" ] && [ "$(sed -nE '$s/.*-([0-9a-f]{16})\.ltx .*/\1/p' "$2")" = "$reached" ] && return 0
	say "Litestream's list of files does not read as this script knows it"
	return 1
}

# Whether the backup plainly goes on from the folder "$1": every file the folder
# took is there and the same, by its size and its first bytes, which say when it
# was written; and nothing new could be the whole database again. Litestream
# lets the files of level 0 go within minutes, once merged; the others stay as
# long as the snapshot before them.
#
# It writes the whole database once more after a restart or a VACUUM, and just
# so when another database was put under it. A file ends with an index of its
# pages, the index's size in bytes, and 16 bytes more. A page takes three bytes
# or more there, however little room its content takes, so a whole database is
# never missed.
#
# Damage further inside a file is not looked for here: comparing the two does not
# say which is the good one, and a new folder would take the backup's.
goes_on() {
	# Closed for good once its rows were listed.
	[ ! -e "$1/last2" ] || return 1
	find "$1/ltx" -name '*.ltx' -printf '%P %s\n' >"$copy/took" || return 1
	while read -r one bytes; do
		theirs=$replica/ltx/$one
		case $one in 0/*) [ -e "$theirs" ] || continue ;; esac
		[ "$(size "$theirs" 2>/dev/null)" = "$bytes" ] && cmp -s -n 4096 "$1/ltx/$one" "$theirs" || return 1
	done <"$copy/took"
	# With no snapshot yet, there is nothing to keep apart.
	[ -e "$1/ltx/9/$snapshot" ] || return 0
	while read -r level name _; do
		[ ! -e "$1/ltx/$level/$name" ] || continue
		pages=$(od -A n -j 12 -N 4 -t u4 --endian=big "$replica/ltx/$level/$name") &&
			index=$(tail -c 24 "$replica/ltx/$level/$name" | od -A n -N 8 -t u8 --endian=big) &&
			[ "$index" -gt 0 ] && [ "$index" -lt $((pages * 3)) ] || return 1
	done <"$copy/wanted"
}

# One file into the folder "$1", whole or not at all: the backup's, or a link to
# the same one in the folder before.
take() {
	mkdir -p "$1/ltx/$2" || return 1
	! grep -qx "$2/$3" "$copy/links" || ! ln "$before/ltx/$2/$3" "$1/ltx/$2/$3" || return 0
	cp --preserve=timestamps "$replica/ltx/$2/$3" "$1/ltx/$2/$3.part" &&
		chmod 644 "$1/ltx/$2/$3.part" &&
		[ "$(size "$1/ltx/$2/$3.part")" = "$4" ] &&
		sync "$1/ltx/$2/$3.part" &&
		mv "$1/ltx/$2/$3.part" "$1/ltx/$2/$3" && return 0
	rm -f "$1/ltx/$2/$3.part"
	return 1
}

# Whether "$1" may be tried again, and counting that it failed.
may() { [ "$(cat "$1" 2>/dev/null || echo 0)" -lt "$TRIES" ]; }
failed() { note "$1" $(($(cat "$1" 2>/dev/null || echo 0) + 1)); }

# Restores the whole of the folder "$1", checks it, and lists its rows in "$2".
# 2 if there is no room to.
restored() {
	# What it takes: the last file says the page size and how many pages the
	# database has after it (LTX's header, bytes 8 to 15).
	last=$(find "$1/ltx" -name '*.ltx' -printf '%f %p\n' | sort -t- -k2 | tail -n 1 | cut -d' ' -f2-) &&
		needs=$(od -A n -j 8 -N 8 -t u4 --endian=big "$last" | { read -r page pages && [ "$page" -ge 512 ] && [ "$page" -le 65536 ] && echo $((page * pages)); }) || return 1
	# A hundred times what the files take is no size, but a damaged file: an
	# all-empty database of 4 KiB pages, SQLite's own size, comes to 73.
	held=$(find "$1/ltx" -type f -printf '%s + ') && [ "$needs" -le $((100 * (${held}0))) ] || return 1
	if [ $(($(free) - needs)) -lt "$SPARE" ]; then
		say "no room to restore ${1##*/}: it needs $needs bytes for a while, and must leave $SPARE of the $(free) free. If that is no size for it, its last file is damaged"
		return 2
	fi
	tried=$copy/tried/hopium.db
	# Lists too long for memory go to a file, and the container can write
	# nowhere but its volumes.
	export TMPDIR="$copy/tried"
	mkdir -p "$copy/tried" &&
		litestream restore -integrity-check full -o "$tried" "file://$1" 2>&1 &&
		rows_of "$tried" "$copy/tried/rows" &&
		sync "$copy/tried/rows" &&
		mv "$copy/tried/rows" "$2"
	came=$?
	rm -rf "${copy:?}/tried"
	[ "$came" = 0 ]
}

# The proof that the folder "$1", which reaches the transaction "$2",
# restores. `proven` is written last, and only here.
prove() {
	restored "$1" "$1/rows2" && note "$1/proven" "$2"
	came=$?
	[ "$came" != 0 ] || return 0
	[ "$came" = 2 ] || failed "$1/failed"
	[ "$came" = 2 ] || say "it does not restore, or is no database of home's: try $(cat "$1/failed") of $TRIES"
	return 1
}

# The snapshot the folder "$1" is of: its name, less which division it is.
of() { basename "$1" | cut -d- -f1-3; }

# Sorts "$1" into "$2", each line once. Lists too long for memory go to a file,
# and the container can write nowhere but its volumes.
unique() {
	mkdir -p "$copy/tried" && TMPDIR=$copy/tried sort -S 64M -u "$1" >"$2"
	came=$?
	rm -rf "${copy:?}/tried"
	[ "$came" = 0 ]
}
files_in() { find "$1/ltx" -name '*.ltx' | wc -l; }
# Lists in `last2` every row the closed folder "$1" is known to have held: now,
# restored whole, and when it was proven. 2 if there is no room to restore it.
look_at() {
	restored "$1" "$copy/held" || return
	[ ! -e "$1/rows2" ] || cat "$1/rows2" >>"$copy/held" || return 1
	unique "$copy/held" "$1/last2.part" && sync "$1/last2.part" && note "$1/listed2" "$(files_in "$1")" && mv "$1/last2.part" "$1/last2" || return 1
}

# The folders before the newest proven one are closed: each is held against
# that one, and goes once it is KEEP old and not of the last LAST snapshots. One
# dated in the future, by a clock that was wrong, waits for its date.
tidy() {
	# What a removal cut off left. If it will not go, the rest is seen to first.
	left=0
	for gone in "$copy"/gone-2*; do
		[ ! -e "$gone" ] || rm -rf "${copy:?}/${gone##*/}" || left=1
	done
	now=$(date -u +%Y%m%dT%H%M%SZ) && until=$(date -u -d "@$(($(date +%s) - KEEP))" +%Y%m%dT%H%M%SZ) || return 1
	newest=
	# By the folders' own names: with "/proven" behind them, the first division
	# would sort after the others.
	for one in "$copy"/2*; do
		name=${one##*/}
		[ ! -e "$one/proven" ] || [ "${name%%-*}" \> "$now" ] || { newest=$one && of "$one"; }
	done >"$copy/snapshots"
	stays=$(sort -ru "$copy/snapshots" | sed -n "${LAST}p")
	for old in "$copy"/2*; do
		[ "$old" \< "$newest" ] || continue
		name=${old##*/}
		# Never whole: nothing can be restored from it.
		whole=$(find "$old" -path '*/ltx/9/*.ltx') || return 1
		if [ -z "$whole" ] && [ ! -e "$old/proven" ]; then
			let_go "$old" || return 1
			continue
		fi
		# Listed again if the list is damaged, or if the folder has more files than
		# then: a version of this script from before divisions, which home was put
		# back to, may have copied into it.
		if sort -c "$old/last2" 2>/dev/null && [ "$(cat "$old/listed2")" = "$(files_in "$old")" ]; then
			seen=0
		else
			rm -f "$old/last2"
			# Once an hour, however often the pass begins again.
			case "$looked " in *" $name "*) continue ;; esac
			seen=1
			if may "$old/unseen"; then
				look_at "$old"
				seen=$?
				[ "$seen" != 2 ] || return 1
				looked="$looked $name"
				[ "$seen" = 0 ] || failed "$old/unseen" || return 1
				if [ "$seen" != 0 ] && may "$old/unseen"; then
					say "$name could not be restored to look at it: try $(cat "$old/unseen") of $TRIES"
					continue
				fi
			fi
		fi
		list=$old/last2
		if [ "$seen" != 0 ]; then
			list=$copy/held
			: >"$list"
			[ ! -e "$old/rows2" ] || unique "$old/rows2" "$list" || list=
		fi
		if [ -z "$list" ] || ! lacking "$list" "$newest/rows2" "$copy/lacks"; then
			say "$name could not be held against ${newest##*/}: a list can't be read"
			left=1
			continue
		fi
		if [ -s "$copy/lacks" ]; then
			why="holds rows that ${newest##*/} does not, and no receipt says they were deleted"
		elif [ "$seen" = 0 ]; then
			if [ "$(of "$old")" \< "$stays" ] && [ ! "${name%%-*}" \> "$until" ]; then
				let_go "$old" || return 1
			fi
			continue
		else
			why="could not be restored to see all it holds, and no list this version reads says what it held"
			[ ! -e "$old/rows2" ] || why="could not be restored to see all it holds. Of the rows listed when it was proven, none is missing"
		fi
		to=before-$name
		while [ -e "$copy/$to" ]; do to=$to-again; done
		mv "$old" "$copy/$to" || return 1
		say "SET ASIDE: $to $why"
		# Which tables, and how many rows of each: never the rows.
		sed -E 's/^[^\t]*\t\["([a-z_]+)".*/\1/' "$copy/lacks" | sort | uniq -c
	done
	return "$left"
}

pass() {
	at=$(date +%s)
	rm -f "$copy/held" "$copy/lacks" "$copy/lacks.all"
	# Proven before its rows were listed (#1709 alone), or by a version whose
	# lists say other things and have other names (rows.sql): proven again.
	for proven in "$copy"/2*/proven; do
		[ ! -e "$proven" ] || [ -e "${proven%/proven}/rows2" ] || rm -f "$proven"
	done
	find "$copy" -name '*.part' -type f -delete
	if ! plan "$replica" "$copy/wanted"; then
		say "the backup does not give a whole copy, so nothing was copied"
		return 1
	fi
	goal=$reached
	read -r _ snapshot _ <"$copy/wanted"
	source=$replica/ltx/9/$snapshot
	# The snapshot's folder: the last that holds it, by its first bytes, which
	# say when it was taken and of what. Its date does not: Litestream sets it
	# just after it has named the file.
	folder=
	for held in "$copy"/2*-"${snapshot%.ltx}" "$copy"/2*-"${snapshot%.ltx}"-[0-9][0-9]; do
		cmp -s -n 4096 "$held/ltx/9/$snapshot" "$source" && folder=$held
	done
	taken=$(date -u -r "$source" +%Y%m%dT%H%M%SZ) || return 2
	[ -n "$folder" ] || folder=$copy/$taken-${snapshot%.ltx}
	for proven in "$copy"/2*/proven; do
		[ -e "$proven" ] || continue
		had=$(basename "${proven%/proven}")
		# Home's drive can have its newest file out of sight for a moment. A
		# date still to come is a clock's that was wrong, and says nothing.
		if [ "${had%%-*}" \> "$(basename "$folder" | cut -d- -f1)" ] && [ ! "${had%%-*}" \> "$(date -u +%Y%m%dT%H%M%SZ)" ]; then
			say "the backup's newest snapshot, of $taken, is older than the copy's, so nothing was copied"
			return 1
		fi
	done
	# Before the new one, which may need the room.
	before=$looked
	tidy || tidied=1
	# A look takes minutes, and Litestream merged files away meanwhile: what
	# there is to copy is asked again.
	[ "$looked" = "$before" ] || return 3
	before=
	while [ -d "$folder/ltx" ] && ! goes_on "$folder"; do
		[ ! -e "$folder/ltx/9/$snapshot" ] || before=$folder
		division=$(basename "$folder" | cut -d- -f4)
		division=${division#0}
		if [ "${division:-1}" -ge "$MOST" ]; then
			say "the snapshot $snapshot was divided into $MOST, so nothing more is copied until the next one"
			return 1
		fi
		folder=$copy/$(of "$folder")-$(printf %02d $((${division:-1} + 1)))
		say "${folder##*/} begins: what came does not plainly go on from the one before"
	done
	# What the folder before has the same, whole, is linked, where the disk can.
	needs=0
	: >"$copy/links"
	if [ -n "$before" ]; then
		ln "$copy/links" "$copy/link.part" 2>/dev/null || before=
	fi
	while read -r level name bytes; do
		[ ! -e "$folder/ltx/$level/$name" ] || continue
		if [ -n "$before" ] && cmp -s "$before/ltx/$level/$name" "$replica/ltx/$level/$name"; then
			echo "$level/$name" >>"$copy/links"
		else
			needs=$((needs + bytes))
		fi
	done <"$copy/wanted"
	if [ $(($(used) + needs)) -gt "$LIMIT" ] || [ $(($(free) - needs)) -lt "$SPARE" ]; then
		say "no room: it needs $needs bytes more, holds $(used), may hold $LIMIT, and must leave $SPARE of the $(free) free"
		return 1
	fi
	# The snapshot last: it takes minutes, and Litestream merges the small
	# files away meanwhile. Those in the order they were written: a pass cut off
	# leaves no gap.
	{ sed '/^9 /d' "$copy/wanted" | sort -k 2,2 && sed -n '/^9 /p' "$copy/wanted"; } >"$copy/order" || return 1
	while read -r level name bytes; do
		[ ! -e "$folder/ltx/$level/$name" ] || continue
		if [ "$level" != 9 ]; then
			take "$folder" "$level" "$name" "$bytes" || return 2
			continue
		fi
		if ! may "$folder/unread"; then
			say "the snapshot $name could not be read $TRIES times, so it is not read again: the next one is"
			return 1
		fi
		if ! take "$folder" "$level" "$name" "$bytes"; then
			failed "$folder/unread"
			say "the snapshot $name could not be read whole"
			return 1
		fi
	done <"$copy/order"
	if ! plan "$folder" "$copy/have" || [ "$reached" != "$goal" ]; then
		say "the copy does not join up to transaction $goal"
		return 1
	fi
	if [ ! -e "$folder/proven" ]; then
		if ! may "$folder/failed"; then
			say "the snapshot $snapshot did not restore $TRIES times, so it is not tried again: the next one is"
			return 1
		fi
		prove "$folder" "$goal" || return 1
	fi
	# Told as a copy that is behind, so that nothing stays past its time unsaid.
	if [ -n "$tidied" ]; then
		say "all is copied, but a closed one could not be looked at or let go"
		return 1
	fi
	note "$copy/copied" "$at" || return 1
	say "holds the database up to transaction $goal, $(used) bytes"
}

# For node_exporter's textfile collector: written whole, then renamed.
tell() {
	{
		if [ -s "$copy/copied" ]; then
			echo "# HELP database_copy_timestamp_seconds When the second copy, proven to restore, last held everything the backup did."
			echo "# TYPE database_copy_timestamp_seconds gauge"
			echo "database_copy_timestamp_seconds $(cat "$copy/copied")"
		fi
		proven=$(for one in "$copy"/2*/proven; do [ ! -e "$one" ] || stat -c %Y "$one"; done | sort -n | tail -n 1)
		if [ -n "$proven" ]; then
			echo "# HELP database_copy_proven_timestamp_seconds When a restore from the second copy last came out whole."
			echo "# TYPE database_copy_proven_timestamp_seconds gauge"
			echo "database_copy_proven_timestamp_seconds $proven"
		fi
		echo "# HELP database_copy_aside A copy that holds what the newest proven one did not, or that could not be restored to see, kept until a person lets it go."
		echo "# TYPE database_copy_aside gauge"
		for one in "$copy"/before-*; do
			[ ! -e "$one" ] || echo "database_copy_aside{copy=\"${one##*/}\"} 1"
		done
		echo "# HELP database_copy_bytes What the second copy takes on its disk."
		echo "# TYPE database_copy_bytes gauge"
		echo "database_copy_bytes $(used)"
	} >"$metrics/database_copy.prom.part" &&
		[ "$(tail -n 1 "$metrics/database_copy.prom.part" | cut -d' ' -f1)" = database_copy_bytes ] &&
		mv "$metrics/database_copy.prom.part" "$metrics/database_copy.prom"
}

hour() {
	exec 9<"$copy"
	if ! flock --nonblock 9; then
		say "another is at work on this copy, so nothing was done"
		return 1
	fi
	rm -rf "${copy:?}/tried"
	# A copy on the same drive is no second copy, so it is not made. The
	# folder's own device, whatever its path says.
	if [ "$(stat -c %d "$copy")" = "$(stat -c %d "$replica")" ]; then
		say "$copy is on the database's own drive, so nothing was copied"
		tell
		return 1
	fi
	tries=0
	looked=
	tidied=
	while :; do
		pass
		ended=$?
		[ "$ended" != 3 ] || continue
		tries=$((tries + 1))
		[ "$ended" = 2 ] && [ "$tries" -lt "$AGAIN" ] || break
	done
	[ "$ended" != 2 ] || say "a file could not be copied, $AGAIN times over"
	tell
	return "$ended"
}

# Readable by all who can reach the volume, which is root alone: a restore
# runs as file_host's uid, and Litestream's own files are its uid's alone.
umask 022
export LC_ALL=C
here=$(dirname "$0")
. "$here/rows.sh"
trap 'exit 0' TERM INT
if [ -n "$once" ]; then
	hour
	exit
fi
while :; do
	hour &
	wait $!
	sleep "$EVERY" &
	wait $!
done
