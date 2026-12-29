//! DemoMed command entry point; credentials remain server-side.
use clap::{Parser, Subcommand};
use demomed_assessment::{
	fixture::{Fault, MockApi},
	scoring::AlertLists,
	upstream::{Source, Upstream, BASE},
};
use std::{
	error::Error,
	fs::File,
	io::{self, BufReader},
	path::PathBuf,
	time::Duration,
};

#[derive(Parser)]
#[command(about = "DemoMed risk scoring (assessment only)")]
struct Config {
	#[arg(long, env = "DEMOMED_API_KEY", hide = true, hide_env_values = true)]
	api_key: Option<String>,
	#[command(subcommand)]
	command: Command,
}

#[derive(Subcommand)]
enum Command {
	/// Run fully local mock HTTP integration, output complete report.
	Fixture,
	/// Read all vendor pages, then print the exact three alert lists.
	Analyze,
	/// Full report, including patient score explanations and ingestion counts.
	Report,
	/// Submit an explicitly reviewed JSON payload once. Consumes an attempt.
	Submit {
		#[arg(long)]
		input: PathBuf,
		#[arg(long, required = true)]
		confirm_submit: bool,
	},
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
	let config = Config::parse();
	if matches!(config.command, Command::Fixture) {
		let mock = MockApi::start(Fault::Recover).await?;
		let upstream = Upstream::new(&mock.base, "fixture-only", Source::Fixture, Duration::ZERO, 5)?;
		serde_json::to_writer_pretty(io::stdout().lock(), &upstream.analyze().await?)?;
		return Ok(());
	}
	let key = config.api_key.as_deref().ok_or("Set DEMOMED_API_KEY in the process environment")?;
	let upstream = Upstream::new(BASE, key, Source::Assessment, Duration::from_millis(250), 20)?;
	match config.command {
		Command::Analyze => serde_json::to_writer_pretty(io::stdout().lock(), &upstream.analyze().await?.alerts)?,
		Command::Report => serde_json::to_writer_pretty(io::stdout().lock(), &upstream.analyze().await?)?,
		Command::Submit { input, confirm_submit } => {
			if !confirm_submit {
				return Err("Explicit --confirm-submit is required".into());
			}
			let payload: AlertLists = serde_json::from_reader(BufReader::new(File::open(input)?))?;
			serde_json::to_writer_pretty(io::stdout().lock(), &upstream.submit(&payload).await?)?;
		}
		Command::Fixture => return Err("Unsupported execution mode".into()),
	}
	Ok(())
}
