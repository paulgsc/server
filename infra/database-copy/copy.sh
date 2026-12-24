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
# A folder stays KEEP, the 71 hours the owner gave the backup itself, and the
# last LAST proven ones stay however old. Then it goes, if the newest proven
# one holds every row it does of the account's records that are only ever
# added to, and every study session (rows.sql), or the receipt that the
# recording or the session was deleted. It is
# restored once more to see that. If a row is missing, or it can't be told,
# the folder is set aside and stays until a person lets it go. So neither a
# home that began again with an empty database nor an older backup put back
# takes a recording or a written word with it.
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
# While Litestream takes no new snapshot, no copy follows the last: two stay.
LAST=2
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
# Full, if it can't be read.
used() { sizes=$(find "$copy" -type f -printf '%s + ') && echo $((${sizes}0)) || echo "$LIMIT"; }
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
# Whether the list "$2" holds, or accounts for, every row of the list "$1". A
# list that can't be read says no.
all_in() { lacking "$1" "$2" "$copy/lacks" && [ ! -s "$copy/lacks" ]; }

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

# One file into the folder "$1", whole or not at all.
take() {
	mkdir -p "$1/ltx/$2" || return 1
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
	restored "$1" "$1/rows" && note "$1/proven" "$2"
	came=$?
	[ "$came" != 0 ] || return 0
	[ "$came" = 2 ] || failed "$1/failed"
	[ "$came" = 2 ] || say "it does not restore, or is no database of home's: try $(cat "$1/failed") of $TRIES"
	return 1
}

# The folders taken over KEEP ago and before the last LAST proven ones, held
# against the newest of those. One dated in the future, by a clock that was
# wrong, waits for its date.
tidy() {
	# What a removal cut off left. If it will not go, the rest is seen to first.
	left=0
	for gone in "$copy"/gone-2*; do
		[ ! -e "$gone" ] || rm -rf "${copy:?}/${gone##*/}" || left=1
	done
	now=$(date -u +%Y%m%dT%H%M%SZ) && until=$(date -u -d "@$(($(date +%s) - KEEP))" +%Y%m%dT%H%M%SZ) || return 1
	provens=
	for proven in "$copy"/2*/proven; do
		one=${proven%/proven}
		name=${one##*/}
		[ ! -e "$proven" ] || [ "${name%%-*}" \> "$now" ] || provens="$one $provens"
	done
	# The newest first: that one, and the oldest of the last LAST.
	newest=${provens%% *}
	stays=$(echo "$provens" | cut -d' ' -f"$LAST")
	[ -n "$stays" ] || return "$left"
	for old in "$copy"/2*; do
		name=${old##*/}
		[ "$old" \< "$stays" ] && [ ! "${name%%-*}" \> "$until" ] || continue
		# Never whole: nothing can be restored from it.
		whole=$(find "$old" -path '*/ltx/9/*.ltx') || return 1
		if [ -z "$whole" ] && [ ! -e "$old/proven" ]; then
			let_go "$old" || return 1
			continue
		fi
		restored "$old" "$copy/held"
		came=$?
		[ "$came" != 2 ] || return 1
		if [ "$came" = 1 ]; then
			failed "$old/unseen" || return 1
		fi
		if [ "$came" = 1 ] && may "$old/unseen"; then
			say "$name could not be restored to look at it: try $(cat "$old/unseen") of $TRIES"
			continue
		fi
		# It goes only if it was seen to hold nothing the newest lacks. What it
		# held when it was proven must be there still, too: if not, another
		# database's files joined it since, and what was there between can't
		# be told.
		if [ "$came" = 0 ] && all_in "$copy/held" "$newest/rows" && { [ ! -e "$old/proven" ] || all_in "$old/rows" "$copy/held"; }; then
			let_go "$old" || return 1
		else
			to=before-$name
			while [ -e "$copy/$to" ]; do to=$to-again; done
			mv "$old" "$copy/$to" || return 1
			say "SET ASIDE: $to holds what the database does not, or can't be read whole"
			# Which tables, and how many rows of each: never the rows.
			[ "$came" != 0 ] || sed -E 's/^[^\t]*\t\["([a-z_]+)".*/\1/' "$copy/lacks" | sort | uniq -c
		fi
	done
	rm -f "$copy/held" "$copy/lacks" "$copy/lacks.all"
	return "$left"
}

pass() {
	at=$(date +%s)
	rm -f "$copy/held" "$copy/lacks" "$copy/lacks.all"
	# Proven before its rows were listed (#1709 alone): proven again.
	for proven in "$copy"/2*/proven; do
		[ ! -e "$proven" ] || [ -e "${proven%/proven}/rows" ] || rm -f "$proven"
	done
	find "$copy" -name '*.part' -type f -delete
	if ! plan "$replica" "$copy/wanted"; then
		say "the backup does not give a whole copy, so nothing was copied"
		return 1
	fi
	goal=$reached
	read -r _ snapshot bytes <"$copy/wanted"
	source=$replica/ltx/9/$snapshot
	# The snapshot's folder: the one that holds it, by its first bytes, which
	# say when it was taken and of what. Its date does not: Litestream sets it
	# just after it has named the file.
	folder=
	for held in "$copy"/2*-"${snapshot%.ltx}"; do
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
	tidy
	tidied=$?
	needs=0
	while read -r level name bytes; do
		if [ ! -e "$folder/ltx/$level/$name" ]; then
			needs=$((needs + bytes))
		elif [ "$(size "$folder/ltx/$level/$name")" != "$bytes" ]; then
			say "the backup's $level/$name is not the one copied before, so nothing was copied"
			return 1
		fi
	done <"$copy/wanted"
	if [ $(($(used) + needs)) -gt "$LIMIT" ] || [ $(($(free) - needs)) -lt "$SPARE" ]; then
		say "no room: it needs $needs bytes more, holds $(used), may hold $LIMIT, and must leave $SPARE of the $(free) free"
		return 1
	fi
	# The snapshot last: it takes minutes, and Litestream merges the small
	# files away meanwhile.
	sort -n "$copy/wanted" >"$copy/order" || return 1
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
	if [ "$tidied" != 0 ]; then
		say "all is copied, but one past its time could not be looked at or let go"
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
		echo "# HELP database_copy_aside A copy that holds what the database does not, kept until a person lets it go."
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
	while :; do
		pass
		ended=$?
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
