//! The owner's own cards essay (paulgsc/some-ui#4472) through every read a
//! phone can make of one, as its account, as another, and as an account that
//! is not there: only its own reaches it, a public essay beside it is
//! anyone's, and no log line carries its title or what it says.

use crate::cards_essays::{Recheck, VIDEO};
use crate::feeds::{renders, videos, Feed};
use crate::renders_again::{self, Again, Asset};
use crate::take_uses;
use call_week_repo::video::Recorded;
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
use std::path::Path;

const OWN: &str = "quickfire-2027-w02-20270118160000000-2027-01-18";
const PUBLIC: &str = "zfs-2026-11-02";
const TITLE: &str = "My-week-in-types";
const PICKED: &str = "I-picked-useMemo";
const NOW: i64 = 1_800_300_000;

async fn homes_two_essays() -> SqlitePool {
	let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
	crate::schema::MIGRATOR.run(&pool).await.unwrap();
	for subject in ["me", "them"] {
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
			.bind(subject)
			.execute(&pool)
			.await
			.unwrap();
	}
	let own = serde_json::json!({
		"schema": "some-ui.cut-list/2", "title": TITLE, "stamp": { "date": "2027-01-18" },
		"shots": [{ "id": "me", "said": PICKED, "spoken": { "role": "spoken", "exchanges": [{ "ask": { "voice": "kokoro", "said": PICKED }, "answer": { "voice": "owner", "take": "why" } }] } }],
	})
	.to_string();
	let item = mailbox_repo::ItemIn {
		folder: "brief",
		name: "cards-essay-quickfire-2027-w02-2027-01-18.json",
		seq: 1,
		sha256: "s",
		body: own.as_bytes(),
	};
	let mut conn = pool.acquire().await.unwrap();
	mailbox_repo::keep_item(&mut conn, "me", item, "2027-01-18T16:00:00.000Z").await.unwrap();
	let public = cards_essay_repo::Essay {
		key: PUBLIC,
		day: "2026-11-02",
		body: br#"{"title":"Snapshots"}"#,
		taken_at: "2026-11-02T16:00:00.000Z",
	};
	cards_essay_repo::keep(&mut conn, &public).await.unwrap();
	drop(conn);
	pool
}

fn again(dir: &Path) -> Again {
	Again {
		folders: renders::Folders {
			feeds: Vec::new(),
			clip_walks: None,
			previews: None,
			cards_essays: Some((dir.join("renders"), dir.join("status"))),
			lane: dir.join("lane"),
		},
		asks: dir.join("asks"),
		asset_status: dir.join("asset-worker"),
		cards_given: dir.join("given"),
		cards: Recheck::for_tests(Some(String::from("me"))),
	}
}

fn write(path: &Path, text: &str) {
	std::fs::create_dir_all(path.parent().unwrap()).unwrap();
	std::fs::write(path, text).unwrap();
}

#[tokio::test]
async fn every_read_of_an_owners_essay_is_its_accounts_alone() {
	let (captured, _guard) = crate::privacy::capture();
	let (pool, dir) = (homes_two_essays().await, tempfile::tempdir().unwrap());
	let (again, made) = (again(dir.path()), dir.path().join("renders"));
	for key in [OWN, PUBLIC] {
		for (file, text) in [(VIDEO, "mp4"), ("description.txt", "0:00 Start"), ("thumbnail.png", "png")] {
			write(&made.join(key).join(file), text);
		}
	}
	for (subject, own) in [("me", true), ("them", false), ("no-such-account", false)] {
		let keys = |own: bool| if own { vec![OWN, PUBLIC] } else { vec![PUBLIC] };

		let listed = videos::list(&pool, Feed::CardsEssay, subject, &made).await.unwrap();
		assert_eq!(listed.iter().map(|each| each.key.as_str()).collect::<Vec<_>>(), keys(own), "the list: {subject}");
		let titles: Vec<_> = listed.iter().filter_map(|each| each.title.as_deref()).collect();
		assert_eq!(titles.contains(&TITLE), own, "the title: {subject}");

		let video = videos::video_file(&pool, Feed::CardsEssay, subject, &made, OWN, None).await.unwrap();
		assert_eq!(video.is_some(), own, "the video: {subject}");
		assert!(
			videos::video_file(&pool, Feed::CardsEssay, subject, &made, PUBLIC, None).await.unwrap().is_some(),
			"{subject}"
		);
		let description = videos::description(&pool, Feed::CardsEssay, subject, &made, OWN).await.unwrap();
		assert_eq!(!matches!(description, videos::Description::Absent), own, "the description: {subject}");

		let board = renders::read(&pool, &again.folders, subject, NOW).await.unwrap();
		assert_eq!(board.done.iter().any(|each| each.key == OWN), own, "the board: {subject}");
		assert!(board.done.iter().any(|each| each.key == PUBLIC), "{subject}");
		let assets = renders_again::assets_of(&pool, &again, subject, Feed::CardsEssay, NOW).await.unwrap();
		assert_eq!(assets.contains_key(OWN), own, "its assets: {subject}");
		let asked = renders_again::produce(&pool, &again, subject, Feed::CardsEssay, OWN, Asset::Video, NOW).await.unwrap();
		assert_eq!(asked.is_some(), own, "Run again: {subject}");
		let thumbnail = renders_again::thumbnail(&pool, &again, subject, Feed::CardsEssay, OWN).await.unwrap();
		assert_eq!(thumbnail.is_some(), own, "the thumbnail: {subject}");

		// The badge is asked for as if the mailbox were the subject's own, so
		// only whose essay it is can hold it back.
		let sources = take_uses::Sources {
			essays: Vec::new(),
			cards_subject: Some(subject.to_owned()),
		};
		let uses = take_uses::of(&mut pool.acquire().await.unwrap(), subject, &sources).await.unwrap();
		assert_eq!(uses.contains_key("why"), own, "the take's badge: {subject}");
	}
	for subject in ["them", "no-such-account"] {
		let mut conn = pool.acquire().await.unwrap();
		let linked = Feed::CardsEssay.record_link(&mut conn, subject, OWN, "dQw4w9WgXcQ", "now").await.unwrap();
		assert!(matches!(linked, Recorded::NoWeek), "the link: {subject}");
	}
	let linked = Feed::CardsEssay
		.record_link(&mut pool.acquire().await.unwrap(), "me", OWN, "dQw4w9WgXcQ", "now")
		.await
		.unwrap();
	assert!(matches!(linked, Recorded::Added));
	for (subject, own) in [("me", true), ("them", false), ("no-such-account", false)] {
		let links = Feed::CardsEssay.links(&mut pool.acquire().await.unwrap(), subject).await.unwrap();
		assert_eq!(links.contains_key(OWN), own, "the link read back: {subject}");
	}
	let lines = captured.lines();
	assert!(!lines.iter().any(|line| line.contains(TITLE) || line.contains(PICKED)), "{lines:#?}");
}

/// `Run again` and the minute's metrics read it whole, and say counts and
/// kinds of it. The passes' own lines are `pass`' tests'.
#[tokio::test]
async fn no_log_line_of_a_recheck_or_the_metrics_carries_what_an_owners_essay_says() {
	let (captured, _guard) = crate::privacy::capture();
	let (pool, dir) = (homes_two_essays().await, tempfile::tempdir().unwrap());
	let again = again(dir.path());
	assert!(matches!(again.cards.refusal(&pool, OWN).await.unwrap(), crate::cards_essays::Rechecked::Refused(_)));
	crate::cards_essays::observe(&pool, &dir.path().join("renders"), &dir.path().join("status")).await.unwrap();
	tracing::info!("the capture reads what is logged");
	let lines = captured.lines();
	assert!(lines.iter().any(|line| line.contains("the capture reads")), "{lines:#?}");
	assert!(!lines.iter().any(|line| line.contains(TITLE) || line.contains(PICKED)), "{lines:#?}");
}

/// What the render lane holds is on every phone's board, but another
/// account's own essay, or its thumbnail, is on none but its owner's; and one
/// no account holds any more is on none.
#[tokio::test]
async fn an_owners_essay_rendering_now_is_on_no_other_accounts_board() {
	let (pool, dir) = (homes_two_essays().await, tempfile::tempdir().unwrap());
	let folders = again(dir.path()).folders;
	for (subject, own) in [("me", true), ("them", false), ("no-such-account", false)] {
		for (key, shown) in [(OWN, own), (PUBLIC, true), ("quickfire-2027-w01-20270111160000000-2027-01-11", false)] {
			for (kind, prefix) in [("cards-essay", ""), ("asset", "thumbnail-cards-essay-")] {
				let state = [
					"id=1\nkind=",
					kind,
					"\nkey=",
					prefix,
					key,
					"\nstate=rendering\nsince=1800299000\nstate_since=1800299000\nyields=0\n",
				]
				.concat();
				write(&folders.lane.join("job.state"), &state);
				let now = renders::read(&pool, &folders, subject, NOW).await.unwrap().now;
				assert_eq!(now.is_some(), shown, "{kind} {key}: {subject}");
			}
		}
	}
}
