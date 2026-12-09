//! One pass of the conversation renders worker (PDG2 d2, paulgsc/some-ui#3599,
//! folding in HOST13 #3555): what of each conversation home hands the render
//! worker, and the `heard` it writes back.
//!
//! For each conversation whose newest version home has not measured, or that
//! is green-lit with no video given ([`candidates`], one read over the
//! logs' version and green-light events by `conversation_event_by_event`), the
//! record is replayed through `conversation_repo::step` and:
//!
//! - **its newest version, not yet given:** the job is written for the
//!   worker as `<key>.json` (`{ stage, voice, feed, version, key?, record }`,
//!   some-ui's `ConversationJobSchema`; the key [`worker_key`]'s), the
//!   voice again as `<key>.voice` for the worker's own check, and the
//!   owner's takes
//!   the version plays as `<key>.takes/` (`essay_media`'s, as a spoken
//!   card's: a take not heard yet waits, one home lacks or couldn't hear is
//!   refused), then its `conversation_render` row is kept;
//! - **given, and its `podcast.wav` made:** its length is read from the file
//!   ([`wav_ms`], never estimated) and appended to the record as home's
//!   `heard`, through the record's own step, as `POST …/events` keeps an
//!   event (docs/conversations.md invariant 1);
//! - **green-lit, its video not given:** the record is written again for
//!   the video's stage, and its row kept with the episode's key for the
//!   feed, by the green light's day on home's clock ([`episode_key`]).
//!
//! **Given once.** A row is kept only after its files are written whole,
//! and a step with a row is never given again. Before anything is given,
//! each pass's [`tidy`] takes out files written whose row was not kept (a
//! pass stopped between, or an account deleted), every partial a stopped
//! write left, the copy of a podcast's takes once its `heard` is kept or a
//! newer version supersedes it, the whole input of a superseded podcast not
//! yet made, the worker log of a step no longer given, and a deleted
//! account's renders, work and worker logs: so within a pass no input
//! outlives its row.
//!
//! **Deletion** (docs/identity.md invariant 9): each row and each `heard` is
//! written holding `auth::DeletionLock`, in a statement or transaction that
//! checks the subject's `account` row.
//!
//! Nothing of a record reaches a log line: the pass counts.

use crate::auth::DeletionLock;
use crate::essay_media::{self, Handed, Kind, Sources};
use conversation_repo::step::{self, is_id, Feed, Phase, State};
use serde_json::{json, Value};
use sqlx::{SqliteConnection, SqlitePool};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::Voice;

/// The two steps of a conversation's one job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
	/// The version's audio alone, which home measures as `heard`.
	Podcast,
	/// Both cuts of the green-lit version.
	Video,
}

impl Stage {
	/// Its name in `conversation_render.stage` and in the worker's key.
	#[must_use]
	pub const fn name(self) -> &'static str {
		match self {
			Self::Podcast => "podcast",
			Self::Video => "video",
		}
	}

	fn parse(name: &str) -> Option<Self> {
		[Self::Podcast, Self::Video].into_iter().find(|stage| stage.name() == name)
	}
}

/// The worker's key of a step: `<subject>.<conversation>.v<n>.<stage>`, one
/// plain segment, when each name is an id (render-calls.sh's
/// `CONVERSATION_KEY`).
#[must_use]
pub fn worker_key(subject: &str, conversation: &str, version: u64, stage: Stage) -> Option<String> {
	(is_id(subject) && is_id(conversation) && version >= 1).then(|| [subject, ".", conversation, ".v", &version.to_string(), ".", stage.name()].concat())
}

/// A worker key's parts, when it is one.
fn parse_worker_key(key: &str) -> Option<(&str, &str, u64, Stage)> {
	let mut parts = key.split('.');
	let (subject, conversation, version, stage) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
	if parts.next().is_some() || !is_id(subject) || !is_id(conversation) {
		return None;
	}
	let version = match version.strip_prefix('v').filter(|n| !n.starts_with('0'))?.parse::<u64>() {
		Ok(version) => version,
		Err(_not_a_number) => return None,
	};
	Some((subject, conversation, version, Stage::parse(stage)?))
}

/// A video's episode key: `<conversation>-<YYYY-MM-DD>`, `CARDS_KEY`'s shape,
/// all lower case, so never the legacy Playoff Delta `<season>-<TEAM>-<NN>`.
#[must_use]
pub fn episode_key(conversation: &str, day: chrono::NaiveDate) -> String {
	[conversation, "-", &day.format("%Y-%m-%d").to_string()].concat()
}

/// Where the pass writes and reads.
#[derive(Debug, Clone)]
pub struct Folders {
	/// What it gives the worker (`super::INPUTS_FOLDER`).
	pub inputs: PathBuf,
	/// What the worker made (`super::RENDERS_FOLDER`).
	pub renders: PathBuf,
	/// The worker's work between attempts (`super::WORK_FOLDER`).
	pub work: PathBuf,
	/// The worker's logs (`super::STATUS_FOLDER`).
	pub status: PathBuf,
}

/// What one pass did, by counts.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Pass {
	/// Steps given to the worker.
	pub given: usize,
	/// `heard` events written back.
	pub heard: usize,
	/// Versions given and not made yet, or waiting on a take home has not
	/// heard yet.
	pub waiting: usize,
	/// Steps it could not give or write back, each tried again next pass:
	/// what `failure::Step::ConversationRendersStep` holds open.
	pub failed: usize,
	/// Versions withdrawn this pass, for a take they play that went
	/// ([`withdraw_deleted`]).
	pub withdrawn: usize,
	/// Entries [`tidy`] took off the drive (each input, render, work folder
	/// and log counted once).
	pub tidied: usize,
}

/// What became of one conversation this pass.
enum Outcome {
	Given,
	Withdrawn,
	Heard,
	Waiting,
	Nothing,
	Failed(&'static str),
}

/// One pass, as of `now`.
///
/// # Errors
/// A storage failure listing the candidates; one conversation's failure is
/// counted in [`Pass::failed`] and the others still go on.
pub async fn run_once(db: &SqlitePool, folders: &Folders, deletion: &DeletionLock, voice: Voice, now: chrono::DateTime<chrono::Utc>) -> Result<Pass, sqlx::Error> {
	let stamp = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
	let withdrew = withdraw_deleted(db, deletion, &stamp).await?;
	let tidied = tidy(db, folders).await?;
	let mut done = Pass {
		withdrawn: withdrew.withdrawn,
		tidied: tidied.gone + tidied.takes + tidied.left,
		failed: tidied.failed + withdrew.failed,
		..Pass::default()
	};
	for (subject, conversation) in candidates(db).await? {
		let outcome = match one(db, folders, deletion, voice, &subject, &conversation, &stamp).await {
			Ok(outcome) => outcome,
			Err(err) => {
				tracing::warn!(error = %err, "a conversation's render step failed on storage");
				Outcome::Failed("storage")
			}
		};
		match outcome {
			Outcome::Given => done.given += 1,
			Outcome::Withdrawn => done.withdrawn += 1,
			Outcome::Heard => done.heard += 1,
			Outcome::Waiting => done.waiting += 1,
			Outcome::Nothing => {}
			Outcome::Failed(why) => {
				tracing::warn!(why, "a conversation's render step failed");
				done.failed += 1;
			}
		}
	}
	Ok(done)
}

/// Each conversation that may need a step: its newest version not yet
/// measured, or green-lit with no video given. One indexed read
/// (`conversation_event_by_event`): each version and green light kept,
/// each checked against its log's later versions and measures, so an idle
/// pass grows with the versions ever written, a few a conversation.
async fn candidates(db: &SqlitePool) -> Result<Vec<(String, String)>, sqlx::Error> {
	let rows = sqlx::query!(
		r#"SELECT e.subject_id AS "subject!: String", e.conversation_id AS "conversation!: String"
		FROM conversation_event e
		WHERE e.event = 'version'
		  AND NOT EXISTS (SELECT 1 FROM conversation_event l
		      WHERE l.event = 'version' AND l.subject_id = e.subject_id AND l.conversation_id = e.conversation_id AND l.seq > e.seq)
		  AND NOT EXISTS (SELECT 1 FROM conversation_event h
		      WHERE h.event = 'heard' AND h.subject_id = e.subject_id AND h.conversation_id = e.conversation_id
		        AND json_extract(h.body, '$.version') = json_extract(e.body, '$.version.n'))
		  AND NOT EXISTS (SELECT 1 FROM conversation_render_withdrawal w
		      WHERE w.subject_id = e.subject_id AND w.conversation_id = e.conversation_id AND w.version = json_extract(e.body, '$.version.n'))
		UNION
		SELECT g.subject_id, g.conversation_id
		FROM conversation_event g
		WHERE g.event = 'green-light'
		  AND NOT EXISTS (SELECT 1 FROM conversation_render r
		      WHERE r.subject_id = g.subject_id AND r.conversation_id = g.conversation_id AND r.stage = 'video')
		  AND NOT EXISTS (SELECT 1 FROM conversation_render_withdrawal w
		      WHERE w.subject_id = g.subject_id AND w.conversation_id = g.conversation_id AND w.version = json_extract(g.body, '$.version'))"#
	)
	.fetch_all(db)
	.await?;
	Ok(rows.into_iter().map(|row| (row.subject, row.conversation)).collect())
}

/// What one conversation needs this pass, done.
async fn one(db: &SqlitePool, folders: &Folders, deletion: &DeletionLock, voice: Voice, subject: &str, conversation: &str, stamp: &str) -> Result<Outcome, sqlx::Error> {
	if !(is_id(subject) && is_id(conversation)) {
		return Ok(Outcome::Failed("not-an-id"));
	}
	let mut conn = db.acquire().await?;
	let values = match conversation_repo::values(&mut conn, subject, conversation).await {
		Ok(values) => values,
		Err(conversation_repo::ConversationError::Storage(err)) => return Err(err),
		Err(_) => return Ok(Outcome::Failed("unreadable")),
	};
	let state = match conversation_repo::replay(values.clone()) {
		Ok((_, state)) => state,
		Err(conversation_repo::ConversationError::Storage(err)) => return Err(err),
		Err(_) => return Ok(Outcome::Failed("unreplayable")),
	};
	let Some(version) = state.latest_version() else {
		return Ok(Outcome::Nothing);
	};
	let step = Step {
		subject,
		conversation,
		version,
		feed: state.feed(),
		voice,
	};
	if withdrawn(&mut conn, &step).await? {
		return Ok(Outcome::Nothing);
	}
	// A take this version plays went before it was given: withdrawn as a
	// given one is, so it never waits on a take that will not come back.
	if let Some(note) = deleted_take(&mut conn, subject, &version_takes(&values, version)).await? {
		return Ok(if keep_withdrawal(&mut conn, deletion, &step, &note, stamp).await? {
			Outcome::Withdrawn
		} else {
			Outcome::Nothing
		});
	}
	if state.phase() == Phase::GreenLit {
		if given(&mut conn, &step, Stage::Video).await? {
			return Ok(Outcome::Nothing);
		}
		let day = match green_light_day(&mut conn, subject, conversation).await? {
			Ok(day) => day,
			Err(why) => return Ok(Outcome::Failed(why)),
		};
		return give(&mut conn, folders, deletion, &step, Stage::Video, Some(&episode_key(conversation, day)), &values).await;
	}
	if state.heard_ms(version).is_some() {
		return Ok(Outcome::Nothing);
	}
	if !given(&mut conn, &step, Stage::Podcast).await? {
		return give(&mut conn, folders, deletion, &step, Stage::Podcast, None, &values).await;
	}
	drop(conn);
	hear(db, folders, deletion, &step, &state, stamp).await
}

/// One step's identity.
struct Step<'a> {
	subject: &'a str,
	conversation: &'a str,
	version: u64,
	feed: Feed,
	voice: Voice,
}

impl Step<'_> {
	fn key(&self, stage: Stage) -> Option<String> {
		worker_key(self.subject, self.conversation, self.version, stage)
	}

	fn version(&self) -> Result<i64, sqlx::Error> {
		i64::try_from(self.version).map_err(|err| sqlx::Error::Decode(Box::new(err)))
	}
}

/// Whether `stage` of `step` was given.
async fn given(conn: &mut SqliteConnection, step: &Step<'_>, stage: Stage) -> Result<bool, sqlx::Error> {
	let version = step.version()?;
	let stage = stage.name();
	let found = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM conversation_render WHERE subject_id = ?1 AND conversation_id = ?2 AND version = ?3 AND stage = ?4) AS "found!: bool""#,
		step.subject,
		step.conversation,
		version,
		stage
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(found)
}

/// Whether the record holds home's `heard` for `step`'s version.
async fn heard(conn: &mut SqliteConnection, step: &Step<'_>) -> Result<bool, sqlx::Error> {
	let version = step.version()?;
	let found = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM conversation_event WHERE event = 'heard' AND subject_id = ?1 AND conversation_id = ?2 AND json_extract(body, '$.version') = ?3) AS "found!: bool""#,
		step.subject,
		step.conversation,
		version
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(found)
}

/// Whether a newer version than `step`'s is in the record: the step then
/// never takes `heard` of it.
async fn superseded(conn: &mut SqliteConnection, step: &Step<'_>) -> Result<bool, sqlx::Error> {
	let version = step.version()?;
	let found = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM conversation_event WHERE event = 'version' AND subject_id = ?1 AND conversation_id = ?2 AND json_extract(body, '$.version.n') > ?3) AS "found!: bool""#,
		step.subject,
		step.conversation,
		version
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(found)
}

/// Whether `step`'s version was withdrawn.
async fn withdrawn(conn: &mut SqliteConnection, step: &Step<'_>) -> Result<bool, sqlx::Error> {
	let version = step.version()?;
	let found = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM conversation_render_withdrawal WHERE subject_id = ?1 AND conversation_id = ?2 AND version = ?3) AS "found!: bool""#,
		step.subject,
		step.conversation,
		version
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(found)
}

/// The first of `takes` that `subject` deleted from My data or whose
/// recording was let go: its receipt (`voice_repo::delete::receipt`), the
/// owner's act, kept for good. A receipt that does not read back is still
/// one, as `cards_essays`' is.
async fn deleted_take(conn: &mut SqliteConnection, subject: &str, takes: &[String]) -> Result<Option<String>, sqlx::Error> {
	for take in takes {
		match voice_repo::delete::receipt(conn, subject, take).await {
			Ok(None) => {}
			Err(voice_repo::VoiceError::Storage(err)) => return Err(err),
			Ok(Some(_)) | Err(_) => return Ok(Some(take.clone())),
		}
	}
	Ok(None)
}

/// Keeps `step`'s version's withdrawal for `note`, once, holding the lock in
/// a statement that checks the subject's `account` row (docs/identity.md
/// invariant 9). Whether it was kept now; the files go with [`tidy`].
async fn keep_withdrawal(conn: &mut SqliteConnection, deletion: &DeletionLock, step: &Step<'_>, note: &str, stamp: &str) -> Result<bool, sqlx::Error> {
	let version = step.version()?;
	let _hold = deletion.hold().await;
	let kept = sqlx::query!(
		"INSERT INTO conversation_render_withdrawal (subject_id, conversation_id, version, cause, note_id, withdrawn_at)
		SELECT ?1, ?2, ?3, 'take-deleted', ?4, ?5
		WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)
		  AND NOT EXISTS (SELECT 1 FROM conversation_render_withdrawal WHERE subject_id = ?1 AND conversation_id = ?2 AND version = ?3)",
		step.subject,
		step.conversation,
		version,
		note,
		stamp
	)
	.execute(&mut *conn)
	.await?;
	Ok(kept.rows_affected() == 1)
}

/// What [`withdraw_deleted`] did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Withdrew {
	pub withdrawn: usize,
	/// Conversations whose record did not read, each tried again next pass.
	pub failed: usize,
}

/// Withdraws every given version that plays a take that went.
///
/// Rule (c) of the recording exception (C1980, #1426): every version given
/// to the render worker and not withdrawn whose takes include one the
/// subject deleted from My data, or whose recording was let go, is
/// withdrawn, its receipt kept; [`tidy`] then takes its files, its
/// podcast's and its video's, whether its render has not started, is under
/// way or is done, and it is never given again.
///
/// Cost, each minute: one read of every version ever given and not
/// withdrawn, and per such conversation its record and one indexed read per
/// take its given versions play. It grows with the versions ever given, as
/// `cards_essays`' tidy grows with the essays held and [`candidates`] with
/// the versions written: a few a conversation, all home's own, read on one
/// connection. A version done (measured and its video made) stays in it,
/// since a take it plays may be deleted at any time after.
///
/// # Errors
/// A storage failure.
pub async fn withdraw_deleted(db: &SqlitePool, deletion: &DeletionLock, stamp: &str) -> Result<Withdrew, sqlx::Error> {
	let mut done = Withdrew::default();
	let given = sqlx::query!(
		r#"SELECT DISTINCT r.subject_id AS "subject!: String", r.conversation_id AS "conversation!: String", r.version AS "version!: i64"
		FROM conversation_render r
		WHERE NOT EXISTS (SELECT 1 FROM conversation_render_withdrawal w
		    WHERE w.subject_id = r.subject_id AND w.conversation_id = r.conversation_id AND w.version = r.version)
		ORDER BY r.subject_id, r.conversation_id, r.version"#
	)
	.fetch_all(db)
	.await?;
	// The conversation last read: its record, or `None` when it did not read
	// (counted once, however many of its versions were given).
	let mut read: Option<(String, String, Option<Vec<Value>>)> = None;
	let mut conn = db.acquire().await?;
	for row in given {
		let Ok(version) = u64::try_from(row.version) else {
			done.failed += 1;
			continue;
		};
		if read.as_ref().is_none_or(|(s, c, _)| *s != row.subject || *c != row.conversation) {
			let values = match conversation_repo::values(&mut conn, &row.subject, &row.conversation).await {
				Ok(values) => Some(values),
				Err(conversation_repo::ConversationError::Storage(err)) => return Err(err),
				Err(_unreadable) => {
					done.failed += 1;
					None
				}
			};
			read = Some((row.subject.clone(), row.conversation.clone(), values));
		}
		let Some((_, _, Some(values))) = read.as_ref() else {
			continue;
		};
		let Some(note) = deleted_take(&mut conn, &row.subject, &version_takes(values, version)).await? else {
			continue;
		};
		let step = Step {
			subject: &row.subject,
			conversation: &row.conversation,
			version,
			feed: Feed::CardsEssay,
			voice: Voice::Kokoro,
		};
		if keep_withdrawal(&mut conn, deletion, &step, &note, stamp).await? {
			done.withdrawn += 1;
		}
	}
	Ok(done)
}

/// The green light's day by home's clock: when home kept it, never the
/// writer's `at` (docs/conversations.md invariant 2). Why not, when its
/// time does not read.
async fn green_light_day(conn: &mut SqliteConnection, subject: &str, conversation: &str) -> Result<Result<chrono::NaiveDate, &'static str>, sqlx::Error> {
	let stored = sqlx::query_scalar!(
		r#"SELECT stored_at AS "stored_at!: String" FROM conversation_event WHERE subject_id = ?1 AND conversation_id = ?2 AND event = 'green-light'"#,
		subject,
		conversation
	)
	.fetch_optional(&mut *conn)
	.await?;
	let Some(stored) = stored else {
		return Ok(Err("green-light-missing"));
	};
	Ok(match chrono::DateTime::parse_from_rfc3339(&stored) {
		Ok(at) => Ok(at.with_timezone(&crate::feeds::renders::HOME_ZONE).date_naive()),
		Err(_unreadable) => Err("green-light-unreadable"),
	})
}

/// The owner's takes `version` plays, each once, in the order first played
/// (`ownerTakes`): every turn's `take`.
fn version_takes(values: &[Value], version: u64) -> Vec<String> {
	let mut takes: Vec<String> = Vec::new();
	let turns = values
		.iter()
		.filter(|event| event.get("event").and_then(Value::as_str) == Some("version"))
		.filter_map(|event| event.get("version"))
		.filter(|body| body.get("n").and_then(Value::as_u64) == Some(version))
		.filter_map(|body| body.get("turns").and_then(Value::as_array))
		.flatten();
	for take in turns.filter_map(|turn| turn.get("take").and_then(Value::as_str)) {
		if !takes.iter().any(|kept| kept == take) {
			takes.push(take.to_owned());
		}
	}
	takes
}

/// Writes `stage` of `step` for the worker, whole, then keeps its row.
async fn give(
	conn: &mut SqliteConnection,
	folders: &Folders,
	deletion: &DeletionLock,
	step: &Step<'_>,
	stage: Stage,
	episode: Option<&str>,
	values: &[Value],
) -> Result<Outcome, sqlx::Error> {
	let Some(key) = step.key(stage) else {
		return Ok(Outcome::Failed("not-an-id"));
	};
	// In the cards-essay feed a cut-list essay's key has a video episode's
	// shape (`<slug>-<YYYY-MM-DD>`), and the feed's routes name an episode
	// by key alone: a video is never given a key a cards essay holds. Said
	// and counted each pass until the topic or the day differs (#1343).
	if let (Stage::Video, Some(episode), Feed::CardsEssay) = (stage, episode, step.feed) {
		if cards_essay_repo::holds(conn, episode).await? && !cards_essay_repo::gone(conn).await?.iter().any(|gone| gone == episode) {
			return Ok(Outcome::Failed("key-taken"));
		}
	}
	if stage == Stage::Podcast {
		let takes = version_takes(values, step.version);
		if !takes.is_empty() {
			let sources = Sources {
				subject: Some(step.subject.to_owned()),
				frames: PathBuf::new(),
				snips: None,
				pages: None,
				walks: None,
			};
			let files = match essay_media::hand(conn, &sources, Kind::Takes, &takes).await {
				Ok(Handed::Ready(files)) => files,
				Ok(Handed::Waiting(_)) => return Ok(Outcome::Waiting),
				Ok(Handed::Refused(refusal)) => return Ok(Outcome::Failed(refusal.reason())),
				Err(essay_media::Failed::Storage(err)) => return Err(err),
				Err(essay_media::Failed::Unreadable) => return Ok(Outcome::Failed("take-unreadable")),
			};
			if essay_media::write(&folders.inputs, &key, Kind::Takes, &files).await.is_err() {
				return Ok(Outcome::Failed("drive"));
			}
		}
	}
	// The job's file (some-ui's `ConversationJobSchema`, #3701, C1742): the
	// step, and the record as `GET /conversations/:id` answers it.
	let mut job = json!({
		"stage": stage.name(),
		"voice": step.voice.name(),
		"feed": step.feed.name(),
		"version": step.version,
		"record": { "schema": step::SCHEMA, "id": step.conversation, "events": values },
	});
	if let Some(episode) = episode {
		job["key"] = json!(episode);
	}
	let written = async {
		whole(&folders.inputs, &[key.as_str(), ".voice"].concat(), (String::from(step.voice.name()) + "\n").as_bytes()).await?;
		whole(&folders.inputs, &[key.as_str(), ".json"].concat(), job.to_string().as_bytes()).await
	};
	if written.await.is_err() {
		return Ok(Outcome::Failed("drive"));
	}
	let version = step.version()?;
	let (stage_name, feed, voice) = (stage.name(), step.feed.name(), step.voice.name());
	let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
	let _hold = deletion.hold().await;
	let kept = sqlx::query!(
		"INSERT INTO conversation_render (subject_id, conversation_id, version, stage, key, feed, voice, given_at)
		SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		step.subject,
		step.conversation,
		version,
		stage_name,
		episode,
		feed,
		voice,
		now
	)
	.execute(&mut *conn)
	.await?;
	// An account deleted since: its files go with the next pass's tidy.
	Ok(if kept.rows_affected() == 1 { Outcome::Given } else { Outcome::Nothing })
}

/// Writes `body` as `name` in `folder`, whole: through a `.`-led partial the
/// worker never lists, renamed into place.
async fn whole(folder: &Path, name: &str, body: &[u8]) -> std::io::Result<()> {
	tokio::fs::create_dir_all(folder).await?;
	let partial = folder.join([".", name, ".partial"].concat());
	tokio::fs::write(&partial, body).await?;
	tokio::fs::rename(&partial, folder.join(name)).await
}

/// The newest version's podcast measured, kept as home's `heard` through
/// the record's step; a wait while the worker has not made it.
async fn hear(db: &SqlitePool, folders: &Folders, deletion: &DeletionLock, step: &Step<'_>, state: &State, stamp: &str) -> Result<Outcome, sqlx::Error> {
	let Some(key) = step.key(Stage::Podcast) else {
		return Ok(Outcome::Failed("not-an-id"));
	};
	let made = folders.renders.join(&key);
	let ms = match wav_ms(&made.join("podcast.wav")).await {
		Ok(None) => return Ok(Outcome::Waiting),
		// Only a file that does not read as a WAV is made again; any other
		// error (the drive, a permission) leaves a render that may be good,
		// and is tried again next pass.
		Ok(Some(0)) => return Ok(Outcome::Failed(remake(folders, &key, &made, "it has no length").await)),
		Err(err) if matches!(err.kind(), std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof) => {
			let why = if err.kind() == std::io::ErrorKind::UnexpectedEof {
				"it ends before its data"
			} else {
				"it is not a WAV this reads"
			};
			return Ok(Outcome::Failed(remake(folders, &key, &made, why).await));
		}
		Err(_unread) => return Ok(Outcome::Failed("podcast-unread")),
		Ok(Some(ms)) => ms,
	};
	if state.heard_ms(step.version).is_some() {
		return Ok(Outcome::Nothing);
	}
	let Ok(event) = step::parse(json!({ "event": "heard", "by": "home", "at": stamp, "version": step.version, "ms": ms })) else {
		return Ok(Outcome::Failed("heard-unparsed"));
	};
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let held = sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM account WHERE subject_id = ?1) AS "held!: bool""#, step.subject)
		.fetch_one(&mut *tx)
		.await?;
	if !held {
		return Ok(Outcome::Nothing);
	}
	match conversation_repo::append(&mut tx, step.subject, step.conversation, &event, stamp).await {
		Ok(_) => {
			tx.commit().await?;
			Ok(Outcome::Heard)
		}
		Err(conversation_repo::ConversationError::Storage(err)) => Err(err),
		Err(conversation_repo::ConversationError::Refused { .. }) => Ok(Outcome::Failed("heard-refused")),
		Err(_) => Ok(Outcome::Failed("unreplayable")),
	}
}

/// A made podcast that does not read is made again, never measured: its
/// attempt is recorded as the worker records a failed one
/// (`<status>/<key>.failed.log`, so it is tried again on the worker's own
/// retry clock and `ConversationRenderFailed` says so), then its folder goes,
/// so the worker no longer counts it made and renders it again from the takes
/// [`tidy`] keeps until its `heard` (C1980). Only a file that does not parse
/// is: a read that fails otherwise never removes a render. `why` is the
/// parse's reason, never a path. Why it failed, for the count.
async fn remake(folders: &Folders, key: &str, made: &Path, why: &str) -> &'static str {
	let said = [
		"file_host could not read the podcast.wav this render made (",
		why,
		"): it is rendered again from its takes\n",
	]
	.concat();
	if whole(&folders.status, &[key, ".failed.log"].concat(), said.as_bytes()).await.is_err() {
		return "podcast-unreadable-unrecorded";
	}
	match remove(made).await {
		Ok(()) => "podcast-unreadable",
		Err(_unremoved) => "podcast-unreadable-unremoved",
	}
}

/// How long the WAV at `path` runs, in whole milliseconds, from its header:
/// its `data` chunk's bytes over its `fmt ` chunk's byte rate. `None` when
/// there is no file.
///
/// # Errors
/// An I/O failure, or a file that is not a WAV this reads (no `fmt ` before
/// its `data`, a byte rate of 0).
pub async fn wav_ms(path: &Path) -> std::io::Result<Option<u64>> {
	let invalid = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, String::from(why));
	let mut file = match tokio::fs::File::open(path).await {
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
		opened => opened?,
	};
	let length = file.metadata().await?.len();
	let mut head = [0_u8; 12];
	file.read_exact(&mut head).await?;
	if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
		return Err(invalid("not a RIFF WAVE"));
	}
	let mut byte_rate: Option<u64> = None;
	loop {
		let mut chunk = [0_u8; 8];
		file.read_exact(&mut chunk).await?;
		let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
		let at = file.stream_position().await?;
		match &chunk[0..4] {
			b"fmt " => {
				if size < 16 {
					return Err(invalid("a fmt chunk shorter than its 16 bytes"));
				}
				let mut format = [0_u8; 16];
				file.read_exact(&mut format).await?;
				byte_rate = Some(u64::from(u32::from_le_bytes([format[8], format[9], format[10], format[11]])));
			}
			b"data" => {
				let rate = byte_rate.filter(|rate| *rate > 0).ok_or_else(|| invalid("no byte rate before its data"))?;
				// A streamed WAV's size may be unset (all ones): what the file
				// holds. Any other size past the file's end is a cut-off file,
				// and `heard` is kept once, so it is never measured.
				let remaining = length.saturating_sub(at);
				let bytes = if size == u64::from(u32::MAX) {
					remaining
				} else if size > remaining {
					return Err(invalid("a data chunk past the file's end"));
				} else {
					size
				};
				return Ok(Some(bytes.saturating_mul(1000) / rate));
			}
			_ => {}
		}
		file.seek(std::io::SeekFrom::Start(at + size + (size & 1))).await?;
	}
}

/// What [`tidy`] did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Tidied {
	/// Entries that went, each counted once: an input's (its job file, voice
	/// and takes) with no row, a half a stopped write left, a superseded
	/// podcast's unmade input or a withdrawn version's; a withdrawn version's
	/// render or work; and the worker log of a step whose input is gone (so a
	/// deleted account's logs count here, its input having gone first).
	pub gone: usize,
	/// Copies of takes that went once their podcast was measured (`heard`
	/// kept) or superseded by a newer version.
	pub takes: usize,
	/// A deleted account's renders and work that went (its logs go as
	/// [`Self::gone`], its input first).
	pub left: usize,
	/// Entries it could not read or remove, each tried again next pass.
	pub failed: usize,
}

/// Every name in `folder`; a folder not there is empty, and one that does
/// not read is counted.
async fn names(folder: &Path, done: &mut Tidied) -> Vec<String> {
	let mut names = Vec::new();
	let mut entries = match tokio::fs::read_dir(folder).await {
		Ok(entries) => entries,
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return names,
		Err(_unreadable) => {
			done.failed += 1;
			return names;
		}
	};
	loop {
		match entries.next_entry().await {
			Ok(Some(entry)) => names.push(entry.file_name().to_string_lossy().into_owned()),
			Ok(None) => return names,
			Err(_unreadable) => {
				done.failed += 1;
				return names;
			}
		}
	}
}

/// Removes `path`, a file or a folder; one already gone is no failure.
async fn remove(path: &Path) -> std::io::Result<()> {
	let removed = match tokio::fs::symlink_metadata(path).await {
		Ok(meta) if meta.is_dir() => tokio::fs::remove_dir_all(path).await,
		Ok(_) => tokio::fs::remove_file(path).await,
		Err(err) => Err(err),
	};
	match removed {
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
		other => other,
	}
}

/// The step a worker's entry is of, by its name: `<key>`, `<key>.<what>` or
/// `.<key>.<what>` (a folder, an input, a log, a partial).
fn step_of(name: &str) -> Option<(&str, &str, u64, Stage)> {
	let name = name.strip_prefix('.').map_or(name, |stripped| stripped);
	let mut ends = name.match_indices('.').map(|(at, _)| at).chain([name.len()]);
	// A key is four dot-separated parts: the fourth part's end.
	let end = ends.nth(3)?;
	parse_worker_key(&name[..end])
}

/// What no longer needs to be on the drive, before anything is given:
///
/// - an input whose step has no row (a pass stopped before keeping it, or
///   its account deleted since), and every `.`-led partial a stopped write
///   left, which may hold the record's words;
/// - the copy of the owner's takes a podcast was given, once its `heard` is
///   kept (a podcast that does not read is made again from them) or a newer
///   version supersedes it (it is never measured then): after that they are
///   only in the podcast, if made, and in `voice_note_audio`;
/// - a superseded podcast's whole input while it is not made, so it is never
///   rendered, and the worker log of any step whose input is gone;
/// - a deleted account's renders, work and worker logs.
///
/// # Errors
/// A storage failure.
pub async fn tidy(db: &SqlitePool, folders: &Folders) -> Result<Tidied, sqlx::Error> {
	let mut done = Tidied::default();
	let mut conn = db.acquire().await?;
	for name in names(&folders.inputs, &mut done).await {
		let path = folders.inputs.join(&name);
		let partial = name.starts_with('.') && name.ends_with(".partial");
		let Some((subject, conversation, version, stage)) = step_of(&name) else {
			continue;
		};
		let step = Step {
			subject,
			conversation,
			version,
			feed: Feed::CardsEssay,
			voice: Voice::Kokoro,
		};
		let kept = !partial && given(&mut conn, &step, stage).await? && !withdrawn(&mut conn, &step).await?;
		if !kept {
			match remove(&path).await {
				Ok(()) => done.gone += 1,
				Err(_unremoved) => done.failed += 1,
			}
		} else if stage == Stage::Podcast {
			// A podcast's takes are kept until it is measured, not only made,
			// so one that does not read is made again from them; and until a
			// newer version supersedes it, after which it is never measured
			// (the step takes `heard` of the newest only). A superseded
			// podcast not yet made is never rendered: its input goes whole.
			let superseded = superseded(&mut conn, &step).await?;
			let takes = name.strip_suffix(".takes").is_some();
			let made = || async {
				let key = name.split('.').take(4).collect::<Vec<_>>().join(".");
				tokio::fs::try_exists(folders.renders.join(key).join("podcast.wav")).await
			};
			let goes = if takes {
				superseded || heard(&mut conn, &step).await?
			} else if superseded {
				match made().await {
					Ok(made) => !made,
					Err(_unreadable) => {
						done.failed += 1;
						false
					}
				}
			} else {
				false
			};
			if goes {
				match remove(&path).await {
					Ok(()) if takes => done.takes += 1,
					Ok(()) => done.gone += 1,
					Err(_unremoved) => done.failed += 1,
				}
			}
		}
	}
	tidy_worker_folders(&mut conn, folders, &mut done).await?;
	Ok(done)
}

/// [`tidy`]'s worker folders: a withdrawn version's render and work, the
/// worker log of a step whose input is gone, and a deleted account's renders
/// and work.
async fn tidy_worker_folders(conn: &mut SqliteConnection, folders: &Folders, done: &mut Tidied) -> Result<(), sqlx::Error> {
	// Whether each subject seen still has its account, read once a subject.
	let mut held: Vec<(String, bool)> = Vec::new();
	for folder in [&folders.renders, &folders.work, &folders.status] {
		for name in names(folder, done).await {
			let Some((subject, conversation, version, stage)) = step_of(&name) else {
				continue;
			};
			// A withdrawn version's render and work go, made, under way or
			// not; a render a worker finishes later goes the next minute.
			let step = Step {
				subject,
				conversation,
				version,
				feed: Feed::CardsEssay,
				voice: Voice::Kokoro,
			};
			if folder != &folders.status && withdrawn(conn, &step).await? {
				match remove(&folder.join(&name)).await {
					Ok(()) => done.gone += 1,
					Err(_unremoved) => done.failed += 1,
				}
				continue;
			}
			// A worker log of a step no longer given (its input gone: superseded
			// unmade, or never kept) goes too, or its failure would read as one
			// for good: the worker clears a log only once the step is made.
			if folder == &folders.status {
				let input = worker_key(subject, conversation, version, stage).map(|key| folders.inputs.join(key + ".json"));
				let given = match input {
					Some(input) => tokio::fs::try_exists(&input).await,
					None => Ok(false),
				};
				match given {
					Ok(true) => {}
					Ok(false) => {
						match remove(&folder.join(&name)).await {
							Ok(()) => done.gone += 1,
							Err(_unremoved) => done.failed += 1,
						}
						continue;
					}
					Err(_unreadable) => {
						done.failed += 1;
						continue;
					}
				}
			}
			let account = if let Some((_, account)) = held.iter().find(|(seen, _)| seen == subject) {
				*account
			} else {
				let account = sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM account WHERE subject_id = ?1) AS "held!: bool""#, subject)
					.fetch_one(&mut *conn)
					.await?;
				held.push((subject.to_owned(), account));
				account
			};
			if !account {
				match remove(&folder.join(&name)).await {
					Ok(()) => done.left += 1,
					Err(_unremoved) => done.failed += 1,
				}
			}
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests;
