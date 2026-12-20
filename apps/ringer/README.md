# ringer

Starts the "Rust Rounds on call" routine when a `rust-` ask is due
(server#1584; RR36, paulgsc/some-ui#4058). Its own process: `file_host` writes
the ring marker (`${STORAGE}/routine/ring`), and this reads only that and its
own folder (`${STORAGE}/routine/ringer/`). The crate docs (`src/lib.rs`) are
the detail; `nix/modules/home-ringer.nix` runs it on home.

Configuration is `infra/env/ringer.json`, set in `deploy/<role>/ringer.sops.env`.
