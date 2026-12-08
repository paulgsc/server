#!/usr/bin/env python3
"""A draft pull request runs no CI here; marking it ready runs it once.

The process (docs/assurance.md, "Drafts"): a pull request stays a draft until
its reviews are clean, is marked ready once, and the full CI runs then. Before
this rule every push to a draft ran every workflow (#1407 ran them 23 times
before it was ready). paulgsc/some-ui does the same in its `pr.yml` (#2823).

For every `.github/workflows/*.y(a)ml` with a `pull_request` or
`pull_request_target` trigger, this checks:

1. **`types` lists `ready_for_review`.** Without it, marking a draft ready
   starts nothing, and its skipped draft runs stay the latest the gate reads.
   A trigger with no `types` gets GitHub's default (opened, synchronize,
   reopened), which lacks it, so `types` must be written out.
2. **Every job a draft could run carries the guard**,
   `github.event.pull_request.draft != true`, first in its one-line `if:`,
   alone or as `guard && (…)`: a `||` outside those parentheses could run it
   on a draft anyway. That is
   every job with no `needs` (the first ones to run), and every job whose `if:`
   calls a status function (`always()`, `failure()`, `cancelled()`,
   `success()`), since that runs it even when what it needs skipped. Any other
   job needs one of those, so it skips when they do. Off a pull request
   (`push`, `workflow_dispatch`, `release`) the guard is true, so nothing else
   changes.

Exempt: `tell_gate` (it only runs for the image bot's pull requests, which are
never drafts, and its `if:` is fixed by scripts/pr_gate.py), and gate.yml's
job, which must run on a draft to fail it. gate.yml still needs
`ready_for_review`, or nothing would judge the runs it starts.

Lexical, through scripts/pr_gate.py's own reader of the trigger and the jobs,
so the two cannot disagree about a workflow's shape. `--self-test` runs the
rule against known-good and known-bad workflows first.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

from pr_gate import OPENER, TELL_JOB, Unreadable, block, job_ids, job_key, local_workflows, read_trigger

REPO_ROOT = Path(__file__).resolve().parent.parent
GUARD = "github.event.pull_request.draft != true"
STATUS_FUNCTION = re.compile(r"\b(always|failure|cancelled|success)\(\)")


def guarded(condition: str) -> bool:
	"""Whether `condition` is false on every draft: the guard alone, or the guard `&&` the rest, where the
	rest has no `||` outside one pair of parentheses around all of it. `guard || x` or `guard && a || b`
	(which reads `(guard && a) || b`) could still run on a draft."""
	if condition == GUARD:
		return True
	if not condition.startswith(f"{GUARD} && "):
		return False
	rest = condition[len(f"{GUARD} && ") :].strip()
	if "||" not in rest:
		return True
	if not rest.startswith("("):
		return False
	depth = 0
	for index, char in enumerate(rest):
		depth += {"(": 1, ")": -1}.get(char, 0)
		if depth == 0:
			return index == len(rest) - 1
	return False


def one_line_if(text: str, job: str) -> bool:
	"""Whether `job`'s `if:`, if any, is written whole on its own line: no block scalar, no empty value
	with the expression below, no plain scalar wrapped onto the next line. job_key reads only that line,
	so anything else could hide a status function from this check."""
	lines = text.replace("\t", "    ").split("\n")
	start = next((i for i, line in enumerate(lines) if line == f"  {job}:"), None)
	if start is None:
		return True
	body = block(lines, start, 2)
	for position, (_, line) in enumerate(body):
		found = re.match(r"^    if:(.*)$", line)
		if not found:
			continue
		value = found.group(1).strip()
		following = body[position + 1][1] if position + 1 < len(body) else ""
		return bool(value) and not value.startswith((">", "|")) and not following.startswith("     ")
	return True


def problems(path: str, text: str) -> list[str]:
	"""Why `text` (the workflow at `path`) would run on a draft or not on ready_for_review; [] if it would not."""
	try:
		trigger = read_trigger(text)
	except Unreadable as err:
		return [f"{path}: cannot read its trigger: {err}"]
	if trigger is None:
		return []
	found = []
	if trigger.types is None:
		found.append(f"{path}: its pull_request trigger has no `types`, so GitHub's default (no ready_for_review) applies: write `types: [opened, synchronize, reopened, ready_for_review]`")
	elif "ready_for_review" not in trigger.types:
		found.append(f"{path}: its pull_request `types` lacks ready_for_review, so marking a draft ready runs nothing here")
	if path == OPENER:
		return found
	for job in job_ids(text):
		if job == TELL_JOB:
			continue
		condition = re.sub(r"^\$\{\{\s*(.*?)\s*\}\}$", r"\1", job_key(text, job, "if") or "")
		needs = job_key(text, job, "needs") not in (None, "[]")
		if not one_line_if(text, job):
			# Read before the needs shortcut: a multi-line `if:` could hide a status function (Codex, #1412).
			found.append(f"{path}: job `{job}`'s `if:` spans lines; write it on one line so this check can read it")
		elif needs and not STATUS_FUNCTION.search(condition):
			continue
		elif not guarded(condition):
			why = "calls a status function, so it runs even when what it needs skipped" if needs else "needs no other job, so it runs first"
			found.append(f"{path}: job `{job}` {why}: start its `if:` with `{GUARD}`, alone or `&& (…)`, so a draft skips it")
	return found


def self_test() -> int:
	head = "name: X\non:\n  pull_request:\n    types: [opened, synchronize, reopened, ready_for_review]\n    branches: [main]\n  push:\n    branches: [main]\njobs:\n"
	tell = "  tell_gate:\n    name: Tell PR gate\n    needs: [a]\n    if: always() && github.event_name == 'pull_request'\n    runs-on: ubuntu-latest\n"
	good = head + f"  a:\n    name: A\n    if: {GUARD}\n    runs-on: ubuntu-latest\n  b:\n    needs: a\n    if: needs.a.outputs.x == 'true'\n    runs-on: ubuntu-latest\n" + tell
	cases = [
		("guarded root, plain dependent, tell_gate", ".github/workflows/x.yml", good, 0),
		("guard inside ${{ }} and combined", ".github/workflows/x.yml", head + f"  a:\n    if: ${{{{ {GUARD} && github.actor != 'x' }}}}\n    runs-on: ubuntu-latest\n", 0),
		("no pull_request trigger", ".github/workflows/x.yml", "on:\n  push:\n    branches: [main]\njobs:\n  a:\n    runs-on: ubuntu-latest\n", 0),
		("gate.yml's job needs no guard", OPENER, head + "  gate:\n    runs-on: ubuntu-latest\n", 0),
		("guard || other", ".github/workflows/x.yml", head + f"  a:\n    if: {GUARD} || always()\n    runs-on: ubuntu-latest\n", 1),
		("other || guard", ".github/workflows/x.yml", head + f"  a:\n    if: github.actor == 'x' || {GUARD}\n    runs-on: ubuntu-latest\n", 1),
		("guard && a || b", ".github/workflows/x.yml", head + f"  a:\n    if: {GUARD} && a == 'x' || b == 'y'\n    runs-on: ubuntu-latest\n", 1),
		("guard && (a || b)", ".github/workflows/x.yml", head + f"  a:\n    if: {GUARD} && (a == 'x' || b == 'y')\n    runs-on: ubuntu-latest\n", 0),
		("guard && (a) || (b)", ".github/workflows/x.yml", head + f"  a:\n    if: {GUARD} && (a == 'x') || (b == 'y')\n    runs-on: ubuntu-latest\n", 1),
		("block-scalar if on a dependent job", ".github/workflows/x.yml", good.replace("if: needs.a.outputs.x == 'true'", "if: >-\n      always()"), 1),
		("empty if, expression below", ".github/workflows/x.yml", good.replace("if: needs.a.outputs.x == 'true'", "if:\n      always()"), 1),
		("plain if wrapped onto the next line", ".github/workflows/x.yml", good.replace("if: needs.a.outputs.x == 'true'", "if: needs.a.outputs.x == 'true' ||\n      always()"), 1),
		("needs: [] is no needs", ".github/workflows/x.yml", head + "  a:\n    needs: []\n    runs-on: ubuntu-latest\n", 1),
		("unguarded root", ".github/workflows/x.yml", head + "  a:\n    runs-on: ubuntu-latest\n", 1),
		("status function without guard", ".github/workflows/x.yml", good.replace("if: needs.a.outputs.x == 'true'", "if: always()"), 1),
		("no types", ".github/workflows/x.yml", good.replace("    types: [opened, synchronize, reopened, ready_for_review]\n", ""), 1),
		("types without ready_for_review", ".github/workflows/x.yml", good.replace(", ready_for_review]", "]"), 1),
		("gate.yml without ready_for_review", OPENER, head.replace(", ready_for_review]", "]") + "  gate:\n    runs-on: ubuntu-latest\n", 1),
		("block-scalar if", ".github/workflows/x.yml", head + "  a:\n    if: >-\n      github.event.pull_request.draft != true\n    runs-on: ubuntu-latest\n", 1),
	]
	failures = [f"{name}: {len(got)} problems, want {want}: {got}" for name, path, text, want in cases if len(got := problems(path, text)) != want]
	for line in failures:
		print(f"self-test FAILED: {line}")
	if failures:
		return 1
	print(f"check_draft_guard.py self-test: {len(cases)} cases passed")
	return 0


def main() -> int:
	if "--self-test" in sys.argv[1:]:
		return self_test()
	found = [line for path, text in local_workflows(REPO_ROOT).items() for line in problems(path, text)]
	for line in found:
		print(f"::error title=Draft guard::{line}")
	if found:
		print(f"{len(found)} problem(s): a draft would run CI, or marking it ready would not (docs/assurance.md, \"Drafts\")")
		return 1
	print("every pull-request workflow skips drafts and runs on ready_for_review")
	return 0


if __name__ == "__main__":
	sys.exit(main())
