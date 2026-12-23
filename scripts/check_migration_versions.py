#!/usr/bin/env python3
"""No two migrations share a version, in this tree or across open pull requests.

sqlx knows a migration by its number alone. Two pull requests that each add
one under the same number have different file names, so git merges both, and
the second fails every database test once it is brought up to main (#1700,
four times by 2026-12-23): loud, but a whole CI round late.

    python3 scripts/check_migration_versions.py            # this tree alone
    python3 scripts/check_migration_versions.py --open-prs # and open PRs' files
    python3 scripts/check_migration_versions.py --self-test

**This tree** fails when two names under `migrations/` share a version.

**Open pull requests** (`--open-prs`, needs GITHUB_TOKEN, GITHUB_REPOSITORY and
PR_NUMBER) are read only when this one adds a migration. Of two that clash the
one with the higher number is to move, so exactly one goes red, and it names
the other. A stack's pull requests carry the same file, which is no clash. The
answer goes to GITHUB_OUTPUT, for `lint.yml`'s second job to give:

- `read=true` and `clash=` with what to say, empty when there is none;
- `read=false` when GitHub did not answer in full. Nothing is judged then: a
  warning says so, and the second job is skipped, neither red nor a pass.

Stdlib only.
"""

from __future__ import annotations

import http.client
import json
import os
import re
import sys
import unittest
import urllib.request
from collections.abc import Callable, Iterable
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
# A name that is anything else is not a migration, and is never printed.
MIGRATION = re.compile(r"migrations/(\d+)_([A-Za-z0-9_]+)\.(?:up|down)\.sql")
ADDS = {"added", "renamed", "copied"}
PAGE = 100
# GitHub lists at most 3,000 files of a pull request.
MOST_PAGES = 30


def migrations(paths: Iterable[str]) -> dict[str, set[str]]:
	"""Each version among `paths`, and the names it goes by."""
	found: dict[str, set[str]] = {}
	for path in paths:
		if match := MIGRATION.fullmatch(path):
			found.setdefault(match[1], set()).add(match[2])
	return found


def twice(paths: Iterable[str]) -> list[str]:
	"""What is wrong in one tree: each version with more than one name."""
	return [f"migrations {' and '.join(f'{version}_{name}' for name in sorted(names))} share a version" for version, names in sorted(migrations(paths).items()) if len(names) > 1]


def clashes(mine: int, added: dict[int, dict[str, set[str]]]) -> tuple[list[str], list[str]]:
	"""(this pull request's to fix, another's to fix), from what each open one adds."""
	fix, theirs = [], []
	for other in sorted(added):
		if other == mine:
			continue
		for version, names in sorted(added[mine].items()):
			others = added[other].get(version, set())
			# The same file in both is a stack's, or one's copy of the other.
			if not others or others == names:
				continue
			both = f"{version}_{sorted(names)[0]} here and {version}_{sorted(others)[0]} in #{other}"
			if other < mine:
				fix.append(f"{both} share a version. Rename this one's, or have #{other} rename its own and re-run `Migration versions`.")
			else:
				theirs.append(f"{both} share a version. #{other} is the newer, so its check asks it to move.")
	return fix, theirs


def pages(get: Callable[[str], list], path: str) -> list:
	"""Every item of a paged list; ValueError when there are more than GitHub gives."""
	items: list = []
	for page in range(1, MOST_PAGES + 1):
		got = get(f"{path}{'&' if '?' in path else '?'}per_page={PAGE}&page={page}")
		if not isinstance(got, list):
			raise ValueError(f"{path} did not answer a list")
		items += got
		if len(got) < PAGE:
			return items
	raise ValueError(f"{path} goes on past {MOST_PAGES} pages")


def adds(get: Callable[[str], list], number: int) -> dict[str, set[str]]:
	return migrations(file["filename"] for file in pages(get, f"/pulls/{number}/files") if file["status"] in ADDS)


def open_prs(get: Callable[[str], list], mine: int) -> tuple[list[str], list[str]]:
	added = {mine: adds(get, mine)}
	if not added[mine]:
		return [], []
	for pull in pages(get, "/pulls?state=open"):
		if pull["number"] != mine:
			added[pull["number"]] = adds(get, pull["number"])
	return clashes(mine, added)


def github(path: str) -> list:
	request = urllib.request.Request(
		f"{os.environ.get('GITHUB_API_URL', 'https://api.github.com')}/repos/{os.environ['GITHUB_REPOSITORY']}{path}",
		headers={"Authorization": f"Bearer {os.environ['GITHUB_TOKEN']}", "Accept": "application/vnd.github+json"},
	)
	with urllib.request.urlopen(request, timeout=30) as answer:
		return json.load(answer)


def output(**values: str) -> None:
	with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
		for key, value in values.items():
			out.write(f"{key}={value}\n")


def main() -> int:
	wrong = twice(path.relative_to(REPO_ROOT).as_posix() for path in (REPO_ROOT / "migrations").glob("*.sql"))
	for line in wrong:
		print(f"::error title=Migration versions::{line}")
	if wrong:
		return 1
	print("migrations: every version in this tree is one migration's")
	if "--open-prs" not in sys.argv:
		return 0
	try:
		fix, theirs = open_prs(github, int(os.environ["PR_NUMBER"]))
	# Whatever kept GitHub from answering in full (urllib's errors are OSErrors),
	# the outcome is the same: nothing was judged, and that is what is said.
	except (OSError, http.client.HTTPException, ValueError, KeyError, TypeError) as err:
		print(f"::warning title=Migration versions::Not checked against the other open pull requests: GitHub did not answer in full ({type(err).__name__}). Re-run `Migration versions` to check.")
		output(read="false", clash="")
		return 0
	for line in theirs:
		print(f"::notice title=Migration versions::{line}")
	output(read="true", clash=" ".join(fix))
	return 0


class Rule(unittest.TestCase):
	def test_one_tree(self) -> None:
		pair = ["migrations/2_a.up.sql", "migrations/2_a.down.sql", "migrations/3_b.up.sql"]
		self.assertEqual(twice(pair), [])
		self.assertEqual(twice([*pair, "migrations/2_c.up.sql"]), ["migrations 2_a and 2_c share a version"])

	def fake(self, files: dict[int, list[tuple[str, str]]]) -> Callable[[str], list]:
		def get(path: str) -> list:
			self.asked.append(path)
			if path.startswith("/pulls?"):
				return [{"number": number} for number in files]
			number = int(path.split("/")[2])
			return [{"filename": f"migrations/{name}.up.sql", "status": status} for name, status in files[number]]

		self.asked: list[str] = []
		return get

	def test_the_higher_number_moves_and_names_the_other(self) -> None:
		files = {8: [("2_a", "added")], 9: [("2_b", "added")], 7: [("1_x", "added")]}
		fix, theirs = open_prs(self.fake(files), 9)
		self.assertEqual((len(fix), theirs), (1, []))
		self.assertIn("2_b here and 2_a in #8", fix[0])
		fix, theirs = open_prs(self.fake(files), 8)
		self.assertEqual((fix, len(theirs)), ([], 1))
		self.assertIn("#9", theirs[0])

	def test_a_stack_and_a_changed_file_are_no_clash(self) -> None:
		stack = {8: [("2_a", "added")], 9: [("2_a", "added"), ("3_b", "added")]}
		self.assertEqual(open_prs(self.fake(stack), 9), ([], []))
		edited = {8: [("2_a", "modified")], 9: [("2_b", "added")]}
		self.assertEqual(open_prs(self.fake(edited), 9), ([], []))

	def test_one_that_adds_none_asks_of_no_other(self) -> None:
		get = self.fake({8: [("2_a", "added")], 9: []})
		self.assertEqual(open_prs(get, 9), ([], []))
		self.assertEqual(len(self.asked), 1)

	def test_an_answer_cut_short_is_an_error_never_a_pass(self) -> None:
		with self.assertRaises(ValueError):
			pages(lambda _: [{}] * PAGE, "/pulls?state=open")
		with self.assertRaises(ValueError):
			pages(lambda _: {"message": "rate limited"}, "/pulls?state=open")

	def test_a_name_that_is_no_migration_is_never_said(self) -> None:
		self.assertEqual(migrations(["migrations/2_a.up.sql\n::error::x", "docs/2_a.up.sql", "migrations/2_a b.up.sql"]), {})


if __name__ == "__main__":
	if "--self-test" in sys.argv:
		sys.argv.remove("--self-test")
		unittest.main()
	sys.exit(main())
