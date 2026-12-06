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
		(input["schema"].as_str(), input["id"].as_str()),
		(Some("some-ui.conversation/2"), Some(C)),
		"the record as GET /conversations/:id answers it"
	);
	assert_eq!(input["events"].as_array().unwrap().len(), 2);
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
	assert_eq!(home.input("subject-a.why-a-log.v1.video")["events"].as_array().unwrap().len(), 4);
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
	// The account's rows go; the worker's input is still on the drive.
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&home.pool).await.unwrap();
	assert!(home.rows().await.is_empty());
	let after = home.pass().await;
	assert_eq!((after.tidied, after.heard, after.given), (1, 0, 0));
	assert!(!home.folders.inputs.join("subject-a.why-a-log.v1.podcast.json").exists());
	assert!(!home.folders.inputs.join("subject-a.why-a-log.v1.podcast.voice").exists());
}

#[tokio::test]
async fn an_input_without_its_row_is_tidied_and_one_with_it_is_kept() {
	let home = home().await;
	std::fs::create_dir_all(home.folders.inputs.join("subject-a.c.v1.podcast.takes")).unwrap();
	for name in ["subject-a.c.v1.podcast.json", "subject-a.c.v1.podcast.voice", "not-a-key.json"] {
		std::fs::write(home.folders.inputs.join(name), "{}").unwrap();
	}
	let tidied = tidy(&home.pool, &home.folders.inputs).await.unwrap();
	assert_eq!((tidied.gone, tidied.failed), (1, 0));
	assert!(!home.folders.inputs.join("subject-a.c.v1.podcast.takes").exists());
	assert!(home.folders.inputs.join("not-a-key.json").exists(), "a file of another shape is never touched");
	assert_eq!(tidy(&home.pool, Path::new("/nowhere/at/all")).await.unwrap().failed, 0);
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
