#!/bin/sh
# How the litestream container starts (infra/compose/litestream.yml):
# remove the copies of the database Litestream was stopped while writing,
# then become Litestream.
#
#   start.sh <its socket's directory> <the replica's directory> <litestream's arguments...>
#
# THIS IS A DISCARD SITE (docs/schema.md, "Discard sites"; server#1675). The
# owner, 2026-12-23: "yes, delete the half-finished backup copies".
#
# Litestream writes each file of its replica as <min>-<max>.ltx.tmp and
# renames it once it is whole. Stopped in between, it leaves the .tmp, and
# neither its next start nor its retention removes one (0.5.18): a snapshot
# cut off is nearly the whole database, a deleted account's rows included,
# kept for good. No Litestream reads one, a restore included.
#
# Only before a `replicate`, and only while no other started here runs: each
# holds a shared lock on its socket's directory, which every container of
# this service shares, and one started beside it (`compose run`) must not
# take the file it is writing. The lock is this shell's, and exec hands it on.
# The one hole: a start that waited 5 s on another's clearing runs without the
# lock, and says so.
#
# Nothing here may keep Litestream from starting: no backup is worse than a
# file too many. Hence `command exec`: a plain one that fails ends the shell.
#
# Only that name, at a level's folder, a file and never a link, on a path
# with no link in it. A finished file (.ltx) never matches.
set -u
shared=$1
replica=$2
shift 2

say() { echo "start.sh: $1" >&2; }

# The unfinished copies, and what to do with each.
unfinished() {
	find "$replica/ltx" -mindepth 2 -maxdepth 2 -type f -regextype posix-extended \
		-regex '.*/[0-9]/[0-9a-f]{16}-[0-9a-f]{16}\.ltx\.tmp' "$@"
}
how_many() { if [ -z "$1" ]; then echo 0; else echo "$1" | wc -l; fi; }

# Its last line says what it looked at and found, every time: a log that says
# nothing can't tell "none there" from "never looked".
clear_unfinished() {
	if [ ! -d "$replica/ltx" ]; then
		say "$replica/ltx is not there, or can't be reached, so no unfinished copy was looked for"
		return
	fi
	if [ "$(readlink -f "$replica/ltx")" != "$replica/ltx" ]; then
		say "$replica/ltx is not a plain path (a link, or a slash too many), so no unfinished copy was looked for"
		return
	fi
	whole=
	found=$(unfinished -print) || whole=", but not all of it could be read"
	# The backup matters more than the space: start it either way.
	unfinished -printf 'start.sh: removing an unfinished copy, %s bytes: %p\n' -delete ||
		say "not every unfinished copy could be looked for and removed; one that is there stays until a start that can"
	stays=$(unfinished -print) || whole=", but not all of it could be read"
	say "looked in $replica/ltx for unfinished copies$whole: $(how_many "$found") found, $(how_many "$stays") left"
}

if [ "${1:-}" = replicate ]; then
	if [ ! -d "$shared" ]; then
		say "$shared is not there to lock, so no unfinished copy was looked for"
	elif ! command exec 9<"$shared"; then
		say "$shared could not be opened to lock, so no unfinished copy was looked for"
	else
		if flock --nonblock 9; then
			clear_unfinished
		else
			say "the lock was not had (another Litestream is running?), so no unfinished copy was looked for"
		fi
		# From here on, for as long as this Litestream runs. The wait is for
		# one that is clearing.
		flock --shared --wait 5 9 || say "it runs without the lock"
	fi
fi

exec litestream "$@"
