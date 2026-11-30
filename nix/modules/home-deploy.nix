# `services.home-deploy`: home pulls a newer file_host image on demand, when
# a client needs a newer server than home runs, and only then (the owner's
# ask, 2026-11-10; README.md, "Deploying to home"). No timer and no polling:
#
# - a client asks `GET /compat?needs=<epoch>`; when the epoch is above the
#   running one (and the bounds in apps/servers/file_host/src/deploy.rs
#   allow it), file_host writes ${STORAGE}/deploy/wanted;
# - the path unit below starts home-deploy.service when that file exists;
# - the service builds envctl as `user` (`make envctl`), then runs
#   `envctl deploy --on-demand` (apps/envctl/src/deploy.rs): resolve main's
#   release, read its file_host's epoch, apply the whole release only for a
#   newer one (its migrate step runs before file_host starts), gate every service, roll
#   back whole, record ${STORAGE}/deploy/state.json, and remove the marker.
#   The applied and failed releases and their worktrees are the user's
#   (~user/.local/state/server-deploy), shared with `make home-deploy`. It never restores the database. Nothing here runs python:
#   home has none (apps/envctl/tests/home_runs_no_python.rs).
#
# It runs as root, since ${STORAGE} is file_host's uid's and docker is
# root's, and runs `make` (envctl, sops) as `user`, who holds the age key
# (call C83). Home's own configuration (paulgsc/dotfiles) imports this and
# sets the three values only home knows.
{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.services.home-deploy;
in {
  options.services.home-deploy = {
    enable = lib.mkEnableOption "home's on-demand deploy of file_host (envctl deploy --on-demand)";
    user = lib.mkOption {
      type = lib.types.str;
      default = "";
      description = ''
        The user who runs `make up` in the checkout today: in the `docker`
        group, holding the age key `.sops.yaml` names. `make` runs as them.
      '';
    };
    checkout = lib.mkOption {
      type = lib.types.str;
      default = "";
      description = "The absolute path of this repository's checkout on the host.";
    };
    storage = lib.mkOption {
      type = lib.types.str;
      default = "";
      description = "STORAGE, as deploy/<role>/compose.sops.env sets it: the host directory holding file_host's database. The marker is `<storage>/deploy/wanted`.";
    };
    role = lib.mkOption {
      type = lib.types.str;
      default = "home";
      description = "The role under deploy/ (DEPLOY), as for `make up`.";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.user != "";
        message = "services.home-deploy.user is required: the user who runs `make up` in the checkout";
      }
      {
        assertion = lib.hasPrefix "/" cfg.checkout;
        message = "services.home-deploy.checkout is required, as an absolute path: the repository's checkout on the host";
      }
      {
        assertion = lib.hasPrefix "/" cfg.storage;
        message = "services.home-deploy.storage is required, as an absolute path: STORAGE, file_host's database directory";
      }
    ];

    systemd.paths.home-deploy = {
      description = "A client needs a newer file_host than home runs";
      wantedBy = ["multi-user.target"];
      pathConfig = {
        PathExists = "${cfg.storage}/deploy/wanted";
        Unit = "home-deploy.service";
      };
    };

    systemd.services.home-deploy = {
      description = "Home's on-demand deploy: pull file_host, deploy a newer contract epoch, health-wait, roll back";
      after = ["docker.service" "network-online.target"];
      wants = ["network-online.target"];
      # What `make envctl`, `make up` and envctl call: make builds envctl
      # through `nix develop .#rust` when no cargo is on PATH, and envctl
      # runs docker, runuser and sops.
      path = [
        pkgs.bash
        pkgs.coreutils
        pkgs.docker
        pkgs.git
        pkgs.gnumake
        pkgs.openssh
        pkgs.sops
        pkgs.util-linux
        config.nix.package
      ];
      environment.DEPLOY = cfg.role;
      serviceConfig = {
        Type = "oneshot";
        WorkingDirectory = cfg.checkout;
        # envctl's decrypted files: tmpfs, handed to `user` by envctl deploy.
        RuntimeDirectory = "home-deploy";
        RuntimeDirectoryMode = "0700";
        # envctl is built as `user`, into the checkout's target/, the way
        # `make up` builds it: root never writes there.
        ExecStartPre = "${pkgs.util-linux}/bin/runuser -u ${cfg.user} -- ${pkgs.bash}/bin/bash -c 'HOME=~${cfg.user} exec make -s envctl'";
        ExecStart = lib.concatStringsSep " " [
          "${cfg.checkout}/target/debug/envctl"
          "--repo ${cfg.checkout}"
          "deploy"
          "--on-demand ${cfg.storage}/deploy"
          "--as-user ${cfg.user}"
          "--role ${cfg.role}"
          "--runtime-dir /run/home-deploy"
        ];
        # Maybe envctl's first build, the release's pulls, the migrate step
        # run alone before `up` (up to 15 min waiting on Litestream's
        # replica, the first sync beside a new replica its likeliest, while
        # the old file-host serves; server#1301), its migrations, and up to
        # 180 s of waiting, twice when it rolls back. A step that runs past
        # this is stopped with the pass; the old file-host still serves.
        TimeoutStartSec = "30min";
      };
    };
  };
}
