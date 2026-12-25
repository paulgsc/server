{
  description = "Modular Rust + Whisper Manager Environment (CI-optimized)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-24.05";
    # sqlx-cli only (#385). nixos-24.05 ships 0.7.4, but the workspace is on
    # sqlx 0.9.1 (#1744), and `sqlx prepare` must match the macros' version.
    # A second input, rather than moving `nixpkgs`, keeps every other tool in
    # the devshell where it is. nixos-26.11's sqlx-cli is exactly 0.9.1 and
    # prebuilt on cache.nixos.org; prepare-sqlx asserts the version, so a
    # `nix flake update` that moves it fails CI instead of drifting.
    nixpkgs-sqlx.url = "github:NixOS/nixpkgs/nixos-26.11";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = {
    self,
    nixpkgs,
    nixpkgs-sqlx,
    rust-overlay,
    flake-utils,
  }:
    flake-utils.lib.eachDefaultSystem (system: let
      overlays = [rust-overlay.overlays.default];
      pkgs = import nixpkgs {inherit system overlays;};

      # Detect CI environment
      isCI = builtins.getEnv "CI" == "true";

      # Import submodules with CI flag
      rustEnv = import ./nix/rust-env {
        inherit pkgs isCI;
        sqlx-cli = nixpkgs-sqlx.legacyPackages.${system}.sqlx-cli;
        # sops too: nixos-24.05's is 3.8.1, which has no `sops decrypt`,
        # `encrypt` or `edit` (3.9 added them), so envctl and `sops edit` fail
        # on it with "no matching creation rules found" (#613).
        sops = nixpkgs-sqlx.legacyPackages.${system}.sops;
      };

      whisperManager = import ./nix/whisper-manager {
        inherit pkgs isCI;
      };

      # Combine inputs (whisper auto-excludes in CI)
      combinedBuildInputs =
        (rustEnv.buildInputs or [])
        ++ (whisperManager.packages or []);

      combinedShellHook = ''
        export CARGO_BUILD_JOBS=3
        ${rustEnv.shellHook or ""}
        ${whisperManager.shellHook or ""}
        ${
          if !isCI
          then ''echo "🦀 Rust + Whisper environment loaded!"''
          else ""
        }
      '';
    in {
      # Default shell = full local development environment
      devShells.default = pkgs.mkShell {
        buildInputs = combinedBuildInputs;
        shellHook = combinedShellHook;
      };

      # Individual shells for modular use
      devShells.rust = rustEnv.shell;
      devShells.whisper = whisperManager.shell;

      # Minimal CI shell - no dev tools, no whisper, no hooks
      devShells.ci = pkgs.mkShell {
        buildInputs = rustEnv.buildInputs;
        shellHook = ''
          export CARGO_BUILD_JOBS=3
        '';
      };

      # envctl, built from this flake's own source (server#1333): what the
      # home-deploy module's units run (nix/envctl).
      packages.envctl = import ./nix/envctl {inherit pkgs;};
      # The ringer (server#1584), built the same way: what the home-ringer
      # module's unit runs (nix/ringer).
      packages.ringer = import ./nix/ringer {inherit pkgs;};

      # For consistent formatting
      formatter = pkgs.alejandra;
    })
    // {
      # This repo's binaries as NixOS services, each off unless enabled and
      # configured from its own schema (#408, nix/modules/mk-app.nix). The
      # host imports them and sets its own values (paulgsc/dotfiles, #406).
      nixosModules = {
        file-host = import ./nix/modules/file-host.nix;
        orchestrator = import ./nix/modules/orchestrator.nix;
        # Home's on-demand deploy (no container of its own): a path unit on
        # the marker file_host writes when a client needs a newer server.
        # README.md, "Deploying to home".
        # Its units run envctl from this same flake (server#1333), never a
        # build in the owner's checkout, which home's deploy never moves.
        home-deploy = {
          config,
          pkgs,
          ...
        }: let
          envctl = self.packages.${pkgs.stdenv.hostPlatform.system}.envctl;
        in {
          # The ringer (server#1584) shares the deploy's user, checkout and
          # storage; off until the host enables it.
          imports = [./nix/modules/home-deploy.nix ./nix/modules/home-ringer.nix];
          services.home-deploy.package = envctl;
          services.home-ringer.package = self.packages.${pkgs.stdenv.hostPlatform.system}.ringer;
          # Not even with mkForce: another envctl is the gap #1333 closed.
          assertions = [
            {
              assertion = !config.services.home-deploy.enable || config.services.home-deploy.package == envctl;
              message = "services.home-deploy.package is the server flake's own envctl, built from the module's commit (server#1333); a host does not set it";
            }
          ];
        };
      };
    };
}
