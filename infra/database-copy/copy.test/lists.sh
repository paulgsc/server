begin small

# Study sessions are listed from the day home leaves a receipt for each one
# deleted (server#1717, rows.sql): one is there, and one was deleted.
sql "CREATE TABLE session_deletion(subject_id TEXT NOT NULL, session_id TEXT NOT NULL, deleted_at TEXT NOT NULL, PRIMARY KEY (subject_id, session_id, deleted_at));
	CREATE TRIGGER session_deletion_is_append_only BEFORE UPDATE ON session_deletion BEGIN SELECT RAISE(ABORT, 'append-only'); END;
	INSERT INTO sessions VALUES ('s', 'c'); INSERT INTO session_deletion VALUES ('s', 'b', 'now');"
another_snapshot
settled "a day with sessions"

# Another version proved it, which home was put back to: its lists have other
# names, and say other things of the same rows (rows.sql). They are not read:
# every row in them would look lost, or be excused.
sed 's/^[^\t]*\t\["session_deletion"/-\t["session_deletion"/; /\["sessions"/d' "$copy/$day/rows2" | LC_ALL=C sort >"$copy/$day/rows"
grep -q '^-.*"session_deletion"' "$copy/$day/rows" || fail "that list has no receipt, so this case proves nothing"
rm "$copy/$day/rows2"
cp "$copy/$day/rows" "$copy/$day/last"
back "proven by another version"
says "all that .* holds"
hour && hour || fail "proven by another version, the hours after"
grep -q '"sessions"' "$copy/$day/rows2" && [ "$(folders)" = "$day" ] && [ -z "$(aside)" ] || fail "it was not proven again with a list of its own: $(folders) $(aside)"
# And one that is closed: restore.sh says that it can't read that list, and it is
# listed again and goes as any other.
another_snapshot
export TEST_KEEP=1000
hour && hour || fail "a day after another version's"
[ "$(proven | wc -l)" = 2 ] && [ -e "$copy/$day/last2" ] || fail "that one did not stay: $(folders)"
rm "$copy/$day/rows2" "$copy/$day/last2" "$copy/$day/listed2"
back "a day after another version's"
says "WARNING: what $day holds was listed by another version"
# A newer one, too, when the older is what is restored.
newer=$(folders | tail -n 1)
mv "$copy/$newer/rows2" "$copy/$newer/rows"
rm -f "$dir/back.db"
sh "$here/restore.sh" "$copy" "$dir/back.db" "$day" >"$dir/said" 2>&1 || fail "the older one does not restore by its name"
says "WARNING: what $newer holds was listed by another version"
mv "$copy/$newer/rows" "$copy/$newer/rows2"
hour || fail "a day after another version's, listed again"
[ -e "$copy/$day/last2" ] && [ -z "$(aside)" ] || fail "that one was not listed again: $(folders) $(aside)"
back "a day after another version's, listed again"
grep -q "WARNING" "$dir/said" && fail "it warns of one that it listed"
unset TEST_KEEP
hour || fail "the day another version's goes"
[ "$(folders)" = "$newer" ] && [ -z "$(aside)" ] || fail "another version's did not go: $(folders) $(aside)"
keep

# A session gone with no receipt was lost, not deleted. A note's receipt is
# none of a session's, though both have one id.
sql "INSERT INTO voice_note_deletion VALUES ('s', 'c'); DELETE FROM sessions WHERE id = 'c';"
another_snapshot
hour && hour || fail "a session lost was not copied"
says "1 sessions"
[ "$(aside)" = "before-$day" ] || fail "the copy with the session went: $(folders) $(aside)"
back "a session lost"
says "WARNING: before-$day holds 1 rows"
rm -r "${copy:?}/before-$day"
back "a session lost, and that copy let go"
keep
