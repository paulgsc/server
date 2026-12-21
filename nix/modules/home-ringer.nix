# `services.home-ringer`: home starts the "Rust Rounds on call" routine when a
# `rust-` ask is due (server#1584; RR36, paulgsc/some-ui#4058). Its own
# process (one job per process), never inside file_host:
#
# - file_host keeps each ask and writes ${STORAGE}/routine/ring, every
#   unanswered `rust-` ask and its due. It never calls Anthropic and never
#   holds the token;
# - the path unit below starts home-ringer.service when that file changes, and
#   the timer every minute, for asks due later. Both start the same oneshot
#   unit, so two ticks never run at once;
# - the service runs `ringer` (apps/ringer) through `envctl run --app ringer`,
#   which decrypts deploy/<role>/ringer.sops.env, as `user` (who holds the
#   age key), into the ringer's environment only: ROUTINE_FIRE_URL and
#   ROUTINE_FIRE_TOKEN. The token reaches curl on its standard input, never a
#   command line or a log. The ringer keeps its fires and failure totals in
#   ${STORAGE}/routine/ringer/, which file_host exports for the alerts
#   (`RoutineRing*`, infra/prometheus/rules/home.yml).
#
# It shares home-deploy's user, checkout, storage and role, and its envctl.
# Off until the owner has made the routine, minted its token and set both in
# the ringer's sops file: on before then, every due ask would page.
# Interactive in docs/home-compute.md: short, and the owner is waiting on it.
{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.services.home-ringer;
  deploy = config.services.home-deploy;
in {
  options.services.home-ringer = {
    enable = lib.mkEnableOption "the ringer: start the Rust Rounds on-call routine when a rust- ask is due";
    package = lib.mkOption {
      type = lib.types.package;
      description = ''
        ringer, as its unit runs it. Set by the flake's
        `nixosModules.home-deploy` to the flake's own `packages.ringer`, built
        from the same commit as this module; a host sets nothing.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = deploy.enable;
        message = "services.home-ringer needs services.home-deploy: it runs envctl with its user, checkout, storage and role";
      }
    ];

    systemd.paths.home-ringer = {
      description = "A rust- ask was put or answered";
      wantedBy = ["multi-user.target"];
      pathConfig = {
        PathChanged = "${deploy.storage}/routine/ring";
        Unit = "home-ringer.service";
      };
    };

    systemd.timers.home-ringer = {
      description = "The ringer, every minute, for asks due later";
      wantedBy = ["timers.target"];
      timerConfig = {
        OnBootSec = "2min";
        OnUnitInactiveSec = "1min";
        AccuracySec = "10s";
      };
    };

    systemd.services.home-ringer = {
      description = "Start the Rust Rounds on-call routine for each due rust- ask";
      after = ["network-online.target"];
      wants = ["network-online.target"];
      # What it calls: sops (as `user`, through runuser) for its file, curl
      # for the fire.
      path = [
        pkgs.coreutils
        pkgs.curl
        pkgs.sops
        pkgs.util-linux
      ];
      environment.SOPS = "runuser -u ${deploy.user} -- sops";
      restartIfChanged = false;
      serviceConfig = {
        Type = "oneshot";
        WorkingDirectory = deploy.checkout;
        ExecStart = lib.concatStringsSep " " [
          (lib.getExe deploy.package)
          "--repo ${deploy.checkout}"
          "run"
          "--role ${deploy.role}"
          "--app ringer"
          "--"
          (lib.getExe cfg.package)
          "--routine-dir ${deploy.storage}/routine"
        ];
        # One fire: curl gives up after 30 s.
        TimeoutStartSec = "2min";
      };
    };
  };
}
