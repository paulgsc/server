//! Everything the ringer reads from its environment (server#1584).
//!
//! Both variables are in the ringer's own `deploy/<role>/ringer.sops.env`,
//! never in `file_host`'s: the token reaches only this process, by its
//! environment (`envctl run --app ringer`), never a command line.

use app_config::schema::{Class, Classed, Rules};
use app_config::LogArgs;
use clap::Parser;
use std::path::PathBuf;

/// The ringer's rules: the class of each variable it declares.
pub const RULES: Rules = Rules {
	required_when: &[],
	bounds: &[],
	classes: &[
		Classed {
			variable: "ROUTINE_FIRE_URL",
			class: Class::Deployment,
			why: "The address of this deployment's on-call routine: its trigger id, set once when the owner makes the routine.",
		},
		Classed {
			variable: "ROUTINE_FIRE_TOKEN",
			class: Class::Deployment,
			why: "A secret.",
		},
	],
};

/// The ringer's whole configuration.
#[derive(Debug, Parser)]
#[command(author, version, about, long_about = None)]
pub struct Config {
	/// The on-call routine's fire URL, as its API trigger shows it:
	/// `https://api.anthropic.com/v1/claude_code/routines/<trigger id>/fire`.
	/// Unset, the ringer ticks and fires nothing, failing each tick.
	// Optional, as the token is: an enabled ringer that lacks either still
	// keeps its tick, so RoutineAskUnfired hears it fire nothing.
	#[arg(long, env = "ROUTINE_FIRE_URL", value_parser = parse_fire_url, help_heading = "Routine")]
	pub routine_fire_url: Option<String>,

	/// The routine's API token. Never logged, and sent to curl on its
	/// standard input, never on a command line. Unset, the ringer ticks and
	/// fires nothing, failing each tick.
	// Read as it is: clap would echo a value its parser refuses, so
	// `Config::token_problem` checks it after, never naming it.
	#[arg(long, env = "ROUTINE_FIRE_TOKEN", hide_env_values = true, help_heading = "Routine")]
	pub routine_fire_token: Option<String>,

	/// `${STORAGE}/routine`: the marker `file_host` writes (`ring`) and the
	/// ringer's own state (`ringer/`). A flag of the unit, not a variable.
	#[arg(long)]
	pub routine_dir: PathBuf,

	#[command(flatten)]
	pub log: LogArgs,
}

/// A fire URL: `https://` and nothing a curl config line could break on.
fn parse_fire_url(value: &str) -> Result<String, String> {
	if !value.starts_with("https://") || !value.ends_with("/fire") {
		return Err(String::from("must be the routine's fire URL: https://…/fire"));
	}
	if value.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '\\') {
		return Err(String::from("must be one URL, with no spaces, quotes or backslashes"));
	}
	Ok(value.to_owned())
}

impl Config {
	/// What is wrong with the token, never the token: unset, empty, or more
	/// than one word of printable characters.
	#[must_use]
	pub fn token_problem(&self) -> Option<&'static str> {
		let Some(token) = &self.routine_fire_token else {
			return Some("ROUTINE_FIRE_TOKEN is not set: the owner sets it in deploy/<role>/ringer.sops.env");
		};
		(token.is_empty() || token.chars().any(|c| c.is_whitespace() || c.is_control())).then_some("ROUTINE_FIRE_TOKEN must be the routine's token: one word, no spaces")
	}
}

#[cfg(test)]
mod tests {
	use super::{Config, RULES};
	use clap::CommandFactory;

	#[test]
	fn config_definition_is_valid() {
		Config::command().debug_assert();
	}

	/// ENV1 (README.md, "Configuration"); see `app_config::env1`.
	#[test]
	fn every_variable_that_does_not_parse_is_refused_by_name() {
		app_config::env1::assert_every_variable_is_refused_by_name::<Config>(
			"ringer",
			&[
				("ROUTINE_FIRE_URL", "http://api.anthropic.com/v1/claude_code/routines/trig_1/fire"),
				("ROUTINE_FIRE_URL", "https://api.anthropic.com/v1/claude_code/routines/trig_1"),
				("RUST_LOG", "info,=[bad"),
			],
			&["ROUTINE_FIRE_TOKEN"],
		);
	}

	/// A refused token is said without its value.
	#[test]
	fn a_bad_token_is_refused_without_its_value() {
		use clap::Parser as _;
		let parse = |token: &str| {
			let args = [
				"ringer",
				"--routine-fire-url",
				"https://api.anthropic.com/v1/claude_code/routines/t/fire",
				"--routine-fire-token",
				token,
				"--routine-dir",
				"/x",
			];
			Config::try_parse_from(args).unwrap()
		};
		assert_eq!(parse("sk-ant-oat01-ok").token_problem(), None);
		for bad in ["Bearer sk-ant-oat01-x", "", "sk\n"] {
			assert!(parse(bad).token_problem().is_some(), "{bad:?} is refused");
		}
		let unset = Config::try_parse_from(["ringer", "--routine-dir", "/x"]).unwrap();
		assert!(unset.routine_fire_url.is_none(), "an enabled ringer with neither set still starts, to keep its tick");
		assert!(unset.token_problem().is_some_and(|problem| problem.contains("not set")));
	}

	/// CFG7 (#503): `infra/env/ringer.json` is this `Config`.
	#[test]
	fn the_checked_in_schema_is_this_config() {
		let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../infra/env/ringer.json");
		app_config::schema::assert_checked_in("ringer", &Config::command(), &RULES, &path);
		app_config::schema::assert_groups_hold_only_their_own(&Config::command());
	}
}
