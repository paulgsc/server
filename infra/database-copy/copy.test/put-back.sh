begin small
config=$dir/between.yml

# The whole folder home keeps it in, put back as it was: the replica and
# Litestream's notes too, so numbers are given out again. With its -wal, and
# all that came since merged into one file, as at home the files of level 0 go.
sed 's/interval: 3s/interval: 6s/; 1i l0-retention: 4s\nl0-retention-check-interval: 1s' "$dir/between.yml" >"$dir/lets-go.yml"
put_back() {
	config=$dir/lets-go.yml
	case_of "before $1"
	mkdir "$dir/old/$1"
	# While Litestream has it open: the last to close it takes the -wal away.
	start
	sql "$(line "$1 0")"
	sleep 10
	cp -a "$db" "$db-wal" "$dir/.hopium.db-litestream" "$replica" "$dir/old/$1/"
	stop
	run "$(line "$1")" 14
	passes || fail "$1: the hour before"
	rm -rf "${dir:?}/hopium.db" "${dir:?}/hopium.db-wal" "${dir:?}/hopium.db-shm" "${dir:?}/.hopium.db-litestream" "${dir:?}/replica"
	mv "$dir/old/$1/hopium.db" "$dir/old/$1/.hopium.db-litestream" "$dir/old/$1/replica" "$dir/"
	[ -z "$2" ] || mv "$dir/old/$1/hopium.db-wal" "$dir/"
	start
	for n in 1 2 3 4; do
		sql "$(line "$1 since $n")"
		sleep "$3"
	done
	sleep 14
	stop
	config=$dir/between.yml
	passes || fail "$1: the hour after it was put back"
	lost "$1"
}
put_back "put back" "" 3.5
put_back "put back with the wal" wal 0.2
