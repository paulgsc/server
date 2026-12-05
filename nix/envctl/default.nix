# envctl (apps/envctl) as a nix package, built from the source it is
# evaluated from (server#1333). The home-deploy module's units run this, not a
# build in the owner's checkout: the flake's `nixosModules.home-deploy` sets it
# from the same flake, so the binary is always the commit the module came
# from. Home builds it once, in its nightly upgrade, never on a deploy or a
# relay tick.
#
# The workspace's one toolchain (rust-toolchain.toml, S7), through
# rust-overlay, as the dev shell has it. Only what cargo reads to build envctl
# is in the source: the manifests, the lockfile and the Rust files every
# workspace member needs to load. So a change to docs or deploy/ does not
# rebuild it. `.cargo/config.toml` is left out on purpose: its flags are
# clippy's and CI's `-D warnings`, which hold the source, not this binary.
# The tests are CI's (they read the checkout's tree), so none run here.
{pkgs}: let
  inherit (pkgs) lib;
  root = ../..;
  toolchain = pkgs.rust-bin.fromRustupToolchainFile ../../rust-toolchain.toml;
  rustPlatform = pkgs.makeRustPlatform {
    cargo = toolchain;
    rustc = toolchain;
  };
in
  rustPlatform.buildRustPackage {
    pname = "envctl";
    inherit ((lib.importTOML ../../Cargo.toml).workspace.package) version;
    src = lib.fileset.toSource {
      inherit root;
      fileset = lib.fileset.unions [
        ../../Cargo.lock
        (lib.fileset.fileFilter (file: file.name == "Cargo.toml" || file.hasExt "rs") root)
      ];
    };
    cargoLock.lockFile = ../../Cargo.lock;
    cargoBuildFlags = ["--package" "envctl"];
    # The dev profile, as `make envctl` builds it, never release: release
    # sets `panic = "abort"`, and `envctl deploy --on-demand` catches a
    # panic to record the crash and clear the marker (`run_deploy`,
    # apps/envctl/src/main.rs). Aborted, the marker stays and the path unit
    # starts the deploy again at once, without end.
    buildType = "debug";
    # And dev unwinds whatever Cargo.toml's [profile.dev] comes to say.
    CARGO_PROFILE_DEV_PANIC = "unwind";
    doCheck = false;
    # nixos-24.05's cargo-auditable cannot read `cargo metadata` once a
    # dependency is on edition 2024 (it panics on "unknown variant `2024`").
    auditable = false;
    meta = {
      description = "This repository's config and deploy tool, as home's deploy units run it";
      mainProgram = "envctl";
    };
  }
