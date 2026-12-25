use crate::feeds::videos::{let_go, list, record_link, video_file, Folders, LetGo, LinkRecorded};
use crate::feeds::{Cut, Feed, Origin};
use call_week_repo::video::Step;
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
use std::path::PathBuf;

const A: &str = "subject-a";
const B: &str = "subject-b";
const NOW: &str = "2026-12-09T12:00:00.000Z";
const KEY: &str = "pd-sf-offense-2026-12-09";

async fn pool() -> SqlitePool {
	let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
	crate::schema::MIGRATOR.run(&pool).await.unwrap();
	for subject in [A, B] {
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(subject)
			.bind(subject.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
	}
	pool
}

/// A home's drive in a temporary folder: a feed's renders and input, and
/// the conversation worker's beside them.
struct Drive {
	_dir: tempfile::TempDir,
	renders: PathBuf,
	input: PathBuf,
}

impl Drive {
	fn new(feed: &str) -> Self {
		let dir = tempfile::tempdir().unwrap();
		let renders = dir.path().join("renders").join(feed);
		let input = dir.path().join(String::from(feed) + "-episodes");
		std::fs::create_dir_all(&renders).unwrap();
		std::fs::create_dir_all(&input).unwrap();
		Self { _dir: dir, renders, input }
	}

	fn folders(&self) -> Folders<'_> {
		Folders {
			renders: &self.renders,
			input: &self.input,
		}
	}

	/// The worker's folder of `subject`'s conversation `c`'s v1 video.
	fn made(&self, subject: &str, c: &str) -> PathBuf {
		self.renders.with_file_name("conversation-essay").join([subject, ".", c, ".v1.video"].concat())
	}

	/// The video step's input, as the conversation pass writes it.
	fn input_of(&self, subject: &str, c: &str) -> PathBuf {
		self.input.with_file_name("conversation-renders").join([subject, ".", c, ".v1.video.json"].concat())
	}
}

/// `subject`'s conversation `c`'s v1 video, given in `feed` and made in both
/// cuts of `bytes` each.
async fn given(pool: &SqlitePool, drive: &Drive, subject: &str, c: &str, key: &str, feed: &str, bytes: usize) {
	sqlx::query("INSERT INTO conversation_render (subject_id, conversation_id, version, stage, key, feed, voice, given_at) VALUES (?1, ?2, 1, 'video', ?3, ?4, 'kokoro', ?5)")
		.bind(subject)
		.bind(c)
		.bind(key)
		.bind(feed)
		.bind(NOW)
		.execute(pool)
		.await
		.unwrap();
	let folder = drive.made(subject, c);
	std::fs::create_dir_all(folder.join("portrait")).unwrap();
	for cut in Cut::ALL {
		std::fs::write(folder.join(cut.file()), vec![0_u8; bytes]).unwrap();
	}
	std::fs::write(folder.join("thumbnail.png"), [0_u8; 3]).unwrap();
	let input = drive.input_of(subject, c);
	std::fs::create_dir_all(input.parent().unwrap()).unwrap();
	std::fs::write(&input, "{}").unwrap();
	std::fs::write(input.with_extension("voice"), "kokoro\n").unwrap();
}

#[tokio::test]
async fn a_conversation_episode_is_listed_in_its_topics_feed_with_its_origin_and_both_cuts() {
	let (pool, drive) = (pool().await, Drive::new("playoff-delta"));
	given(&pool, &drive, A, "pd-sf-offense", KEY, "playoff-delta", 10).await;
	let listed = list(&pool, Feed::PlayoffDelta, A, &drive.renders).await.unwrap();
	assert_eq!(listed.len(), 1);
	let episode = &listed[0];
	assert_eq!(
		(episode.key.as_str(), episode.origin, episode.date.as_deref()),
		(KEY, Some(Origin::Conversation), Some("2026-12-09"))
	);
	assert_eq!(
		episode.cuts.iter().map(|cut| (cut.cut, cut.video_bytes)).collect::<Vec<_>>(),
		[(Cut::Portrait, Some(10)), (Cut::Landscape, Some(10))]
	);
	assert_eq!(episode.video_bytes, Some(10), "the first cut's, for an older phone");
	assert_eq!(episode.rest_bytes, Some(3), "the folder less both cuts");
	assert!(
		list(&pool, Feed::PlayoffDelta, B, &drive.renders).await.unwrap().is_empty(),
		"another subject's is none of theirs"
	);
	assert!(
		list(&pool, Feed::CardsEssay, A, &drive.renders).await.unwrap().is_empty(),
		"only in the feed its topic names"
	);
}

#[tokio::test]
async fn each_cut_is_served_by_its_name_and_a_cut_it_lacks_or_another_subject_is_not_found() {
	let (pool, drive) = (pool().await, Drive::new("playoff-delta"));
	given(&pool, &drive, A, "pd-sf-offense", KEY, "playoff-delta", 10).await;
	let folder = drive.made(A, "pd-sf-offense");
	let served = |subject: &'static str, cut: Option<Cut>| {
		let (pool, renders) = (pool.clone(), drive.renders.clone());
		async move { video_file(&pool, Feed::PlayoffDelta, subject, &renders, KEY, cut).await.unwrap() }
	};
	assert_eq!(served(A, None).await, Some(folder.join("portrait.mp4")), "the first cut without a query");
	assert_eq!(served(A, Some(Cut::Landscape)).await, Some(folder.join("landscape.mp4")));
	assert_eq!(served(B, None).await, None);
	std::fs::remove_file(folder.join("landscape.mp4")).unwrap();
	assert_eq!(served(A, Some(Cut::Landscape)).await, None, "a cut it lacks");
}

#[tokio::test]
async fn a_conversation_episode_is_linked_and_let_go_both_cuts_and_its_input_first() {
	let (pool, drive) = (pool().await, Drive::new("playoff-delta"));
	given(&pool, &drive, A, "pd-sf-offense", KEY, "playoff-delta", 10).await;
	assert!(matches!(
		let_go(&pool, Feed::PlayoffDelta, A, drive.folders(), KEY, Step::Video, NOW).await.unwrap(),
		LetGo::NoLink
	));
	assert_eq!(
		record_link(&pool, Feed::PlayoffDelta, A, &drive.renders, KEY, "https://youtu.be/dQw4w9WgXcQ", NOW)
			.await
			.unwrap(),
		LinkRecorded::Kept("dQw4w9WgXcQ".to_owned())
	);
	assert_eq!(
		record_link(&pool, Feed::PlayoffDelta, B, &drive.renders, KEY, "https://youtu.be/dQw4w9WgXcQ", NOW)
			.await
			.unwrap(),
		LinkRecorded::NoEpisode,
		"another subject's is none of theirs"
	);
	assert!(matches!(
		let_go(&pool, Feed::PlayoffDelta, A, drive.folders(), KEY, Step::Rest, NOW).await.unwrap(),
		LetGo::VideoFirst
	));
	let LetGo::Gone(video) = let_go(&pool, Feed::PlayoffDelta, A, drive.folders(), KEY, Step::Video, NOW).await.unwrap() else {
		panic!("the video goes");
	};
	assert_eq!((video.size, video.youtube_id.as_str()), (20, "dQw4w9WgXcQ"), "both cuts");
	let folder = drive.made(A, "pd-sf-offense");
	assert!(!folder.join("portrait.mp4").exists() && !folder.join("landscape.mp4").exists());
	assert!(!drive.input_of(A, "pd-sf-offense").exists(), "its input first, so it is never rendered again");
	assert!(folder.join("thumbnail.png").exists(), "the rest stays until its own step");
	let listed = list(&pool, Feed::PlayoffDelta, A, &drive.renders).await.unwrap();
	assert_eq!((listed[0].video_bytes, listed[0].receipts.len()), (None, 1), "listed with its receipt");
	let LetGo::Gone(rest) = let_go(&pool, Feed::PlayoffDelta, A, drive.folders(), KEY, Step::Rest, NOW).await.unwrap() else {
		panic!("the rest goes");
	};
	assert_eq!(rest.size, 3);
	assert!(!folder.exists());
	assert!(
		matches!(let_go(&pool, Feed::PlayoffDelta, A, drive.folders(), KEY, Step::Rest, NOW).await.unwrap(), LetGo::Gone(_)),
		"once"
	);
}

#[tokio::test]
async fn a_cards_essay_feeds_conversation_is_listed_by_its_day_beside_the_essays_and_never_let_go() {
	let (pool, drive) = (pool().await, Drive::new("cards-essay"));
	given(&pool, &drive, A, "why-a-log", "why-a-log-2026-12-09", "cards-essay", 4).await;
	let listed = list(&pool, Feed::CardsEssay, A, &drive.renders).await.unwrap();
	assert_eq!(
		listed.iter().map(|episode| (episode.key.as_str(), episode.origin)).collect::<Vec<_>>(),
		[("why-a-log-2026-12-09", Some(Origin::Conversation))]
	);
	assert_eq!(listed[0].cuts.len(), 2);
	assert!(matches!(
		let_go(&pool, Feed::CardsEssay, A, drive.folders(), "why-a-log-2026-12-09", Step::Video, NOW).await.unwrap(),
		LetGo::NoEpisode
	));
	assert!(drive.made(A, "why-a-log").join("portrait.mp4").exists());
}

#[tokio::test]
async fn a_withdrawn_versions_episode_is_not_listed_or_served() {
	let (pool, drive) = (pool().await, Drive::new("playoff-delta"));
	given(&pool, &drive, A, "pd-sf-offense", KEY, "playoff-delta", 10).await;
	sqlx::query(
		"INSERT INTO conversation_render_withdrawal (subject_id, conversation_id, version, cause, note_id, withdrawn_at) VALUES (?1, 'pd-sf-offense', 1, 'take-deleted', 'n', ?2)",
	)
	.bind(A)
	.bind(NOW)
	.execute(&pool)
	.await
	.unwrap();
	assert!(list(&pool, Feed::PlayoffDelta, A, &drive.renders).await.unwrap().is_empty());
	assert_eq!(video_file(&pool, Feed::PlayoffDelta, A, &drive.renders, KEY, None).await.unwrap(), None);
}

#[tokio::test]
async fn the_link_and_deletion_tables_are_append_only_ordered_and_leave_with_the_account() {
	let pool = pool().await;
	let insert = |sql: &'static str| sqlx::query(sql).bind(A);
	insert("INSERT INTO conversation_render_link (subject_id, episode_key, youtube_id, recorded_at) VALUES (?1, 'k-2026-12-09', 'dQw4w9WgXcQ', 'now')")
		.execute(&pool)
		.await
		.unwrap();
	assert!(
		insert("INSERT INTO conversation_render_link (subject_id, episode_key, youtube_id, recorded_at) VALUES (?1, 'k-2026-12-09', 'short', 'now')")
			.execute(&pool)
			.await
			.is_err()
	);
	assert!(insert("UPDATE conversation_render_link SET recorded_at = 'later' WHERE subject_id = ?1")
		.execute(&pool)
		.await
		.is_err());
	assert!(
		insert(
			"INSERT INTO conversation_render_deletion (subject_id, episode_key, step, youtube_id, size, deleted_at) VALUES (?1, 'k-2026-12-09', 'rest', 'dQw4w9WgXcQ', 1, 'now')"
		)
		.execute(&pool)
		.await
		.is_err(),
		"the rest only after the video"
	);
	insert(
		"INSERT INTO conversation_render_deletion (subject_id, episode_key, step, youtube_id, size, deleted_at) VALUES (?1, 'k-2026-12-09', 'video', 'dQw4w9WgXcQ', 1, 'now')",
	)
	.execute(&pool)
	.await
	.unwrap();
	assert!(insert("UPDATE conversation_render_deletion SET size = 2 WHERE subject_id = ?1")
		.execute(&pool)
		.await
		.is_err());
	sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
	for table in ["conversation_render_link", "conversation_render_deletion"] {
		// Safe: `table` is from the list above.
		let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(String::from("SELECT COUNT(*) FROM ") + table))
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(left, 0, "{table}");
	}
}

#[tokio::test]
async fn an_essay_whose_key_anyones_conversation_holds_is_listed_to_no_one() {
	let (pool, drive) = (pool().await, Drive::new("cards-essay"));
	given(&pool, &drive, A, "zfs", "zfs-2026-11-02", "cards-essay", 4).await;
	sqlx::query("INSERT INTO cards_essay (essay_key, day, sha256, size, body, taken_at) VALUES ('zfs-2026-11-02', '2026-11-02', ?1, 2, x'7b7d', 'then'), ('ext4-2026-11-03', '2026-11-03', ?1, 2, x'7b7d', 'then')")
		.bind("0".repeat(64))
		.execute(&pool)
		.await
		.unwrap();
	let keys = |subject: &'static str| {
		let (pool, renders) = (pool.clone(), drive.renders.clone());
		async move {
			list(&pool, Feed::CardsEssay, subject, &renders)
				.await
				.unwrap()
				.into_iter()
				.map(|episode| (episode.key, episode.origin))
				.collect::<Vec<_>>()
		}
	};
	assert_eq!(
		keys(A).await,
		[
			("ext4-2026-11-03".to_owned(), Some(Origin::CutList)),
			("zfs-2026-11-02".to_owned(), Some(Origin::Conversation))
		],
		"its own conversation's, by its day among the essays"
	);
	assert_eq!(keys(B).await, [("ext4-2026-11-03".to_owned(), Some(Origin::CutList))], "the refused essay to no one");
}

#[tokio::test]
async fn a_conversation_episode_never_shows_a_withdrawn_essays_title_or_link_for_its_key() {
	let (pool, drive) = (pool().await, Drive::new("cards-essay"));
	sqlx::query(
		"INSERT INTO cards_essay (essay_key, day, sha256, size, body, taken_at) VALUES ('zfs-2026-11-02', '2026-11-02', ?1, 15, CAST('{\"title\":\"Old\"}' AS BLOB), 'then')",
	)
	.bind("0".repeat(64))
	.execute(&pool)
	.await
	.unwrap();
	sqlx::query("INSERT INTO cards_essay_link (essay_key, youtube_id, recorded_at) VALUES ('zfs-2026-11-02', 'oldoldoldol', 'then')")
		.execute(&pool)
		.await
		.unwrap();
	sqlx::query("INSERT INTO cards_essay_video_deletion (essay_key, step, cause, subject_id, note_id, size, deleted_at) VALUES ('zfs-2026-11-02', 'video', 'take-deleted', ?1, 'n', 0, 'then')")
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
	given(&pool, &drive, A, "zfs", "zfs-2026-11-02", "cards-essay", 4).await;
	let listed = list(&pool, Feed::CardsEssay, A, &drive.renders).await.unwrap();
	assert_eq!(
		listed
			.iter()
			.map(|episode| (episode.key.as_str(), episode.origin, episode.title.as_deref(), episode.link.is_some()))
			.collect::<Vec<_>>(),
		[("zfs-2026-11-02", Some(Origin::Conversation), None, false)],
		"its own, unlinked until it is"
	);
}

#[tokio::test]
async fn a_withdrawn_conversation_episodes_step_finished_again_leaves_the_feeds_own_folders_alone() {
	let (pool, drive) = (pool().await, Drive::new("playoff-delta"));
	given(&pool, &drive, A, "pd-sf-offense", KEY, "playoff-delta", 10).await;
	record_link(&pool, Feed::PlayoffDelta, A, &drive.renders, KEY, "https://youtu.be/dQw4w9WgXcQ", NOW)
		.await
		.unwrap();
	assert!(matches!(
		let_go(&pool, Feed::PlayoffDelta, A, drive.folders(), KEY, Step::Video, NOW).await.unwrap(),
		LetGo::Gone(_)
	));
	sqlx::query(
		"INSERT INTO conversation_render_withdrawal (subject_id, conversation_id, version, cause, note_id, withdrawn_at) VALUES (?1, 'pd-sf-offense', 1, 'take-deleted', 'n', ?2)",
	)
	.bind(A)
	.bind(NOW)
	.execute(&pool)
	.await
	.unwrap();
	// What a feed folder of the key's name would hold: none of the episode's.
	let (own, own_input) = (drive.renders.join(KEY), drive.input.join(KEY));
	std::fs::create_dir_all(&own).unwrap();
	std::fs::create_dir_all(&own_input).unwrap();
	std::fs::write(own.join(Feed::PlayoffDelta.video()), [0_u8; 1]).unwrap();
	assert!(matches!(
		let_go(&pool, Feed::PlayoffDelta, A, drive.folders(), KEY, Step::Video, NOW).await.unwrap(),
		LetGo::Gone(_)
	));
	assert!(own.join(Feed::PlayoffDelta.video()).exists() && own_input.exists());
}

#[tokio::test]
async fn an_essay_of_a_withdrawn_linked_conversations_key_shows_its_own_link() {
	let (pool, drive) = (pool().await, Drive::new("cards-essay"));
	given(&pool, &drive, A, "zfs", "zfs-2026-11-02", "cards-essay", 4).await;
	assert_eq!(
		record_link(&pool, Feed::CardsEssay, A, &drive.renders, "zfs-2026-11-02", "https://youtu.be/dQw4w9WgXcQ", NOW)
			.await
			.unwrap(),
		LinkRecorded::Kept("dQw4w9WgXcQ".to_owned())
	);
	let listed = list(&pool, Feed::CardsEssay, A, &drive.renders).await.unwrap();
	assert_eq!(
		listed
			.iter()
			.map(|episode| (episode.origin, episode.link.as_ref().map(|link| link.youtube_id.as_str())))
			.collect::<Vec<_>>(),
		[(Some(Origin::Conversation), Some("dQw4w9WgXcQ"))],
		"the conversation's own, while it holds the key"
	);
	sqlx::query(
		"INSERT INTO conversation_render_withdrawal (subject_id, conversation_id, version, cause, note_id, withdrawn_at) VALUES (?1, 'zfs', 1, 'take-deleted', 'n', ?2)",
	)
	.bind(A)
	.bind(NOW)
	.execute(&pool)
	.await
	.unwrap();
	sqlx::query("INSERT INTO cards_essay (essay_key, day, sha256, size, body, taken_at) VALUES ('zfs-2026-11-02', '2026-11-02', ?1, 2, x'7b7d', 'then')")
		.bind("0".repeat(64))
		.execute(&pool)
		.await
		.unwrap();
	let link = |pool: SqlitePool, renders: PathBuf| async move {
		let listed = list(&pool, Feed::CardsEssay, A, &renders).await.unwrap();
		assert_eq!(
			listed.iter().map(|episode| (episode.key.as_str(), episode.origin)).collect::<Vec<_>>(),
			[("zfs-2026-11-02", Some(Origin::CutList))]
		);
		listed[0].link.as_ref().map(|link| link.youtube_id.clone())
	};
	assert_eq!(link(pool.clone(), drive.renders.clone()).await, None, "not the withdrawn conversation's");
	sqlx::query("INSERT INTO cards_essay_link (essay_key, youtube_id, recorded_at) VALUES ('zfs-2026-11-02', 'essayessay1', 'then')")
		.execute(&pool)
		.await
		.unwrap();
	assert_eq!(link(pool.clone(), drive.renders.clone()).await, Some("essayessay1".to_owned()), "its own once recorded");
}
