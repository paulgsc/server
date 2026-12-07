//! Every variable the stack reads, from where each one is declared (#403),
//! and every value a deployment sets, from its encrypted files (#613).
//!
//! Each binary's clap `Config` is its schema; its tests check a copy into
//! `infra/env/<binary>.json` (`app_config::schema`, CFG7 #503). The compose
//! files declare the rest as `${NAME...}`. A deployment's values are in
//! `deploy/<role>/<app>.sops.env` (ENV1, #614), encrypted with sops to the
//! recipients in `.sops.yaml`: envctl decrypts them into memory, gives each
//! compose service its own on tmpfs only, and prints names, never a value.

// A command-line tool whose whole job is text: reports and generated files
// for a person or a CI log. It runs no tracing subscriber, and nothing here
// is a hot path the tracing-only convention protects.
#![allow(clippy::disallowed_macros)]

mod caps;
mod classes;
mod compose;
mod conform;
mod deliver;
mod deploy;
mod dotenv;
mod import;
mod mounts;
mod nix;
mod peers;
mod preflight;
mod prune;
mod relay;
mod release;
mod schema;
mod sops;
mod values;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use indexmap::IndexMap;
use preflight::Deployment;
use schema::Schema;
use serde_json::Value;
use std::{
	collections::BTreeSet,
	path::{Path, PathBuf},
	process::{Command as Process, ExitCode},
	sync::{
		atomic::{AtomicBool, Ordering},
		Arc,
	},
	time::Duration,
};

#[derive(Parser)]
#[command(version, about = "Deliver, check and migrate the stack's configuration: encrypted deployment files, schemas, NixOS options")]
struct Cli {
	/// The checkout. Default: the nearest directory up from here holding
	/// `infra/env` and `docker-compose.yml`.
	#[arg(long, global = true)]
	repo: Option<PathBuf>,
	/// The checkout whose untracked state compose mounts (`STATE_ROOT`:
	/// `file_host`'s data, logs and config, Grafana's built dashboards).
	/// Default: `--repo`. The deploy runs compose on a release's worktree
	/// and passes the owner's checkout here (C344; docs/release.md, RL10).
	#[arg(long, global = true)]
	state_root: Option<PathBuf>,
	/// The deploy's own `up`, on a release's tree: the state directory that
	/// keeps it. Without it, home's `up` and `compose` run the release last
	/// applied (R6d, #870).
	#[arg(long, global = true, hide = true)]
	release_state: Option<PathBuf>,
	#[command(subcommand)]
	command: Command,
}

#[derive(Subcommand)]
enum Command {
	/// Before `docker compose up` (CFG8, #504): decrypt deploy/<role>/ into
	/// memory and name every missing or refused variable, at once.
	Preflight {
		/// The role this host runs (DEPLOY).
		#[arg(long, default_value = "home")]
		role: String,
	},
	/// The preflight, then `docker compose up -d --remove-orphans` with each service's file
	/// decrypted to tmpfs, removed once compose has started it.
	Up {
		#[arg(long, default_value = "home")]
		role: String,
		/// Where the decrypted files go (default `$XDG_RUNTIME_DIR/server`);
		/// it must be on tmpfs.
		#[arg(long)]
		env_dir: Option<PathBuf>,
		/// `file-host-migrate` alone, and what it depends on; nothing else
		/// (default: every service). The deploy runs it first, so nothing
		/// that depends on it is replaced until it has exited 0 (C1626).
		services: Vec<String>,
	},
	/// Any `docker compose` command, with the role's files decrypted for it
	/// as for `up` (`make compose ARGS="logs -f file-host"`).
	Compose {
		#[arg(long, default_value = "home")]
		role: String,
		#[arg(long)]
		env_dir: Option<PathBuf>,
		/// What follows `docker compose`.
		#[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
		args: Vec<String>,
	},
	/// Run a command with one app's file decrypted into its environment, the
	/// shell's own variables winning (`make dev`).
	Run {
		#[arg(long, default_value = "dev")]
		role: String,
		#[arg(long, default_value = "file_host")]
		app: String,
		#[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
		command: Vec<String>,
	},
	/// Every variable the stack reads, its default, and whether the role's
	/// files set it, read by name without decrypting (`make env`).
	List {
		#[arg(long, default_value = "home")]
		role: String,
	},
	/// Without a key: each labelled compose service reads only its own
	/// decrypted file, every file under deploy/ is encrypted, and every
	/// variable is a deployment constant or on its way out (ENV-CLASS).
	Check {
		/// The base branch's `infra/env-classes.json`, which the checkout's
		/// may not outgrow (CI passes it).
		#[arg(long)]
		base_classes: Option<PathBuf>,
	},
	/// Write nix/modules/generated/*.nix, or with --check fail when one
	/// differs (#408).
	Nix {
		#[arg(long)]
		check: bool,
	},
	/// Prune variables of one app's file, in a checklist grouped by the
	/// schema's sections, a page at a time; written through sops (`ENV2b`, #628).
	Prune {
		#[arg(long, default_value = "home")]
		role: String,
		#[arg(long, default_value = "file_host")]
		app: String,
		/// Rows per page.
		#[arg(long, default_value_t = 10)]
		page: usize,
		/// Prune these, without the checklist (comma-separated).
		#[arg(long = "prune", value_delimiter = ',')]
		names: Vec<String>,
	},
	/// Home's deploy (RELEASE R4, #793; `make home-deploy`): main's release,
	/// applied whole from its own worktree, every service gated, and the
	/// previous release put back whole when any does not come up. With
	/// --on-demand, only when `file_host`'s marker asks for a newer contract
	/// epoch (`nix/modules/home-deploy.nix`). Exit 0 deployed or nothing to
	/// do, 1 not deployed, 2 rolled back, 3 nothing ready.
	Deploy {
		/// Use the images already here.
		#[arg(long = "no-pull")]
		no_pull: bool,
		/// Seconds to wait for each start to be ready.
		#[arg(long, default_value_t = deploy::DEFAULT_READY_TIMEOUT)]
		ready_timeout: f64,
		/// Where the applied and failed releases are recorded and their
		/// worktrees kept (default: the owner's
		/// `~/.local/state/server-deploy`, whatever `$XDG_STATE_HOME` says,
		/// so `make home-deploy` and the on-demand unit share it).
		#[arg(long)]
		state_dir: Option<PathBuf>,
		/// The role under deploy/ whose release is applied.
		#[arg(long, default_value = "home")]
		role: String,
		/// Run only if `DEPLOY_DIR/wanted` asks (`${STORAGE}/deploy`).
		#[arg(long, value_name = "DEPLOY_DIR")]
		on_demand: Option<PathBuf>,
		/// Run make as this user (the on-demand unit runs as root).
		#[arg(long)]
		as_user: Option<String>,
		/// With --as-user: a tmpfs directory for envctl, chowned to the user.
		#[arg(long, requires = "as_user")]
		runtime_dir: Option<PathBuf>,
	},
	/// One tick of the deploy relay (RELAY, #787; `nix/modules/home-deploy.nix`'s
	/// timer): post what home's deploys did to the Jobs mailbox, and ask for a
	/// deploy (`DEPLOY_DIR/wanted`) when the coordinator asked for main's
	/// current release and it is newer than home's. Exit 0, or 1 when
	/// anything failed (each failure counted in `DEPLOY_DIR/state.json`).
	Relay {
		/// `${STORAGE}/deploy`: the marker and the record the on-demand
		/// unit reads.
		#[arg(long, value_name = "DEPLOY_DIR")]
		deploy_dir: PathBuf,
		/// As `envctl deploy`'s.
		#[arg(long)]
		state_dir: Option<PathBuf>,
		/// The role under deploy/ whose release and mailbox are read.
		#[arg(long, default_value = "home")]
		role: String,
		/// Run git and sops as this user (the timer's unit runs as root).
		#[arg(long)]
		as_user: Option<String>,
		/// With --as-user: a tmpfs directory for sops, chowned to the user.
		#[arg(long, requires = "as_user")]
		runtime_dir: Option<PathBuf>,
	},
	/// Write deploy/<role>/ from what the running containers use, through
	/// sops: no plain text reaches a disk (ENV2, #615).
	Import {
		#[arg(long, default_value = "home")]
		role: String,
		/// The containers to read; default every running one labelled
		/// env-schema.
		#[arg(long = "container")]
		containers: Vec<String>,
		/// Say which names would change, and write nothing.
		#[arg(long)]
		dry_run: bool,
	},
}

fn main() -> ExitCode {
	match run(Cli::parse()) {
		Ok(code) => code,
		Err(err) => {
			eprintln!("envctl: {err:#}");
			ExitCode::from(2)
		}
	}
}

fn find_repo(given: Option<PathBuf>) -> Result<PathBuf> {
	let found = if let Some(repo) = given {
		repo
	} else {
		let start = std::env::current_dir().context("reading the current directory")?;
		start
			.ancestors()
			.find(|dir| dir.join("infra/env").is_dir() && dir.join("docker-compose.yml").is_file())
			.map(Path::to_path_buf)
			.with_context(|| format!("no checkout (infra/env and docker-compose.yml) at or above {}", start.display()))?
	};
	std::fs::canonicalize(&found).with_context(|| format!("no checkout at {}", found.display()))
}

/// The variables this process was started with. Reading them is the point
/// of a tool that starts compose and a dev server on them, not configuration
/// of envctl itself (#484).
#[allow(clippy::disallowed_methods)]
fn shell() -> IndexMap<String, String> {
	std::env::vars().collect()
}

const fn exit(failed: bool) -> ExitCode {
	if failed {
		ExitCode::FAILURE
	} else {
		ExitCode::SUCCESS
	}
}

/// The binaries compose's labelled services run, in service order.
fn labelled(raw: &Value) -> Vec<String> {
	let mut binaries: Vec<String> = Vec::new();
	for (_, service) in compose::services(raw) {
		if let Some(binary) = compose::labels(service).get(compose::LABEL) {
			if !binaries.contains(binary) {
				binaries.push(binary.clone());
			}
		}
	}
	binaries
}

/// Each `<app>.sops.env` in deploy/<role>/ but compose's own and the tools
/// file, which no service reads (#634).
fn files_of(repo: &Path, role: &str) -> Vec<String> {
	let mut apps: Vec<String> = std::fs::read_dir(repo.join(sops::DEPLOY).join(role))
		.into_iter()
		.flatten()
		.filter_map(|entry| entry.ok()?.file_name().into_string().ok())
		.filter_map(|name| name.strip_suffix(sops::SUFFIX).map(str::to_owned))
		.filter(|app| app != sops::COMPOSE && app != sops::TOOLS)
		.collect();
	apps.sort();
	apps
}

/// One role's files, decrypted into memory, and what make gives compose.
fn deployment(repo: &Path, state_root: &Path, role: &str, raw: &Value, env_dir: &Path, sops_program: &[String]) -> Result<Deployment> {
	// An empty value is "decided: unset" (#616): the binary sees it unset.
	let read = |app: &str| -> Result<Option<sops::Plain>> {
		let relative = sops::relative(role, app);
		if repo.join(&relative).exists() {
			sops::decrypt(sops_program, repo, &relative).map(|file| Some(sops::set_only(file)))
		} else {
			Ok(None)
		}
	};
	let mut compose = read(sops::COMPOSE)?.unwrap_or_default();
	compose.insert("REPO_ROOT".to_owned(), repo.display().to_string());
	compose.insert("STATE_ROOT".to_owned(), state_root.display().to_string());
	compose.insert("ENV_DIR".to_owned(), env_dir.display().to_string());
	// Every image compose starts, from the role's release (#788), never from
	// a deployment file or the shell.
	if let Some(release) = release::read(repo, role)? {
		compose.extend(release.variables());
	}
	let mut apps = IndexMap::new();
	for app in labelled(raw).into_iter().chain(files_of(repo, role)) {
		if !apps.contains_key(&app) {
			let file = read(&app)?;
			apps.insert(app, file);
		}
	}
	Ok(Deployment {
		role: role.to_owned(),
		compose,
		apps,
	})
}

/// The variables the release sets, for `list`: from compose, else from the
/// role's release.json, else none. Only a listing reads it, so a release
/// that is missing or unreadable (which `check` refuses) is read as none.
fn listed_release(repo: &Path, role: &str, raw: Option<&Value>) -> BTreeSet<String> {
	raw.map_or_else(
		|| {
			release::read(repo, role)
				.ok()
				.flatten()
				.map(|release| release.variables().into_keys().collect())
				.unwrap_or_default()
		},
		release::set_by_release,
	)
}

fn check_preflight(repo: &Path, schemas: &[Schema], raw: &Value, deployment: &Deployment) -> Result<bool> {
	let report = preflight::preflight(schemas, &compose::read(repo)?, raw, deployment);
	print!("{}", preflight::render(&report, &deployment.role));
	if repo.join(".env").exists() {
		println!(
			"warning: {} is read by nothing (compose runs with --env-file /dev/null); delete it once `make up` has run from deploy/{}/.",
			repo.join(".env").display(),
			deployment.role
		);
	}
	Ok(!report.failed())
}

/// `docker compose <args>` on `deployment`, its apps' files on tmpfs in
/// `env_dir` for as long as compose runs.
///
/// Every labelled app's file must exist: an empty stand-in would start its
/// service on nothing, which `env_file`'s `required` is there to prevent.
/// While compose runs, envctl outlives the signals that end it (Ctrl-C on
/// `logs -f` is the usual way out): SIGINT reaches compose from the terminal,
/// SIGTERM and SIGHUP are passed on, and the files are removed either way.
fn compose_on(repo: &Path, deployment: &Deployment, env_dir: &Path, args: &[String], shell: &IndexMap<String, String>, project: Option<&str>) -> Result<ExitCode> {
	let compose_variables = compose::read(repo)?;
	let missing: Vec<String> = deployment
		.apps
		.iter()
		.filter(|(_, file)| file.is_none())
		.map(|(app, _)| sops::relative(&deployment.role, app).display().to_string())
		.collect();
	if !missing.is_empty() {
		bail!(
			"{} does not exist, so its service would start on none of its variables; `make import` or `sops edit` writes it",
			missing.join(", ")
		);
	}
	let apps: IndexMap<String, sops::Plain> = deployment.apps.iter().map(|(app, file)| (app.clone(), file.clone().unwrap_or_default())).collect();
	let interrupted = Arc::new(AtomicBool::new(false));
	let ended = Arc::new(AtomicBool::new(false));
	signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&interrupted)).context("handling SIGINT")?;
	for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
		signal_hook::flag::register(signal, Arc::clone(&ended)).context("handling SIGTERM and SIGHUP")?;
	}
	let delivered = deliver::Delivered::write(env_dir, &apps)?;
	let mut process = Process::new("docker");
	process.args(["compose", "--env-file", "/dev/null"]).args(args).current_dir(repo);
	// Only the role's files set compose's variables: one the shell happens to
	// export is not a second source.
	for name in compose_variables.keys() {
		if shell.contains_key(name) && !deployment.compose.contains_key(name) {
			process.env_remove(name);
		}
	}
	// The repository's own stack, the one `compose::config` read and the
	// checks judged: a shell's COMPOSE_FILE would swap it (RELEASE R6, #795).
	process.env_remove("COMPOSE_FILE");
	process.envs(&deployment.compose);
	if let Some(project) = project {
		process.env("COMPOSE_PROJECT_NAME", project);
	}
	process.env("ENV_DIR", delivered.dir());
	let mut child = process.spawn().context("running docker compose")?;
	let status = loop {
		if let Some(status) = child.try_wait().context("waiting for docker compose")? {
			break status;
		}
		if ended.swap(false, Ordering::SeqCst) {
			if let Some(pid) = i32::try_from(child.id()).ok().and_then(rustix::process::Pid::from_raw) {
				let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
			}
		}
		std::thread::sleep(Duration::from_millis(50));
	};
	drop(delivered);
	Ok(status.code().map_or(ExitCode::FAILURE, |code| ExitCode::from(u8::try_from(code).unwrap_or(1))))
}

/// The repository envctl reads and the project compose runs as, for `up` and
/// `compose`: on home, the tree of the release last applied (R6d, #870), from
/// the owner's state directory, the deploy's own; else the checkout as given.
/// The release it returns holds the deploy's lock, where the command changes
/// containers, until dropped.
fn stack_of(
	repo: PathBuf,
	command: &Command,
	release_state: Option<&Path>,
	shell: &IndexMap<String, String>,
) -> Result<(PathBuf, Option<String>, Option<deploy::AppliedStack>)> {
	let (role, lock) = match command {
		// The preflight and the listing start nothing: they check the
		// checkout's files, which is how a change is checked before its push.
		Command::Up { role, .. } => (role, true),
		Command::Compose { role, args, .. } => {
			if let Some(why) = compose::home_refusal(role, args) {
				bail!("{why}");
			}
			(role, compose::changes_containers(args))
		}
		_ => return Ok((repo, None, None)),
	};
	let home = shell.get("HOME").filter(|home| Path::new(home).is_absolute());
	if role == "home" && home.is_none() && release_state.is_none() {
		bail!("HOME is not an absolute path, so the deploy's record of the release last applied cannot be found");
	}
	let state_dir = release_state.map_or_else(|| deploy::default_state_dir(None, home.map(String::as_str)), Path::to_path_buf);
	let Some(applied) = deploy::applied_stack(&repo, &state_dir, role, lock, release_state.is_some())? else {
		return Ok((repo, None, None));
	};
	eprintln!(
		"{}: the release last applied (main {}), from its tree; `make home-deploy` applies main's",
		applied.tree.display(),
		applied.commit.get(..7).unwrap_or(&applied.commit)
	);
	Ok((applied.tree.clone(), Some(applied.project.clone()), Some(applied)))
}

/// compose's arguments for `envctl up`: every service, or the migrate step
/// alone (the deploy's first `up`, C1626). Any other list is refused: a
/// subset of the release would be another stack (`compose::home_refusal`).
fn up_args(services: &[String]) -> Result<Vec<String>> {
	let alone = deploy::STEP.iter().map(|service| (*service).to_owned()).collect::<Vec<String>>();
	if !services.is_empty() && services != alone.as_slice() {
		bail!(
			"`envctl up` brings up every service, or {} alone (the deploy's first step); not {}",
			deploy::MIGRATE,
			services.join(" ")
		);
	}
	// Every service: `--remove-orphans`, so a service the release's tree no
	// longer has is stopped and removed, not left running beside the one that
	// took its job. A rollback to a release from before a job left file_host
	// (S15, #1280) restarts that job inside file-host, so the job's own
	// service must go, or the job would run twice. Not on the migrate step
	// alone: the release before still serves then, and nothing of it goes
	// until the whole `up`.
	if services.is_empty() {
		return Ok(["up", "-d", "--remove-orphans"].map(str::to_owned).to_vec());
	}
	Ok(["up".to_owned(), "-d".to_owned()].into_iter().chain(services.iter().cloned()).collect())
}

/// `up`'s warnings on the services' caps against this box's memory.
fn warn_caps(raw: &Value, deployment: &Deployment, shell: &IndexMap<String, String>) {
	// Only `up` runs on the box it deploys, so only its MemTotal is home's.
	let meminfo = std::fs::read_to_string("/proc/meminfo").ok();
	// The profiles `up` starts with: the deployment's, or else the shell's,
	// which reaches compose unless a compose file reads the variable.
	let profiles = deployment.compose.get("COMPOSE_PROFILES").cloned().or_else(|| shell.get("COMPOSE_PROFILES").cloned());
	for warning in caps::warnings(&caps::caps(raw, &caps::profiles(profiles.as_deref())), meminfo.as_deref().and_then(caps::mem_total)) {
		println!("warning: {warning}");
	}
}

fn run(cli: Cli) -> Result<ExitCode> {
	let repo = find_repo(cli.repo)?;
	let state_root = cli.state_root.clone().unwrap_or_else(|| repo.clone());
	let shell = shell();
	// The deploy reads no schema: it pulls, runs `make up` and waits.
	if matches!(cli.command, Command::Deploy { .. }) {
		return run_deploy(repo, &shell, cli.command);
	}
	if matches!(cli.command, Command::Relay { .. }) {
		return run_relay(repo, &shell, cli.command);
	}
	// Home's `up` and `compose` read the release's tree, its schemas included.
	let (repo, project, _applied) = stack_of(repo, &cli.command, cli.release_state.as_deref(), &shell)?;
	let schemas = schema::load(&repo.join("infra/env"))?;
	let sops_program = sops::program(&shell);
	match cli.command {
		Command::Preflight { role } => {
			let raw = compose::config(&repo).context("docker compose config failed, so no service was checked")?;
			let deployment = deployment(&repo, &state_root, &role, &raw, Path::new("$XDG_RUNTIME_DIR/server"), &sops_program)?;
			Ok(exit(!check_preflight(&repo, &schemas, &raw, &deployment)?))
		}
		Command::Up { role, env_dir, services } => {
			let env_dir = deliver::env_dir(env_dir.as_deref(), &shell)?;
			let raw = compose::config(&repo).context("docker compose config failed, so no service was checked")?;
			let deployment = deployment(&repo, &state_root, &role, &raw, &env_dir, &sops_program)?;
			if !check_preflight(&repo, &schemas, &raw, &deployment)? {
				println!("Nothing was started.");
				return Ok(ExitCode::FAILURE);
			}
			warn_caps(&raw, &deployment, &shell);
			compose_on(&repo, &deployment, &env_dir, &up_args(&services)?, &shell, project.as_deref())
		}
		Command::Compose { role, env_dir, args } => {
			let env_dir = deliver::env_dir(env_dir.as_deref(), &shell)?;
			let raw = compose::config(&repo).context("docker compose config failed")?;
			let deployment = deployment(&repo, &state_root, &role, &raw, &env_dir, &sops_program)?;
			compose_on(&repo, &deployment, &env_dir, &args, &shell, project.as_deref())
		}
		Command::Run { role, app, command } => {
			let relative = sops::relative(&role, &app);
			if !repo.join(&relative).exists() {
				bail!("{} does not exist; `sops edit {}` writes it", relative.display(), relative.display());
			}
			let file = sops::set_only(sops::decrypt(&sops_program, &repo, &relative)?);
			let Some((program, args)) = command.split_first() else {
				bail!("no command to run");
			};
			let mut process = Process::new(program);
			process.args(args).current_dir(&repo);
			process.envs(file.iter().filter(|(name, _)| !shell.contains_key(*name)));
			let status = process.status().with_context(|| format!("running {program}"))?;
			Ok(status.code().map_or(ExitCode::FAILURE, |code| ExitCode::from(u8::try_from(code).unwrap_or(1))))
		}
		Command::List { role } => {
			let read = |app: &str| std::fs::read_to_string(repo.join(sops::relative(&role, app))).unwrap_or_default();
			let mut set: IndexMap<String, Vec<String>> = IndexMap::new();
			let mut unset: IndexMap<String, Vec<String>> = IndexMap::new();
			for app in schemas.iter().map(|schema| schema.binary.as_str()).chain([sops::COMPOSE]) {
				let text = read(app);
				let empty = sops::unset_names(&text);
				set.insert(app.to_owned(), sops::names(&text).into_iter().filter(|name| !empty.contains(name)).collect());
				unset.insert(app.to_owned(), empty);
			}
			// What compose's own environment: gives a labelled service is set
			// too, by compose. Without compose, the files alone say.
			let raw = compose::config(&repo).ok();
			for (_, service) in raw.iter().flat_map(compose::services) {
				if let Some(binary) = compose::labels(service).get(compose::LABEL) {
					set.entry(binary.clone()).or_default().extend(compose::own_environment(service).into_keys());
				}
			}
			let has = |map: &IndexMap<String, Vec<String>>, reader: &str, name: &str| map.get(reader).is_some_and(|names| names.iter().any(|known| known == name));
			let stated = |reader: &str, name: &str| {
				if has(&set, reader, name) {
					preflight::Stated::Set
				} else if has(&unset, reader, name) {
					preflight::Stated::Unset
				} else {
					preflight::Stated::Absent
				}
			};
			print!(
				"{}",
				preflight::render_list(&schemas, &compose::read(&repo)?, &listed_release(&repo, &role, raw.as_ref()), &stated)
			);
			Ok(ExitCode::SUCCESS)
		}
		Command::Check { base_classes } => check(&repo, &schemas, base_classes.as_deref()),
		Command::Nix { check } => nix(&repo, &schemas, check),
		Command::Prune { role, app, page, names } => {
			let Some(schema) = schemas.iter().find(|schema| schema.binary == app) else {
				bail!("infra/env/ has no {app}.json");
			};
			prune::prune(&repo, schema, &role, &names, page, &sops_program)?;
			Ok(ExitCode::SUCCESS)
		}
		Command::Import { role, containers, dry_run } => {
			import::run(&repo, &schemas, &role, &containers, dry_run, &sops_program)?;
			Ok(ExitCode::SUCCESS)
		}
		Command::Deploy { .. } | Command::Relay { .. } => unreachable!("handled above, before the schemas are read"),
	}
}

/// `envctl deploy`: one pass, or with `on_demand` the marker's.
fn run_deploy(repo: PathBuf, shell: &IndexMap<String, String>, command: Command) -> Result<ExitCode> {
	let Command::Deploy {
		no_pull,
		ready_timeout,
		state_dir,
		role,
		on_demand,
		as_user,
		runtime_dir,
	} = command
	else {
		bail!("not a deploy");
	};
	let options = deploy::Options {
		pull: !no_pull,
		ready_timeout,
		poll: deploy::POLL_SECONDS,
	};
	if options.ready_timeout <= 0.0 || !options.ready_timeout.is_finite() {
		bail!("--ready-timeout must be positive");
	}
	let as_user_name = as_user.clone();
	let as_user = match as_user.as_deref() {
		Some(user) => deploy::runuser_prefix(user, runtime_dir.as_deref())?,
		None => Vec::new(),
	};
	// The owner's own state directory, whoever runs the pass: the on-demand
	// unit (root, --as-user) and `make home-deploy` (the owner) keep one
	// record of the release applied.
	let home = match &as_user_name {
		Some(user) => Some(deploy::home_of(user)?),
		None => shell.get("HOME").cloned(),
	};
	// One rule for both, so they share one record and one lock: the
	// owner's home, never a $XDG_STATE_HOME only one of them sees.
	let state_dir = state_dir.unwrap_or_else(|| deploy::default_state_dir(None, home.as_deref()));
	// Absolute, as the tree it keeps is: its own `up` runs in that tree.
	let state_dir = std::path::absolute(&state_dir).context("reading the current directory")?;
	let mut host = deploy::RealHost::new(repo, &state_dir, &role, as_user_name, as_user)?;
	let _held = match host.lock(on_demand.is_some()) {
		Ok(file) => file,
		Err(err) => {
			println!("deploy: {err:#}");
			return Ok(ExitCode::from(deploy::EXIT_NOT_DEPLOYED));
		}
	};
	let clock = deploy::Monotonic::new();
	let mut say = |line: &str| println!("{line}");
	let mut demand = on_demand.map(deploy::RealDemand::new);
	let pass = if let Some(demand) = &mut demand {
		let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
			deploy::on_demand(&mut host, demand, &options, &deploy::wall_now, &clock, &mut say)
		}));
		match ran {
			Ok(Ok(pass)) => pass,
			failed => {
				// Never leave the marker behind a crash: the path unit would
				// start this again at once. The failure is recorded for the
				// alert, and the reason goes to the journal.
				deploy::record_crash(demand, deploy::wall_now());
				if let Ok(Err(err)) = failed {
					eprintln!("envctl deploy: {err:#}");
				}
				deploy::Pass {
					code: deploy::EXIT_NOT_DEPLOYED,
					..deploy::Pass::default()
				}
			}
		}
	} else {
		deploy::deploy_pass(&mut host, &options, &clock, &mut say)
	};
	// What a pass that applied (or tried to) did goes to the mailbox, by the
	// relay's next tick: never from here, so the deploy never waits on it.
	if let Some(applied) = &pass.applied {
		// Counted where there is a record to count it in (#1326): the
		// on-demand pass's; `make home-deploy` knows none, and says it to the
		// owner running it.
		let mut count = |what: &str| match &mut demand {
			Some(demand) => relay::count_in(demand, what),
			None => println!("deploy: one {what}, not counted: this pass has no deploy record"),
		};
		relay::record(&host, applied.code, applied.skipped, pass.tried.clone(), deploy::whole(deploy::wall_now()), &mut count);
	}
	Ok(ExitCode::from(pass.code))
}

/// `envctl relay`: one tick, under the deploy's lock.
fn run_relay(repo: PathBuf, shell: &IndexMap<String, String>, command: Command) -> Result<ExitCode> {
	let Command::Relay {
		deploy_dir,
		state_dir,
		role,
		as_user,
		runtime_dir,
	} = command
	else {
		bail!("not a relay");
	};
	let mut demand = deploy::RealDemand::new(deploy_dir);
	// Whatever stops a tick before it starts is counted, never only printed:
	// a relay that cannot start is one DeployRelayFailing must see.
	let set_up = (|| -> Result<(deploy::RealHost, Vec<String>)> {
		let as_user_name = as_user.clone();
		let as_user = match as_user.as_deref() {
			Some(user) => deploy::runuser_prefix(user, runtime_dir.as_deref())?,
			None => Vec::new(),
		};
		let home = match &as_user_name {
			Some(user) => Some(deploy::home_of(user)?),
			None => shell.get("HOME").cloned(),
		};
		let state_dir = relay::state_dir_of(state_dir, home.as_deref())?;
		let sops = relay::sops_as(&as_user, shell);
		Ok((deploy::RealHost::new(repo, &state_dir, &role, as_user_name, as_user)?, sops))
	})();
	let (mut host, sops) = match set_up {
		Ok(set_up) => set_up,
		Err(err) => {
			relay::count_early(&mut demand, &format!("the tick could not start: {err:#}"));
			return Ok(ExitCode::from(relay::EXIT_FAILED));
		}
	};
	// Never beside a deploy: one running is a reason to wait, not to fail.
	// Any other failure to lock is counted.
	let _held = match host.try_lock() {
		Ok(Some(file)) => file,
		Ok(None) => {
			println!("relay: a deploy is running; the next tick tries again");
			return Ok(ExitCode::SUCCESS);
		}
		Err(err) => {
			relay::count_early(&mut demand, &format!("the deploy's lock could not be taken: {err:#}"));
			return Ok(ExitCode::from(relay::EXIT_FAILED));
		}
	};
	let mut side = relay::RealSide::new(&mut host, &mut demand, sops, role, deploy::wall_now());
	let code = relay::tick(&mut side, &mut |line| println!("{line}"));
	Ok(ExitCode::from(code))
}

/// Conformance without a key (ENV3, #616): every problem in the deployment
/// files, compose's wiring, the binaries' schemas and the tracked files, by
/// name. Nothing is decrypted, and no value is read.
fn check(repo: &Path, schemas: &[Schema], base_classes: Option<&Path>) -> Result<ExitCode> {
	let raw = compose::config(repo).context("docker compose config failed, so no service was checked")?;
	let mut roles = Vec::new();
	let mut problems = Vec::new();
	let mut entries: Vec<PathBuf> = std::fs::read_dir(repo.join(sops::DEPLOY))
		.into_iter()
		.flatten()
		.filter_map(|entry| Some(entry.ok()?.path()))
		.collect();
	entries.sort();
	for dir in entries {
		let shown = dir.strip_prefix(repo).unwrap_or(&dir).display().to_string();
		let Some(role) = dir.file_name().and_then(|name| name.to_str()).filter(|_| dir.is_dir()).map(str::to_owned) else {
			problems.push(format!("{shown} is not a role directory; deploy/ holds only deploy/<role>/<app>{}", sops::SUFFIX));
			continue;
		};
		let mut files = Vec::new();
		let mut release_text = None;
		let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
			.with_context(|| format!("reading {shown}"))?
			.filter_map(|entry| Some(entry.ok()?.path()))
			.collect();
		paths.sort();
		for path in paths {
			let shown = path.strip_prefix(repo).unwrap_or(&path).display().to_string();
			let app = path.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_suffix(sops::SUFFIX));
			match app {
				// The release, the one plain file: image references are not
				// secret (#788).
				None if path.is_file() && path.file_name().is_some_and(|name| name == release::FILE) => {
					release_text = Some(std::fs::read_to_string(&path).with_context(|| format!("reading {shown}"))?);
				}
				Some(app) if path.is_file() => {
					let text = std::fs::read_to_string(&path).with_context(|| format!("reading {shown}"))?;
					files.push((app.to_owned(), text));
				}
				_ => problems.push(format!(
					"{shown} is not a <app>{} file; deploy/ holds only encrypted ones and the role's {}",
					sops::SUFFIX,
					release::FILE
				)),
			}
		}
		let compose_file = files.iter().find(|(app, _)| app == sops::COMPOSE).map(|(_, text)| text.as_str());
		problems.extend(release::role_problems(&role, &raw, release_text.as_deref(), compose_file));
		roles.push(conform::Role { name: role, files });
	}
	problems.extend(release::line_problems(&raw));
	let compose_variables = compose::read(repo)?;
	let images = release::set_by_release(&raw);
	problems.extend(conform::problems(schemas, &compose_variables, &raw, &roles));
	let base = base_classes
		.map(|path| {
			std::fs::read_to_string(path)
				.with_context(|| format!("reading {}", path.display()))
				.and_then(|text| classes::Exceptions::parse(&text))
		})
		.transpose()?;
	problems.extend(classes::problems(schemas, &compose_variables, &images, &classes::Exceptions::load(repo)?, base.as_ref()));
	let tracked = Process::new("git").args(["ls-files", "-z"]).current_dir(repo).output().context("running git ls-files")?;
	if !tracked.status.success() {
		bail!("git ls-files failed: {}", String::from_utf8_lossy(&tracked.stderr).trim());
	}
	let listed = String::from_utf8_lossy(&tracked.stdout);
	let tracked_paths: Vec<&str> = listed.split('\0').filter(|path| !path.is_empty()).collect();
	problems.extend(mounts::problems(&raw, &tracked_paths));
	for path in tracked_paths.iter().copied().filter(|path| conform::plain_env_file(path)) {
		problems.push(format!(
			"{path} is tracked and is a plain-text env file; every value is encrypted (deploy/<role>/<app>{})",
			sops::SUFFIX
		));
	}
	let metadata = Process::new("cargo")
		.args(["metadata", "--format-version", "1", "--no-deps", "--offline"])
		.current_dir(repo)
		.output()
		.context("running cargo metadata")?;
	if !metadata.status.success() {
		bail!("cargo metadata failed: {}", String::from_utf8_lossy(&metadata.stderr).trim());
	}
	let metadata: Value = serde_json::from_slice(&metadata.stdout).context("cargo metadata printed no JSON")?;
	for binary in conform::configured_binaries(&metadata) {
		if !schemas.iter().any(|schema| schema.binary == binary) {
			problems.push(format!(
				"{binary} reads its environment through app-config and has no infra/env/{binary}.json; check its schema in (app_config::schema::assert_checked_in)"
			));
		}
	}
	for problem in &problems {
		println!("{problem}");
	}
	if problems.is_empty() {
		println!("every deployment file is sops-encrypted and names only what its binary or compose reads; each labelled service reads only its own file; every configured binary has its schema; no plain-text env file is tracked; every variable is a deployment constant or on its way out.");
	} else {
		println!("{} problem(s), named by variable and file only (ENV3, #616).", problems.len());
	}
	Ok(exit(!problems.is_empty()))
}

/// `nix/modules/generated/*.nix` from the schemas, or with `check` whether
/// each is what they generate.
fn nix(repo: &Path, schemas: &[Schema], check: bool) -> Result<ExitCode> {
	let out = repo.join("nix/modules/generated");
	let mut stale = Vec::new();
	for schema in schemas {
		let path = out.join(nix::file_name(&schema.binary));
		let rendered = nix::render(schema);
		if check {
			if std::fs::read_to_string(&path).ok().as_deref() != Some(rendered.as_str()) {
				stale.push(path.strip_prefix(repo).unwrap_or(&path).display().to_string());
			}
		} else {
			std::fs::create_dir_all(&out)?;
			std::fs::write(&path, rendered).with_context(|| format!("writing {}", path.display()))?;
		}
	}
	if !stale.is_empty() {
		println!("not what infra/env/*.json generate: {}. Run `make env-schema` and commit what it writes.", stale.join(", "));
		return Ok(ExitCode::FAILURE);
	}
	if check {
		println!("nix/modules/generated matches infra/env.");
	}
	Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `envctl up` brings up every service or the migrate step alone, as the
	/// deploy's first step does (C1626), and nothing else.
	#[test]
	fn up_takes_every_service_or_the_migrate_step_alone() {
		assert_eq!(up_args(&[]).unwrap(), ["up", "-d", "--remove-orphans"]);
		assert_eq!(up_args(&[deploy::MIGRATE.to_owned()]).unwrap(), ["up", "-d", deploy::MIGRATE]);
		for other in [&["file-host"][..], &["--build"], &[deploy::MIGRATE, "file-host"]] {
			let other: Vec<String> = other.iter().map(|word| (*word).to_owned()).collect();
			assert!(up_args(&other).is_err(), "{other:?}");
		}
		let cli = Cli::try_parse_from(["envctl", "up", "--role", "home", deploy::MIGRATE]).unwrap();
		assert!(matches!(cli.command, Command::Up { services, .. } if services == [deploy::MIGRATE]));
	}
}
