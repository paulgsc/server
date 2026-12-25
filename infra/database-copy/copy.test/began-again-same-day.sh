begin large
config=$dir/between.yml

# Home began again with an empty database, and Litestream went on from where it
# was, in the hours before its next snapshot. The new database's files belong
# to no copy of the one before: the day is divided, the new one is proven in a
# folder of its own, and the one before is told of at once and set aside in the
# next hour. (What the next day brings is in began-again.sh.)
gone first
cp -a "$dir/old/first/replica" "$replica"
new_database
had=$(newest)
start
record 1000 9
sleep 4
stop
[ "$(newest)" = "$had" ] || fail "a snapshot came, so this case proves nothing"
passes || fail "an empty database, the same day"
[ "$(divided)" = 2 ] && [ "$(folders)" = "$(proven)" ] && [ -z "$(aside)" ] || fail "an empty database, the same day: $(folders) $(aside)"
back "an empty database, the same day"
says "WARNING: $day holds"
back "an empty database, the same day, the copy before" "$holds" "$day"
passes || fail "an empty database, the hour after"
says "SET ASIDE: before-$day"
grep -qx "database_copy_aside{copy=\"before-$day\"} 1" "$metrics/database_copy.prom" || fail "it does not tell which copy is set aside"
[ "$(aside)" = "before-$day" ] && [ "$(divided)" = 1 ] || fail "an empty database, the hour after: $(folders) $(aside)"
back "an empty database, the hour after, the copy before" "$holds" "before-$day"
back "an empty database, the hour after"
