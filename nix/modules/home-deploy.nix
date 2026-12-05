# `services.home-deploy`: home applies main's release on demand: when a
# client needs a newer server than home runs (the owner's ask, 2026-11-10;
# README.md, "Deploying to home"), or when the coordinator asks for main's
# release through the Jobs mailbox (the relay, below; 2026-12-05). The deploy
# itself has no timer; only the relay's 15-minute check does:
#
# - a client asks `GET /compat?needs=<epoch>`; when the epoch is above the
#   running one (and the bounds in apps/servers/file_host/src/deploy.rs
#   allow it), file_host writes ${STORAGE}/deploy/wanted;
# - the path unit below starts home-deploy.service when that file exists;
# - the service runs `envctl deploy --on-demand` (apps/envctl/src/deploy.rs): resolve main's
#   release, read its file_host's epoch, apply the whole release only for a
#   newer one (its migrate step runs before file_host starts), gate every service, roll
#   back whole, record ${STORAGE}/deploy/state.json, and remove the marker.
#   The applied and failed releases and their worktrees are the user's
#   (~user/.local/state/server-deploy), shared with `make home-deploy`. It never restores the database. Nothing here runs python:
#   home has none (apps/envctl/tests/home_runs_no_python.rs).
#
# The relay (RELAY, epic #787; the owner, 2026-12-05: "Home, on a lazy cron,
# sees the ask and runs the deploy itself"): a timer, every 15 minutes, runs
# `envctl relay` (apps/envctl/src/relay.rs), its own process, never inside
# file_host. Under the deploy's lock it posts what home's deploys did to the
# Jobs mailbox (`deployed`), and, when the coordinator's newest ask in
# `deploy` is main's current release and newer than the one home last
# applied, writes the same marker, `{release, ask}`, which starts the
# deploy above. It reads file_host's own MAILBOX_URL and MAILBOX_TOKEN from
# the release's deploy/<role>/file_host.sops.env, through sops as `user`.
# Each deploy pass starts one tick when it ends, so its report goes out at
# once rather than on the next tick.
#
# Every unit here runs envctl from `package`, which the flake's
# `nixosModules.home-deploy` sets to its own `packages.envctl` (nix/envctl):
# the binary is built from the commit the module came from, by home's nightly
# upgrade, and never on a deploy or a tick (server#1333). They never build in
# the owner's checkout: the deploy never moves it (C118), so a build there
# was whatever the owner last pulled, and the relay, newer than that, failed
# every tick. The checkout stays `--repo`: the git the deploy fetches into
# and makes each release's worktree from, and STATE_ROOT (RL10).
#
# It runs as root, since ${STORAGE} is file_host's uid's and docker is
# root's, and runs sops, git and the release's compose as `user`, who holds
# the age key (call C83). Home's own configuration (paulgsc/dotfiles) imports this and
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
        group, holding the age key `.sops.yaml` names. sops runs as them.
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
    package = lib.mkOption {
      type = lib.types.package;
      description = ''
        envctl, as every unit here runs it. Set by the flake's
        `nixosModules.home-deploy` to the flake's own `packages.envctl`, built
        from the same commit as this module, and asserted there (server#1333);
        a host sets nothing.
      '';
    };
    relay = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        The deploy relay (`envctl relay`, every 15 minutes): deploy the release
        the coordinator asks for through the Jobs mailbox, when it is main's
        current one and newer than home's, and tell the mailbox what home's
        deploys did. On with the module (the owner's ask, 2026-12-05).
      '';
    };
  };

  config = let
    envctl = lib.getExe cfg.package;
  in lib.mkIf cfg.enable {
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
      # What envctl calls: docker, git, runuser and sops.
      path = [
        pkgs.bash
        pkgs.coreutils
        pkgs.docker
        pkgs.git
        pkgs.openssh
        pkgs.sops
        pkgs.util-linux
      ];
      environment.DEPLOY = cfg.role;
      # envctl's store path moves with every bump of the `server` input, so
      # the unit changes with it. The upgrade that switches to it never stops
      # a running pass midway (RL11); the next start runs the new envctl.
      restartIfChanged = false;
      serviceConfig = {
        Type = "oneshot";
        WorkingDirectory = cfg.checkout;
        # envctl's decrypted files: tmpfs, handed to `user` by envctl deploy.
        RuntimeDirectory = "home-deploy";
        RuntimeDirectoryMode = "0700";
        ExecStart = lib.concatStringsSep " " [
          envctl
          "--repo ${cfg.checkout}"
          "deploy"
          "--on-demand ${cfg.storage}/deploy"
          "--as-user ${cfg.user}"
          "--role ${cfg.role}"
          "--runtime-dir /run/home-deploy"
        ];
        # The release's pulls, the migrate step
        # run alone before `up` (up to 15 min waiting on Litestream's
        # replica, the first sync beside a new replica its likeliest, while
        # the old file-host serves; server#1301), its migrations, and up to
        # 180 s of waiting, twice when it rolls back. A step that runs past
        # this is stopped with the pass; the old file-host still serves.
        TimeoutStartSec = "30min";
        # The pass's report (outbox, reports.json) goes to the mailbox now,
        # not on the relay's next tick. --no-block: never waits on it.
        ExecStopPost = lib.optional cfg.relay "${pkgs.systemd}/bin/systemctl start --no-block home-deploy-relay.service";
      };
    };

    systemd.services.home-deploy-relay = lib.mkIf cfg.relay {
      description = "Home's deploy relay: the coordinator's deploy asks from the Jobs mailbox, and what home's deploys did back to it";
      after = ["network-online.target"];
      wants = ["network-online.target"];
      # What `envctl relay` calls: curl for the mailbox, git for main's
      # release, sops (as `user`, through runuser) for the mailbox's token.
      path = [
        pkgs.bash
        pkgs.coreutils
        pkgs.curl
        pkgs.git
        pkgs.openssh
        pkgs.sops
        pkgs.util-linux
      ];
      environment.DEPLOY = cfg.role;
      # envctl's store path moves with every bump of the `server` input, so
      # the unit changes with it. The upgrade that switches to it never stops
      # a running pass midway (RL11); the next start runs the new envctl.
      restartIfChanged = false;
      serviceConfig = {
        Type = "oneshot";
        WorkingDirectory = cfg.checkout;
        # sops' runtime directory: tmpfs, handed to `user` by envctl.
        RuntimeDirectory = "home-deploy-relay";
        RuntimeDirectoryMode = "0700";
        ExecStart = lib.concatStringsSep " " [
          envctl
          "--repo ${cfg.checkout}"
          "relay"
          "--deploy-dir ${cfg.storage}/deploy"
          "--as-user ${cfg.user}"
          "--role ${cfg.role}"
          "--runtime-dir /run/home-deploy-relay"
        ];
        # One git fetch, a few mailbox requests (30 s each at most).
        TimeoutStartSec = "15min";
      };
    };

    systemd.timers.home-deploy-relay = lib.mkIf cfg.relay {
      description = "The deploy relay, every 15 minutes";
      wantedBy = ["timers.target"];
      timerConfig = {
        OnBootSec = "5min";
        # 15 minutes after the last tick ended, so ticks never stack.
        OnUnitInactiveSec = "15min";
        RandomizedDelaySec = "1min";
      };
    };
  };
}
