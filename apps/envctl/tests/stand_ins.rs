//! envctl's own binary against stand-in `docker` and `sops` scripts on
//! `PATH`: no daemon and no key exist here, and the real run is the
//! owner's, on the box. The stand-ins play their parts closely enough to
//! hold the promises that matter (#614, #615): no plain value is written to
//! a disk or printed, a container's file is on tmpfs only while compose
//! runs, and the shell wins over `make dev`'s file.

// A test that writes scripts and compares text: the formatting macros are
// the plain way to build both, and nothing here is a hot path.
#![allow(clippy::disallowed_macros)]

use std::{
	fs,
	os::unix::fs::PermissionsExt as _,
	path::{Path, PathBuf},
	process::{Command, Output},
};

/// Values a deployment holds; none may appear on disk in the clear or in
/// anything envctl prints.
const SECRETS: [&str; 4] = ["s3cret-rp-id.example", "hunter2-vapid-key", "/mnt/secret/storage", "grafana-pw-123"];

const SCHEMA: &str = r#"{
  "binary": "probe",
  "about": "A probe.",
  "variables": [
    {"name": "RP_ID", "group": null, "required": true, "default": null, "kind": "string", "values": [], "delimiter": null, "secret": false, "help": "The relying party id.", "required_when": null, "bounds": null, "class": "deployment", "why": "A fact."},
    {"name": "KEY", "group": null, "required": true, "default": null, "kind": "string", "values": [], "delimiter": null, "secret": true, "help": "A key.", "required_when": null, "bounds": null, "class": "deployment", "why": "A fact."},
    {"name": "ON", "group": null, "required": false, "default": "false", "kind": "bool", "values": [], "delimiter": null, "secret": false, "help": "A switch.", "required_when": null, "bounds": null, "class": "deployment", "why": "A fact."},
    {"name": "WIRE", "group": null, "required": false, "default": null, "kind": "string", "values": [], "delimiter": null, "secret": false, "help": "Compose's own.", "required_when": null, "bounds": null, "class": "deployment", "why": "A fact."},
    {"name": "EXTRA", "group": null, "required": false, "default": "d", "kind": "string", "values": [], "delimiter": null, "secret": false, "help": "Not in the container.", "required_when": null, "bounds": null, "class": "deployment", "why": "A fact."}
  ]
}"#;

/// The fixture's compose variables' classes, and `ON` a confirmed deployment
/// switch (ENV-CLASS).
const CLASSES: &str = r#"{
  "compose": [
    {"variable": "GRAFANA_PASSWORD", "class": "deployment", "why": "A secret."},
    {"variable": "STRAY", "class": "deployment", "why": "A fact."},
    {"variable": "ONLY_ENV", "class": "deployment", "why": "A fact."},
    {"variable": "STORAGE", "class": "deployment", "why": "A path."},
    {"variable": "PORT_HOST", "class": "deployment", "why": "A port."}
  ],
  "moving": [],
  "switches": [{"app": "probe", "variable": "ON", "issue": "o/r#1"}]
}"#;

/// What `docker compose config --no-interpolate` prints for the checkout.
const CONFIG: &str = r#"{"name": "repo", "services": {
  "probe": {
    "labels": {"env-schema": "probe"},
    "env_file": [{"path": "/repo/${ENV_DIR:?make sets ENV_DIR}/probe.env", "required": true}],
    "environment": ["WIRE=w://wire", "GF_PASSWORD=${GRAFANA_PASSWORD:?set it}", "FROM_SHELL=${STRAY:-none}"],
    "volumes": [{"source": "${STORAGE:?set STORAGE}", "target": "/app/dbs", "type": "bind"}],
    "ports": ["127.0.0.1:${PORT_HOST:-1000}:3000"]
  }
}}"#;

/// What `docker inspect` says of the running container.
const INSPECT: &str = r#"[{"Config": {
  "Labels": {"env-schema": "probe", "com.docker.compose.service": "probe"},
  "Env": ["RP_ID=s3cret-rp-id.example", "KEY=hunter2-vapid-key", "ON=true", "WIRE=w://wire", "GF_PASSWORD=grafana-pw-123", "FROM_SHELL=none", "PATH=/usr/bin", "IMAGE_ONLY=1"]
}, "HostConfig": {"PortBindings": {"3000/tcp": [{"HostIp": "127.0.0.1", "HostPort": "1001"}]}},
  "Mounts": [{"Destination": "/app/dbs", "Source": "/mnt/secret/storage"}]}]"#;

/// A `docker` that answers `ps`, `inspect` and `compose`. On `compose ...
/// up`, it checks the container's file is there, private, and holds what
/// sops gave, and records only whether it was.
const DOCKER: &str = r#"#!/bin/sh
here="$(dirname "$0")"
case "$1" in
  ps) echo probe-1 ;;
  inspect) if [ "$2" = --format ]; then echo stand-in-project; else cat "$here/inspect.json"; fi ;;
  compose)
    shift
    [ "$1" = "--env-file" ] && [ "$2" = "/dev/null" ] || { echo "compose without --env-file /dev/null" >&2; exit 9; }
    shift 2
    if [ "$1" = config ]; then cat "$here/config.json"; exit 0; fi
    [ -n "$COMPOSE_PROJECT_NAME" ] && echo "compose $1: project $COMPOSE_PROJECT_NAME" >> "$here/log"
    if [ "$1" = ps ]; then echo "compose ps" >> "$here/log"; exit 0; fi
    if [ "$1" = logs ]; then
      echo "compose logs: started" >> "$here/log"
      trap 'echo "compose logs: TERM" >> "$here/log"; exit 143' TERM
      trap '' INT
      i=0; while [ $i -lt 200 ]; do sleep 0.1; i=$((i+1)); done; exit 1
    fi
    file="$ENV_DIR/probe.env"
    mode=$(stat -c %a "$file" 2>/dev/null)
    if [ "$mode" = 600 ] && grep -qx "RP_ID='s3cret-rp-id.example'" "$file" && [ "$STORAGE" = /mnt/secret/storage ] && [ -z "$STRAY" ]; then
      echo "compose $*: file ok" >> "$here/log"
    else
      echo "compose $*: file wrong (mode $mode)" >> "$here/log"; exit 3
    fi ;;
  *) echo "stand-in docker: $*" >&2; exit 2 ;;
esac
"#;

/// A `git` whose tracked files are `tracked.txt`, and a `cargo` whose
/// workspace is `metadata.json`: enough for `check`.
const GIT: &str = "#!/bin/sh\n[ \"$1\" = ls-files ] || exit 2\ntr '\\n' '\\0' < \"$(dirname \"$0\")/tracked.txt\"\n";
const CARGO: &str = "#!/bin/sh\n[ \"$1\" = metadata ] || exit 2\ncat \"$(dirname \"$0\")/metadata.json\"\n";
const METADATA: &str = r#"{"packages": [{"name": "probe", "dependencies": [{"name": "app-config"}], "targets": [{"name": "probe", "kind": ["bin"]}]}]}"#;

/// A `sops` whose "encryption" is base64 in `ENC[...]`, with sops' own
/// metadata lines: enough for envctl, which only ever pipes to and from it.
const SOPS: &str = r##"#!/bin/sh
here="$(dirname "$0")"
echo "sops $*" >> "$here/log"
case "$1" in
  encrypt)
    while IFS= read -r line; do
      case "$line" in "#"*) printf '#ENC[%s]\n' "$(printf '%s' "$line" | base64 -w0)"; continue ;; esac
      name="${line%%=*}"; value="${line#*=}"
      if [ -z "$value" ]; then printf '%s=\n' "$name"; continue; fi
      printf '%s=ENC[%s]\n' "$name" "$(printf '%s' "$value" | base64 -w0)"
    done
    echo "sops_age__list_0__map_recipient=age1stand-in"; echo "sops_mac=ENC[stand-in]"; echo "sops_version=stand-in" ;;
  decrypt)
    for last; do :; done
    while IFS= read -r line; do
      case "$line" in "#"*) continue ;; esac
      name="${line%%=*}"; value="${line#*=}"
      case "$name" in sops_*) continue ;; esac
      if [ -z "$value" ]; then printf '%s=\n' "$name"; continue; fi
      inner="${value#ENC[}"; inner="${inner%]}"
      printf '%s=%s\n' "$name" "$(printf '%s' "$inner" | base64 -d)"
    done < "$last" ;;
  *) exit 2 ;;
esac
"##;

/// The deploy's state directory, and a release's tree in it, under the
/// fixture's `HOME`.
const STATE_DIR: &str = "home/.local/state/server-deploy";
const RELEASE_TREE: &str = "home/.local/state/server-deploy/releases/stand-in";

struct Fixture {
	root: PathBuf,
	repo: PathBuf,
	bin: PathBuf,
}

impl Fixture {
	fn new(name: &str) -> std::io::Result<Self> {
		let root = std::env::temp_dir().join(format!("envctl-stand-ins-{name}-{}", std::process::id()));
		let _ = fs::remove_dir_all(&root);
		// The checkout is a release's tree under the deploy's state directory,
		// which `envctl` is told of as the deploy tells it: home's `up` and
		// `compose` run on it as given (R6d, #870), and these tests are of
		// what they do there.
		let repo = root.join(RELEASE_TREE);
		let bin = root.join("bin");
		fs::create_dir_all(repo.join("infra/env"))?;
		fs::create_dir_all(&bin)?;
		fs::write(repo.join("infra/env/probe.json"), SCHEMA)?;
		fs::write(repo.join("infra/env-classes.json"), CLASSES)?;
		fs::write(
			repo.join("docker-compose.yml"),
			"services:\n  probe:\n    env_file:\n      - path: ${ENV_DIR:?make sets ENV_DIR}/probe.env\n    environment:\n      - GF_PASSWORD=${GRAFANA_PASSWORD:?set it}\n      - FROM_SHELL=${STRAY:-none}\n      - ONLY=${ONLY_ENV:-a}\n    volumes:\n      - ${STORAGE:?set STORAGE}:/app/dbs\n    ports:\n      - 127.0.0.1:${PORT_HOST:-1000}:3000\n",
		)?;
		fs::write(bin.join("config.json"), CONFIG)?;
		fs::write(bin.join("inspect.json"), INSPECT)?;
		fs::write(bin.join("tracked.txt"), "docker-compose.yml\ninfra/env/probe.json\n")?;
		fs::write(bin.join("metadata.json"), METADATA)?;
		for (script, text) in [("docker", DOCKER), ("sops", SOPS), ("git", GIT), ("cargo", CARGO)] {
			let path = bin.join(script);
			fs::write(&path, text)?;
			fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
		}
		Ok(Self { root, repo, bin })
	}

	fn envctl(&self, args: &[&str]) -> Command {
		let mut command = Command::new(env!("CARGO_BIN_EXE_envctl"));
		command
			.arg("--repo")
			.arg(&self.repo)
			.arg("--release-state")
			.arg(self.root.join(STATE_DIR))
			.args(args)
			.env_clear()
			.env("HOME", self.root.join("home"))
			.env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()));
		command
	}

	/// Every file under the checkout, as text.
	fn on_disk(&self) -> std::io::Result<Vec<(PathBuf, String)>> {
		fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) -> std::io::Result<()> {
			for entry in fs::read_dir(dir)? {
				let path = entry?.path();
				if path.is_dir() {
					walk(&path, out)?;
				} else {
					let text = String::from_utf8_lossy(&fs::read(&path)?).into_owned();
					out.push((path, text));
				}
			}
			Ok(())
		}
		let mut out = Vec::new();
		walk(&self.repo, &mut out)?;
		Ok(out)
	}

	fn log(&self) -> String {
		fs::read_to_string(self.bin.join("log")).unwrap_or_default()
	}
}

impl Drop for Fixture {
	fn drop(&mut self) {
		let _ = fs::remove_dir_all(&self.root);
	}
}

fn printed(output: &Output) -> String {
	format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

/// Fails naming the test value by its place in [`SECRETS`], and never
/// printing it or the text that holds it: the rule under test is that no
/// value is shown, and a failure report is a log too.
fn no_secret_in(text: &str, what: &str) {
	for (index, secret) in SECRETS.iter().enumerate() {
		assert!(!text.contains(secret), "{what} holds SECRETS[{index}]");
	}
}

/// A tmpfs to decrypt into here, if this machine has one.
fn tmpfs() -> Option<PathBuf> {
	let mounts = fs::read_to_string("/proc/self/mounts").ok()?;
	mounts
		.lines()
		.any(|line| line.split_whitespace().nth(1) == Some("/dev/shm") && line.contains(" tmpfs "))
		.then(|| PathBuf::from("/dev/shm"))
}

fn imported(fixture: &Fixture) -> std::io::Result<()> {
	let output = fixture.envctl(&["import", "--role", "home"]).output()?;
	let shown = printed(&output);
	assert!(output.status.success(), "{shown}");
	no_secret_in(&shown, "import's output");
	for (path, text) in fixture.on_disk()? {
		no_secret_in(&text, &path.display().to_string());
	}
	assert!(
		shown.contains("deploy/home/probe.sops.env  (new)\n  from what runs now: 3\n    KEY") && shown.contains("RP_ID") && shown.contains(" ON "),
		"{shown}"
	);
	assert!(
		!shown.contains("WIRE") && !shown.contains("IMAGE_ONLY"),
		"compose's own wiring and the image's own are left out: {shown}"
	);
	assert!(
		shown.contains("deploy/home/compose.sops.env  (new)\n  from what runs now: 3\n    GRAFANA_PASSWORD  PORT_HOST         STORAGE"),
		"{shown}"
	);
	for step in ["docker ps", "docker compose config", "docker inspect probe-1"] {
		assert!(shown.contains(step), "import names each step on stderr ({step}): {shown}");
	}
	assert!(fixture
		.log()
		.contains("sops encrypt --input-type dotenv --output-type dotenv --filename-override deploy/home/probe.sops.env"));
	Ok(())
}

#[test]
fn import_writes_through_sops_only_and_prints_names_only() {
	let fixture = Fixture::new("import").unwrap();
	fs::write(fixture.repo.join(".env"), "STORAGE=/old\n").unwrap();
	imported(&fixture).unwrap();
	// A compose variable only .env shows is taken, and named to check by hand
	// (Codex on #622): no running container vouches for it.
	fs::write(fixture.repo.join(".env"), "ONLY_ENV=b\n").unwrap();
	let flagged = printed(&fixture.envctl(&["import", "--role", "home", "--dry-run"]).output().unwrap());
	assert!(
		flagged.contains("check these by hand") && flagged.contains("ONLY_ENV (from .env; no running container shows it)"),
		"{flagged}"
	);
	let again = fixture.envctl(&["import", "--role", "home", "--dry-run"]).output().unwrap();
	let shown = printed(&again);
	assert!(shown.contains("probe.sops.env\n  already what runs") && shown.contains("1. make import"), "{shown}");
	assert!(shown.contains("rm ") && shown.contains("once make home-deploy has run"), "{shown}");
}

#[test]
fn up_decrypts_to_tmpfs_for_compose_alone_then_removes_it() {
	let Some(shm) = tmpfs() else {
		return;
	};
	let fixture = Fixture::new("up").unwrap();
	imported(&fixture).unwrap();
	let env_dir = shm.join(format!("envctl-up-{}", std::process::id()));
	let preflight = fixture.envctl(&["preflight", "--role", "home"]).output().unwrap();
	assert!(preflight.status.success(), "{}", printed(&preflight));
	no_secret_in(&printed(&preflight), "the preflight");
	let up = fixture
		.envctl(&["up", "--role", "home", "--env-dir", env_dir.to_str().unwrap()])
		.env("STRAY", "from the shell")
		.output()
		.unwrap();
	let shown = printed(&up);
	assert!(up.status.success(), "{shown}\n{}", fixture.log());
	no_secret_in(&shown, "up's output");
	assert!(
		fixture.log().contains("compose up -d --remove-orphans: file ok"),
		"every up removes services the release no longer has: {}",
		fixture.log()
	);
	assert!(
		fs::read_dir(&env_dir).map_or(true, |mut entries| entries.next().is_none()),
		"the decrypted file outlived compose"
	);
	for (path, text) in fixture.on_disk().unwrap() {
		no_secret_in(&text, &path.display().to_string());
	}
	let _ = fs::remove_dir_all(&env_dir);
	let mounts = fs::read_to_string("/proc/self/mounts").unwrap();
	if !mounts.lines().any(|line| line.split_whitespace().nth(1) == Some("/tmp")) {
		let disk = fixture.envctl(&["up", "--role", "home", "--env-dir", fixture.root.to_str().unwrap()]).output().unwrap();
		assert!(
			!disk.status.success() && printed(&disk).contains("not tmpfs"),
			"a directory on a disk is refused: {}",
			printed(&disk)
		);
	}
}

#[test]
fn preflight_names_what_is_missing_and_never_a_value() {
	let fixture = Fixture::new("preflight").unwrap();
	imported(&fixture).unwrap();
	// Drop RP_ID from the "encrypted" file, as a role that never set it.
	let path = fixture.repo.join("deploy/home/probe.sops.env");
	let kept: Vec<String> = fs::read_to_string(&path)
		.unwrap()
		.lines()
		.filter(|line| !line.starts_with("RP_ID="))
		.map(str::to_owned)
		.collect();
	fs::write(&path, kept.join("\n") + "\n").unwrap();
	let output = fixture.envctl(&["preflight", "--role", "home"]).output().unwrap();
	let shown = printed(&output);
	assert!(!output.status.success(), "{shown}");
	assert!(shown.contains("RP_ID  [probe (service probe)]"), "{shown}");
	no_secret_in(&shown, "the preflight");
	let decrypted = fixture.log().matches("sops decrypt").count();
	let list = fixture.envctl(&["list", "--role", "home"]).output().unwrap();
	let listing = printed(&list);
	assert!(
		listing.contains("MISSING RP_ID") && listing.contains("set     KEY") && listing.contains("set     STORAGE"),
		"{listing}"
	);
	assert_eq!(fixture.log().matches("sops decrypt").count(), decrypted, "list reads names, and decrypts nothing");
}

#[test]
fn run_gives_the_file_to_the_command_and_the_shell_wins() {
	let fixture = Fixture::new("run").unwrap();
	imported(&fixture).unwrap();
	let run = |extra: &[(&str, &str)], check: &str| {
		let mut command = fixture.envctl(&["run", "--role", "home", "--app", "probe", "--", "sh", "-c", check]);
		command.envs(extra.iter().copied());
		command.output().unwrap()
	};
	let given = run(&[], r#"[ "$RP_ID" = s3cret-rp-id.example ] && [ "$ON" = true ]"#);
	assert!(given.status.success(), "{}", printed(&given));
	let shell_wins = run(&[("ON", "false")], r#"[ "$ON" = false ] && [ "$KEY" = hunter2-vapid-key ]"#);
	assert!(shell_wins.status.success(), "{}", printed(&shell_wins));
	let missing = fixture.envctl(&["run", "--role", "dev", "--app", "probe", "--", "true"]).output().unwrap();
	assert!(printed(&missing).contains("deploy/dev/probe.sops.env does not exist"), "{}", printed(&missing));
}

#[test]
fn check_holds_deploy_to_encrypted_files_without_a_key() {
	let fixture = Fixture::new("check").unwrap();
	imported(&fixture).unwrap();
	let clean = fixture.envctl(&["check"]).output().unwrap();
	assert!(clean.status.success(), "{}", printed(&clean));
	fs::write(fixture.repo.join("deploy/home/plain.sops.env"), "A=1\nsops_mac=ENC[x]\n").unwrap();
	fs::write(fixture.repo.join("deploy/home/file_host.env"), "A=1\n").unwrap();
	fs::write(fixture.bin.join("tracked.txt"), "docker-compose.yml\n.env\napps/x/prod.env\n").unwrap();
	let with_new_app = r#"{"packages": [
		{"name": "probe", "dependencies": [{"name": "app-config"}], "targets": [{"name": "probe", "kind": ["bin"]}]},
		{"name": "new_app", "dependencies": [{"name": "app-config"}], "targets": [{"name": "new_app", "kind": ["bin"]}]}
	]}"#;
	fs::write(fixture.bin.join("metadata.json"), with_new_app).unwrap();
	let dirty = fixture.envctl(&["check"]).output().unwrap();
	let shown = printed(&dirty);
	assert!(!dirty.status.success(), "{shown}");
	for expected in [
		"deploy/home/plain.sops.env is not sops-encrypted: A in the clear",
		"deploy/home/plain.sops.env is for plain, and infra/env/ has no plain.json",
		"deploy/home/file_host.env is not a <app>.sops.env file",
		".env is tracked and is a plain-text env file",
		"apps/x/prod.env is tracked and is a plain-text env file",
		"new_app reads its environment through app-config and has no infra/env/new_app.json",
	] {
		assert!(shown.contains(expected), "{expected}:\n{shown}");
	}
	assert!(!fixture.log().contains("decrypt"), "check holds no key, so it decrypts nothing");
}

/// ENV-CLASS (#617): a policy variable fails `check`, and so does an
/// exception the base branch's copy lacks.
#[test]
fn check_holds_every_variable_to_its_class_and_the_exceptions_to_shrink() {
	let fixture = Fixture::new("classes").unwrap();
	imported(&fixture).unwrap();
	let base = fixture.repo.join("base-classes.json");
	fs::write(&base, CLASSES.replace(r#"{"app": "probe", "variable": "ON", "issue": "o/r#1"}"#, "")).unwrap();
	let grown = fixture.envctl(&["check", "--base-classes", base.to_str().unwrap()]).output().unwrap();
	assert!(!grown.status.success());
	assert!(
		printed(&grown).contains("infra/env-classes.json lists probe ON, which the base branch's does not"),
		"{}",
		printed(&grown)
	);
	fs::write(
		fixture.repo.join("infra/env/probe.json"),
		SCHEMA.replacen(r#""class": "deployment", "why": "A fact."}"#, r#""class": "policy", "why": "A lever."}"#, 1),
	)
	.unwrap();
	let policy = fixture.envctl(&["check"]).output().unwrap();
	assert!(!policy.status.success());
	assert!(
		printed(&policy).contains("probe RP_ID is classed policy, and the environment holds deployment constants only"),
		"{}",
		printed(&policy)
	);
}

#[test]
fn compose_outlives_ctrl_c_passes_sigterm_on_and_removes_the_files() {
	let Some(shm) = tmpfs() else {
		return;
	};
	let fixture = Fixture::new("signals").unwrap();
	imported(&fixture).unwrap();
	let env_dir = shm.join(format!("envctl-signals-{}", std::process::id()));
	let mut child = fixture
		.envctl(&["compose", "--role", "home", "--env-dir", env_dir.to_str().unwrap(), "--", "logs", "-f"])
		.stdout(std::process::Stdio::null())
		.stderr(std::process::Stdio::null())
		.spawn()
		.unwrap();
	let file = env_dir.join(child.id().to_string()).join("probe.env");
	let started = std::time::Instant::now();
	while !(file.exists() && fixture.log().contains("compose logs: started")) {
		assert!(started.elapsed().as_secs() < 20, "compose never started: {}", fixture.log());
		std::thread::sleep(std::time::Duration::from_millis(50));
	}
	let pid = child.id().to_string();
	let signal = |name: &str| Command::new("kill").args([name, pid.as_str()]).status().unwrap();
	assert!(signal("-INT").success());
	std::thread::sleep(std::time::Duration::from_millis(300));
	assert!(child.try_wait().unwrap().is_none() && file.exists(), "Ctrl-C ended envctl before compose");
	assert!(signal("-TERM").success());
	let status = child.wait().unwrap();
	assert_eq!(status.code(), Some(143), "compose's own exit, after its SIGTERM");
	assert!(fixture.log().contains("compose logs: TERM"), "{}", fixture.log());
	assert!(!file.exists(), "the decrypted file outlived compose");
	let _ = fs::remove_dir_all(&env_dir);
}

#[test]
fn compose_refuses_a_missing_file_and_a_link_off_tmpfs() {
	let Some(shm) = tmpfs() else {
		return;
	};
	let fixture = Fixture::new("refusals").unwrap();
	imported(&fixture).unwrap();
	let mounts = fs::read_to_string("/proc/self/mounts").unwrap();
	if !mounts.lines().any(|line| line.split_whitespace().nth(1) == Some("/tmp")) {
		let base = shm.join(format!("envctl-link-{}", std::process::id()));
		fs::create_dir_all(&base).unwrap();
		let link = base.join("link");
		let _ = fs::remove_file(&link);
		std::os::unix::fs::symlink(&fixture.root, &link).unwrap();
		let through = base.join("new/../link/d");
		let output = fixture
			.envctl(&["compose", "--role", "home", "--env-dir", through.to_str().unwrap(), "--", "ps"])
			.output()
			.unwrap();
		assert!(printed(&output).contains("not tmpfs"), "a link from tmpfs to a disk is followed: {}", printed(&output));
		assert!(!fixture.root.join("d/probe.env").exists());
		let _ = fs::remove_dir_all(&base);
	}
	let relative = fixture.envctl(&["compose", "--role", "home", "--env-dir", "relative/dir", "--", "ps"]).output().unwrap();
	assert!(printed(&relative).contains("not an absolute path"), "{}", printed(&relative));
	fs::remove_file(fixture.repo.join("deploy/home/probe.sops.env")).unwrap();
	let env_dir = shm.join(format!("envctl-missing-{}", std::process::id()));
	let missing = fixture
		.envctl(&["compose", "--role", "home", "--env-dir", env_dir.to_str().unwrap(), "--", "up", "-d"])
		.output()
		.unwrap();
	assert!(
		!missing.status.success() && printed(&missing).contains("deploy/home/probe.sops.env does not exist"),
		"{}",
		printed(&missing)
	);
	assert!(!fixture.log().contains("compose up"), "compose never ran");
	let _ = fs::remove_dir_all(&env_dir);
}

#[test]
fn overlapping_runs_never_touch_each_others_files() {
	let Some(shm) = tmpfs() else {
		return;
	};
	let fixture = Fixture::new("overlap").unwrap();
	imported(&fixture).unwrap();
	let env_dir = shm.join(format!("envctl-overlap-{}", std::process::id()));
	let start = || {
		fixture
			.envctl(&["compose", "--role", "home", "--env-dir", env_dir.to_str().unwrap(), "--", "logs", "-f"])
			.stdout(std::process::Stdio::null())
			.stderr(std::process::Stdio::null())
			.spawn()
			.unwrap()
	};
	let wait_for = |path: &std::path::Path| {
		let started = std::time::Instant::now();
		while !path.exists() {
			assert!(started.elapsed().as_secs() < 20, "{} never appeared", path.display());
			std::thread::sleep(std::time::Duration::from_millis(50));
		}
	};
	let mut first = start();
	let first_file = env_dir.join(first.id().to_string()).join("probe.env");
	wait_for(&first_file);
	let mut second = start();
	let second_file = env_dir.join(second.id().to_string()).join("probe.env");
	wait_for(&second_file);
	assert!(first_file.exists(), "the second run replaced the first's file");
	assert!(Command::new("kill").args(["-TERM", &first.id().to_string()]).status().unwrap().success());
	first.wait().unwrap();
	assert!(!first_file.exists(), "the first run left its file");
	assert!(second_file.exists(), "the first run, ending, removed the second's file");
	assert!(Command::new("kill").args(["-TERM", &second.id().to_string()]).status().unwrap().success());
	second.wait().unwrap();
	assert!(!second_file.exists());
	let _ = fs::remove_dir_all(&env_dir);
}

#[test]
fn import_takes_out_an_override_of_what_runs_on_its_default() {
	let fixture = Fixture::new("stale").unwrap();
	// The file already holds STRAY=8, and the container runs FROM_SHELL on
	// compose's default for STRAY (Codex on #622).
	let deploy = fixture.repo.join("deploy/home");
	fs::create_dir_all(&deploy).unwrap();
	let stale = "STRAY=ENC[OA==]\nSTORAGE=ENC[L21udC9zZWNyZXQvc3RvcmFnZQ==]\nsops_age__list_0__map_recipient=age1stand-in\nsops_mac=ENC[stand-in]\nsops_version=stand-in\n";
	fs::write(deploy.join("compose.sops.env"), stale).unwrap();
	let output = fixture.envctl(&["import", "--role", "home"]).output().unwrap();
	let shown = printed(&output);
	assert!(output.status.success(), "{shown}");
	assert!(shown.contains("removed (what runs does not set it): 1\n    STRAY"), "{shown}");
	let written = fs::read_to_string(deploy.join("compose.sops.env")).unwrap();
	assert!(!written.contains("STRAY="), "the override would change what runs at the next make up");
}

#[test]
fn prune_states_a_declared_one_unset_removes_an_undeclared_one_and_shows_no_value() {
	let fixture = Fixture::new("prune").unwrap();
	imported(&fixture).unwrap();
	let path = fixture.repo.join("deploy/home/probe.sops.env");
	// A name probe no longer declares, as the OBS placeholders are once the
	// new image runs.
	let with_old = fs::read_to_string(&path).unwrap().replacen("sops_mac", "OLD=ENC[aHVudGVyMi12YXBpZC1rZXk=]\nsops_mac", 1);
	fs::write(&path, &with_old).unwrap();
	assert!(with_old.contains("OLD="));
	let output = fixture.envctl(&["prune", "--role", "home", "--app", "probe", "--prune", "RP_ID,OLD"]).output().unwrap();
	let shown = printed(&output);
	assert!(output.status.success(), "{shown}");
	assert!(shown.contains("pruned RP_ID, OLD"), "{shown}");
	no_secret_in(&shown, "prune's output");
	let written = fs::read_to_string(&path).unwrap();
	assert!(written.contains("\nRP_ID=\n") || written.starts_with("RP_ID=\n"), "a declared one is stated unset");
	assert!(!written.contains("OLD="), "an undeclared one is removed");
	assert!(written.contains("KEY=ENC["), "the rest is kept, encrypted");
	for (file, text) in fixture.on_disk().unwrap() {
		no_secret_in(&text, &file.display().to_string());
	}
	let unknown = fixture.envctl(&["prune", "--role", "home", "--app", "probe", "--prune", "NOPE"]).output().unwrap();
	assert!(!unknown.status.success() && printed(&unknown).contains("states no NOPE"), "{}", printed(&unknown));
}

#[test]
fn import_replaces_an_override_of_what_the_container_does_not_carry() {
	let fixture = Fixture::new("carry").unwrap();
	// The file already holds EXTRA=stale; the container carries no EXTRA, so
	// it runs on the default `d` (Codex on #622).
	let deploy = fixture.repo.join("deploy/home");
	fs::create_dir_all(&deploy).unwrap();
	fs::write(deploy.join("probe.sops.env"), "EXTRA=ENC[c3RhbGU=]\nsops_mac=ENC[stand-in]\nsops_version=stand-in\n").unwrap();
	let output = fixture.envctl(&["import", "--role", "home"]).output().unwrap();
	let shown = printed(&output);
	assert!(output.status.success(), "{shown}");
	assert!(shown.contains("at the binary's default (nothing set them): 1\n    EXTRA"), "{shown}");
	let written = fs::read_to_string(deploy.join("probe.sops.env")).unwrap();
	assert!(written.contains("EXTRA=ENC[ZA==]"), "the stale override is replaced by the default: {written}");
}

#[test]
fn import_takes_out_what_an_app_file_holds_and_its_container_does_not_carry() {
	let fixture = Fixture::new("gone").unwrap();
	// The file holds OTLP headers and a name no binary reads; the container
	// carries neither, so the next make up would restore them (Codex on #622).
	let deploy = fixture.repo.join("deploy/home");
	fs::create_dir_all(&deploy).unwrap();
	let old = "OTEL_EXPORTER_OTLP_HEADERS=ENC[b2xk]\nNO_BINARY_READS=ENC[eA==]\nsops_mac=ENC[stand-in]\nsops_version=stand-in\n";
	fs::write(deploy.join("probe.sops.env"), old).unwrap();
	let output = fixture.envctl(&["import", "--role", "home"]).output().unwrap();
	let shown = printed(&output);
	assert!(output.status.success(), "{shown}");
	assert!(
		shown.contains("removed (what runs does not set it): 2\n") && shown.contains("OTEL_EXPORTER_OTLP_HEADERS") && shown.contains("NO_BINARY_READS"),
		"{shown}"
	);
	let written = fs::read_to_string(deploy.join("probe.sops.env")).unwrap();
	assert!(!written.contains("OTEL_EXPORTER_OTLP_HEADERS=") && !written.contains("NO_BINARY_READS="), "{written}");
}

#[test]
fn a_tools_file_runs_one_command_and_make_up_never_reads_it() {
	let fixture = Fixture::new("tools").unwrap();
	imported(&fixture).unwrap();
	let deploy = fixture.repo.join("deploy/home");
	// DATABASE_URL=sqlite:///srv/a b/x.db, QUOTE=it's $HOME `x` (base64 inside ENC[]).
	let tools = "DATABASE_URL=ENC[c3FsaXRlOi8vL3Nydi9hIGIveC5kYg==]\nQUOTE=ENC[aXQncyAkSE9NRSBgeGA=]\nEMPTY=\nsops_mac=ENC[stand-in]\nsops_version=stand-in\n";
	fs::write(deploy.join("tools.sops.env"), tools).unwrap();
	// What `make tool` and the rust shell's `tool` run (#634): the values
	// reach the one command whole, an empty one unset.
	let check = r#"[ "$DATABASE_URL" = 'sqlite:///srv/a b/x.db' ] && [ "$QUOTE" = "it's \$HOME \`x\`" ] && [ -z "${EMPTY+set}" ]"#;
	let run = fixture.envctl(&["run", "--role", "home", "--app", "tools", "--", "sh", "-c", check]).output().unwrap();
	assert!(run.status.success(), "{}", printed(&run));
	no_secret_in(&printed(&run), "run's output");
	// make up's files are the apps' and compose's: the preflight neither
	// checks the tools file nor mentions it.
	let preflight = fixture.envctl(&["preflight", "--role", "home"]).output().unwrap();
	assert!(preflight.status.success() && !printed(&preflight).contains("tools"), "{}", printed(&preflight));
}

#[test]
fn a_value_wrapped_in_quotes_is_named_and_never_shown() {
	let fixture = Fixture::new("quoted").unwrap();
	let deploy = fixture.repo.join("deploy/home");
	fs::create_dir_all(&deploy).unwrap();
	// DATABASE_URL="sqlite:///x.db", quotes and all, as sops keeps them.
	fs::write(
		deploy.join("tools.sops.env"),
		"DATABASE_URL=ENC[InNxbGl0ZTovLy94LmRiIg==]\nsops_mac=ENC[stand-in]\nsops_version=stand-in\n",
	)
	.unwrap();
	let run = fixture.envctl(&["run", "--role", "home", "--app", "tools", "--", "true"]).output().unwrap();
	let shown = printed(&run);
	assert!(run.status.success(), "named, never refused: {shown}");
	assert!(shown.contains("deploy/home/tools.sops.env: DATABASE_URL wrapped in quotes"), "{shown}");
	assert!(!shown.contains("sqlite"), "never the value: {shown}");
}

#[test]
fn home_runs_only_the_release_last_applied() {
	let fixture = Fixture::new("applied").unwrap();
	// As the owner runs it: not the deploy, so no state directory is named.
	let run = |home: &Path, args: &[&str]| {
		let mut command = Command::new(env!("CARGO_BIN_EXE_envctl"));
		command
			.arg("--repo")
			.arg(&fixture.repo)
			.args(args)
			.env_clear()
			.env("HOME", home)
			.env("PATH", format!("{}:/usr/bin:/bin", fixture.bin.display()));
		printed(&command.output().unwrap())
	};
	let home = fixture.root.join("home");
	// From a release's tree, only the deploy runs.
	for args in [
		&["up", "--role", "home"][..],
		&["compose", "--role", "home", "--", "up", "-d"],
		&["compose", "--role", "home", "--", "ps"],
	] {
		let said = run(&home, args);
		assert!(said.contains("only the deploy runs"), "{args:?}: {said}");
	}
	// From a checkout, with no release applied: refused, naming the deploy,
	// and nothing is made.
	let elsewhere = fixture.root.join("elsewhere");
	let said = run(&elsewhere, &["up", "--role", "home"]);
	assert!(said.contains("`make home-deploy`"), "{said}");
	assert!(!elsewhere.exists());
	// Another role runs as given: on to its own tmpfs, which this one lacks.
	let said = run(&elsewhere, &["compose", "--role", "dev", "--", "ps"]);
	assert!(said.contains("XDG_RUNTIME_DIR is not set"), "{said}");
	// The preflight starts nothing, so it checks the checkout's files even on
	// home, with none applied: how a change is checked before it is pushed.
	let said = run(&elsewhere, &["preflight", "--role", "home"]);
	assert!(!said.contains("`make home-deploy`") && !said.contains("only the deploy runs"), "{said}");
}

#[test]
fn home_restarts_the_release_last_applied_from_its_tree() {
	let Some(shm) = tmpfs() else {
		return;
	};
	let fixture = Fixture::new("restart").unwrap();
	imported(&fixture).unwrap();
	// The release's tree is the fixture's repo, recorded applied; the
	// checkout the owner runs from has moved on and cannot be read at all.
	fs::write(fixture.repo.join(".git"), "gitdir: stand-in\n").unwrap();
	let state = fixture.root.join(STATE_DIR);
	fs::write(state.join("applied.json"), r#"{"commit": "stand-in", "previous": null}"#).unwrap();
	let checkout = fixture.root.join("checkout");
	fs::create_dir_all(checkout.join("infra/env")).unwrap();
	fs::write(checkout.join("infra/env/probe.json"), "not a schema").unwrap();
	fs::write(checkout.join("docker-compose.yml"), "not compose").unwrap();
	let env_dir = shm.join(format!("envctl-restart-{}", std::process::id()));
	let run = |args: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_envctl"))
			.arg("--repo")
			.arg(&checkout)
			.args(args)
			.env_clear()
			.env("HOME", fixture.root.join("home"))
			.env("PATH", format!("{}:/usr/bin:/bin", fixture.bin.display()))
			.output()
			.unwrap()
	};
	let env = env_dir.to_str().unwrap();
	let up = run(&["up", "--role", "home", "--env-dir", env]);
	assert!(up.status.success(), "{}\n{}", printed(&up), fixture.log());
	assert!(printed(&up).contains("the release last applied"), "{}", printed(&up));
	assert!(
		fixture.log().contains("compose up -d --remove-orphans: file ok"),
		"every up removes services the release no longer has: {}",
		fixture.log()
	);
	assert!(fixture.log().contains("compose up: project stand-in-project"), "{}", fixture.log());
	// While a deploy holds the lock, a change is refused and a read is not.
	let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(state.join(".lock")).unwrap();
	lock.lock().unwrap();
	let busy = run(&["compose", "--role", "home", "--env-dir", env, "--", "up", "-d"]);
	assert!(!busy.status.success() && printed(&busy).contains("another deploy is running"), "{}", printed(&busy));
	let ps = run(&["compose", "--role", "home", "--env-dir", env, "--", "ps"]);
	assert!(ps.status.success(), "{}\n{}", printed(&ps), fixture.log());
	assert!(fixture.log().contains("compose ps"), "{}", fixture.log());
	drop(lock);
	let _ = fs::remove_dir_all(&env_dir);
}
