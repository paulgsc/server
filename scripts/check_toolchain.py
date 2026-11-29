#!/usr/bin/env python3
"""One toolchain (S7, #487): rust-toolchain.toml is the only pin.

Fails when a workflow names a toolchain of its own (a `toolchain:` input, the
archived `actions-rs/toolchain`), or a Dockerfile builds `FROM rust:` at any
version but rust-toolchain.toml's channel. The rust-runner's image is the one
exception: it runs the owner's own toolchain on purpose
(infra/docker/Dockerfile.rust-runner, RX1).

Stdlib only. `--self-test` runs its own cases.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXEMPT = {"Dockerfile.rust-runner"}
CHANNEL = re.compile(r'^channel\s*=\s*"([^"]+)"', re.M)
FROM_RUST = re.compile(r"^\s*FROM\s+rust:([^\s@]+)", re.M | re.I)
# A step input (`with:` sits at least six spaces in, under `steps:`), never a
# job key at two spaces: lint.yml's own `toolchain:` job is a job.
OWN_PIN = re.compile(r"^ {6,}(toolchain:|-?\s*uses:\s*actions-rs/toolchain)", re.M)
# A nix toolchain chosen by channel rather than read from rust-toolchain.toml.
NIX_CHANNEL = re.compile(r"rust-bin\.(stable|beta|nightly)\b")


def channel(text: str) -> str | None:
    found = CHANNEL.search(text)
    return found.group(1) if found else None


def dockerfile_problems(name: str, text: str, pin: str) -> list[str]:
    if name in EXEMPT:
        return []
    return [
        f"{name}: FROM rust:{tag}, not rust-toolchain.toml's {pin}"
        for tag in FROM_RUST.findall(text)
        if tag != pin and not tag.startswith(pin + "-")
    ]


def workflow_problems(name: str, text: str) -> list[str]:
    return [f"{name}: `{line.strip()}` pins a toolchain of its own; rust-toolchain.toml is the pin" for line in OWN_PIN.findall(text)]


def nix_problems(name: str, text: str) -> list[str]:
    return [f"{name}: rust-bin.{chosen} picks a toolchain of its own; use rust-bin.fromRustupToolchainFile" for chosen in NIX_CHANNEL.findall(text)]


def problems(root: Path) -> list[str]:
    pin = channel((root / "rust-toolchain.toml").read_text())
    if pin is None:
        return ["rust-toolchain.toml names no channel"]
    found = []
    for path in sorted((root / "infra/docker").glob("Dockerfile*")):
        found += dockerfile_problems(path.name, path.read_text(), pin)
    for path in sorted((root / ".github/workflows").glob("*.yml")) + sorted((root / ".github/actions").glob("**/*.yml")):
        found += workflow_problems(str(path.relative_to(root)), path.read_text())
    for path in sorted((root / "nix").glob("**/*.nix")) + [root / "flake.nix"]:
        if path.is_file():
            found += nix_problems(str(path.relative_to(root)), path.read_text())
    return found


def self_test() -> int:
    assert channel('[toolchain]\nchannel = "1.94.1"\n') == "1.94.1"
    assert dockerfile_problems("Dockerfile.x", "FROM rust:1.94.1-slim-bookworm AS chef\n", "1.94.1") == []
    assert dockerfile_problems("Dockerfile.x", "FROM rust:1.94.1 AS chef\n", "1.94.1") == []
    assert dockerfile_problems("Dockerfile.x", "FROM rust:1.90-bookworm AS chef\n", "1.94.1")
    assert dockerfile_problems("Dockerfile.x", "FROM rust:1.94.10-bookworm\n", "1.94.1"), "a longer version is another version"
    assert dockerfile_problems("Dockerfile.rust-runner", "FROM rust:1.97.0-slim-bookworm@sha256:ab\n", "1.94.1") == []
    assert workflow_problems("a.yml", "    with:\n          toolchain: stable\n")
    assert workflow_problems("a.yml", "        uses: actions-rs/toolchain@v1\n")
    assert workflow_problems("a.yml", "        run: rustup toolchain install\n") == []
    assert workflow_problems("a.yml", "jobs:\n  toolchain:\n    name: Toolchain\n") == [], "a job named toolchain is no pin"
    assert workflow_problems("a.yml", "      - uses: actions-rs/toolchain@v1\n")
    assert nix_problems("a.nix", "rustToolchain = pkgs.rust-bin.stable.latest.default;")
    assert nix_problems("a.nix", "pkgs.rust-bin.fromRustupToolchainFile ../../rust-toolchain.toml") == []
    print("check_toolchain self-test passed")
    return 0


def main(argv: list[str]) -> int:
    if argv[1:] == ["--self-test"]:
        return self_test()
    found = problems(ROOT)
    for problem in found:
        print("::error::" + problem)
    if not found:
        print("one toolchain: rust-toolchain.toml's channel everywhere it is named")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
