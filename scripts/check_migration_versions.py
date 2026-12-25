#!/usr/bin/env python3
"""No two migrations share a version, in this tree or across open pull requests.

sqlx knows a migration by its number alone, so `02_a` and `2_b` are one
version to it, and to this. Two pull requests that each add
one under the same number have different file names, so git merges both, and
the second fails every database test once it is brought up to main (#1700,
four times by 2026-12-23): loud, but a whole CI round late.

    python3 scripts/check_migration_versions.py            # this tree alone
    python3 scripts/check_migration_versions.py --open-prs # and open PRs' files
    python3 scripts/check_migration_versions.py --self-test

**This tree** fails when two names under `migrations/` share a version.

**Open pull requests** (`--open-prs`, needs GITHUB_TOKEN, GITHUB_REPOSITORY and
PR_NUMBER) are read only when this one adds a migration. Of two that clash the
one with the higher number is to move: its check goes red when it next runs,
and names the other; the lower one's passes with a notice. A stack's pull requests carry the same file, which is no clash. The
answer goes to GITHUB_OUTPUT, for `lint.yml`'s second job to give:

- `read=true` and `clash=` with what to say, empty when there is none;
- `read=false` when GitHub did not answer in full. Nothing is judged then: a
  warning says so, and the second job is skipped, neither red nor a pass. A
  clash missed so still fails the tree of whichever merges second.

Stdlib only.
"""

from __future__ import annotations

import contextlib
import http.client
import io
import json
import os
import re
import sys
import tempfile
import unittest
import unittest.mock
import urllib.error
import urllib.request
from collections.abc import Callable, Iterable
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
# A name that is anything else fails this tree, and is never printed from another's.
MIGRATION = re.compile(r"migrations/(\d+)_([A-Za-z0-9_]+)\.(?:up|down)\.sql")
ADDS = {"added", "renamed", "copied"}
PAGE = 100
# GitHub lists at most 3,000 files of a pull request.
MOST_PAGES = 30


def migrations(paths: Iterable[str]) -> dict[int, set[str]]:
	"""Each version among `paths`, as the number sqlx reads, and the migrations that take it."""
	found: dict[int, set[str]] = {}
	for path in paths:
		if match := MIGRATION.fullmatch(path):
			found.setdefault(int(match[1]), set()).add(f"{match[1]}_{match[2]}")
	return found


def wrong_in(paths: Iterable[str]) -> list[str]:
	"""What is wrong in one tree: a name this cannot read, or a version with more than one."""
	paths = sorted(paths)
	unread = [f"{path!r} is not named <version>_<name>.up.sql or .down.sql" for path in paths if not MIGRATION.fullmatch(path)]
	return unread + [f"migrations {' and '.join(sorted(names))} share a version" for _, names in sorted(migrations(paths).items()) if len(names) > 1]


def clashes(mine: int, added: dict[int, dict[int, set[str]]]) -> tuple[list[str], list[str]]:
	"""(this pull request's to fix, another's to fix), from what each open one adds."""
	fix, theirs = [], []
	for other in sorted(added):
		if other == mine:
			continue
		for version, names in sorted(added[mine].items()):
			others = added[other].get(version, set())
			# The same file in both is a stack's, or one's copy of the other.
			if not others or others & names:
				continue
			both = f"{sorted(names)[0]} here and {sorted(others)[0]} in #{other}"
			if other < mine:
				fix.append(f"{both} share a version. Rename this one's, or have #{other} rename its own and re-run `Migration versions`.")
			else:
				theirs.append(f"{both} share a version. #{other} is the newer, so it is the one to rename its own, and its check says so when it next runs. If it merges first, this one moves.")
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


def adds(get: Callable[[str], list], number: int) -> dict[int, set[str]]:
	return migrations(file["filename"] for file in pages(get, f"/pulls/{number}/files") if file["status"] in ADDS)


def open_prs(get: Callable[[str], list], mine: int) -> tuple[list[str], list[str]]:
	added = {mine: adds(get, mine)}
	if not added[mine]:
		return [], []
	for pull in pages(get, "/pulls?state=open"):
		if pull["number"] != mine:
			added[pull["number"]] = adds(get, pull["number"])
	return clashes(mine, added)


def github(api: str, repo: str, token: str) -> Callable[[str], list]:
	def get(path: str) -> list:
		request = urllib.request.Request(f"{api}/repos/{repo}{path}", headers={"Authorization": f"Bearer {token}", "Accept": "application/vnd.github+json"})
		with urllib.request.urlopen(request, timeout=30) as answer:
			return json.load(answer)

	return get


def output(**values: str) -> None:
	with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
		for key, value in values.items():
			out.write(f"{key}={value}\n")


def main() -> int:
	wrong = wrong_in(path.relative_to(REPO_ROOT).as_posix() for path in (REPO_ROOT / "migrations").glob("*.sql"))
	for line in wrong:
		print(f"::error title=Migration versions::{line}")
	if wrong:
		return 1
	print("migrations: every version in this tree is one migration's")
	if "--open-prs" not in sys.argv:
		return 0
	# Read out here, so a job set up wrong fails instead of passing for an outage.
	mine = int(os.environ["PR_NUMBER"])
	get = github(os.environ.get("GITHUB_API_URL", "https://api.github.com"), os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_TOKEN"])
	try:
		fix, theirs = open_prs(get, mine)
	# Whatever kept GitHub from answering in full (urllib's errors are OSErrors),
	# the outcome is the same: nothing was judged, and that is what is said.
	except (OSError, http.client.HTTPException, ValueError, KeyError, TypeError) as err:
		why = f"HTTP {err.code}" if isinstance(err, urllib.error.HTTPError) else type(err).__name__
		print(f"::warning title=Migration versions::Not checked against the other open pull requests: GitHub did not answer in full ({why}). Re-run `Migration versions` to check.")
		output(read="false", clash="")
		return 0
	for line in theirs:
		print(f"::notice title=Migration versions::{line}")
	output(read="true", clash=" ".join(fix))
	return 0


class Rule(unittest.TestCase):
	def test_one_tree(self) -> None:
		pair = ["migrations/2_a.up.sql", "migrations/2_a.down.sql", "migrations/3_b.up.sql"]
		self.assertEqual(wrong_in(pair), [])
		self.assertEqual(wrong_in([*pair, "migrations/2_c.up.sql"]), ["migrations 2_a and 2_c share a version"])

	def test_a_leading_zero_makes_no_other_version(self) -> None:
		self.assertEqual(wrong_in(["migrations/02_a.up.sql", "migrations/2_b.up.sql"]), ["migrations 02_a and 2_b share a version"])
		self.assertEqual(wrong_in(["migrations/02_a.up.sql", "migrations/2_a.up.sql"]), ["migrations 02_a and 2_a share a version"])
		fix, _ = open_prs(self.fake({8: [("2_a", "added")], 9: [("02_a", "added")]}), 9)
		self.assertEqual(len(fix), 1)
		self.assertIn("02_a here and 2_a in #8", fix[0])

	def test_a_name_sqlx_reads_and_this_does_not_fails(self) -> None:
		self.assertEqual(len(wrong_in(["migrations/2_a.up.sql", "migrations/2_b.sql", "migrations/2_b-c.up.sql"])), 2)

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
		carried = {8: [("2_a", "added"), ("2_c", "added")], 9: [("2_a", "added")]}
		self.assertEqual(open_prs(self.fake(carried), 9), ([], []))
		edited = {8: [("2_a", "modified")], 9: [("2_b", "added")]}
		self.assertEqual(open_prs(self.fake(edited), 9), ([], []))

	def test_a_file_renamed_into_a_version_is_added(self) -> None:
		self.assertEqual(len(open_prs(self.fake({8: [("2_a", "renamed")], 9: [("2_b", "copied")]}), 9)[0]), 1)

	def test_one_that_adds_none_asks_of_no_other(self) -> None:
		get = self.fake({8: [("2_a", "added")], 9: []})
		self.assertEqual(open_prs(get, 9), ([], []))
		self.assertEqual(len(self.asked), 1)

	def test_every_page_is_read(self) -> None:
		full = [[{"n": n} for n in range(PAGE)], [{"n": PAGE}]]
		self.assertEqual(len(pages(lambda path: full[int(path.split("&page=")[1]) - 1], "/x?state=open")), PAGE + 1)

	def ran(self, files: list[str], answer: Callable[[str], list]) -> tuple[int, str, str]:
		"""What `--open-prs` as #9 exits with, prints and outputs, over a tree of `files`."""
		with tempfile.TemporaryDirectory() as tree, contextlib.redirect_stdout(io.StringIO()) as said:
			(Path(tree) / "migrations").mkdir()
			for name in files:
				(Path(tree) / "migrations" / name).touch()
			out = Path(tree) / "out"
			env = {"PR_NUMBER": "9", "GITHUB_REPOSITORY": "o/r", "GITHUB_TOKEN": "t", "GITHUB_OUTPUT": str(out), "GITHUB_API_URL": "x:"}

			def urlopen(request: urllib.request.Request, timeout: int) -> io.StringIO:
				return io.StringIO(json.dumps(answer(request.full_url.removeprefix("x:/repos/o/r"))))

			with unittest.mock.patch.multiple(sys.modules[__name__], REPO_ROOT=Path(tree)), unittest.mock.patch.dict(os.environ, env), unittest.mock.patch.object(sys, "argv", ["x", "--open-prs"]), unittest.mock.patch("urllib.request.urlopen", urlopen):
				code = main()
			return code, said.getvalue(), out.read_text() if out.exists() else ""

	def test_no_answer_is_neither_red_nor_a_pass(self) -> None:
		for err in (OSError(), http.client.IncompleteRead(b""), urllib.error.HTTPError("x", 403, "no", {}, None)):

			def down(_: str, err: Exception = err) -> list:
				raise err

			code, said, out = self.ran([], down)
			self.assertEqual((code, out), (0, "read=false\nclash=\n"))
			self.assertIn("::warning title=Migration versions::Not checked", said)

	def test_a_clash_is_put_out_and_a_bad_tree_is_red(self) -> None:
		files = self.fake({8: [("2_a", "added")], 9: [("2_b", "added")]})
		code, _, out = self.ran(["2_b.up.sql"], files)
		self.assertEqual(code, 0)
		self.assertRegex(out, r"^read=true\nclash=2_b here and 2_a in #8 ")
		self.assertTrue(any("state=open" in path for path in self.asked))
		self.assertEqual(self.ran(["2_b.up.sql", "2_a.up.sql"], files)[0], 1)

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
