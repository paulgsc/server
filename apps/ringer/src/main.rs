//! `ringer`: one tick (`ringer::tick`), run by `home-ringer.service`.

use ringer::config::{Config, RULES};
use ringer::fire::Curl;
use ringer::record::Outcome;
use ringer::{tick, Ticked};
use std::process::ExitCode;
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
	let config: Config = app_config::schema::parse(&RULES);
	match EnvFilter::try_new(&config.log.rust_log) {
		Ok(filter) => tracing_subscriber::fmt().with_env_filter(filter).with_target(false).init(),
		Err(err) => {
			// RUST_LOG's parser refused it at start (`app_config::LogArgs`).
			tracing_subscriber::fmt().init();
			tracing::error!(error = %err, "RUST_LOG does not parse");
			return ExitCode::FAILURE;
		}
	}
	let now = chrono::Utc::now();
	let usable = match (&config.routine_fire_url, &config.routine_fire_token, config.token_problem()) {
		(Some(url), Some(token), None) => Some((url.clone(), token.clone())),
		(None, _, _) => {
			tracing::error!("ROUTINE_FIRE_URL is not set: the owner sets it in deploy/<role>/ringer.sops.env");
			None
		}
		(_, _, problem) => {
			tracing::error!(problem, "the ringer's token is not usable");
			None
		}
	};
	let Some((url, token)) = usable else {
		// Enabled and unusable: still a tick, so file_host's RoutineAskUnfired
		// hears this ringer fire nothing, rather than taking it for one never
		// enabled.
		if let Err(why) = ringer::record::mark_alive(&ringer::record::folder(&config.routine_dir), now) {
			tracing::error!(%why, "the ringer's tick can't be kept");
		}
		return ExitCode::FAILURE;
	};
	let mut curl = Curl { url, token, proto: "=https" };
	match tick(&config.routine_dir, now, &mut curl) {
		Ticked::Quiet => ExitCode::SUCCESS,
		Ticked::Fired(Outcome::Fired) => {
			tracing::info!("fired the on-call routine");
			ExitCode::SUCCESS
		}
		Ticked::Fired(outcome) => {
			tracing::warn!(?outcome, "the on-call routine did not start");
			ExitCode::FAILURE
		}
		Ticked::Broken(why) => {
			tracing::error!(%why, "the ringer fired nothing");
			ExitCode::FAILURE
		}
	}
}
