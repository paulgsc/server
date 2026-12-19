#!/bin/bash
# SessionStart: list this repo's open `priority: high` issues into the session's context
# (CLAUDE.md, "Every session: `priority: high`"). It replaces the written instruction to sweep
# them by hand. It never fails or holds up a session start: when it can't ask GitHub it says
# so, in one line, and the session lists them itself.
set -uo pipefail

repo=paulgsc/server
query="repos/$repo/issues?labels=priority:%20high&state=open&per_page=100"

# A fresh, resumed or cleared session (`/clear` starts a new conversation); a compacted one is
# mid-task and its summary carries what it was told.
source=$(python3 -I -c 'import json,sys; print(json.load(sys.stdin).get("source",""))' 2>/dev/null || true)
if [ "$source" = compact ]; then
	exit 0
fi

if ! command -v gh >/dev/null 2>&1; then
	echo "priority: high sweep did not run: no gh here. List them with the GitHub MCP list_issues on $repo, labels [\"priority: high\"], state OPEN."
	exit 0
fi

if ! found=$(timeout 20 gh api "$query" --jq '.[] | select(.pull_request | not) | "- #\(.number) \(.title) (\(.html_url))"' 2>&1); then
	first=${found%%$'\n'*}
	echo "priority: high sweep did not run: gh api failed (${first:0:200}). List them with gh api '$query' or the GitHub MCP list_issues."
	exit 0
fi

# None open: say nothing, so the session says nothing either.
[ -z "$found" ] && exit 0

cat <<MSG
Open \`priority: high\` issues on $repo (the SessionStart hook's sweep, CLAUDE.md):
$found
Before starting on the task, name each one to the user in a line (number, title, and why it is
high, from its body), and ask one question: fix them first, fold the relevant ones into this
task, or leave them. Don't start on them unasked, and don't let this hold up the user's task.
MSG
