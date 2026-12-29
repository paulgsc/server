#!/usr/bin/env python3
"""The fixtures this server and paulgsc/some-ui keep of each other agree.

JSON files cross the seam in both directions. Each side checks its
own code against the copy it holds of the other side's output, so a copy that
falls behind keeps every test green while proving nothing (#490). This
compares each copy with a fresh dump of what it copies, or with the file
itself where the other side keeps it as one:

    here (crates/db/activity/testdata/)       some-ui (`pnpm dump:*`)
      activity_catalog.snapshot.json         <- dump:activity-catalog
      session_duration_policy.snapshot.json  <- dump:session-duration-policy

    here (crates/db/conversation/testdata/)   some-ui (`pnpm dump:*`)
      conversation_refusals.snapshot.json    <- dump:conversation-refusals

    here (crates/db/rust_round/testdata/)     some-ui (the file it keeps, found by name)
      played.fixture.json                    <- played.fixture.json

    some-ui (found by file name)              here (`cargo run --bin ...`)
      provisioned-session.snapshot.json      <- dump-provisioned-session
      proposed-session.snapshot.json         <- dump-proposed-session
      game-scenarios.snapshot.json           <- dump-game-scenarios
      game-live-messages.snapshot.json       <- dump-game-live-messages
      moved-messages.snapshot.json           <- dump-moved-messages
      phone-names.snapshot.json              <- dump-phone-names

`.github/workflows/routes.yml` runs the dumps and passes their outputs in
(`--dumps`), with some-ui's `main` checked out (`--some-ui`). some-ui's copies
are found by file name anywhere in its tree, so moving one is a change to
that repo alone; a name that matches no file, or more than one, fails.

A change to a file some-ui writes lands there first: here, the check goes red
until some-ui's `main` has it. From then on it is red on every pull request
here that runs it, until this repo's copy follows.

The phone names are lists some-ui tests its own names against. Its copy may
lack one home lists, as when home lists a new one first: some-ui's own test
fails once a phone sends it. Here it fails for a name home doesn't list, or a
whole list the copy lacks.

The comparison is of parsed JSON. An array whose items all carry an `id` is
compared by id, so a difference names the item (`[id=interview]`) rather
than an index that shifts.

KNOWN lists differences that are real and wait on a decision outside the PR
that would otherwise fail, each naming the issue that decides it. A known
difference is reported as a warning. A known difference that no longer
occurs fails too, so the list never claims a gap that is gone: delete the
entry in the change that closes it, or in the next one here.

`--self-test` runs the comparison on fixed inputs first, so an edit that
stops it seeing a difference fails instead of passing every run.
"""

from __future__ import annotations

import argparse
import contextlib
import io
import json
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
TESTDATA = REPO_ROOT / "crates" / "db" / "activity" / "testdata"
# The record's step as a corpus (HOST16-S): `conversation_repo::step`'s
# tests replay every case and answer as some-ui's `stepConversation` does
# wherever home holds the rule.
CONVERSATION_TESTDATA = REPO_ROOT / "crates" / "db" / "conversation" / "testdata"
# What was played of the Rust Rounds cards: `rust_round_repo::log`'s fold and
# some-ui's `playedOf` each give the answer this file holds to its histories.
ROUND_TESTDATA = REPO_ROOT / "crates" / "db" / "rust_round" / "testdata"


@dataclass(frozen=True)
class Pair:
	name: str
	# Whose dump is the source of truth ("some-ui's"), for the message.
	source: str
	# The dump's file name inside --dumps; None where some-ui keeps the file itself.
	dump: str | None = None
	# This repo's copy (a path), or some-ui's (a file name to find there).
	copy_here: Path | None = None
	copy_in_some_ui: str | None = None
	# The file some-ui keeps, where there is no dump (a file name to find there).
	kept_in_some_ui: str | None = None
	# Lists of names by what they are for: the copy may lack some of the dump's.
	names: bool = False


PAIRS = (
	Pair("activity catalog", "some-ui's", "activity-catalog.json", copy_here=TESTDATA / "activity_catalog.snapshot.json"),
	Pair("session duration policy", "some-ui's", "session-duration-policy.json", copy_here=TESTDATA / "session_duration_policy.snapshot.json"),
	Pair("conversation refusals", "some-ui's", "conversation-refusals.json", copy_here=CONVERSATION_TESTDATA / "conversation_refusals.snapshot.json"),
	Pair("what was played", "some-ui's", copy_here=ROUND_TESTDATA / "played.fixture.json", kept_in_some_ui="played.fixture.json"),
	Pair("provisioned session", "the server's", "provisioned-session.json", copy_in_some_ui="provisioned-session.snapshot.json"),
	Pair("proposed session", "the server's", "proposed-session.json", copy_in_some_ui="proposed-session.snapshot.json"),
	Pair("game scenarios", "the server's", "game-scenarios.json", copy_in_some_ui="game-scenarios.snapshot.json"),
	Pair("game live messages", "the server's", "game-live-messages.json", copy_in_some_ui="game-live-messages.snapshot.json"),
	Pair("moved messages", "the server's", "moved-messages.json", copy_in_some_ui="moved-messages.snapshot.json"),
	Pair("phone names", "the server's", "phone-names.json", copy_in_some_ui="phone-names.snapshot.json", names=True),
)

# Regenerating the catalog fixture makes tests/catalog_parity.rs fail until the
# seed matches it, and what `GET /activities` serves is the owner's call.
SEED_WAITS = "so the fixture and the seed wait on the owner's call on the seed, paulgsc/server#492 item 5"

# (pair name, difference) -> why it is allowed for now, and where that is decided.
KNOWN: dict[tuple[str, str], str] = {
	("activity catalog", "[id=interview]: only in the copy"): f"some-ui retired `interview` (some-ui #1660), {SEED_WAITS}",
	(
		"activity catalog",
		'[id=leetype]/description: "Prove one competency at a time against the smallest code that shows it." in the dump, '
		'"Prove one competency at a time by typing the smallest code that shows it." in the copy',
	): f"some-ui reworded it after the seed was written, {SEED_WAITS}",
	("activity catalog", "[id=leetype]/input: only in the dump"): (
		f"some-ui added `input` (some-ui #1176); the seed has no column for it and the parity test refuses unknown fields, {SEED_WAITS}"
	),
}


def by_id(items: list[Any]) -> dict[str, Any] | None:
	if items and all(isinstance(item, dict) and isinstance(item.get("id"), str) for item in items):
		keyed = {item["id"]: item for item in items}
		if len(keyed) == len(items):
			return keyed
	return None


def differences(dump: Any, copy: Any, path: str = "") -> list[str]:
	"""Every place `copy` differs from `dump`, as `<path>: <how>`."""
	if isinstance(dump, dict) and isinstance(copy, dict):
		out: list[str] = []
		for key in sorted(dump.keys() | copy.keys()):
			here = f"{path}/{key}"
			if key not in copy:
				out.append(f"{here}: only in the dump")
			elif key not in dump:
				out.append(f"{here}: only in the copy")
			else:
				out.extend(differences(dump[key], copy[key], here))
		return out
	if isinstance(dump, list) and isinstance(copy, list):
		keyed_dump, keyed_copy = by_id(dump), by_id(copy)
		if keyed_dump is not None and keyed_copy is not None:
			out = []
			for key in sorted(keyed_dump.keys() | keyed_copy.keys()):
				here = f"{path}[id={key}]"
				if key not in keyed_copy:
					out.append(f"{here}: only in the dump")
				elif key not in keyed_dump:
					out.append(f"{here}: only in the copy")
				else:
					out.extend(differences(keyed_dump[key], keyed_copy[key], here))
			if [item["id"] for item in dump if item["id"] in keyed_copy] != [item["id"] for item in copy if item["id"] in keyed_dump]:
				out.append(f"{path}: the shared ids are in a different order")
			return out
		if len(dump) != len(copy):
			return [f"{path}: {len(dump)} items in the dump, {len(copy)} in the copy"]
		out = []
		for index, (left, right) in enumerate(zip(dump, copy)):
			out.extend(differences(left, right, f"{path}[{index}]"))
		return out
	if dump != copy or type(dump) is not type(copy):
		return [f"{path or '/'}: {json.dumps(dump)} in the dump, {json.dumps(copy)} in the copy"]
	return []


def unlisted(dump: dict[str, list[str]], copy: dict[str, list[str]]) -> list[str]:
	"""Every name in `copy` that `dump` lacks, and every list `copy` has none of."""
	missing = [f"/{part}: only in the dump" for part in sorted(dump.keys() - copy.keys())]
	return missing + [f"/{part}: {json.dumps(name)} only in the copy" for part in sorted(copy) for name in copy[part] if name not in dump.get(part, [])]


def find_in_some_ui(some_ui: Path, name: str) -> Path:
	listed = subprocess.run(["git", "-C", str(some_ui), "ls-files", "--", f"*{name}"], check=True, capture_output=True, text=True).stdout.split()
	matches = [path for path in listed if Path(path).name == name]
	if len(matches) != 1:
		raise LookupError(f"expected one file named {name} in some-ui, found {len(matches)}: {matches}")
	return some_ui / matches[0]


def check(some_ui: Path, dumps: Path, pairs: tuple[Pair, ...] = PAIRS, known: dict[tuple[str, str], str] = KNOWN) -> int:
	failures = 0
	seen: set[tuple[str, str]] = set()
	for pair in pairs:
		try:
			copy_path = pair.copy_here if pair.copy_here is not None else find_in_some_ui(some_ui, pair.copy_in_some_ui or "")
			source_path = dumps / pair.dump if pair.dump is not None else find_in_some_ui(some_ui, pair.kept_in_some_ui or "")
		except LookupError as err:
			print(f"::error title=Fixture not found ({pair.name})::{err}")
			failures += 1
			continue
		dump = json.loads(source_path.read_text())
		if pair.dump is not None:
			kept, remedy = "dump", f"Regenerate it from {pair.source} dump."
		else:
			kept, remedy = "file", f"The dump here is {pair.source} own file: copy that over, or land its change there first."
		if pair.names:
			remedy = "A new name is listed here first, then in some-ui's copy of `dump-phone-names`; one going away leaves some-ui first."
		copy = json.loads(copy_path.read_text())
		where = copy_path.relative_to(REPO_ROOT) if pair.copy_here is not None else f"some-ui/{copy_path.relative_to(some_ui)}"
		found = unlisted(dump, copy) if pair.names else differences(dump, copy)
		for difference in found:
			key = (pair.name, difference)
			seen.add(key)
			if key in known:
				print(f"::warning title=Known fixture difference ({pair.name})::{where} {difference}. {known[key]}")
			else:
				print(f"::error title=Fixture differs ({pair.name})::{where} {difference}. {remedy}")
				failures += 1
		if not found:
			print(f"{pair.name}: {where} {'holds no name home lacks' if pair.names else f'matches {pair.source} {kept}'}")
	for key, why in known.items():
		if key not in seen:
			print(f"::error title=Known difference is gone ({key[0]})::{key[1]} no longer occurs ({why}). Delete it from KNOWN in scripts/check_client_fixtures.py.")
			failures += 1
	return 1 if failures else 0


def self_test() -> None:
	catalog_dump = [{"id": "a", "n": 1}, {"id": "b", "n": [1, 2]}]
	assert differences(catalog_dump, [{"id": "a", "n": 1}, {"id": "b", "n": [1, 2]}]) == []
	assert differences(catalog_dump, [{"id": "a", "n": 1}, {"id": "b", "n": [1, 2]}, {"id": "c"}]) == ["[id=c]: only in the copy"]
	assert differences(catalog_dump, [{"id": "a", "n": 2}, {"id": "b", "n": [1, 2]}]) == ["[id=a]/n: 1 in the dump, 2 in the copy"]
	assert differences(catalog_dump, [{"id": "b", "n": [1, 2]}, {"id": "a", "n": 1}]) == [": the shared ids are in a different order"]
	assert differences({"x": 1, "origin": "system"}, {"x": 1}) == ["/origin: only in the dump"]
	assert differences({"x": [1, 2]}, {"x": [1]}) == ["/x: 2 items in the dump, 1 in the copy"]
	assert differences({"x": 1}, {"x": 1.0}) == ["/x: 1 in the dump, 1.0 in the copy"]
	assert differences({"x": None}, {"x": False}) == ["/x: null in the dump, false in the copy"]
	assert unlisted({"kinds": ["a", "b"], "off": []}, {"kinds": ["b"], "off": []}) == []
	assert unlisted({"kinds": ["a"], "off": []}, {"kinds": ["a", "c"]}) == ["/off: only in the dump", '/kinds: "c" only in the copy']
	assert unlisted({"kinds": ["a"]}, {"kinds": ["a"], "new": ["d"]}) == ['/new: "d" only in the copy']
	kept_as_a_file_is_compared()
	names_may_lack_one()
	print("self-test passed")


def names_may_lack_one() -> None:
	"""The phone names against a copy that lacks one of home's, and one that leads."""
	pairs = tuple(pair for pair in PAIRS if pair.name == "phone names")
	assert len(pairs) == 1 and pairs[0].dump is not None and pairs[0].copy_in_some_ui is not None
	for theirs, fails, says in ((["a"], 0, "holds no name home lacks"), (["a", "c"], 1, '/kinds: "c" only in the copy')):
		with tempfile.TemporaryDirectory() as tree, contextlib.redirect_stdout(io.StringIO()) as said:
			some_ui = Path(tree)
			subprocess.run(["git", "init", "-q", tree], check=True)
			(some_ui / pairs[0].copy_in_some_ui).write_text(json.dumps({"kinds": theirs}))
			subprocess.run(["git", "-C", tree, "add", "."], check=True)
			(some_ui / pairs[0].dump).write_text(json.dumps({"kinds": ["a", "b"]}))
			assert check(some_ui, some_ui, pairs, {}) == fails
		assert says in said.getvalue()


def kept_as_a_file_is_compared() -> None:
	"""The played fixture against a some-ui that has it, has another, or has none."""
	pairs = tuple(pair for pair in PAIRS if pair.name == "what was played")
	assert len(pairs) == 1 and pairs[0].copy_here is not None
	ours = json.loads(pairs[0].copy_here.read_text())
	for theirs, fails, says in ((ours, 0, "matches some-ui's file"), (ours[1:], 1, "Fixture differs"), (None, 1, "Fixture not found")):
		with tempfile.TemporaryDirectory() as tree, contextlib.redirect_stdout(io.StringIO()) as said:
			some_ui = Path(tree)
			subprocess.run(["git", "init", "-q", tree], check=True)
			if theirs is not None:
				(some_ui / "moved").mkdir()
				(some_ui / "moved" / "played.fixture.json").write_text(json.dumps(theirs))
				subprocess.run(["git", "-C", tree, "add", "."], check=True)
			assert check(some_ui, some_ui / "no-dumps", pairs, {}) == fails
		assert says in said.getvalue()


def main() -> int:
	parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
	parser.add_argument("--some-ui", type=Path, help="a checkout of paulgsc/some-ui")
	parser.add_argument("--dumps", type=Path, help="the directory holding the dumps")
	parser.add_argument("--self-test", action="store_true")
	args = parser.parse_args()
	if args.self_test:
		self_test()
		return 0
	if args.some_ui is None or args.dumps is None:
		parser.error("--some-ui and --dumps are required")
	return check(args.some_ui.resolve(), args.dumps.resolve())


if __name__ == "__main__":
	sys.exit(main())
