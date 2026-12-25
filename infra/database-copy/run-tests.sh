#!/usr/bin/env bash
# Runs copy.test.sh's parts side by side, each in a container of its own made
# from "$1", the image home runs, and fails if any part does (server#1741).
# Every file in copy.test/ is a part, so none is left out by a list; or name
# those to run. It mounts this folder alone, so nothing else in the repository
# can change what they prove, but the image.
#
#   run-tests.sh <image> [<part>...]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
image=${1:?name the image home runs}
shift
if [ $# -eq 0 ]; then
	for file in "$here"/copy.test/*.sh; do
		set -- "$@" "$(basename "$file" .sh)"
	done
fi
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
declare -A running
for part in "$@"; do
	(
		SECONDS=0 ended=0
		docker run --rm --read-only --tmpfs /work:exec -e TMPDIR=/work \
			-v "$here:/t:ro" --entrypoint sh "$image" /t/copy.test.sh "$part" >"$out/$part" 2>&1 || ended=$?
		echo "$part: $SECONDS s" >>"$out/$part"
		exit "$ended"
	) &
	running[$part]=$!
done
failed=()
for part in "$@"; do
	wait "${running[$part]}" || failed+=("$part")
	cat "$out/$part"
done
[ "${#failed[@]}" = 0 ] || { echo "FAILED: ${failed[*]}" >&2 && exit 1; }
echo "all $# parts hold"
