use super::{episode_key, parse_worker_key, run_once, tidy, wav_ms, worker_key, Folders, Pass, Stage};
use crate::auth::DeletionLock;
use crate::conversation_renders::Voice;
use serde_json::{json, Value};
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
use std::path::Path;

const A: &str = "subject-a";
const C: &str = "why-a-log";

async fn pool() -> SqlitePool {
	let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
	crate::schema::MIGRATOR.run(&pool).await.unwrap();
	sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, x'01')")
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
	pool
}

fn now() -> chrono::DateTime<chrono::Utc> {
	chrono::DateTime::parse_from_rfc3339("2026-12-06T20:00:00Z").unwrap().with_timezone(&chrono::Utc)
}

/// Keeps `event` at the end of the log, as `POST …/events` does, stored at
/// `stored`.
async fn put(pool: &SqlitePool, event: Value, stored: &str) {
	let event = conversation_repo::step::parse(event).unwrap();
	let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
	conversation_repo::append(&mut tx, A, C, &event, stored).await.unwrap();
	tx.commit().await.unwrap();
}

fn topic(feed: &str) -> Value {
	json!({ "event": "topic", "by": "owner", "at": "2026-12-06T10:00:00.000Z", "topic": { "said": "why the record is a log", "feed": feed } })
}

fn version(n: u64, take: Option<&str>) -> Value {
	let mut turns = vec![json!({ "id": "t1", "speaker": "tin", "voice": "kokoro", "said": "a line" })];
	if let Some(take) = take {
		turns.push(json!({ "id": "t2", "speaker": "me", "voice": "owner", "take": take }));
	}
	json!({ "event": "version", "by": "agent", "at": "2026-12-06T10:02:00.000Z", "version": {
		"n": n,
		"speakers": [
			{ "id": "tin", "character": "tin-owlet", "voice": { "kind": "kokoro" } },
			{ "id": "me", "character": "owner", "voice": { "kind": "owner" } }
		],
		"turns": turns,
		"answers": []
	} })
}

fn green_light(n: u64) -> Value {
	json!({ "event": "green-light", "by": "owner", "at": "2026-12-06T10:05:00.000Z", "version": n })
}

/// A WAV of `ms` of 16 kHz mono 16-bit silence, with a `LIST` chunk before
/// its data, as ffmpeg writes one.
fn wav(ms: u32) -> Vec<u8> {
	let rate: u32 = 16_000 * 2;
	let data = rate / 1000 * ms;
	let list = b"INFOISFT\x04\x00\x00\x00Lavf";
	let mut out = Vec::new();
	out.extend_from_slice(b"RIFF");
	out.extend_from_slice(&(4 + 24 + 8 + u32::try_from(list.len()).unwrap() + 8 + data).to_le_bytes());
	out.extend_from_slice(b"WAVEfmt ");
	out.extend_from_slice(&16_u32.to_le_bytes());
	out.extend_from_slice(&1_u16.to_le_bytes());
	out.extend_from_slice(&1_u16.to_le_bytes());
	out.extend_from_slice(&16_000_u32.to_le_bytes());
	out.extend_from_slice(&rate.to_le_bytes());
	out.extend_from_slice(&2_u16.to_le_bytes());
	out.extend_from_slice(&16_u16.to_le_bytes());
	out.extend_from_slice(b"LIST");
	out.extend_from_slice(&u32::try_from(list.len()).unwrap().to_le_bytes());
	out.extend_from_slice(list);
	out.extend_from_slice(b"data");
	out.extend_from_slice(&data.to_le_bytes());
	out.resize(out.len() + usize::try_from(data).unwrap(), 0);
	out
}

struct Home {
	pool: SqlitePool,
	_dir: tempfile::TempDir,
	folders: Folders,
}

async fn home() -> Home {
	let dir = tempfile::tempdir().unwrap();
	let folders = Folders {
		inputs: dir.path().join("conversation-renders"),
		renders: dir.path().join("renders"),
		work: dir.path().join("work"),
		status: dir.path().join("status"),
	};
	Home {
		pool: pool().await,
		_dir: dir,
		folders,
	}
}

impl Home {
	async fn pass(&self) -> Pass {
		run_once(&self.pool, &self.folders, &DeletionLock::default(), Voice::Kokoro, now()).await.unwrap()
	}

	async fn rows(&self) -> Vec<(i64, String, Option<String>, String, String)> {
		sqlx::query_as("SELECT version, stage, key, feed, voice FROM conversation_render ORDER BY version, stage")
			.fetch_all(&self.pool)
			.await
			.unwrap()
	}

	fn input(&self, key: &str) -> Value {
		serde_json::from_slice(&std::fs::read(self.folders.inputs.join(String::from(key) + ".json")).unwrap()).unwrap()
	}

	fn made(&self, key: &str, ms: u32) {
		let folder = self.folders.renders.join(key);
		std::fs::create_dir_all(&folder).unwrap();
		std::fs::write(folder.join("podcast.wav"), wav(ms)).unwrap();
	}

	async fn events(&self) -> Vec<Value> {
		let mut conn = self.pool.acquire().await.unwrap();
		conversation_repo::values(&mut conn, A, C).await.unwrap()
	}
}

#[tokio::test]
async fn a_versions_podcast_is_given_once_in_the_jobs_voice_with_its_record() {
	let home = home().await;
	put(&home.pool, topic("playoff-delta"), "2026-12-06T18:00:00.000Z").await;
	assert_eq!(home.pass().await, Pass::default(), "a topic alone is nothing to render");
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	let first = home.pass().await;
	assert_eq!((first.given, first.failed), (1, 0));
	let key = "subject-a.why-a-log.v1.podcast";
	let input = home.input(key);
	assert_eq!(
		(input["stage"].as_str(), input["voice"].as_str(), input["feed"].as_str(), input["version"].as_u64()),
		(Some("podcast"), Some("kokoro"), Some("playoff-delta"), Some(1))
	);
	assert_eq!(input.get("key"), None, "a podcast has no episode key");
	assert_eq!(
		(input["record"]["schema"].as_str(), input["record"]["id"].as_str()),
		(Some("some-ui.conversation/2"), Some(C)),
		"the record as GET /conversations/:id answers it"
	);
	assert_eq!(input["record"]["events"].as_array().unwrap().len(), 2);
	assert_eq!(std::fs::read_to_string(home.folders.inputs.join(String::from(key) + ".voice")).unwrap(), "kokoro\n");
	assert_eq!(home.rows().await, vec![(1, "podcast".to_owned(), None, "playoff-delta".to_owned(), "kokoro".to_owned())]);
	let second = home.pass().await;
	assert_eq!((second.given, second.waiting), (0, 1), "given once, then waiting on the worker");
}

#[tokio::test]
async fn a_made_podcast_is_measured_and_kept_as_homes_heard_through_the_records_step() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	home.pass().await;
	home.made("subject-a.why-a-log.v1.podcast", 1_500);
	let measured = home.pass().await;
	assert_eq!((measured.heard, measured.failed), (1, 0));
	let heard = home.events().await.into_iter().last().unwrap();
	assert_eq!(
		(heard["event"].as_str(), heard["by"].as_str(), heard["version"].as_u64(), heard["ms"].as_u64()),
		(Some("heard"), Some("home"), Some(1), Some(1_500))
	);
	assert_eq!(home.pass().await, Pass::default(), "a measured version is no candidate");
	assert_eq!(home.events().await.len(), 3, "heard is kept once");
}

#[tokio::test]
async fn a_green_lit_version_is_given_for_its_video_keyed_by_the_green_lights_day_on_homes_clock() {
	let home = home().await;
	put(&home.pool, topic("playoff-delta"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	home.pass().await;
	home.made("subject-a.why-a-log.v1.podcast", 60_000);
	home.pass().await;
	// 03:00 UTC on the 7th is still the 6th on home's clock.
	put(&home.pool, green_light(1), "2026-12-07T03:00:00.000Z").await;
	let given = home.pass().await;
	assert_eq!((given.given, given.failed), (1, 0));
	let input = home.input("subject-a.why-a-log.v1.video");
	assert_eq!((input["stage"].as_str(), input["key"].as_str()), (Some("video"), Some("why-a-log-2026-12-06")));
	assert_eq!(input["record"]["events"].as_array().unwrap().len(), 4);
	let rows = home.rows().await;
	assert_eq!(
		rows[1],
		(
			1,
			"video".to_owned(),
			Some("why-a-log-2026-12-06".to_owned()),
			"playoff-delta".to_owned(),
			"kokoro".to_owned()
		)
	);
	assert_eq!(home.pass().await, Pass::default(), "a video is given once");
}

#[tokio::test]
async fn a_take_home_lacks_refuses_the_podcast_and_nothing_is_given() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, Some("note-missing")), "2026-12-06T18:01:00.000Z").await;
	let refused = home.pass().await;
	assert_eq!((refused.given, refused.failed), (0, 1));
	assert!(home.rows().await.is_empty());
	assert!(!home.folders.inputs.join("subject-a.why-a-log.v1.podcast.json").exists());
}

#[tokio::test]
async fn nothing_is_given_or_heard_for_a_deleted_account_and_its_inputs_go() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	home.pass().await;
	home.made("subject-a.why-a-log.v1.podcast", 1_000);
	for (folder, name) in [
		(&home.folders.work, "subject-a.why-a-log.v1.video"),
		(&home.folders.status, "subject-a.why-a-log.v1.video.failed.log"),
	] {
		std::fs::create_dir_all(folder).unwrap();
		std::fs::write(folder.join(name), "x").unwrap();
	}
	std::fs::write(home.folders.status.join("last-pass"), "1").unwrap();
	// The account's rows go; the worker's files are still on the drive.
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&home.pool).await.unwrap();
	assert!(home.rows().await.is_empty());
	let after = home.pass().await;
	assert_eq!((after.heard, after.given), (0, 0));
	assert_eq!(after.tidied, 5, "its input, voice, podcast, work and log");
	for gone in [
		home.folders.inputs.join("subject-a.why-a-log.v1.podcast.json"),
		home.folders.inputs.join("subject-a.why-a-log.v1.podcast.voice"),
		home.folders.renders.join("subject-a.why-a-log.v1.podcast"),
		home.folders.work.join("subject-a.why-a-log.v1.video"),
		home.folders.status.join("subject-a.why-a-log.v1.video.failed.log"),
	] {
		assert!(!gone.exists(), "{gone:?}");
	}
	assert!(home.folders.status.join("last-pass").exists(), "the worker's own files are not a step's");
}

/// A subject whose account went between the pass's read and its write: its
/// events are still there (here, a subject that never had one), so the pass
/// reaches the write, which checks the account under the lock.
#[tokio::test]
async fn a_write_for_an_account_gone_since_the_read_keeps_nothing() {
	let home = home().await;
	let gone = "subject-gone";
	let put_gone = |event: Value| {
		let pool = home.pool.clone();
		async move {
			let event = conversation_repo::step::parse(event).unwrap();
			let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
			conversation_repo::append(&mut tx, gone, C, &event, "2026-12-06T18:00:00.000Z").await.unwrap();
			tx.commit().await.unwrap();
		}
	};
	put_gone(topic("cards-essay")).await;
	put_gone(version(1, None)).await;
	let given = home.pass().await;
	assert_eq!((given.given, given.failed), (0, 0), "no row is kept for it");
	assert!(home.rows().await.is_empty());
	assert_eq!(home.pass().await.tidied, 2, "and the files it wrote go the next pass");
	// Made since: the pass's own tidy takes a deleted account's render
	// first, so `hear` is called as the pass would have, after its read,
	// to reach its check of the account under the lock.
	home.made("subject-gone.why-a-log.v1.podcast", 1_000);
	let mut conn = home.pool.acquire().await.unwrap();
	let values = conversation_repo::values(&mut conn, gone, C).await.unwrap();
	drop(conn);
	let (_, state) = conversation_repo::replay(values).unwrap();
	let step = super::Step {
		subject: gone,
		conversation: C,
		version: 1,
		feed: conversation_repo::step::Feed::CardsEssay,
		voice: Voice::Kokoro,
	};
	let outcome = super::hear(&home.pool, &home.folders, &DeletionLock::default(), &step, &state, "2026-12-06T20:00:00.000Z")
		.await
		.unwrap();
	assert!(matches!(outcome, super::Outcome::Nothing), "measured, and not kept for an account gone");
	let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM conversation_event WHERE subject_id = ?1")
		.bind(gone)
		.fetch_one(&home.pool)
		.await
		.unwrap();
	assert_eq!(events, 2);
}

#[tokio::test]
async fn a_podcast_that_does_not_read_is_never_measured_and_is_made_again_from_its_takes() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	home.pass().await;
	let key = "subject-a.why-a-log.v1.podcast";
	let takes = home.folders.inputs.join(String::from(key) + ".takes");
	std::fs::create_dir_all(&takes).unwrap();
	let folder = home.folders.renders.join(key);
	std::fs::create_dir_all(&folder).unwrap();
	std::fs::write(folder.join("podcast.wav"), b"not a wav file at all").unwrap();
	let failed = home.pass().await;
	assert_eq!((failed.heard, failed.failed), (0, 1));
	assert_eq!(home.events().await.len(), 2, "no heard is kept");
	// Recorded as the worker's failed attempt, and no longer made: the worker
	// renders it again, from the takes kept until its heard.
	let log = std::fs::read_to_string(home.folders.status.join(String::from(key) + ".failed.log")).unwrap();
	assert!(log.contains("not a WAV this reads") && log.contains("rendered again"), "{log}");
	assert!(!folder.exists());
	assert!(takes.exists(), "kept to make it again");
	assert!(home.folders.inputs.join(String::from(key) + ".json").exists(), "still given");
	assert_eq!(home.pass().await.waiting, 1, "waits on the worker again");
	// The worker makes it again, and it reads: measured, then the copy goes.
	home.made(key, 1_000);
	assert_eq!(home.pass().await.heard, 1);
	assert_eq!(tidy(&home.pool, &home.folders).await.unwrap().takes, 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_podcast_that_cannot_be_opened_is_kept_and_tried_again() {
	use std::os::unix::fs::PermissionsExt;
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	home.pass().await;
	let key = "subject-a.why-a-log.v1.podcast";
	home.made(key, 1_000);
	let wav = home.folders.renders.join(key).join("podcast.wav");
	std::fs::set_permissions(&wav, std::fs::Permissions::from_mode(0o000)).unwrap();
	// Root reads any file: the case is only reachable as another user.
	if std::fs::read(&wav).is_ok() {
		return;
	}
	let failed = home.pass().await;
	assert_eq!((failed.heard, failed.failed), (0, 1));
	assert!(wav.exists(), "a read that fails is no reason to remove a render");
	assert!(!home.folders.status.join(String::from(key) + ".failed.log").exists());
	std::fs::set_permissions(&wav, std::fs::Permissions::from_mode(0o644)).unwrap();
	assert_eq!(home.pass().await.heard, 1);
}

#[tokio::test]
async fn an_input_without_its_row_or_half_written_goes_and_a_made_podcasts_takes_go() {
	let home = home().await;
	std::fs::create_dir_all(home.folders.inputs.join("subject-a.c.v1.podcast.takes")).unwrap();
	std::fs::create_dir_all(home.folders.inputs.join(".subject-a.c.v2.podcast.takes.partial")).unwrap();
	for name in [
		"subject-a.c.v1.podcast.json",
		"subject-a.c.v1.podcast.voice",
		"not-a-key.json",
		".subject-a.c.v2.podcast.json.partial",
	] {
		std::fs::write(home.folders.inputs.join(name), "{}").unwrap();
	}
	let tidied = tidy(&home.pool, &home.folders).await.unwrap();
	assert_eq!((tidied.gone, tidied.failed), (5, 0));
	assert!(!home.folders.inputs.join("subject-a.c.v1.podcast.takes").exists());
	assert!(!home.folders.inputs.join(".subject-a.c.v2.podcast.json.partial").exists());
	assert!(home.folders.inputs.join("not-a-key.json").exists(), "a file of another shape is never touched");
	// A step with its row keeps its input; its takes go once its podcast is made.
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	home.pass().await;
	let takes = home.folders.inputs.join("subject-a.why-a-log.v1.podcast.takes");
	std::fs::create_dir_all(&takes).unwrap();
	assert_eq!(tidy(&home.pool, &home.folders).await.unwrap(), super::Tidied::default(), "not made yet: kept");
	home.made("subject-a.why-a-log.v1.podcast", 1_000);
	assert_eq!(tidy(&home.pool, &home.folders).await.unwrap().takes, 0, "made, not measured yet: kept to make it again");
	assert_eq!(home.pass().await.heard, 1);
	assert_eq!(tidy(&home.pool, &home.folders).await.unwrap().takes, 1, "measured: the copy goes");
	assert!(!takes.exists());
	assert!(home.folders.inputs.join("subject-a.why-a-log.v1.podcast.json").exists());
	let nowhere = Folders {
		inputs: Path::new("/nowhere/at/all").to_path_buf(),
		renders: Path::new("/nowhere/at/all").to_path_buf(),
		work: Path::new("/nowhere/at/all").to_path_buf(),
		status: Path::new("/nowhere/at/all").to_path_buf(),
	};
	assert_eq!(tidy(&home.pool, &nowhere).await.unwrap().failed, 0);
}

#[tokio::test]
async fn a_wavs_length_is_its_data_over_its_byte_rate() {
	let dir = tempfile::tempdir().unwrap();
	let path = dir.path().join("podcast.wav");
	assert_eq!(wav_ms(&path).await.unwrap(), None, "no file is no measure");
	std::fs::write(&path, wav(2_250)).unwrap();
	assert_eq!(wav_ms(&path).await.unwrap(), Some(2_250));
	std::fs::write(&path, b"not a wav at all").unwrap();
	assert!(wav_ms(&path).await.is_err());
	// A streamed WAV whose data size was never set: what the file holds.
	let mut streamed = wav(500);
	let at = streamed.windows(4).position(|w| w == b"data").unwrap() + 4;
	streamed[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
	std::fs::write(&path, streamed).unwrap();
	assert_eq!(wav_ms(&path).await.unwrap(), Some(500));
	// Cut off: a data size past the file's end is never measured.
	let mut cut = wav(500);
	cut.truncate(cut.len() - 100);
	std::fs::write(&path, cut).unwrap();
	assert!(wav_ms(&path).await.is_err());
	// A fmt chunk shorter than its 16 bytes is not read past.
	let mut short = wav(500);
	let at = short.windows(4).position(|w| w == b"fmt ").unwrap() + 4;
	short[at..at + 4].copy_from_slice(&8_u32.to_le_bytes());
	std::fs::write(&path, short).unwrap();
	assert!(wav_ms(&path).await.is_err());
	// An odd-sized chunk before the data is padded to an even length.
	let mut odd = wav(250);
	let list = odd.windows(4).position(|w| w == b"LIST").unwrap();
	odd[list + 4..list + 8].copy_from_slice(&15_u32.to_le_bytes());
	std::fs::write(&path, odd).unwrap();
	assert_eq!(wav_ms(&path).await.unwrap(), Some(250));
}

#[test]
fn a_worker_key_is_one_plain_segment_of_ids_and_an_episode_key_is_never_the_legacy_shape() {
	assert_eq!(worker_key(A, C, 3, Stage::Video).as_deref(), Some("subject-a.why-a-log.v3.video"));
	assert_eq!(worker_key("../x", C, 1, Stage::Podcast), None);
	assert_eq!(worker_key(A, C, 0, Stage::Podcast), None);
	assert_eq!(parse_worker_key("subject-a.why-a-log.v3.video"), Some((A, C, 3, Stage::Video)));
	for key in [
		"subject-a.why-a-log.v03.video",
		"subject-a.why-a-log.v3.audio",
		"subject-a.why.a.v3.video",
		".a.b.v1.podcast",
	] {
		assert_eq!(parse_worker_key(key), None, "{key}");
	}
	let key = episode_key("pd-sf-offense", chrono::NaiveDate::from_ymd_opt(2026, 12, 6).unwrap());
	assert_eq!(key, "pd-sf-offense-2026-12-06");
	assert!(pd_fill_repo_shape(&key).is_none(), "lower case, so never <season>-<TEAM>-<NN>");
}

/// `<season>-<TEAM>-<NN>`, the legacy Playoff Delta key (C1722): a team is
/// upper case.
fn pd_fill_repo_shape(key: &str) -> Option<()> {
	let mut parts = key.split('-');
	let (season, team, week) = (parts.next()?, parts.next()?, parts.next()?);
	(parts.next().is_none()
		&& season.len() == 4
		&& season.bytes().all(|b| b.is_ascii_digit())
		&& !team.is_empty()
		&& team.bytes().all(|b| b.is_ascii_uppercase())
		&& week.len() == 2
		&& week.bytes().all(|b| b.is_ascii_digit()))
	.then_some(())
}

#[tokio::test]
async fn the_table_is_append_only_takes_a_video_key_of_its_conversations_shape_and_leaves_with_the_account() {
	let pool = pool().await;
	let insert = |stage: &'static str, key: Option<&'static str>| {
		sqlx::query(
			"INSERT INTO conversation_render (subject_id, conversation_id, version, stage, key, feed, voice, given_at) VALUES (?1, 'c', 1, ?2, ?3, 'cards-essay', 'kokoro', 'now')",
		)
		.bind(A)
		.bind(stage)
		.bind(key)
	};
	for (stage, key) in [
		("video", Some("c-2026-12-6")),
		("video", Some("d-2026-12-06")),
		("video", Some("2025-SF-03")),
		("video", None),
		("podcast", Some("c-2026-12-06")),
	] {
		assert!(insert(stage, key).execute(&pool).await.is_err(), "{stage} {key:?}");
	}
	insert("video", Some("c-2026-12-06")).execute(&pool).await.unwrap();
	insert("podcast", None).execute(&pool).await.unwrap();
	assert!(sqlx::query("UPDATE conversation_render SET voice = 'chatterbox-turbo'").execute(&pool).await.is_err());
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
	let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM conversation_render").fetch_one(&pool).await.unwrap();
	assert_eq!(left, 0);
}

#[tokio::test]
async fn a_superseded_versions_takes_go_and_its_unmade_podcast_is_never_rendered() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	home.pass().await;
	let v1 = "subject-a.why-a-log.v1.podcast";
	let takes = home.folders.inputs.join(String::from(v1) + ".takes");
	std::fs::create_dir_all(&takes).unwrap();
	// The owner flags v1 before its podcast is made, and the agent writes v2:
	// v1 is never measured now.
	put(
		&home.pool,
		json!({ "event": "flag", "by": "owner", "version": 1, "at": "2026-12-06T18:02:00.000Z", "flag": { "id": "f1", "on": { "scope": "turn", "turn": "t1" }, "kinds": ["echo"] } }),
		"2026-12-06T18:02:00.000Z",
	)
	.await;
	let mut v2 = version(2, None);
	v2["version"]["answers"] = json!([{ "how": "rewrote", "flag": "f1" }]);
	put(&home.pool, v2, "2026-12-06T18:03:00.000Z").await;
	let tidied = tidy(&home.pool, &home.folders).await.unwrap();
	assert_eq!((tidied.takes, tidied.gone, tidied.failed), (1, 2, 0), "its takes, job file and voice");
	assert!(!takes.exists());
	assert!(!home.folders.inputs.join(String::from(v1) + ".json").exists(), "never rendered");
	assert_eq!(home.pass().await.given, 1, "v2 is given");
	assert!(home.folders.inputs.join("subject-a.why-a-log.v2.podcast.json").exists());
}

#[tokio::test]
async fn a_superseded_podcast_already_made_keeps_its_input_and_a_failed_one_its_log_goes() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	home.pass().await;
	put(
		&home.pool,
		json!({ "event": "flag", "by": "owner", "version": 1, "at": "2026-12-06T18:02:00.000Z", "flag": { "id": "f1", "on": { "scope": "turn", "turn": "t1" }, "kinds": ["echo"] } }),
		"2026-12-06T18:02:00.000Z",
	)
	.await;
	let mut v2 = version(2, None);
	v2["version"]["answers"] = json!([{ "how": "rewrote", "flag": "f1" }]);
	put(&home.pool, v2, "2026-12-06T18:03:00.000Z").await;
	home.pass().await;
	// v2 was made before v3 came; v2's input stays with its podcast.
	home.made("subject-a.why-a-log.v2.podcast", 1_000);
	// v1's failed attempt left a log, and its input went with v2.
	std::fs::create_dir_all(&home.folders.status).unwrap();
	std::fs::write(home.folders.status.join("subject-a.why-a-log.v1.podcast.failed.log"), "the speaker was down").unwrap();
	std::fs::write(home.folders.status.join("subject-a.why-a-log.v2.podcast.failed.log"), "an old attempt").unwrap();
	put(
		&home.pool,
		json!({ "event": "flag", "by": "owner", "version": 2, "at": "2026-12-06T18:04:00.000Z", "flag": { "id": "f2", "on": { "scope": "turn", "turn": "t1" }, "kinds": ["echo"] } }),
		"2026-12-06T18:04:00.000Z",
	)
	.await;
	let mut v3 = version(3, None);
	v3["version"]["answers"] = json!([{ "how": "rewrote", "flag": "f2" }]);
	put(&home.pool, v3, "2026-12-06T18:05:00.000Z").await;
	tidy(&home.pool, &home.folders).await.unwrap();
	assert!(home.folders.inputs.join("subject-a.why-a-log.v2.podcast.json").exists(), "made: kept");
	assert!(
		!home.folders.status.join("subject-a.why-a-log.v1.podcast.failed.log").exists(),
		"no longer given: its log goes"
	);
	assert!(home.folders.status.join("subject-a.why-a-log.v2.podcast.failed.log").exists(), "still given: its log stays");
}

/// The owner deletes `note` from My data: its receipt, as `voice_repo`'s
/// delete keeps it.
async fn delete_take(pool: &SqlitePool, note: &str) {
	sqlx::query(
		"INSERT INTO voice_note_deletion (subject_id, note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed)
		 VALUES (?1, ?2, 'studio', 'then', 4, 'then', 'now', '[]', '[]')",
	)
	.bind(A)
	.bind(note)
	.execute(pool)
	.await
	.unwrap();
}

/// `stage` of `version` given, as a pass keeps it, with its files on the
/// drive: its input, its takes, and its render made.
async fn given_with_files(home: &Home, version: i64, stage: &str, key: Option<&str>) {
	sqlx::query(
		"INSERT INTO conversation_render (subject_id, conversation_id, version, stage, key, feed, voice, given_at) VALUES (?1, ?2, ?3, ?4, ?5, 'cards-essay', 'kokoro', 'then')",
	)
	.bind(A)
	.bind(C)
	.bind(version)
	.bind(stage)
	.bind(key)
	.execute(&home.pool)
	.await
	.unwrap();
	let step = [A, ".", C, ".v", &version.to_string(), ".", stage].concat();
	std::fs::create_dir_all(home.folders.inputs.join([step.as_str(), ".takes"].concat())).unwrap();
	for end in [".json", ".voice"] {
		std::fs::write(home.folders.inputs.join([step.as_str(), end].concat()), "{}").unwrap();
	}
	for folder in [&home.folders.renders, &home.folders.work] {
		std::fs::create_dir_all(folder.join(&step)).unwrap();
	}
	std::fs::create_dir_all(&home.folders.status).unwrap();
	std::fs::write(home.folders.status.join([step.as_str(), ".failed.log"].concat()), "x").unwrap();
}

async fn withdrawals(pool: &SqlitePool) -> Vec<(i64, String, String)> {
	sqlx::query_as("SELECT version, cause, note_id FROM conversation_render_withdrawal ORDER BY version")
		.fetch_all(pool)
		.await
		.unwrap()
}

#[tokio::test]
async fn a_deleted_take_withdraws_the_given_version_that_plays_it_and_its_files_go_whatever_its_render() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, Some("note-1")), "2026-12-06T18:01:00.000Z").await;
	given_with_files(&home, 1, "podcast", None).await;
	assert_eq!(home.pass().await.withdrawn, 0, "nothing deleted: nothing withdrawn");
	delete_take(&home.pool, "note-1").await;
	let withdrew = home.pass().await;
	assert_eq!((withdrew.withdrawn, withdrew.given, withdrew.failed), (1, 0, 0));
	assert_eq!(withdrawals(&home.pool).await, vec![(1, "take-deleted".to_owned(), "note-1".to_owned())]);
	let step = [A, ".", C, ".v1.podcast"].concat();
	for gone in [
		home.folders.inputs.join([step.as_str(), ".json"].concat()),
		home.folders.inputs.join([step.as_str(), ".voice"].concat()),
		home.folders.inputs.join([step.as_str(), ".takes"].concat()),
		home.folders.renders.join(&step),
		home.folders.work.join(&step),
		home.folders.status.join([step.as_str(), ".failed.log"].concat()),
	] {
		assert!(!gone.exists(), "{gone:?}");
	}
	// A render under way finishes after: it goes the next minute.
	std::fs::create_dir_all(home.folders.renders.join(&step)).unwrap();
	let again = home.pass().await;
	assert_eq!((again.withdrawn, again.given, again.tidied), (0, 0, 1), "once, never given again");
	assert!(!home.folders.renders.join(&step).exists());
}

#[tokio::test]
async fn a_green_lit_versions_video_is_withdrawn_with_its_podcast_and_never_given_again() {
	let home = home().await;
	put(&home.pool, topic("playoff-delta"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, Some("note-1")), "2026-12-06T18:01:00.000Z").await;
	given_with_files(&home, 1, "podcast", None).await;
	put(
		&home.pool,
		json!({ "event": "heard", "by": "home", "at": "2026-12-06T18:02:00.000Z", "version": 1, "ms": 1000 }),
		"2026-12-06T18:02:00.000Z",
	)
	.await;
	put(&home.pool, green_light(1), "2026-12-06T18:03:00.000Z").await;
	given_with_files(&home, 1, "video", Some("why-a-log-2026-12-06")).await;
	delete_take(&home.pool, "note-1").await;
	let withdrew = home.pass().await;
	assert_eq!((withdrew.withdrawn, withdrew.given), (1, 0), "one receipt for the version");
	for stage in ["podcast", "video"] {
		assert!(!home.folders.renders.join([A, ".", C, ".v1.", stage].concat()).exists(), "{stage}");
		assert!(!home.folders.inputs.join([A, ".", C, ".v1.", stage, ".json"].concat()).exists(), "{stage}");
	}
	assert_eq!(home.pass().await, Pass::default());
}

#[tokio::test]
async fn a_version_whose_take_went_before_it_was_given_is_withdrawn_not_refused_each_pass() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, Some("note-1")), "2026-12-06T18:01:00.000Z").await;
	delete_take(&home.pool, "note-1").await;
	let withdrew = home.pass().await;
	assert_eq!((withdrew.withdrawn, withdrew.given, withdrew.failed), (1, 0, 0));
	assert!(home.rows().await.is_empty(), "never given");
	assert_eq!(home.pass().await, Pass::default(), "and no candidate after");
}

#[tokio::test]
async fn a_withdrawal_is_kept_once_is_append_only_and_leaves_with_the_account() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, Some("note-1")), "2026-12-06T18:01:00.000Z").await;
	delete_take(&home.pool, "note-1").await;
	home.pass().await;
	assert!(sqlx::query("UPDATE conversation_render_withdrawal SET note_id = 'other'")
		.execute(&home.pool)
		.await
		.is_err());
	assert_eq!(home.pass().await.withdrawn, 0, "kept once, however many passes");
	assert_eq!(withdrawals(&home.pool).await.len(), 1);
	assert!(
		sqlx::query(
			"INSERT INTO conversation_render_withdrawal (subject_id, conversation_id, version, cause, note_id, withdrawn_at) VALUES (?1, ?2, 1, 'take-deleted', 'n', 'now')"
		)
		.bind(A)
		.bind(C)
		.execute(&home.pool)
		.await
		.is_err(),
		"a version is withdrawn once"
	);
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&home.pool).await.unwrap();
	assert!(withdrawals(&home.pool).await.is_empty());
}

#[tokio::test]
async fn only_a_failed_log_of_a_step_still_given_counts_as_a_failed_render() {
	let dir = tempfile::tempdir().unwrap();
	let (status, inputs) = (dir.path().join("status"), dir.path().join("inputs"));
	std::fs::create_dir_all(&status).unwrap();
	std::fs::create_dir_all(&inputs).unwrap();
	std::fs::write(inputs.join("subject-a.c.v2.podcast.json"), "{}").unwrap();
	for log in ["subject-a.c.v1.podcast.failed.log", "subject-a.c.v2.podcast.failed.log", "last-pass"] {
		std::fs::write(status.join(log), "x").unwrap();
	}
	assert_eq!(crate::conversation_renders::failed(&status, &inputs).await.unwrap(), 1, "v1 is no longer given");
	assert_eq!(crate::conversation_renders::failed(&dir.path().join("none"), &inputs).await.unwrap(), 0);
}

#[tokio::test]
async fn a_video_is_never_given_a_key_a_cards_essay_holds_and_says_so() {
	let home = home().await;
	put(&home.pool, topic("cards-essay"), "2026-12-06T18:00:00.000Z").await;
	put(&home.pool, version(1, None), "2026-12-06T18:01:00.000Z").await;
	home.pass().await;
	home.made("subject-a.why-a-log.v1.podcast", 1_000);
	home.pass().await;
	put(&home.pool, green_light(1), "2026-12-06T19:00:00.000Z").await;
	// A cut-list essay of the same name and day: its key is the episode's.
	sqlx::query("INSERT INTO cards_essay (essay_key, day, sha256, size, body, taken_at) VALUES ('why-a-log-2026-12-06', '2026-12-06', ?1, 2, x'7b7d', 'then')")
		.bind("0".repeat(64))
		.execute(&home.pool)
		.await
		.unwrap();
	let refused = home.pass().await;
	assert_eq!((refused.given, refused.failed), (0, 1), "counted, each pass");
	assert_eq!(home.rows().await.len(), 1, "only its podcast");
	assert!(!home.folders.inputs.join("subject-a.why-a-log.v1.video.json").exists());
}
