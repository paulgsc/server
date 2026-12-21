# The modules' own test (#408): evaluates NixOS configurations that import
# them, without building anything, and fails (throws) unless each says what
# it should. CI runs it as `.github/workflows/lint.yml`'s `NixOS modules` job:
#
#   nix eval --impure --expr 'import ./nix/modules/test.nix { flake = builtins.getFlake (toString ./.); }'
#
# It takes the flake, not only its nixpkgs, so home-deploy is evaluated as
# home imports it (`nixosModules.home-deploy`), envctl and all (server#1333).
{flake}: let
  inherit (flake.inputs) nixpkgs;
  lib = import "${nixpkgs}/lib";
  eval = settings:
    import "${nixpkgs}/nixos/lib/eval-config.nix" {
      system = "x86_64-linux";
      modules = [
        ./file-host.nix
        ./orchestrator.nix
        flake.nixosModules.home-deploy
        {
          boot.isContainer = true;
          system.stateVersion = "24.05";
        }
        settings
      ];
    };
  release = builtins.fromJSON (builtins.readFile ../../deploy/home/release.json);
  failed = configuration: map (assertion: assertion.message) (builtins.filter (assertion: !assertion.assertion) configuration.config.assertions);
  expect = what: condition:
    if condition
    then true
    else throw "nix/modules/test.nix: ${what}";

  # On, with nothing set: every gap at once.
  bare = failed (eval {services.file-host.enable = true;});
  # Off: nothing asked, nothing run.
  off = eval {};
  # Everything the binary needs, its secrets through a file.
  complete = eval {
    services.file-host = {
      enable = true;
      environmentFiles = ["/run/secrets/file-host.env"];
      settings = {
        AUTH_ENABLED = false;
        NUDGE_TIMEZONE = "America/Denver";
        ALLOWED_ORIGINS = ["https://a.example" "https://b.example"];
        APP_BASE_URL = "https://a.example/";
        NATS_URL = "nats://nats:4222";
        REDIS_URL = "redis://redis:6379";
      };
    };
    services.orchestrator = {
      enable = true;
      settings.NATS_URL = "nats://nats:4222";
    };
  };
  # On, with nothing set: since #617 no NATS is assumed.
  bareOrchestrator = failed (eval {services.orchestrator.enable = true;});
  container = complete.config.virtualisation.oci-containers.containers.file-host;
  # The mailbox on, with neither its URL nor a secrets file. (No numeric
  # bound is left to test here: since #617 the one file_host keeps,
  # MAILBOX_ARCHIVE_DAYS, holds only while a secret is set, which settings
  # cannot say. app_config's own tests cover bounds.)
  mailbox = failed (eval {
    services.file-host = {
      enable = true;
      settings = {
        AUTH_ENABLED = false;
        MAILBOX_ENABLED = true;
      };
    };
  });
  # Home's on-demand deploy: bare, it names what only home knows; set, a
  # path unit on the marker starts the deploy as root, `make` as the user.
  bareDeploy = failed (eval {services.home-deploy.enable = true;});
  deploy = eval {
    services.home-deploy = {
      enable = true;
      user = "dev";
      checkout = "/home/dev/server";
      storage = "/mnt/storage/hopium";
    };
  };
  deployUnit = deploy.config.systemd.services.home-deploy;
  # The flake's own envctl, built from the commit the module came from.
  envctl = "${flake.packages.x86_64-linux.envctl}/bin/envctl";
  # The relay (RELAY, #787): on with the module, a 15-minute timer; off when
  # asked.
  relayUnit = deploy.config.systemd.services.home-deploy-relay;
  forcedEnvctl = failed (eval {
    services.home-deploy = {
      enable = true;
      user = "dev";
      checkout = "/home/dev/server";
      storage = "/mnt/storage/hopium";
      package = lib.mkForce deploy.pkgs.hello;
    };
  });
  noRelay = eval {
    services.home-deploy = {
      enable = true;
      user = "dev";
      checkout = "/home/dev/server";
      storage = "/mnt/storage/hopium";
      relay = false;
    };
  };
  # The ringer (server#1584): off with home-deploy until enabled; then a
  # path unit on the marker and a one-minute timer start one oneshot unit.
  ringer = eval {
    services.home-deploy = {
      enable = true;
      user = "dev";
      checkout = "/home/dev/server";
      storage = "/mnt/storage/hopium";
    };
    services.home-ringer.enable = true;
  };
  ringerUnit = ringer.config.systemd.services.home-ringer;
  ringerAlone = failed (eval {services.home-ringer.enable = true;});
in
  lib.all (x: x) [
    (expect "a bare file-host names its required settings and secrets" (lib.all (gap: builtins.any (lib.hasInfix gap) bare) [
      "settings.DATABASE_URL is required (a secret"
      "settings.WEBAUTHN_RP_ID is required while AUTH_ENABLED is true"
      "settings.ALLOWED_ORIGINS is required"
      "settings.APP_BASE_URL is required"
      "settings.NATS_URL is required"
      "settings.REDIS_URL is required"
    ]))
    (expect "a bare orchestrator names NATS_URL" (builtins.any (lib.hasInfix "services.orchestrator.settings.NATS_URL is required") bareOrchestrator))
    (expect "an off module asks for nothing and runs nothing" (failed off == [] && off.config.virtualisation.oci-containers.containers == {}))
    (expect "a complete file-host asserts nothing" (failed complete == []))
    (expect "set settings reach the container as strings, unset ones not at all" (container.environment
      == {
        AUTH_ENABLED = "false";
        NUDGE_TIMEZONE = "America/Denver";
        ALLOWED_ORIGINS = "https://a.example,https://b.example";
        APP_BASE_URL = "https://a.example/";
        NATS_URL = "nats://nats:4222";
        REDIS_URL = "redis://redis:6379";
      }))
    (expect "secrets reach the container through its files" (container.environmentFiles == ["/run/secrets/file-host.env"]))
    (expect "file-host publishes what compose does" (container.ports == ["127.0.0.1:3000:3000"]))
    # RELEASE R6 (#795, C127): each module starts the release's image, the
    # one compose starts, and a host cannot name another.
    (expect "file-host runs the release's image" (container.image == release.services."file-host".image))
    (expect "orchestrator runs the release's image" (complete.config.virtualisation.oci-containers.containers.orchestrator.image == release.services.orchestrator.image))
    (expect "every image a module runs is pinned by digest" (lib.all (c: lib.hasInfix "@sha256:" c.image) (builtins.attrValues complete.config.virtualisation.oci-containers.containers)))
    (expect "a host cannot set a module's image" (!(builtins.tryEval (builtins.seq (eval {
        services.file-host.enable = true;
        services.file-host.image = "pgathondu/server:latest";
      }).config.virtualisation.oci-containers.containers.file-host.image true)).success))
    (expect "orchestrator publishes no port" (complete.config.virtualisation.oci-containers.containers.orchestrator.ports == []))
    (expect "the mailbox's own requirements are named while it is on" (builtins.any (lib.hasInfix "MAILBOX_URL is required while MAILBOX_ENABLED is true") mailbox
        && builtins.any (lib.hasInfix "MAILBOX_TOKEN is required while MAILBOX_ENABLED is true (a secret") mailbox))
    (expect "a bare home-deploy names its user, checkout and storage" (lib.all (gap: builtins.any (lib.hasInfix gap) bareDeploy) [
      "services.home-deploy.user is required"
      "services.home-deploy.checkout is required"
      "services.home-deploy.storage is required"
    ]))
    (expect "an off home-deploy declares no unit" (!(off.config.systemd.services ? home-deploy) && !(off.config.systemd.paths ? home-deploy)))
    (expect "the marker starts the deploy" (failed deploy == []
        && deploy.config.systemd.paths.home-deploy.pathConfig.PathExists == "/mnt/storage/hopium/deploy/wanted"
        && deploy.config.systemd.paths.home-deploy.pathConfig.Unit == "home-deploy.service"))
    (expect "the deploy runs on demand, as root" (!(deployUnit.serviceConfig ? User)
        && deployUnit.serviceConfig.WorkingDirectory == "/home/dev/server"
        && lib.hasPrefix "${envctl} --repo /home/dev/server deploy --on-demand /mnt/storage/hopium/deploy --as-user dev" deployUnit.serviceConfig.ExecStart))
    # server#1333: every unit runs the envctl the module's own flake built,
    # never one built in (or found in) the owner's checkout, which the deploy
    # never moves (C118). A unit that built in the checkout ran whatever the
    # owner last pulled, and the relay, newer than that, failed every tick.
    (expect "every unit runs the module's own envctl, built from the module's source" (lib.all (unit:
        lib.hasPrefix "${envctl} " unit.serviceConfig.ExecStart
        && !(unit.serviceConfig ? ExecStartPre)
        && !(lib.hasInfix "/home/dev/server/target" unit.serviceConfig.ExecStart)
        && !(lib.any (package: lib.getName package == "gnumake") unit.path)) [deployUnit relayUnit]))
    (expect "a host cannot point the units at another envctl, not even forced" (builtins.any (lib.hasInfix "services.home-deploy.package is the server flake's own envctl") forcedEnvctl))
    # The dev profile: release's panic = "abort" skips run_deploy's
    # catch_unwind, so a crash would leave the marker and loop the deploy.
    (expect "envctl unwinds on a panic (the dev profile)" (flake.packages.x86_64-linux.envctl.cargoBuildType == "debug"
        && flake.packages.x86_64-linux.envctl.CARGO_PROFILE_DEV_PANIC == "unwind"))
    # An upgrade that changes envctl's store path never stops a pass (RL11).
    (expect "an upgrade never restarts a running deploy or tick" (!deployUnit.restartIfChanged && !relayUnit.restartIfChanged))
    # Home has no python3 (server#786): nothing the unit runs or puts on its
    # PATH may be python. apps/envctl/tests/home_runs_no_python.rs holds the
    # Makefile and the modules' text to the same.
    (expect "the deploy runs no python" (!(lib.any (package: lib.hasPrefix "python" (lib.getName package)) deployUnit.path)
        && !(lib.hasInfix "python" deployUnit.serviceConfig.ExecStart)))
    # HD1: a deploy that hangs is stopped after 30 minutes (#782).
    (expect "a hung deploy is stopped at 30 minutes" (deployUnit.serviceConfig.TimeoutStartSec == "30min"))
    # The deploy itself still runs on no timer; only the relay's check does (the
    # owner, 2026-12-05; some-ui#3677). The name stays: some-ui's assurance
    # ledger names it (HD1) until it moves to the relay's proofs below.
    (expect "nothing runs on a timer" (!(deploy.config.systemd.timers ? home-deploy)))
    (expect "the relay ticks every 15 minutes, never stacking" (deploy.config.systemd.timers.home-deploy-relay.timerConfig.OnUnitInactiveSec == "15min"
        && deploy.config.systemd.timers.home-deploy-relay.wantedBy == ["timers.target"]))
    (expect "the relay runs envctl relay, as root, with sops as the user" (!(relayUnit.serviceConfig ? User)
        && lib.hasPrefix "${envctl} --repo /home/dev/server relay --deploy-dir /mnt/storage/hopium/deploy --as-user dev" relayUnit.serviceConfig.ExecStart))
    (expect "the relay runs no python" (!(lib.any (package: lib.hasPrefix "python" (lib.getName package)) relayUnit.path)
        && !(lib.hasInfix "python" relayUnit.serviceConfig.ExecStart)))
    (expect "a deploy pass starts a relay tick when it ends" (deployUnit.serviceConfig.ExecStopPost == ["${deploy.pkgs.systemd}/bin/systemctl start --no-block home-deploy-relay.service"]))
    (expect "relay = false declares no relay" (!(noRelay.config.systemd.timers ? home-deploy-relay)
        && !(noRelay.config.systemd.services ? home-deploy-relay)
        && noRelay.config.systemd.services.home-deploy.serviceConfig.ExecStopPost == []))
    (expect "an off home-deploy declares no relay" (!(off.config.systemd.timers ? home-deploy-relay)))
    (expect "the ringer is off until enabled" (!(deploy.config.systemd.services ? home-ringer) && !(deploy.config.systemd.timers ? home-ringer)))
    (expect "the ringer needs home-deploy" (builtins.any (lib.hasInfix "services.home-ringer needs services.home-deploy") ringerAlone))
    (expect "the ringer ticks when the marker changes and every minute" (ringer.config.systemd.paths.home-ringer.pathConfig.PathChanged == "/mnt/storage/hopium/routine/ring"
        && ringer.config.systemd.paths.home-ringer.pathConfig.Unit == "home-ringer.service"
        && ringer.config.systemd.timers.home-ringer.timerConfig.OnUnitInactiveSec == "1min"))
    (expect "the ringer runs the flake's ringer through envctl run, its token by environment only" (ringerUnit.serviceConfig.ExecStart
        == "${envctl} --repo /home/dev/server run --role home --app ringer -- ${flake.packages.x86_64-linux.ringer}/bin/ringer --routine-dir /mnt/storage/hopium/routine"
        && ringerUnit.environment.SOPS == "runuser -u dev -- sops"
        && !(lib.hasInfix "TOKEN" ringerUnit.serviceConfig.ExecStart)))
    (expect "the ringer runs no python" (!(lib.any (package: lib.hasPrefix "python" (lib.getName package)) ringerUnit.path)))
  ]
