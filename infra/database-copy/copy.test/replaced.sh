begin large

# An older backup put back, Litestream's replica left where it was: it has all
# there was when the copy was proven, and not what came in the hours after.
# More came since, so a count would not tell.
sql "PRAGMA wal_checkpoint(TRUNCATE);"
cp "$db" "$dir/older.db"
record 5 9
written_after
hour && hour || fail "what the older backup lacks"
back "what the older backup lacks"
keep
gone first
cp -a "$dir/old/first/replica" "$replica"
cp "$dir/older.db" "$db"
record 50 9
another_snapshot
sleep 4
set_aside "an older backup"

# The same, but all that it lacks is a line of text.
sql "INSERT INTO written_reflection VALUES ('s', 'a', 'kept');"
another_snapshot
settled "before a line is lost"
sql "PRAGMA wal_checkpoint(TRUNCATE);"
cp "$db" "$dir/older.db"
sql "INSERT INTO written_reflection VALUES ('s', 'b', 'lost');"
written_after
hour && hour || fail "the line that the older backup lacks"
back "the line that the older backup lacks"
keep
gone text
cp -a "$dir/old/text/replica" "$replica"
cp "$dir/older.db" "$db"
another_snapshot
sleep 4
hour && hour || fail "a line lost was not copied"
says "1 written_reflection"
grep -q '"s"\|lost' "$dir/said" && fail "it told what the line is"
[ "$(aside)" = "before-$day" ] || fail "the copy with the line went: $(folders) $(aside)"
rm -r "${copy:?}/before-$day"
back "a line lost"
keep
