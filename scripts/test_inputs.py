#!/usr/bin/env python3
"""Which slow tests a pull request can change the answer of (server#1741).

`test.yml` runs three jobs that take minutes, and that many changes can't
touch. TESTS says, for each, what it reads of this repository. A pull request
that changes none of it skips the job:

    python3 scripts/test_inputs.py --changed <base>   # `<test>=true|false`, one a line
    python3 scripts/test_inputs.py --stage <test> <folder>
    python3 scripts/test_inputs.py --strip <test>     # deletes the rest: CI's checkout only
    python3 scripts/test_inputs.py --self-test

**The list can't fall behind in silence.** The test runs in what `--stage`
writes: a folder that holds what TESTS names and nothing else. A test that
comes to read another file does not find it there, and fails on the pull
request that makes it so (which changes the test, so it runs). It must
therefore never take a missing file for an answer (`grep` says 2 for one, not
1), nor reach past the stage. A link in a declared folder is refused, since
what it names could change unseen.

`rust_ci` builds too much to run from a folder of its own, so it does the
same the other way round (#1748): `--strip` deletes, from the checkout it
builds in, every tracked file it does not declare, and each folder that
leaves empty. Before that its list was
kept by hand, and lacked most of what the Rust tests read outside the crates.
envctl's tests are not among them: they read the whole of home's setup, build
in about a minute, and run on every pull request (`lint.yml`, `Deploy script`).

What this can't see:

- **A walk over a folder declared in part** (`infra/docker/`, say) meets only
  the files declared, and can pass on those. A test that walks a folder has the
  whole folder declared, or says how many files it must find.
- **An ending never read** (`never`): a `.md` a walk of `apps/` or `crates/`
  comes to depend on is gone as if it were not there.
- **Git.** `.git` still holds every file, for a test that asks it.

`deploy/home/release.json` changes with every release, so a test names the
services whose image it reads. In the staged copy every service still stands
by its name, and any other's image reads "not declared in test_inputs.py".
Adding or removing a service counts as a change for each test that reads it.

This script, `test.yml` and a rename count too, by both names. A base that
can't be read fails the job, and the tests never read as skipped. Stdlib only.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
RELEASE = "deploy/home/release.json"
# How the tests are run: a change to either runs them all.
ALWAYS = ("scripts/test_inputs.py", ".github/workflows/test.yml")
UNDECLARED = "not declared in test_inputs.py"


@dataclass(frozen=True)
class Inputs:
    """What a test reads: files, folders (ending in `/`), and the release's images of `services`."""

    paths: tuple[str, ...]
    services: tuple[str, ...]
    # Endings it does not read in its folders. A file named by itself is read.
    never: tuple[str, ...] = ()


TESTS = {
    # infra/database-copy/run-tests.sh, in the image home runs. It writes its
    # own Litestream config and its own small schema.
    "database_copy": Inputs(("infra/database-copy/",), ("database-copy",)),
    # infra/render/render-calls.test.sh. Its last cases read how home pins the
    # render and its speaker.
    "render_worker": Inputs(("infra/render/", "infra/compose/call-render.yml", "infra/docker/Dockerfile.kokoro"), ("render",)),
    # Everything `cargo test --workspace --exclude envctl` builds and reads.
    "rust": Inputs(
        (
            "Cargo.toml",
            "Cargo.lock",
            ".cargo/",
            "rust-toolchain.toml",
            "apps/",
            "crates/",
            "migrations/",
            "apps/servers/file_host/docs/leetype-execution.md",
            # What a table is and who may read it, held to the schema.
            "docs/identity.md",
            # The compose services, their volumes and their variables, held to
            # file_host's folders, jobs and settings.
            "docker-compose.yml",
            "infra/compose/",
            "infra/env/",
            # Their io.paulgsc.* labels, held to Rust constants (R3, #790).
            "infra/docker/Dockerfile.server",
            "infra/docker/Dockerfile.orchestrator",
            "infra/docker/Dockerfile.rust-runner",
            "infra/database-copy/rows.sql",
            "infra/litestream/litestream.yml",
            "infra/prometheus/rules/home.yml",
            "infra/prometheus/rules/home.test.yml",
            "infra/grafana/dashboards/lib/stage-panels.libsonnet",
        ),
        (),
        never=(".md", ".mdx"),
    ),
}


# Those run from a folder of their own; the others from a stripped checkout.
STAGED = ("database_copy", "render_worker")


def reads(test: Inputs, path: str) -> bool:
    if path in test.paths:
        return True
    return not path.endswith(test.never) and any(mine.endswith("/") and path.startswith(mine) for mine in test.paths)


def declared(test: Inputs, release: dict) -> dict:
    """The release as `test` is given it: every service's name, and the images it declares."""
    services = {name: entry if name in test.services else {"image": UNDECLARED} for name, entry in release["services"].items()}
    return {"services": services}


def touched(test: Inputs, changed: list[str], before: dict | None, after: dict | None) -> bool:
    """Whether a change to the files `changed`, and from one release to another, can change what `test` says."""
    if any(path in ALWAYS or reads(test, path) for path in changed):
        return True
    if not test.services:
        return False
    if before is None or after is None:
        return before is not after
    return declared(test, before) != declared(test, after)


def git(*command: str, root: Path = REPO_ROOT) -> str:
    # `root`'s own repository, whatever a hook this runs under names.
    env = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
    return subprocess.run(["git", *command], cwd=root, env=env, check=True, capture_output=True, text=True).stdout


def release_at(commit: str) -> dict | None:
    if not git("ls-tree", "--name-only", commit, "--", RELEASE).strip():
        return None
    return json.loads(git("show", f"{commit}:{RELEASE}"))


def render(release: dict) -> str:
    """One service a line, as release_lock.py writes it."""
    lines = [f"    {json.dumps(name)}: {json.dumps(entry)}" for name, entry in release["services"].items()]
    return '{\n  "services": {\n' + ",\n".join(lines) + "\n  }\n}\n"


def stage(name: str, folder: Path, root: Path = REPO_ROOT) -> None:
    if name not in STAGED:
        raise SystemExit(f"{name} is not run from a stage: --strip")
    test = TESTS[name]
    for mine in test.paths:
        source, target = root / mine, folder / mine
        target.parent.mkdir(parents=True, exist_ok=True)
        links = [path for path in (source, *source.rglob("*")) if path.is_symlink()]
        if links:
            raise SystemExit(f"{links[0].relative_to(root)} is a link: {name} would read what it names, and a change to that would not run it")
        if mine.endswith("/"):
            shutil.copytree(source, target)
        else:
            shutil.copy2(source, target)
    (folder / RELEASE).parent.mkdir(parents=True, exist_ok=True)
    (folder / RELEASE).write_text(render(declared(test, json.loads((root / RELEASE).read_text()))))


def strip(name: str, root: Path = REPO_ROOT) -> int:
    """Deletes every tracked file the test does not declare, with the folders that leaves empty, and says how many."""
    unread = [path for path in git("ls-files", "-z", root=root).split("\0") if path and not reads(TESTS[name], path)]
    for path in unread:
        (root / path).unlink(missing_ok=True)
        # So that a walk over it fails, and does not find nothing.
        for folder in (root / path).parents:
            if folder == root or not folder.is_dir() or any(folder.iterdir()):
                break
            folder.rmdir()
    return len(unread)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--changed", metavar="BASE")
    parser.add_argument("--stage", nargs=2, metavar=("TEST", "FOLDER"))
    parser.add_argument("--strip", metavar="TEST", choices=sorted(set(TESTS) - set(STAGED)))
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        return 0 if unittest.main(argv=[sys.argv[0]], exit=False).result.wasSuccessful() else 1
    if args.stage:
        stage(args.stage[0], Path(args.stage[1]))
        return 0
    if args.strip:
        # It would take a person's uncommitted work with it.
        if os.environ.get("GITHUB_ACTIONS") != "true":
            parser.error("--strip deletes files of this checkout, so it runs in CI alone")
        print(f"{strip(args.strip)} files that {args.strip} does not declare are gone from this checkout")
        return 0
    if not args.changed:
        parser.error("say what to do")
    changed = git("diff", "--no-renames", "--name-only", "-z", args.changed, "HEAD").split("\0")
    before, after = release_at(args.changed), release_at("HEAD")
    for name, test in TESTS.items():
        print(f"{name}={str(touched(test, changed, before, after)).lower()}")
    return 0


class Tests(unittest.TestCase):
    RELEASE = {"serial": 1, "services": {"database-copy": {"image": "l:1"}, "render": {"image": "r:1"}, "redis": {"image": "d:1"}}}

    def asked(self, changed: list[str], after: dict | None = None) -> set[str]:
        return {name for name, test in TESTS.items() if touched(test, changed, self.RELEASE, after or self.RELEASE)}

    def moved(self, **images: str) -> dict:
        services = {**self.RELEASE["services"], **{name.replace("_", "-"): {"image": image} for name, image in images.items()}}
        return {"serial": 2, "services": services}

    def test_a_change_runs_the_tests_that_read_it_and_no_other(self) -> None:
        self.assertEqual(self.asked(["README.md", "docs/storage.md", "crates/lane/README.md", "infra/database-copy.md", ""]), set())
        self.assertEqual(self.asked(["apps/x.rs"]), {"rust"})
        self.assertEqual(self.asked(["migrations/20250915004609_create_mood_events.up.sql"]), {"rust"})
        self.assertEqual(self.asked(["apps/servers/file_host/docs/leetype-execution.md"]), {"rust"}, "named by itself, whatever its ending")
        self.assertEqual(self.asked(["infra/database-copy/rows.sql"]), {"database_copy", "rust"})
        self.assertEqual(self.asked(["infra/database-copy/copy.test/days.sh"]), {"database_copy"})
        self.assertEqual(self.asked(["infra/render/render-calls.sh"]), {"render_worker"})
        self.assertEqual(self.asked(["infra/docker/Dockerfile.kokoro"]), {"render_worker"})
        for path in ALWAYS:
            self.assertEqual(self.asked([path]), set(TESTS), path)

    def test_a_release_runs_the_tests_of_the_images_it_moves(self) -> None:
        self.assertEqual(self.asked([RELEASE], self.moved(redis="d:2")), set())
        self.assertEqual(self.asked([RELEASE], self.moved(database_copy="l:2")), {"database_copy"})
        self.assertEqual(self.asked([RELEASE], self.moved(render="r:2")), {"render_worker"})
        self.assertEqual(self.asked([RELEASE], self.moved(call_stage="s:1")), {"database_copy", "render_worker"}, "a service more")
        self.assertTrue(touched(TESTS["render_worker"], [], None, self.RELEASE))

    def test_the_stage_holds_what_is_declared_and_nothing_else(self) -> None:
        for name in STAGED:
            test = TESTS[name]
            with tempfile.TemporaryDirectory() as scratch:
                stage(name, Path(scratch))
                staged = [str(path.relative_to(scratch)) for path in Path(scratch).rglob("*") if path.is_file()]
                self.assertTrue(all(path == RELEASE or reads(test, path) for path in staged), staged)
                for mine in test.paths:
                    self.assertTrue((Path(scratch) / mine).exists(), mine)
                services = json.loads((Path(scratch) / RELEASE).read_text())["services"]
                self.assertEqual({one for one, entry in services.items() if entry["image"] != UNDECLARED}, set(test.services))

    def test_a_link_in_a_declared_folder_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch) / "root"
            stage("database_copy", root)
            stage("database_copy", Path(scratch) / "whole", root)
            (root / "infra/database-copy/guide.md").symlink_to("../../README.md")
            with self.assertRaises(SystemExit):
                stage("database_copy", Path(scratch) / "linked", root)

    def test_a_stripped_checkout_holds_what_is_declared_and_nothing_else(self) -> None:
        kept = {"Cargo.toml", "apps/x/src/main.rs", "docs/identity.md", "infra/docker/Dockerfile.server", "untracked/build"}
        gone = {"README.md", "apps/x/README.md", "docs/storage.md", "infra/docker/Dockerfile.kokoro", "deploy/home/release.json", "nix/a/b.nix"}
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            for path in kept | gone:
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text("x")
            git("init", "-q", root=root)
            git("add", *sorted((kept | gone) - {"untracked/build"}), root=root)
            self.assertEqual(strip("rust", root), len(gone))
            left = {str(path.relative_to(root)) for path in root.rglob("*") if ".git" not in path.parts}
            self.assertEqual({path for path in left if (root / path).is_file()}, kept)
            for folder in ("deploy", "nix"):
                self.assertNotIn(folder, left, "a walk over it must fail")

    def test_the_workflow_runs_each_from_its_stage_and_only_when_asked(self) -> None:
        text = (REPO_ROOT / ALWAYS[1]).read_text()
        for name in STAGED:
            self.assertIn(f"      {name}: ${{{{ steps.slow.outputs.{name} }}}}\n", text)
            job = text.split(f"\n  {name}_ci:\n", 1)[1].split("\n\n  ", 1)[0]
            self.assertIn("    needs: determine_jobs\n", job)
            self.assertIn(f"    if: needs.determine_jobs.outputs.{name} == 'true'\n", job)
            self.assertIn(f'--stage {name} "$RUNNER_TEMP/stage"\n', job)
            self.assertIn("working-directory: ${{ runner.temp }}/stage\n", job)
        self.assertIn("      rust: ${{ steps.slow.outputs.rust }}\n", text)
        job = text.split("\n  rust_ci:\n", 1)[1].split("\n\n  infra_ci:\n", 1)[0] + "\n"
        self.assertIn("    needs: determine_jobs\n    if: needs.determine_jobs.outputs.rust == 'true'\n", job)
        stripped = "      - name: Leave only what the Rust tests are said to read\n        run: python3 scripts/test_inputs.py --strip rust\n"
        self.assertLess(job.index(stripped), job.index("cargo "), "before anything is built")
        self.assertNotIn("continue-on-error", job)
        self.assertNotRegex(job, r"\n      (?:- |  )if:", "every step runs")
        self.assertEqual(job.count("actions/checkout"), 1, "a second would bring every file back")
        self.assertIn("asked=$'" + "\\n".join(f"{name}=true" for name in TESTS) + "'\n", text, "a release runs them all")
        self.assertIn("run: cargo test --workspace --exclude envctl --verbose\n", job)
        # What that leaves out runs on every pull request.
        lint = (REPO_ROOT / ".github/workflows/lint.yml").read_text()
        job = lint.split("\n  deploy_script:\n", 1)[1].split("\n\n  ", 1)[0]
        self.assertIn("    if: github.event.pull_request.draft != true\n", job)
        self.assertIn("      - name: envctl's tests, with those two\n        run: cargo test -q -p envctl\n", job)
        self.assertNotIn("continue-on-error", job)
        self.assertNotRegex(job, r"\n      (?:- |  )if:", "every step runs")

    def test_every_test_s_paths_are_there(self) -> None:
        for name, test in TESTS.items():
            for mine in test.paths:
                self.assertTrue((REPO_ROOT / mine).exists(), f"{name} declares {mine}")


if __name__ == "__main__":
    sys.exit(main())
