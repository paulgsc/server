//! Home hands each conversation essay to the render worker (PDG2 d2,
//! paulgsc/some-ui#3599, folding in HOST13 #3555).
//!
//! A member of the cards essays' family (session record → poller → render
//! job → feed), never one show's: every conversation essay goes this way,
//! whichever feed its topic names (`step::Feed`). Unlike `cards_essays` it
//! reads no repository: the record is home's own (`conversation_event`), so
//! the worker reads it each [`TICK`] and gives each step once
//! ([`pass`]'s module doc has the rest):
//!
//! 1. **The podcast** (HOST13's seam): each newest version not yet measured
//!    is given for its audio alone, the owner's takes it plays beside it. The
//!    render worker's `conversation` job (`infra/render/render-calls.sh`)
//!    lays the owner's conditioned spans and the agent's lines end to end in
//!    `podcast.wav`, with `podcast.timed.json` (who speaks when, which Studio
//!    fetches) and each turn's audio and words. Home reads the file's length
//!    and writes it back as the record's `heard`, which the owner's green
//!    light needs. It stops before pictures.
//! 2. **The video:** once the owner green-lights the version, it is given
//!    again for both cuts (`portrait.mp4`, `landscape.mp4`), cut from the
//!    podcast's turns by some-ui's splice.
//!
//! Each step given is a row of `conversation_render`, append-only: given
//! once.
//!
//! **The agent's line voice is a closed choice** ([`Voice`]), the job's, and
//! [`VOICE`] is home's policy, never the environment's: Kokoro, until
//! Chatterbox-Turbo (the owner's choice for Tin Bird, unmeasured on home's
//! N150) has its recipe pinned and a speaker on home (paulgsc/some-ui#3661).
//! A step given in a voice home runs no speaker for fails in the worker by
//! name and is never said by another.
//!
//! **One job, in this process** (docs/home-compute.md; #1280): the render is
//! the worker's own step, in its own container under the lane. The pass is
//! here, beside `cards_essays`, because it writes a subject's rows, which
//! needs `auth::DeletionLock` (docs/identity.md invariant 9, #1280's tie 1):
//! the coordinator's call of 2026-12-06. It leaves with `cards_essays` once
//! the owner rules on that tie (#1342).
//!
//! **What it says.** Each pass's start and whether its steps failed, and
//! each minute how many of the worker's attempts failed: the
//! `ConversationRender*` alerts in `infra/prometheus/rules/home.yml`.
//!
//! Cost: each minute, one read over the logs' version and green-light
//! events (`conversation_event_by_event`), each checked against its log's
//! later versions and measures, so it grows with the versions ever written,
//! a few a conversation; a listing of its four folders; per conversation
//! waiting on its podcast, a replay of its log and one `stat`.

pub mod pass;

use crate::AppState;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::{error, info, warn};

/// How often the worker looks: a version is written by the agent, and the
/// owner waits on its podcast.
pub const TICK: Duration = Duration::from_secs(60);

/// Where each step home gives is written for the render worker.
///
/// On the host, `${STORAGE}/conversation-renders`, mounted read-only into
/// the worker as `/conversation-renders` (`infra/compose/call-render.yml`).
pub const INPUTS_FOLDER: &str = "/app/dbs/conversation-renders";

/// Where the worker keeps each step it made, as this server sees it.
pub const RENDERS_FOLDER: &str = "/app/dbs/renders/conversation-essay";

/// Where the worker says how its passes went, as this server sees it.
pub const STATUS_FOLDER: &str = "/app/dbs/renders/conversation-essay-worker";

/// Where the worker keeps a waiting step's work between attempts.
pub const WORK_FOLDER: &str = "/app/dbs/renders/conversation-essay-work";

/// The voice the agent's lines are said in: a closed choice, the job's
/// (some-ui's line voice; render-calls.sh's `CONVERSATION_VOICES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
	Kokoro,
	ChatterboxTurbo,
}

impl Voice {
	/// Every member.
	pub const ALL: [Self; 2] = [Self::Kokoro, Self::ChatterboxTurbo];

	/// Its name in `conversation_render.voice` and to the worker.
	#[must_use]
	pub const fn name(self) -> &'static str {
		match self {
			Self::Kokoro => "kokoro",
			Self::ChatterboxTurbo => "chatterbox-turbo",
		}
	}
}

/// The voice home gives a step in: policy, moved with the story. Kokoro
/// works first; Chatterbox-Turbo once paulgsc/some-ui#3661 pins its recipe
/// and home runs its speaker.
pub const VOICE: Voice = Voice::Kokoro;

/// Start the worker.
///
/// Its folders are made first, before the server answers its health check,
/// by this server's uid, which the render worker runs as too.
pub fn start(state: &AppState) {
	for folder in [INPUTS_FOLDER, RENDERS_FOLDER, STATUS_FOLDER, WORK_FOLDER] {
		if std::fs::create_dir_all(folder).is_err() {
			error!(error = "render folder", "conversation renders worker cannot make its folders");
		}
	}
	let cancel = state.core.cancel_token.clone();
	let db = state.core.shared_db.clone();
	let deletion = state.auth.deletion_lock();
	let folders = pass::Folders {
		inputs: PathBuf::from(INPUTS_FOLDER),
		renders: PathBuf::from(RENDERS_FOLDER),
		work: PathBuf::from(WORK_FOLDER),
		status: PathBuf::from(STATUS_FOLDER),
	};
	tokio::spawn(async move {
		info!(tick_secs = TICK.as_secs(), "conversation renders worker started");
		crate::metrics::conversation_renders::record_started();
		let mut ticker = tokio::time::interval(TICK);
		ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
		loop {
			tokio::select! {
				() = cancel.cancelled() => {
					info!("conversation renders worker cancelled");
					return;
				}
				_ = ticker.tick() => {
					observe(Path::new(STATUS_FOLDER), Path::new(INPUTS_FOLDER)).await;
					crate::metrics::conversation_renders::record_pass_started();
					let result = pass::run_once(&db, &folders, &deletion, VOICE, chrono::Utc::now()).await;
					crate::metrics::conversation_renders::record_pass(&result);
					log_pass(&result);
				}
			}
		}
	});
}

/// How many of the worker's steps still given failed their last attempt.
///
/// Each `<key>.failed.log` in its status folder, as every job keeps one,
/// removed once the step is made, of a step still given (its input in
/// `inputs`): a
/// log whose step is no longer given is the pass's tidy's to remove, and
/// never a failure that waits on anyone.
///
/// # Errors
/// The folder does not read.
pub async fn failed(status: &Path, inputs: &Path) -> std::io::Result<usize> {
	let mut entries = match tokio::fs::read_dir(status).await {
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
		read => read?,
	};
	let mut failed = 0;
	while let Some(entry) = entries.next_entry().await? {
		let name = entry.file_name().to_string_lossy().into_owned();
		let Some(key) = name.strip_suffix(".failed.log") else {
			continue;
		};
		if tokio::fs::try_exists(inputs.join([key, ".json"].concat())).await? {
			failed += 1;
		}
	}
	Ok(failed)
}

/// What the render worker made of the steps given, as metrics; a folder that
/// does not read makes them unknown (`NaN`) and is held open.
async fn observe(status: &Path, inputs: &Path) {
	match failed(status, inputs).await {
		Ok(failed) => {
			crate::metrics::conversation_renders::record_failed(failed);
			crate::failure::open(crate::failure::Step::ConversationRendersObserve, 0);
		}
		Err(_unreadable) => {
			warn!(error = "drive", "conversation render observation failed");
			crate::metrics::conversation_renders::record_failed_unknown();
			crate::failure::open(crate::failure::Step::ConversationRendersObserve, 1);
		}
	}
}

/// The pass's one log line, when it did something or something went wrong.
/// It counts; it never names a conversation.
fn log_pass(result: &Result<pass::Pass, sqlx::Error>) {
	match result {
		Ok(done) if *done == pass::Pass::default() => {}
		Ok(done) if done.failed == 0 => info!(
			given = done.given,
			heard = done.heard,
			withdrawn = done.withdrawn,
			waiting = done.waiting,
			tidied = done.tidied,
			"conversation renders pass"
		),
		Ok(done) => warn!(
			given = done.given,
			heard = done.heard,
			withdrawn = done.withdrawn,
			waiting = done.waiting,
			tidied = done.tidied,
			failed = done.failed,
			"conversation renders pass"
		),
		Err(_) => error!(error = "storage", "conversation renders pass failed"),
	}
}
