# ringer (apps/ringer) as a nix package, built from the source it is
# evaluated from, as nix/envctl builds envctl (server#1333): the
# home-ringer module's units run this, never a build in the owner's checkout.
# Home builds it in its nightly upgrade, never on a tick.
#
# The workspace's one toolchain (rust-toolchain.toml, S7). Only what cargo
# reads to build is in the source. The tests are CI's, so none run here.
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
    pname = "ringer";
    inherit ((lib.importTOML ../../Cargo.toml).workspace.package) version;
    src = lib.fileset.toSource {
      inherit root;
      fileset = lib.fileset.unions [
        ../../Cargo.lock
        (lib.fileset.fileFilter (file: file.name == "Cargo.toml" || file.hasExt "rs") root)
      ];
    };
    cargoLock.lockFile = ../../Cargo.lock;
    cargoBuildFlags = ["--package" "ringer"];
    doCheck = false;
    # As nix/envctl: nixos-24.05's cargo-auditable can't read edition 2024.
    auditable = false;
    meta = {
      description = "Starts the Rust Rounds on-call routine when an ask is due";
      mainProgram = "ringer";
    };
  }
