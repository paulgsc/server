#!/usr/bin/env python3
"""Reconcile home's release with what has been published (RELEASE R2, #789).

`deploy/home/release.json` names every image compose starts on home
(`apps/envctl/src/release.rs`, R1 #788). This works out, from the sources of
truth alone, the newest published reference of every image the release
follows, and writes the release so it names those. A run carries no images
of its own, so runs are idempotent and order-free: any run computes the
whole set, a dropped or cancelled run loses nothing, and the last one wins
with the right answer (docs/release.md, "Invariants").

    python3 scripts/release_lock.py                # reconcile deploy/home/release.json
    python3 scripts/release_lock.py --third-party  # refresh the third-party pins only
    python3 scripts/release_lock.py --third-party-due  # `due` or `not due`: git alone
    python3 scripts/release_lock.py --leaves-open <sha>  # why the open release stays as it is, or nothing
    python3 scripts/release_lock.py --self-test

Where "newest published" comes from, per followed service (`SOURCES`):

- **A server image** (`changesets`): the newest image changeset on main
  (`.github/docker-changesets/*.json`, ordered by its `source_sha`'s place in
  main's history, as publish-image-changesets.yml orders them) that includes
  the image and whose `pgathondu/<suffix>:<source_sha>` tag Docker Hub has.
  A changeset whose publish failed has no tag, so the one before it is used.
- **A some-ui image** (`hub`): the most recently pushed tag of the shape its
  release publishes (a whole commit for render), never `latest`. render is
  followed since R4 (#793), once `file-host` is pinned by digest and so the
  set check (`scripts/check_release.py`, R3 #790) reads both ends of its
  requirement (RL7). www and resume-render are run on home since R8 (#853),
  pinned by digest, and followed since 2026-11-20 (C740), once their images
  wrote their labels: www by its highest `X.Y.Z` tag (never backwards, even
  if an older version is pushed again), resume-render by its whole commit.

- **A third-party image** (`THIRD_PARTY`, R7 #796), only with
  `--third-party`: the current digest of the tag its entry already names (a
  real version, never `latest`). Which tag is a reviewed change to the
  release; the refresh moves only the digest under it. It is its own mode,
  so a third-party move is its own release and never rides with an app
  image (C120). It is due (`--third-party-due`) when no commit on main in
  the last REFRESH_DAYS changed a third-party entry: derived from main's
  history, never from what started the run, so a run that is cancelled or
  fails loses nothing (C347).

Docker Hub's tag API gives each tag's digest (another registry's v2 API, for
an image named with its host), so every reference is `repo:tag@sha256:…`.
What it never does:

- **Moves a held entry** (`HELD`, empty since www and resume-render began
  writing the labels RL7 needs, #853).
- **Moves an entry it does not follow**, or adds or removes a service. The
  default mode moves only `SOURCES`; `--third-party` only `THIRD_PARTY`.
- **Moves an entry backwards in serial**: `serial` rises once, from main's,
  when anything changes; `server_commit` is main's commit it formed on.

**When what it formed waits** (`--leaves-open`, RL13, #1739). A release that
differs from the one already proposed only in render (`WAITS`) does not
replace one still in its checks, nor is it proposed while a server image is
being published or another pull request is armed to merge. Nothing records
the wait: the render is still Docker Hub's newest, so the run that any merge
to main, the release's failed check or the publish's end starts reads it
again (`leaves`, and release-lock.yml's `on:`).

It prints one line per change for the release pull request. Exit status: 0,
whether or not anything changed (the workflow reads the file); 2 when a
source cannot be read, so the run fails loudly and the next one tries again.
Stdlib only.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
import unittest
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
RELEASE = REPO_ROOT / "deploy" / "home" / "release.json"
CHANGESETS = REPO_ROOT / ".github" / "docker-changesets"
HUB = "https://hub.docker.com/v2/repositories"

# Entries no source moves, and why. Each names the story that frees it.
HELD: dict[str, str] = {
    # Empty since 2026-11-20: www and resume-render write their labels
    # (some-ui#3275; www 0.1.70 requires resume-api=1, resume-render at
    # 58bff40 provides it), so they joined SOURCES (C740, RL7, #853).
}


@dataclass(frozen=True)
class Changesets:
    """A server image: the newest changeset on main that pushed it."""

    suffix: str


@dataclass(frozen=True)
class Hub:
    """A some-ui image: the most recently pushed tag of its release's shape."""

    repository: str
    shape: str  # a regex the whole tag matches


COMMIT = r"[0-9a-f]{40}"
SEMVER = r"[0-9]+\.[0-9]+\.[0-9]+"

# Every service the release follows, and where its newest reference comes
# from. A service not here keeps whatever main's release says.

SOURCES: dict[str, Changesets | Hub] = {
    # Since R4 (#793): envctl deploy applies whole releases by digest, so
    # file_host is followed like any server image.
    "dashboard-builder": Changesets("dashboard-builder"),
    "file-host": Changesets("server"),
    # file_host's migrate step (C1620): a one-shot on file-host's own image,
    # so it follows the same changesets and always lands on the same
    # reference (envctl check refuses a release where the two differ).
    "file-host-migrate": Changesets("server"),
    # file_host's jobs that run alone (S15, #1280): file-host's image too.
    "file-host-renders-intake": Changesets("server"),
    "file-host-backup-watch": Changesets("server"),
    "kokoro": Changesets("kokoro"),
    "orchestrator": Changesets("orchestrator"),
    # Since R4 (#793): file-host is pinned by digest, so the release pull
    # request's set check reads both ends of render's requirement (RL7).
    "render": Hub("pgathondu/render", COMMIT),
    "rust-runner": Changesets("rust-runner"),
    # Since 2026-11-20 (C740, RL7): their images write the set check's
    # labels, so the release pull request reads www's requires and
    # resume-render's provides by digest. www by its X.Y.Z tag,
    # resume-render by its whole commit.
    "resume-render": Hub("pgathondu/resume-render", COMMIT),
    "www": Hub("pgathondu/www", SEMVER),
}

# Every image home runs that nobody here publishes (R7, #796; C120). Each
# entry is `repo:<real tag>@sha256:…`, the tag the current major or minor
# version where the publisher has one, else the exact version, and only
# `--third-party` moves it: to that tag's current digest. caddy runs at NixOS
# level and is not in the release (#787, decision 6).
THIRD_PARTY = frozenset(
    {
        "blackbox-exporter",
        "cadvisor",
        "database-copy",
        "grafana",
        "litestream",
        "metabase",
        "nats",
        "nats-exporter",
        "node_exporter",
        "process-exporter",
        "prometheus",
        "redis",
        "redis-exporter",
        "redisinsight",
    }
)
# What waits for a release already in its checks (RL13, #1739): some-ui
# publishes render on nearly every merge, faster than the checks finish.
WAITS = frozenset({"render"})
RELEASE_BRANCH = "automation/release"
# How long a release may be in its checks, a publish be running or a pull
# request be armed before it is taken as stuck and no longer waited on. PR
# gate fails a run an hour old.
WAIT_LIMIT_SECONDS = 90 * 60
# How long main must have been still before render alone is proposed: the next
# pull request was armed 33 to 137 seconds after a merge (2026-12-24), later
# than the merge's own run looks.
SETTLE_SECONDS = 4 * 60
PASSING = frozenset({"success", "skipped", "neutral"})
# `[host[:port]/]path:tag[@digest]`; the tag is what follows the last colon
# after the last slash, so a registry's port is never read as one.
# How long a third-party digest stays before a refresh is due (C120's
# monthly cadence, C347).
REFRESH_DAYS = 30
TAGGED = re.compile(r"(?P<repository>(?:[a-z0-9.-]+(?::[0-9]+)?/)?[a-z0-9][a-z0-9._/-]*):(?P<tag>[A-Za-z0-9_][A-Za-z0-9_.-]*)(@sha256:[0-9a-f]{64})?")
# Docker Hub's own names for itself, which its tag API takes without.
HUB_HOSTS = ("docker.io", "index.docker.io", "registry-1.docker.io")


def located(repository: str) -> tuple[str | None, str]:
    """Where a repository's tags are read: (None, Docker Hub path) or (registry host, name).

    A first component with a dot or a port is a registry host, as Docker reads
    it; Docker Hub's official images are `library/<name>`.
    """
    first, _, rest = repository.partition("/")
    if rest and ("." in first or ":" in first) and first not in HUB_HOSTS:
        return first, rest
    path = rest if rest and first in HUB_HOSTS else repository
    return None, path if "/" in path else "library/" + path



class Unreadable(Exception):
    pass


# ── Reading the sources ─────────────────────────────────────────────────────


def hub_get(path: str) -> dict | None:
    """One Docker Hub API document, None when it does not exist."""
    request = urllib.request.Request(f"{HUB}/{path}", headers={"User-Agent": "release-lock"})
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return json.load(response)
    except urllib.error.HTTPError as err:
        if err.code == 404:
            return None
        raise Unreadable(f"Docker Hub answered {err.code} for {path}") from err
    except (urllib.error.URLError, TimeoutError, ValueError) as err:
        raise Unreadable(f"Docker Hub could not be read for {path}: {err}") from err


# What a registry answers a manifest request with: a multi-platform index
# first, so a digest is the one `docker pull` resolves, as Docker Hub's is.
MANIFESTS = ", ".join(
    (
        "application/vnd.oci.image.index.v1+json",
        "application/vnd.docker.distribution.manifest.list.v2+json",
        "application/vnd.oci.image.manifest.v1+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    )
)


def registry_digest(host: str, name: str, tag: str) -> str | None:
    """A tag's digest from a v2 registry (gcr.io, ghcr.io), anonymously; None when absent."""

    def head(token: str | None) -> urllib.request.Request:
        headers = {"Accept": MANIFESTS, "User-Agent": "release-lock"}
        if token:
            headers["Authorization"] = f"Bearer {token}"
        return urllib.request.Request(f"https://{host}/v2/{name}/manifests/{tag}", headers=headers, method="HEAD")

    try:
        try:
            with urllib.request.urlopen(head(None), timeout=30) as response:
                return response.headers.get("Docker-Content-Digest")
        except urllib.error.HTTPError as err:
            challenge = err.headers.get("WWW-Authenticate", "") if err.code == 401 else ""
            if not challenge.startswith("Bearer "):
                raise
        # An anonymous pull token, as `docker pull` gets one.
        fields = dict(re.findall(r'(\w+)="([^"]*)"', challenge))
        query = urllib.parse.urlencode({key: fields[key] for key in ("service", "scope") if key in fields})
        with urllib.request.urlopen(urllib.request.Request(f"{fields.get('realm', '')}?{query}", headers={"User-Agent": "release-lock"}), timeout=30) as response:
            token = json.load(response).get("token")
        with urllib.request.urlopen(head(token), timeout=30) as response:
            return response.headers.get("Docker-Content-Digest")
    except urllib.error.HTTPError as err:
        if err.code == 404:
            return None
        raise Unreadable(f"{host} answered {err.code} for {name}:{tag}") from err
    except (urllib.error.URLError, TimeoutError, ValueError) as err:
        raise Unreadable(f"{host} could not be read for {name}:{tag}: {err}") from err


def third_party_moved_since(repo: Path, days: int, release: Path = RELEASE) -> bool:
    """Whether a commit on main in the last `days` changed a third-party entry (git alone)."""
    lines = "|".join(re.escape(json.dumps(name)) for name in sorted(THIRD_PARTY))
    done = subprocess.run(
        ["git", "log", f"--since={days} days ago", "--format=%H", "-G", f"^ *({lines}): ", "HEAD", "--", str(release.relative_to(repo))],
        cwd=repo,
        capture_output=True,
        text=True,
        check=False,
    )
    if done.returncode != 0:
        raise Unreadable(f"git log failed: {done.stderr.strip()}")
    return bool(done.stdout.strip())


def main_order(repo: Path) -> list[str]:
    """main's commits, oldest first."""
    done = subprocess.run(["git", "rev-list", "--reverse", "--topo-order", "HEAD"], cwd=repo, capture_output=True, text=True, check=False)
    if done.returncode != 0:
        raise Unreadable(f"git rev-list failed: {done.stderr.strip()}")
    return done.stdout.split()


def changesets(folder: Path) -> list[dict]:
    found = []
    for path in sorted(folder.glob("*.json")):
        try:
            found.append(json.loads(path.read_text()))
        except ValueError as err:
            raise Unreadable(f"{path.name} is not JSON: {err}") from err
    return found


@dataclass(frozen=True)
class World:
    """What the sources say, read once: injected whole by the tests."""

    order: list[str]
    changesets: list[dict]
    tag: Callable[[str, str], str | None]  # (repository, tag) → digest, None if absent
    tags: Callable[[str], list[tuple[str, str]]]  # repository → [(tag, digest)], newest push first


def real_world(repo: Path) -> World:
    def tag(repository: str, name: str) -> str | None:
        host, path = located(repository)
        if host is not None:
            return registry_digest(host, path, name)
        found = hub_get(f"{path}/tags/{name}")
        return None if found is None else found.get("digest")

    def tags(repository: str) -> list[tuple[str, str]]:
        found = hub_get(f"{repository}/tags?page_size=100&ordering=last_updated") or {}
        return [(entry["name"], entry["digest"]) for entry in found.get("results", []) if entry.get("digest")]

    return World(main_order(repo), changesets(repo / ".github" / "docker-changesets"), tag, tags)


# ── The decision, pure ──────────────────────────────────────────────────────


def newest(source: Changesets | Hub, world: World) -> str | None:
    """The newest published reference of one followed image, or None."""
    if isinstance(source, Changesets):
        place = {sha: index for index, sha in enumerate(world.order)}
        shas = {
            changeset["source_sha"]
            for changeset in world.changesets
            if changeset.get("source_sha") in place and any(image.get("repo_suffix") == source.suffix for image in changeset.get("include", []))
        }
        repository = f"pgathondu/{source.suffix}"
        for sha in sorted(shas, key=place.__getitem__, reverse=True):
            digest = world.tag(repository, sha)
            if digest:
                return f"{repository}:{sha}@{digest}"
        return None
    matching = [(name, digest) for name, digest in world.tags(source.repository) if name != "latest" and re.fullmatch(source.shape, name)]
    if source.shape == SEMVER:
        # A version never moves backwards: a re-run of an older publish
        # re-pushes its tag, so the highest version wins, not the newest push.
        matching.sort(key=lambda tag: tuple(int(part) for part in tag[0].split(".")), reverse=True)
    for name, digest in matching:
        return f"{source.repository}:{name}@{digest}"
    return None


def reconcile(release: dict, world: World, server_commit: str, sources: dict | None = None) -> tuple[dict, list[str]]:
    """main's release with every followed entry at its newest, and what moved."""
    sources = SOURCES if sources is None else sources
    services = {name: dict(entry) for name, entry in release["services"].items()}
    said: list[str] = []
    for name, source in sorted(sources.items()):
        if name not in services:
            raise Unreadable(f"the release follows {name}, which it does not name")
        if name in HELD:
            said.append(f"- {name}: {HELD[name]}")
            continue
        wanted = newest(source, world)
        if wanted is None or wanted == services[name]["image"]:
            continue
        said.append(f"- {name}: {services[name]['image']} → {wanted}")
        services[name]["image"] = wanted
    if services == release["services"]:
        return release, said
    return {"serial": int(release["serial"]) + 1, "server_commit": server_commit, "services": services}, said


def refresh_third_party(release: dict, world: World, server_commit: str, names: frozenset[str] | None = None) -> tuple[dict, list[str]]:
    """main's release with each third-party entry at its tag's current digest, and what moved."""
    names = THIRD_PARTY if names is None else names
    services = {name: dict(entry) for name, entry in release["services"].items()}
    said: list[str] = []
    for name in sorted(names):
        if name not in services:
            raise Unreadable(f"{name} is third-party, and the release does not name it")
        pinned = TAGGED.fullmatch(services[name]["image"])
        if pinned is None or pinned["tag"] == "latest":
            raise Unreadable(f"{name} names {services[name]['image']}: a third-party entry is repo:<a real tag>, never latest")
        digest = world.tag(pinned["repository"], pinned["tag"])
        if digest is None:
            raise Unreadable(f"{name}'s tag {pinned['repository']}:{pinned['tag']} is not published")
        wanted = f"{pinned['repository']}:{pinned['tag']}@{digest}"
        if wanted == services[name]["image"]:
            continue
        said.append(f"- {name}: {services[name]['image']} → {wanted}")
        services[name]["image"] = wanted
    if services == release["services"]:
        return release, said
    return {"serial": int(release["serial"]) + 1, "server_commit": server_commit, "services": services}, said


@dataclass(frozen=True)
class Open:
    """The open release pull request: its one commit, and its head's workflow runs."""

    base: str  # the commit it was formed on
    formed_at: float
    release: dict
    runs: list[dict]


def moved(before: dict, after: dict) -> set[str]:
    """The services whose image differs between two releases."""
    old, new = before["services"], after["services"]
    return {name for name in old.keys() | new.keys() if old.get(name) != new.get(name)}


def failed(runs: list[dict]) -> bool:
    """Whether any workflow's latest run ended without passing (one being re-run has not ended)."""
    latest: dict[str, dict] = {}
    for run in sorted(runs, key=lambda run: run["id"]):
        latest[run["path"]] = run
    return any(run["status"] == "completed" and run["conclusion"] not in PASSING for run in latest.values())


# What `leaves` begins its reason with when the open release, if any, is to be
# disarmed: it gives way to what it waits for.
WAITING = "waiting: "
# What `why_left` answers, with the seconds, when the run is to look again then.
SETTLE = "settle: "


def leaves(on_main: dict, formed: dict, main: str, opened: Open | None, ahead: str | None, now: float) -> str | None:
    """Why the release just formed waits and what is proposed stays as it is; None to propose it (RL13).

    `ahead` is what a release of render alone gives way to, if anything.
    """
    newer = moved(on_main if opened is None else opened.release, formed)
    if not newer <= WAITS:
        return None
    if ahead and moved(on_main, formed) <= WAITS:
        return WAITING + ahead
    # main's ruleset merges only a branch that is up to date, so a release
    # formed on an older main can never merge as it is.
    if opened is None or opened.base != main:
        return None
    if failed(opened.runs):
        return None if newer else "its checks failed and nothing newer is published: re-run them, or fix what failed"
    # No run at all, or none that finishes: waiting would never end.
    if not opened.runs or now - opened.formed_at > WAIT_LIMIT_SECONDS:
        return None
    if not newer:
        return "it already names the newest of everything"
    return f"it is in its checks and only {', '.join(sorted(newer))} is newer, which the next release takes once this one merges"


def output(repo: Path, *command: str) -> str:
    done = subprocess.run(command, cwd=repo, capture_output=True, text=True, check=False)
    if done.returncode != 0:
        raise Unreadable(f"{' '.join(command[:3])} failed: {done.stderr.strip()}")
    return done.stdout


def opened_at(repo: Path, head: str, slug: str) -> Open:
    """The open release pull request's head, already fetched, and its runs (`gh`, the actions API)."""
    base, stamp = output(repo, "git", "show", "-s", "--format=%P %ct", head).rsplit(" ", 1)
    release = json.loads(output(repo, "git", "show", f"{head}:{RELEASE.relative_to(REPO_ROOT)}"))
    runs = json.loads(output(repo, "gh", "api", f"repos/{slug}/actions/runs?head_sha={head}&per_page=100"))["workflow_runs"]
    return Open(base, float(stamp), release, runs)


def still_publishing(runs: list[dict], own: str, now: float) -> bool:
    """Whether a server publish other than this run's own is unfinished, and not stuck."""
    return any(
        run["status"] != "completed" and str(run["id"]) != own and now - datetime.fromisoformat(run["created_at"]).timestamp() <= WAIT_LIMIT_SECONDS
        for run in runs
    )


def armed(pulls: list[dict], now: float) -> int | None:
    """An open pull request about to merge, other than the release, and not armed so long that it is stuck."""
    for pull in pulls:
        request = pull["autoMergeRequest"]
        if request is None or pull["isDraft"] or pull["headRefName"] == RELEASE_BRANCH:
            continue
        if now - datetime.fromisoformat(request["enabledAt"]).timestamp() <= WAIT_LIMIT_SECONDS:
            return pull["number"]
    return None


def gives_way_to(repo: Path, slug: str, now: float) -> str | None:
    """What a release of render alone waits for: a server publish, or a pull request it would put behind main."""
    publishes = json.loads(output(repo, "gh", "api", f"repos/{slug}/actions/workflows/publish-image-changesets.yml/runs?per_page=20"))["workflow_runs"]
    if still_publishing(publishes, os.environ.get("GITHUB_RUN_ID", ""), now):
        return "a server image is being published, and that run forms the release when it ends"
    pulls = json.loads(output(repo, "gh", "pr", "list", "--repo", slug, "--base", "main", "--state", "open", "--limit", "100", "--json", "number,headRefName,isDraft,autoMergeRequest"))
    number = armed(pulls, now)
    return None if number is None else f"#{number} is armed to merge, and a release merging first would restart its checks"


def settling(merged_at: float, now: float) -> int:
    """Seconds left until main has been still long enough for the next pull request to be armed."""
    return max(0, round(SETTLE_SECONDS - (now - merged_at)))


def why_left(repo: Path, head: str, formed: dict) -> str | None:
    slug, now = os.environ["GITHUB_REPOSITORY"], time.time()
    on_main = json.loads(output(repo, "git", "show", f"HEAD:{RELEASE.relative_to(REPO_ROOT)}"))
    # Read only for render alone, so a server release never waits on the answer.
    alone = moved(on_main, formed) <= WAITS
    ahead = gives_way_to(repo, slug, now) if alone else None
    main_commit, merged_at = output(repo, "git", "show", "-s", "--format=%H %ct", "HEAD").split()
    left = leaves(on_main, formed, main_commit, opened_at(repo, head, slug) if head else None, ahead, now)
    wait = settling(float(merged_at), now) if alone else 0
    return f"{SETTLE}{wait}" if left is None and wait else left


def render(release: dict) -> str:
    """The release as R1 wrote it: one service per line, in name order."""
    services = release["services"]
    lines = [f'    {json.dumps(name)}: {{"image": {json.dumps(services[name]["image"])}}}' for name in sorted(services)]
    return (
        "{\n"
        f'  "serial": {json.dumps(release["serial"])},\n'
        f'  "server_commit": {json.dumps(release.get("server_commit", ""))},\n'
        '  "services": {\n' + ",\n".join(lines) + "\n  }\n}\n"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--release", type=Path, default=RELEASE)
    parser.add_argument("--third-party", action="store_true", help="refresh the third-party pins, and nothing else")
    parser.add_argument("--third-party-due", action="store_true", help="print `due` or `not due` for the third-party refresh, from git alone")
    parser.add_argument("--leaves-open", metavar="SHA", help="print why the release just formed waits, or nothing when it is to be proposed; SHA is the open release pull request's head, empty when none is open")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        result = unittest.main(argv=[sys.argv[0]], exit=False, verbosity=1).result
        return 0 if result.wasSuccessful() else 1
    if args.third_party_due:
        try:
            print("not due" if third_party_moved_since(REPO_ROOT, REFRESH_DAYS) else "due")
        except Unreadable as err:
            print(f"release_lock: {err}", file=sys.stderr)
            return 2
        return 0
    if args.leaves_open is not None:
        try:
            print(why_left(REPO_ROOT, args.leaves_open, json.loads(args.release.read_text())) or "")
        except (Unreadable, KeyError, ValueError) as err:
            print(f"release_lock: {err}", file=sys.stderr)
            return 2
        return 0
    try:
        world = real_world(REPO_ROOT)
        release = json.loads(args.release.read_text())
        form = refresh_third_party if args.third_party else reconcile
        updated, said = form(release, world, world.order[-1] if world.order else "")
    except (Unreadable, KeyError, ValueError) as err:
        print(f"release_lock: {err}", file=sys.stderr)
        return 2
    if updated is not release:
        args.release.write_text(render(updated))
    print("\n".join(said))
    return 0


# ── Tests ───────────────────────────────────────────────────────────────────

A, B, C = ("a" * 40, "b" * 40, "c" * 40)
DA, DB, DC = ("sha256:" + "1" * 64, "sha256:" + "2" * 64, "sha256:" + "3" * 64)


def sample() -> dict:
    return {
        "serial": 4,
        "server_commit": "old",
        "services": {
            "file-host": {"image": "pgathondu/server:latest"},
            "rust-runner": {"image": "pgathondu/rust-runner:latest"},
            "render": {"image": f"pgathondu/render:{A}@{DA}"},
            "redis": {"image": "redis:latest"},
        },
    }


def world(published: dict[tuple[str, str], str], changesets_: list[dict], order: list[str], hub_tags: dict[str, list[tuple[str, str]]] | None = None) -> World:
    return World(order, changesets_, lambda repository, tag: published.get((repository, tag)), lambda repository: (hub_tags or {}).get(repository, []))


def changeset(sha: str, *suffixes: str) -> dict:
    return {"source_sha": sha, "include": [{"repo_suffix": suffix} for suffix in suffixes]}


class Tests(unittest.TestCase):
    def test_the_newest_published_changeset_wins_whatever_order_they_were_read(self) -> None:
        sets = [changeset(C, "rust-runner"), changeset(A, "rust-runner"), changeset(B, "server")]
        seen = world({("pgathondu/rust-runner", A): DA, ("pgathondu/rust-runner", C): DC}, sets, [A, B, C])
        updated, said = reconcile(sample(), seen, "main", {"rust-runner": Changesets("rust-runner")})
        self.assertEqual(updated["services"]["rust-runner"]["image"], f"pgathondu/rust-runner:{C}@{DC}")
        self.assertEqual((updated["serial"], updated["server_commit"]), (5, "main"))
        self.assertEqual(len(said), 1)

    def test_a_changeset_whose_publish_failed_falls_back_to_the_one_before(self) -> None:
        sets = [changeset(A, "rust-runner"), changeset(C, "rust-runner")]
        seen = world({("pgathondu/rust-runner", A): DA}, sets, [A, B, C])
        updated, _ = reconcile(sample(), seen, "main", {"rust-runner": Changesets("rust-runner")})
        self.assertEqual(updated["services"]["rust-runner"]["image"], f"pgathondu/rust-runner:{A}@{DA}")

    def test_a_changeset_not_on_main_is_ignored(self) -> None:
        seen = world({("pgathondu/rust-runner", C): DC}, [changeset(C, "rust-runner")], [A, B])
        before = sample()
        updated, said = reconcile(before, seen, "main", {"rust-runner": Changesets("rust-runner")})
        self.assertIs(updated, before)
        self.assertEqual(said, [])

    def test_reconciling_twice_changes_nothing_the_second_time(self) -> None:
        seen = world({("pgathondu/rust-runner", A): DA}, [changeset(A, "rust-runner")], [A])
        once, _ = reconcile(sample(), seen, "m1", {"rust-runner": Changesets("rust-runner")})
        twice, said = reconcile(once, seen, "m2", {"rust-runner": Changesets("rust-runner")})
        self.assertIs(twice, once, "idempotent: a second run on the same sources writes nothing")
        self.assertEqual((twice["serial"], said), (5, []))

    def test_file_host_is_followed_by_digest_since_r4(self) -> None:
        seen = world({("pgathondu/server", A): DA}, [changeset(A, "server")], [A])
        updated, said = reconcile(sample(), seen, "main", {"file-host": SOURCES["file-host"]})
        self.assertEqual(updated["services"]["file-host"]["image"], f"pgathondu/server:{A}@{DA}")
        self.assertEqual(len(said), 1)
        self.assertNotIn("file-host", HELD)

    def test_a_hub_source_takes_the_newest_tag_of_its_shape_never_latest(self) -> None:
        tags = {"pgathondu/render": [("latest", DC), ("v-test", DC), (B, DB), (A, DA)]}
        updated, said = reconcile(sample(), world({}, [], [A], tags), "main", {"render": Hub("pgathondu/render", COMMIT)})
        self.assertEqual(updated["services"]["render"]["image"], f"pgathondu/render:{B}@{DB}")
        self.assertEqual(len(said), 1)

    def test_www_and_resume_render_are_followed_now_they_write_their_labels(self) -> None:
        """RL7 (#853, C740): pinned by digest and followed, www by X.Y.Z and resume-render by commit."""
        release = json.loads(RELEASE.read_text())["services"]
        for name in ("www", "resume-render"):
            self.assertIn("@sha256:", release[name]["image"])
            self.assertNotIn(name, HELD)
        self.assertEqual(SOURCES["www"], Hub("pgathondu/www", SEMVER))
        self.assertEqual(SOURCES["resume-render"], Hub("pgathondu/resume-render", COMMIT))

    def test_www_takes_its_newest_release_tag_never_latest(self) -> None:
        tags = {"pgathondu/www": [("latest", DC), ("0.1.70", DB), ("0.1.69", DA)]}
        updated, _ = reconcile(json.loads(RELEASE.read_text()), world({}, [], [A], tags), "main", {"www": SOURCES["www"]})
        self.assertEqual(updated["services"]["www"]["image"], f"pgathondu/www:0.1.70@{DB}")
        # An older version pushed again later (a re-run publish) never wins.
        again = {"pgathondu/www": [("0.1.69", DA), ("latest", DA), ("0.1.70", DB), ("0.1.9", DC)]}
        updated, _ = reconcile(json.loads(RELEASE.read_text()), world({}, [], [A], again), "main", {"www": SOURCES["www"]})
        self.assertEqual(updated["services"]["www"]["image"], f"pgathondu/www:0.1.70@{DB}", "the highest version, by number")

    def test_an_unfollowed_entry_is_never_moved(self) -> None:
        seen = world({("pgathondu/rust-runner", A): DA}, [changeset(A, "rust-runner")], [A], {"redis": [("7.4", DA)]})
        updated, _ = reconcile(sample(), seen, "main", {"rust-runner": Changesets("rust-runner")})
        self.assertEqual(updated["services"]["redis"]["image"], "redis:latest")
        self.assertEqual(updated["services"]["render"]["image"], f"pgathondu/render:{A}@{DA}")

    def test_following_a_service_the_release_lacks_is_unreadable(self) -> None:
        with self.assertRaises(Unreadable):
            reconcile(sample(), world({}, [], []), "main", {"ghost": Changesets("ghost")})

    def test_render_is_followed_once_file_host_is_pinned(self) -> None:
        """RL7: render is followed only while file-host is pinned by digest, so the set check reads both ends."""
        file_host = json.loads(RELEASE.read_text())["services"]["file-host"]["image"]
        self.assertIn("@sha256:", file_host)
        self.assertEqual(SOURCES["render"], Hub("pgathondu/render", COMMIT))
        self.assertEqual(SOURCES["file-host"], Changesets("server"))

    def test_the_migrate_step_lands_on_file_host_s_own_reference(self) -> None:
        """C1620: file-host-migrate runs file-host's image, so one reconcile moves both to the same bytes."""
        self.assertEqual(SOURCES["file-host-migrate"], SOURCES["file-host"])
        release = sample()
        release["services"]["file-host-migrate"] = {"image": "pgathondu/server:latest"}
        seen = world({("pgathondu/server", A): DA}, [changeset(A, "server")], [A])
        both = {name: SOURCES[name] for name in ("file-host", "file-host-migrate")}
        updated, _ = reconcile(release, seen, "main", both)
        self.assertEqual(updated["services"]["file-host-migrate"], updated["services"]["file-host"])
        checked_in = json.loads(RELEASE.read_text())["services"]
        self.assertEqual(checked_in["file-host-migrate"], checked_in["file-host"])

    def test_the_checked_in_sources_name_real_services(self) -> None:
        release = json.loads(RELEASE.read_text())
        for name in list(SOURCES) + list(HELD):
            self.assertIn(name, release["services"])
        self.assertFalse(set(SOURCES) & set(HELD), "a held entry is not also followed")

    def test_the_file_keeps_r1_s_shape_and_round_trips(self) -> None:
        text = RELEASE.read_text()
        self.assertEqual(render(json.loads(text)), text, "release.json is written exactly as render writes it")

    def test_every_server_image_home_runs_is_followed(self) -> None:
        """Each image the detector publishes and home runs is in SOURCES or HELD (#805)."""
        detect = (REPO_ROOT / ".github" / "scripts" / "detect" / "src" / "main.rs").read_text()
        suffixes = set(re.findall(r'repo_suffix: "([^"]+)"', detect))
        release = json.loads(RELEASE.read_text())
        followed = {source.suffix for source in SOURCES.values() if isinstance(source, Changesets)}
        # The suffixes of the held entries' repositories (file-host's is server).
        held = {release["services"][name]["image"].split("@")[0].rsplit(":", 1)[0].removeprefix("pgathondu/") for name in HELD}
        for suffix in suffixes:
            runs = any(entry["image"].startswith(f"pgathondu/{suffix}:") for entry in release["services"].values())
            if runs or suffix in followed:
                self.assertIn(suffix, followed | held, f"pgathondu/{suffix} is published and home runs it, so the release follows it")
        self.assertIn("kokoro", followed)

    def test_the_third_party_refresh_moves_only_the_digest_under_each_tag(self) -> None:
        before = sample()
        before["services"]["redis"]["image"] = f"redis:8.10@{DA}"
        seen = world({("redis", "8.10"): DB, ("pgathondu/rust-runner", A): DA}, [changeset(A, "rust-runner")], [A])
        updated, said = refresh_third_party(before, seen, "main", frozenset({"redis"}))
        self.assertEqual(updated["services"]["redis"]["image"], f"redis:8.10@{DB}")
        self.assertEqual(updated["services"]["rust-runner"], before["services"]["rust-runner"], "an app image never moves with a third-party one")
        self.assertEqual((updated["serial"], len(said)), (5, 1))
        again, said = refresh_third_party(updated, seen, "m2", frozenset({"redis"}))
        self.assertIs(again, updated, "idempotent")
        self.assertEqual(said, [])

    def test_an_app_reconcile_never_moves_a_third_party_entry(self) -> None:
        before = sample()
        before["services"]["redis"]["image"] = f"redis:8.10@{DA}"
        seen = world({("redis", "8.10"): DB, ("pgathondu/rust-runner", A): DA}, [changeset(A, "rust-runner")], [A])
        updated, _ = reconcile(before, seen, "main", {"rust-runner": Changesets("rust-runner")})
        self.assertEqual(updated["services"]["redis"]["image"], f"redis:8.10@{DA}")

    def test_a_third_party_entry_on_latest_or_an_unpublished_tag_is_unreadable(self) -> None:
        for image, published in (("redis:latest", {("redis", "latest"): DA}), ("redis", {}), ("redis:9.9", {})):
            before = sample()
            before["services"]["redis"]["image"] = image
            with self.assertRaises(Unreadable, msg=image):
                refresh_third_party(before, world(published, [], []), "main", frozenset({"redis"}))

    def test_a_third_party_refresh_is_due_only_after_a_quiet_month(self) -> None:
        import tempfile
        import time

        with tempfile.TemporaryDirectory() as scratch:
            repo = Path(scratch)
            release = repo / "deploy" / "home" / "release.json"
            release.parent.mkdir(parents=True)

            def commit(services: dict, days_ago: int) -> None:
                release.write_text(render({"serial": 1, "server_commit": "", "services": services}))
                stamp = f"@{int(time.time()) - days_ago * 86400} +0000"
                env = {"GIT_AUTHOR_DATE": stamp, "GIT_COMMITTER_DATE": stamp, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t", "PATH": "/usr/bin:/bin"}
                subprocess.run(["git", "add", "-A"], cwd=repo, check=True, env=env)
                subprocess.run(["git", "commit", "-qm", "r"], cwd=repo, check=True, env=env)

            subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
            commit({"redis": {"image": f"redis:8.10@{DA}"}, "rust-runner": {"image": "pgathondu/rust-runner:a"}}, 400)
            commit({"redis": {"image": f"redis:8.10@{DB}"}, "rust-runner": {"image": "pgathondu/rust-runner:a"}}, 31)
            # An app move inside the window does not count.
            commit({"redis": {"image": f"redis:8.10@{DB}"}, "rust-runner": {"image": "pgathondu/rust-runner:b"}}, 1)
            self.assertFalse(third_party_moved_since(repo, 30, release), "a third-party move 31 days ago, an app move since: due")
            # A serial and server_commit change alone (render writes both) is no move.
            release.write_text(render({"serial": 2, "server_commit": "x", "services": {"redis": {"image": f"redis:8.10@{DB}"}, "rust-runner": {"image": "pgathondu/rust-runner:b"}}}))
            subprocess.run(["git", "commit", "-qam", "s"], cwd=repo, check=True, env={"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t", "PATH": "/usr/bin:/bin"})
            self.assertFalse(third_party_moved_since(repo, 30, release), "only serial and server_commit moved: due")
            # A hyphenated name, which the pattern escapes, counts.
            commit({"redis": {"image": f"redis:8.10@{DB}"}, "redis-exporter": {"image": f"oliver006/redis_exporter:v1@{DA}"}, "rust-runner": {"image": "pgathondu/rust-runner:b"}}, 2)
            self.assertTrue(third_party_moved_since(repo, 30, release), "redis-exporter moved 2 days ago: not due")

    # RL13 (#1739). `now` is 1000 seconds, the open release formed at 0.
    FOLLOWED = {"rust-runner": Changesets("rust-runner"), "render": Hub("pgathondu/render", COMMIT)}
    CHECKING = [{"id": 1, "path": "lint.yml", "status": "completed", "conclusion": "success"}, {"id": 2, "path": "test.yml", "status": "in_progress", "conclusion": None}]
    RED = [{"id": 1, "path": "lint.yml", "status": "completed", "conclusion": "failure"}]

    def formed(self, release: dict, runner: tuple[str, str], render_: tuple[str, str]) -> dict:
        seen = world({("pgathondu/rust-runner", runner[0]): runner[1]}, [changeset(runner[0], "rust-runner")], [A, B, C], {"pgathondu/render": [render_]})
        return reconcile(release, seen, "m", self.FOLLOWED)[0]

    def test_a_newer_render_alone_waits_for_the_release_in_checks_and_forms_the_next(self) -> None:
        main = sample()
        proposed = self.formed(main, (A, DA), (B, DB))
        in_checks = Open("m1", 0, proposed, self.CHECKING)
        later = self.formed(main, (A, DA), (C, DC))
        self.assertIn("only render is newer", leaves(main, later, "m1", in_checks, None, 1000) or "")
        # It merges: main is that release, nothing is open, and the render held forms the next.
        after = self.formed(proposed, (A, DA), (C, DC))
        self.assertEqual(moved(proposed, after), {"render"})
        self.assertEqual(after["serial"], proposed["serial"] + 1)
        self.assertIsNone(leaves(proposed, after, "m2", None, None, 1000))

    def test_anything_but_render_replaces_the_release_in_checks_at_once(self) -> None:
        main = sample()
        in_checks = Open("m1", 0, self.formed(main, (A, DA), (B, DB)), self.CHECKING)
        self.assertIsNone(leaves(main, self.formed(main, (C, DC), (B, DB)), "m1", in_checks, None, 1000))
        self.assertIsNone(leaves(main, self.formed(main, (C, DC), (C, DC)), "m1", in_checks, "a publish", 1000), "even while another publishes")
        # A server release open is never render alone, so a publish does not keep one that can't merge.
        self.assertIsNone(leaves(main, self.formed(main, (A, DA), (C, DC)), "m2", in_checks, "a publish", 1000))
        # RL8: an app move, render's included, replaces a third-party release not yet merged.
        third_party = sample()
        third_party["services"]["redis"]["image"] = f"redis:8.10@{DB}"
        only_render = reconcile(main, world({}, [], [], {"pgathondu/render": [(C, DC)]}), "m", {"render": self.FOLLOWED["render"]})[0]
        for ahead in (None, "a publish"):
            self.assertIsNone(leaves(main, only_render, "m1", Open("m1", 0, third_party, self.CHECKING), ahead, 1000))

    def test_a_release_that_cannot_merge_as_it_is_holds_nothing(self) -> None:
        main = sample()
        proposed, later = (self.formed(main, (A, DA), (tag, digest)) for tag, digest in ((B, DB), (C, DC)))
        for why, opened, now in (
            ("main moved, and the ruleset merges only an up-to-date branch", Open("m0", 0, proposed, self.CHECKING), 1000),
            ("a check failed", Open("m1", 0, proposed, self.RED), 1000),
            ("no check ever started", Open("m1", 0, proposed, []), 1000),
            ("stuck past the limit", Open("m1", 0, proposed, self.CHECKING), WAIT_LIMIT_SECONDS + 1),
        ):
            self.assertIsNone(leaves(main, later, "m1", opened, None, now), why)

    def test_a_failed_release_with_nothing_newer_is_not_formed_again(self) -> None:
        """A failed check starts a run (release-lock.yml), so forming the same set again would loop."""
        main = sample()
        proposed = self.formed(main, (A, DA), (B, DB))
        self.assertIn("checks failed", leaves(main, proposed, "m1", Open("m1", 0, proposed, self.RED), None, 1000) or "")
        self.assertIsNotNone(leaves(main, proposed, "m1", Open("m1", 0, proposed, self.CHECKING), None, 1000), "nor one in its checks")

    def test_a_check_being_re_run_has_not_failed(self) -> None:
        again = {"id": 3, "path": "lint.yml", "status": "in_progress", "conclusion": None}
        self.assertTrue(failed(self.RED))
        self.assertFalse(failed([again, *self.RED]), "the latest run of each workflow counts")
        self.assertTrue(failed([{**again, "status": "completed", "conclusion": "action_required"}]), "waiting on an approval")

    def test_render_alone_gives_way_to_a_publish_and_to_an_armed_pull_request(self) -> None:
        main = sample()
        main["services"]["rust-runner"]["image"] = f"pgathondu/rust-runner:{A}@{DA}"
        later = self.formed(main, (A, DA), (C, DC))
        self.assertEqual(leaves(main, later, "m1", None, "a publish", 1000), WAITING + "a publish")
        self.assertIsNone(leaves(main, later, "m1", None, None, 1000))
        # One already open stays too, whatever its state, and is disarmed.
        opened = Open("m0", 0, self.formed(main, (A, DA), (B, DB)), self.RED)
        self.assertTrue((leaves(main, later, "m1", opened, "a publish", 1000) or "").startswith(WAITING))
        run = {"id": 7, "status": "in_progress", "created_at": "1970-01-01T00:00:00Z"}
        self.assertTrue(still_publishing([run], "8", 1000))
        self.assertFalse(still_publishing([run], "7", 1000), "the publish that called this run has pushed its images")
        self.assertFalse(still_publishing([run], "8", WAIT_LIMIT_SECONDS + 1), "stuck")
        self.assertFalse(still_publishing([{**run, "status": "completed"}], "8", 1000))

    def test_the_pull_request_given_way_to_is_armed_ready_and_not_stuck(self) -> None:
        pull = {"number": 9, "headRefName": "claude/x", "isDraft": False, "autoMergeRequest": {"enabledAt": "1970-01-01T00:00:00Z"}}
        self.assertEqual(armed([{**pull, "number": 8, "autoMergeRequest": None}, pull], 1000), 9)
        self.assertIsNone(armed([{**pull, "isDraft": True}], 1000))
        self.assertIsNone(armed([{**pull, "headRefName": RELEASE_BRANCH}], 1000), "never itself")
        self.assertIsNone(armed([pull], WAIT_LIMIT_SECONDS + 1), "stuck")

    def test_only_render_alone_reads_what_is_ahead_and_lets_main_settle(self) -> None:
        from unittest import mock

        main = sample()
        now = time.time()
        stamp = datetime.fromtimestamp(now, timezone.utc).isoformat()
        pull = {"number": 9, "headRefName": "claude/x", "isDraft": False, "autoMergeRequest": {"enabledAt": stamp}}
        publish = {"id": 7, "status": "in_progress", "created_at": stamp}

        def answer(formed: dict, pulls: list[dict], publishes: list[dict], age: float) -> tuple[str | None, list[tuple[str, ...]]]:
            asked: list[tuple[str, ...]] = []

            def fake(_repo: Path, *command: str) -> str:
                asked.append(command)
                if command[:2] == ("gh", "pr"):
                    return json.dumps(pulls)
                if command[0] == "gh":
                    return json.dumps({"workflow_runs": publishes})
                return f"{A} {now - age}" if "-s" in command else render(main)

            with mock.patch(f"{__name__}.output", fake), mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r", "GITHUB_RUN_ID": "1"}):
                return why_left(REPO_ROOT, "", formed), asked

        only_render = json.loads(json.dumps(main))
        only_render["services"]["render"]["image"] = f"pgathondu/render:{C}@{DC}"
        for age in (40, 1000):
            self.assertIn("#9 is armed", answer(only_render, [pull], [], age)[0] or "")
        self.assertIn("being published", answer(only_render, [], [publish], 1000)[0] or "")
        self.assertIsNone(answer(only_render, [], [], 1000)[0])
        self.assertRegex(answer(only_render, [], [], 40)[0] or "", f"^{SETTLE}(199|200)$")
        # A server image goes at once, whatever is ahead, and asks GitHub nothing.
        left, asked = answer(self.formed(main, (A, DA), (C, DC)), [pull], [publish], 0)
        self.assertIsNone(left)
        self.assertFalse([command for command in asked if command[0] == "gh"])

    def test_what_waited_has_a_run_that_forms_it(self) -> None:
        """RL13: any merge to main, the release's failed check and a publish's end each start a run."""
        workflows = REPO_ROOT / ".github" / "workflows"
        lock = (workflows / "release-lock.yml").read_text()
        self.assertIn("  push:\n    branches: [main]\n  #", lock, "any merge: no paths")

        def heard(text: str) -> list[str]:
            block = re.search(r"^  workflow_run:\n    workflows:\n((?:      - .+\n)+)", text, re.MULTILINE)
            assert block is not None
            return re.findall(r"- (.+)", block[1])

        self.assertEqual(heard(lock), heard((workflows / "gate-verdict.yml").read_text()), "every workflow a pull request here runs")
        self.assertIn("    types: [completed]\n    branches: [automation/release]\n", lock)
        self.assertIn("""contains(fromJSON('["failure", "timed_out", "startup_failure"]'), github.event.workflow_run.conclusion)""", lock)
        self.assertIn(f'case "$left" in "{WAITING}"*) arm=false ;; *) arm=true ;; esac', lock)
        settle = re.search(r'if \[\[ "\$left" = "([^"]*)"\* \]\]; then\n(.*?)\n            fi\n', lock, re.DOTALL)
        assert settle is not None
        self.assertEqual(settle[1], SETTLE)
        self.assertIn(f'sleep "${{left#"{SETTLE}"}}"\n', settle[2])
        self.assertTrue(settle[2].endswith(" continue"), "it looks again")
        self.assertIn('''elif [ "$ARM" = true ]; then
            gh pr merge --auto --squash "$number"
          elif [ "$armed" = true ]; then
            gh pr merge --disable-auto "$number"''', lock)
        self.assertIn(f"RELEASE_BRANCH: {RELEASE_BRANCH}\n", lock)
        publish = (workflows / "publish-image-changesets.yml").read_text()
        self.assertRegex(publish, r"\n  release:\n    needs: \[changesets, publish\]\n(    #.*\n)*    if: always\(\)\n    permissions:\n      actions: read\n")

    def test_the_open_release_is_read_at_its_own_head(self) -> None:
        from unittest import mock

        asked = []

        def answer(_repo: Path, *command: str) -> str:
            asked.append(command)
            if command[0] == "gh":
                return json.dumps({"workflow_runs": self.RED})
            return f"{A} 1000\n" if "-s" in command else render(sample())

        with mock.patch(f"{__name__}.output", answer):
            self.assertEqual(opened_at(REPO_ROOT, B, "o/r"), Open(A, 1000, sample(), self.RED))
        self.assertIn(("gh", "api", f"repos/o/r/actions/runs?head_sha={B}&per_page=100"), asked)
        self.assertIn(("git", "show", f"{B}:deploy/home/release.json"), asked)

    def test_a_repository_is_read_where_docker_pulls_it_from(self) -> None:
        self.assertEqual(located("redis"), (None, "library/redis"))
        self.assertEqual(located("prom/prometheus"), (None, "prom/prometheus"))
        self.assertEqual(located("docker.io/redis"), (None, "library/redis"))
        self.assertEqual(located("docker.io/prom/prometheus"), (None, "prom/prometheus"))
        self.assertEqual(located("gcr.io/cadvisor/cadvisor"), ("gcr.io", "cadvisor/cadvisor"))
        self.assertEqual(located("localhost:5000/tools/x"), ("localhost:5000", "tools/x"))

    def test_a_registry_port_is_never_read_as_the_tag(self) -> None:
        pinned = TAGGED.fullmatch(f"localhost:5000/tools/x:1.2@{DA}")
        assert pinned is not None
        self.assertEqual((pinned["repository"], pinned["tag"]), ("localhost:5000/tools/x", "1.2"))
        self.assertIsNone(TAGGED.fullmatch("localhost:5000/tools/x"), "a port is no tag")

    def test_every_image_nobody_here_publishes_is_third_party_and_pinned(self) -> None:
        """No `:latest` and no bare tag among them (R7, #796); file-host is RL5's to free."""
        release = json.loads(RELEASE.read_text())
        ours = set(SOURCES) | set(HELD) | {"render"}
        self.assertEqual(set(release["services"]) - ours, set(THIRD_PARTY))
        self.assertFalse(THIRD_PARTY & ours)
        for name in THIRD_PARTY:
            pinned = TAGGED.fullmatch(release["services"][name]["image"])
            self.assertIsNotNone(pinned, name)
            assert pinned is not None
            self.assertNotEqual(pinned["tag"], "latest", name)
            self.assertTrue(release["services"][name]["image"].split("@")[-1].startswith("sha256:"), name)

    def test_the_checked_in_changesets_all_read(self) -> None:
        for found in changesets(CHANGESETS):
            self.assertIn("source_sha", found)


if __name__ == "__main__":
    sys.exit(main())
