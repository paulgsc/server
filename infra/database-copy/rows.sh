# What copy.sh and restore.sh both ask of a restored database, for each to
# read in: which rows it holds, and whether another holds them all.

# Lists in "$2" every row of the database "$1" that is only ever added to, and
# its study sessions (rows.sql), sorted. "$2.ask", "$2.unsorted" and "$2.lines" are
# left to the caller.
# Refused for a database without the recordings, which is none of home's, and
# for a list of any other length than the database says: sqlite3 does not tell
# when the disk is too full for what it writes.
rows_of() {
	sqlite3 -bail "$1" <"$here/rows.sql" >"$2.ask" &&
		grep -q '"voice_note_audio"' "$2.ask" &&
		sqlite3 -bail "$1" <"$2.ask" >"$2.unsorted" &&
		sed '/^~/d' "$2.unsorted" >"$2.lines" &&
		sort -S 64M "$2.lines" >"$2" &&
		[ "$(sed -n 's/^~//p' "$2.unsorted")" = "$(wc -l <"$2")" ]
}

# Writes to "$3" the rows of the list "$1" that the list "$2" lacks, but for
# those about a note or a session it holds the receipt of: every deletion of a
# recording leaves one (`voice_repo::delete`), and takes the rows about it
# along, and so does every deletion of a session (`session_repo`). A list
# that can't be read is a failure, not an empty one; an empty one, of a home
# begun again, lacks everything.
lacking() {
	comm -23 "$1" "$2" >"$3.all" &&
		awk -F '\t' 'FILENAME == ARGV[1] { if (index($2, "[\"voice_note_deletion\",") == 1 || index($2, "[\"session_deletion\",") == 1) gone[$1]; next } !($1 in gone)' "$2" "$3.all" >"$3"
}
