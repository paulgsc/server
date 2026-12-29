//! Home's record of the cards essays (CARDS7, #854, paulgsc/some-ui#2979):
//! `cards_essay`, each essay once by its key, append-only, and
//! `cards_essay_link`, each essay's `YouTube` link (paulgsc/some-ui#2999),
//! append-only too, and `cards_essay_video_deletion`, each step of an
//! essay's video going (paulgsc/server#1055): [`withdraw`] when a take its
//! spoken cards play goes from home. The rules are
//! `20261114000100_create_cards_essay.up.sql`'s,
//! `20261115000200_create_cards_essay_link.up.sql`'s and
//! `20261121000200_create_cards_essay_video_deletion.up.sql`'s.
//!
//! **An essay is public or its owner's** (paulgsc/some-ui#4472). One from the
//! mailbox is its owner's: it has no row in `cards_essay`, is read from their
//! `mailbox_item`, and leaves with their account. Its link and its receipt are
//! in `cards_essay_own_link` and `cards_essay_own_deletion`, which leave too.
//! Every read of an essay is through the view `cards_essay_held`, which says
//! whose each is (`20261229000200_create_cards_essay_held.up.sql`). A
//! [`Reader`] says who is asking.

use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;

/// An essay as the repository served it.
#[derive(Debug, Clone, Copy)]
pub struct Essay<'a> {
	/// `<slug>-<YYYY-MM-DD>`: its file's name.
	pub key: &'a str,
	/// The key's day, `YYYY-MM-DD`.
	pub day: &'a str,
	/// The cut list's bytes, exactly as served.
	pub body: &'a [u8],
	/// ISO-8601 UTC, when home took it.
	pub taken_at: &'a str,
}

/// Who reads the essays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader<'a> {
	/// Home's own work (the pass, the tidy, the metrics): every essay that is
	/// public or one account's.
	Home,
	/// An account: the public essays and its own.
	Account(&'a str),
}

impl<'a> Reader<'a> {
	/// The account asking, or `None` for home, as the queries take it.
	const fn account(self) -> Option<&'a str> {
		match self {
			Self::Home => None,
			Self::Account(subject) => Some(subject),
		}
	}
}

/// What [`keep`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
	/// The essay is new to home, and stored.
	Added,
	/// Home already holds an essay of that key: nothing is written.
	Held,
}

/// An essay home holds, and when it took it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldEssay {
	pub key: String,
	pub day: String,
	/// ISO-8601 UTC, as [`Essay::taken_at`] stored it.
	pub taken_at: String,
	/// Whose it is: the account whose mailbox it came from, or `None` for a
	/// public one.
	pub owner: Option<String>,
}

/// The digits of when home received an account's own essay, in its key.
const RECEIVED: usize = 17;

/// The key an account's own essay `key` has in its file's name, or `None` for
/// a public essay's key.
///
/// `cards_essay_own`'s keys have when home received the file before the day,
/// so none is ever another essay's: two of one `<slug>` are told by this.
#[must_use]
pub fn file_key(key: &str) -> Option<String> {
	let (slug, day) = key.split_at_checked(key.len().checked_sub(11)?)?;
	let (slug, received) = slug.rsplit_once('-')?;
	(received.len() == RECEIVED && received.bytes().all(|byte| byte.is_ascii_digit())).then(|| [slug, day].concat())
}

/// The file an account's own essay is in its mailbox's `brief`, by its
/// [`file_key`].
fn item_name(key: &str) -> String {
	["cards-essay-", key, ".json"].concat()
}

/// Lowercase hex SHA-256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
	hex::encode(Sha256::digest(bytes))
}

/// Stores the public `essay` unless home already holds one of its key.
///
/// # Errors
/// A storage failure, an empty body, or an essay the table's checks refuse (a
/// key that is not `<slug>-<YYYY-MM-DD>` of its day).
pub async fn keep(conn: &mut SqliteConnection, essay: &Essay<'_>) -> Result<Kept, sqlx::Error> {
	if essay.body.is_empty() {
		return Err(sqlx::Error::Protocol(String::from("a public cards essay arrived empty")));
	}
	let sha256 = sha256_hex(essay.body);
	let size = i64::try_from(essay.body.len()).unwrap_or(i64::MAX);
	let done = sqlx::query!(
		"INSERT INTO cards_essay (essay_key, day, sha256, size, body, taken_at) VALUES (?, ?, ?, ?, ?, ?)
		 ON CONFLICT (essay_key) DO NOTHING",
		essay.key,
		essay.day,
		sha256,
		size,
		essay.body,
		essay.taken_at,
	)
	.execute(&mut *conn)
	.await?;
	Ok(if done.rows_affected() == 1 { Kept::Added } else { Kept::Held })
}

/// Every essay `reader` may read, oldest day first (then by key): the order
/// the render worker takes them in.
///
/// # Errors
/// A storage failure.
pub async fn held(conn: &mut SqliteConnection, reader: Reader<'_>) -> Result<Vec<HeldEssay>, sqlx::Error> {
	let account = reader.account();
	sqlx::query_as!(
		HeldEssay,
		r#"SELECT essay_key AS "key!: String", day AS "day!: String", taken_at AS "taken_at!: String", subject_id AS "owner?: String"
		   FROM cards_essay_held WHERE subject_id IS NULL OR ?1 IS NULL OR subject_id = ?1 ORDER BY day, essay_key"#,
		account
	)
	.fetch_all(&mut *conn)
	.await
}

/// The essay `key`'s cut list, or `None` when `reader` may read none.
///
/// # Errors
/// A storage failure.
pub async fn body(conn: &mut SqliteConnection, reader: Reader<'_>, key: &str) -> Result<Option<Vec<u8>>, sqlx::Error> {
	Ok(find(conn, reader, key).await?.map(|found| found.body))
}

/// An essay and whose it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
	/// As [`HeldEssay::owner`].
	pub owner: Option<String>,
	/// Its cut list.
	pub body: Vec<u8>,
}

/// The essay `key`, or `None` when `reader` may read none.
///
/// One probe of `cards_essay`'s key; for an account's own, one of
/// `mailbox_item`'s per account in its place.
///
/// # Errors
/// A storage failure.
pub async fn find(conn: &mut SqliteConnection, reader: Reader<'_>, key: &str) -> Result<Option<Found>, sqlx::Error> {
	let Some(name) = file_key(key).map(|key| item_name(&key)) else {
		return sqlx::query_as!(
			Found,
			r#"SELECT NULL AS "owner?: String", body AS "body!: Vec<u8>" FROM cards_essay WHERE essay_key = ?"#,
			key
		)
		.fetch_optional(&mut *conn)
		.await;
	};
	let account = reader.account();
	sqlx::query_as!(
		Found,
		r#"SELECT subject_id AS "owner?: String", body AS "body!: Vec<u8>" FROM cards_essay_own
		   WHERE item_name = ?1 AND essay_key = ?2 AND (?3 IS NULL OR subject_id = ?3)"#,
		name,
		key,
		account
	)
	.fetch_optional(&mut *conn)
	.await
}

/// Whether the file `name` of `subject`'s `brief` reads as an essay of their
/// own (`cards_essay_own`).
///
/// # Errors
/// A storage failure.
pub async fn reads_as_own(conn: &mut SqliteConnection, subject: &str, name: &str) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM cards_essay_own WHERE subject_id = ?1 AND item_name = ?2) AS "own!: bool""#,
		subject,
		name
	)
	.fetch_one(&mut *conn)
	.await
}

/// Whether `reader` may read an essay of `key`.
///
/// # Errors
/// A storage failure.
pub async fn holds(conn: &mut SqliteConnection, reader: Reader<'_>, key: &str) -> Result<bool, sqlx::Error> {
	Ok(find(conn, reader, key).await?.is_some())
}

/// Whether an essay holds `key` and its video is not gone (withdrawn,
/// superseded or let go): the key is still its, so nothing else is given it.
///
/// # Errors
/// A storage failure.
pub async fn holds_live(conn: &mut SqliteConnection, key: &str) -> Result<bool, sqlx::Error> {
	Ok(holds(conn, Reader::Home, key).await? && !is_gone(conn, key).await?)
}

/// The title of each essay `reader` may read, by key.
///
/// Its cut list's top-level `title` when that is a string, extracted by
/// `SQLite` so no body crosses into the server (`SQLite` still parses each one,
/// so a call is O(essays held), as the feed's list already is); `None` for
/// an essay whose cut list has none (or one that is not text). Bytes that
/// are not UTF-8, which `SQLite` lets through, read as `\u{fffd}`, so one such
/// title never fails the others' list.
///
/// # Errors
/// A storage failure.
pub async fn titles(conn: &mut SqliteConnection, reader: Reader<'_>) -> Result<Vec<(String, Option<String>)>, sqlx::Error> {
	let account = reader.account();
	let rows = sqlx::query!(
		r#"SELECT essay_key AS "key!: String",
		          CASE WHEN json_valid(CAST(body AS TEXT))
		               THEN CASE WHEN json_type(CAST(body AS TEXT), '$.title') = 'text'
		                         THEN CAST(json_extract(CAST(body AS TEXT), '$.title') AS BLOB) END
		          END AS "title?: Vec<u8>"
		   FROM cards_essay_held WHERE subject_id IS NULL OR ?1 IS NULL OR subject_id = ?1"#,
		account
	)
	.fetch_all(&mut *conn)
	.await?;
	let text = |title: Vec<u8>| String::from_utf8_lossy(&title).into_owned();
	Ok(rows.into_iter().map(|row| (row.key, row.title.map(text))).collect())
}

/// What [`record_link`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linked {
	/// The link is new for the essay, and kept.
	Added,
	/// The essay already holds this video's link: nothing is written.
	Held,
	/// Home holds no essay of that key.
	NoEssay,
}

/// A link recorded for an essay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
	/// The essay's key.
	pub key: String,
	/// The video's 11-character id.
	pub youtube_id: String,
	/// ISO-8601 UTC, when home recorded it.
	pub recorded_at: String,
}

/// Records `youtube_id` as the essay `key`'s link for `subject`, once per
/// video: a public essay's in `cards_essay_link`, an owner's own in
/// `cards_essay_own_link`, which leaves with their account.
///
/// # Errors
/// A storage failure, or an id the table's checks refuse.
pub async fn record_link(conn: &mut SqliteConnection, subject: &str, key: &str, youtube_id: &str, now: &str) -> Result<Linked, sqlx::Error> {
	let owner = find(conn, Reader::Account(subject), key).await?.map(|found| found.owner);
	let done = match owner {
		None => return Ok(Linked::NoEssay),
		Some(Some(_)) => {
			sqlx::query!(
				"INSERT INTO cards_essay_own_link (subject_id, essay_key, youtube_id, recorded_at) VALUES (?, ?, ?, ?)
				 ON CONFLICT (subject_id, essay_key, youtube_id) DO NOTHING",
				subject,
				key,
				youtube_id,
				now,
			)
			.execute(&mut *conn)
			.await?
		}
		Some(None) => {
			sqlx::query!(
				"INSERT INTO cards_essay_link (essay_key, youtube_id, recorded_at) VALUES (?, ?, ?)
				 ON CONFLICT (essay_key, youtube_id) DO NOTHING",
				key,
				youtube_id,
				now,
			)
			.execute(&mut *conn)
			.await?
		}
	};
	Ok(if done.rows_affected() == 1 { Linked::Added } else { Linked::Held })
}

/// Every link `reader` may read, by essay, oldest first within each: the last
/// of an essay's is its link now.
///
/// # Errors
/// A storage failure.
pub async fn links(conn: &mut SqliteConnection, reader: Reader<'_>) -> Result<Vec<Link>, sqlx::Error> {
	let account = reader.account();
	sqlx::query_as!(
		Link,
		r#"SELECT essay_key AS "key!: String", youtube_id AS "youtube_id!: String", recorded_at AS "recorded_at!: String"
		   FROM (SELECT essay_key, youtube_id, recorded_at FROM cards_essay_link
		         UNION ALL
		         SELECT essay_key, youtube_id, recorded_at FROM cards_essay_own_link WHERE ?1 IS NULL OR subject_id = ?1)
		   ORDER BY essay_key, recorded_at, youtube_id"#,
		account
	)
	.fetch_all(&mut *conn)
	.await
}

/// An essay withdrawn because a take it plays went from home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Withdrawn {
	pub key: String,
	/// The deleted take's voice-note id.
	pub note: String,
	/// The bytes that went, video and rest together.
	pub size: i64,
	/// The link it had, if it had one.
	pub youtube_id: Option<String>,
	pub deleted_at: String,
}

/// Withdraws the essay `key` for `subject`'s deleted take `note`; whether
/// it did.
///
/// A public essay's receipts are both steps', in the caller's transaction, as
/// the Rust Rounds essay's are (`rust_round_repo::essay_video::withdraw`); an
/// owner's own is one, in `cards_essay_own_deletion`; each with the link it
/// had. An essay already gone (withdrawn, or let go) keeps what it has.
///
/// # Errors
/// A storage failure, an essay home does not hold, or an owner's own that is
/// not `subject`'s.
pub async fn withdraw(conn: &mut SqliteConnection, key: &str, subject: &str, note: &str, size: i64, now: &str) -> Result<bool, sqlx::Error> {
	let owner = held_owner(conn, Reader::Account(subject), key).await?;
	if is_gone(conn, key).await? {
		// Gone already: its video went, and with it the takes it played.
		return Ok(false);
	}
	// Oldest first within each essay, so its newest is the last.
	let link = links(conn, Reader::Account(subject))
		.await?
		.into_iter()
		.rev()
		.find(|link| link.key == key)
		.map(|link| link.youtube_id);
	if owner.is_some() {
		sqlx::query!(
			"INSERT INTO cards_essay_own_deletion (subject_id, essay_key, cause, youtube_id, note_id, size, deleted_at)
			 VALUES (?, ?, 'take-deleted', ?, ?, ?, ?)",
			subject,
			key,
			link,
			note,
			size,
			now,
		)
		.execute(&mut *conn)
		.await?;
		return Ok(true);
	}
	for (step, bytes) in [("video", size), ("rest", 0)] {
		sqlx::query!(
			"INSERT INTO cards_essay_video_deletion (essay_key, step, cause, subject_id, youtube_id, note_id, size, deleted_at)
			 VALUES (?, ?, 'take-deleted', ?, ?, ?, ?, ?)",
			key,
			step,
			subject,
			link,
			note,
			bytes,
			now,
		)
		.execute(&mut *conn)
		.await?;
	}
	Ok(true)
}

/// Whose the essay `key` is, one `reader` may read and home must hold.
async fn held_owner(conn: &mut SqliteConnection, reader: Reader<'_>, key: &str) -> Result<Option<String>, sqlx::Error> {
	find(conn, reader, key).await?.map(|found| found.owner).ok_or(sqlx::Error::RowNotFound)
}

/// Every essay withdrawn for `subject`'s deleted take, by key.
///
/// # Errors
/// A storage failure.
pub async fn withdrawn(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<Withdrawn>, sqlx::Error> {
	sqlx::query_as!(
		Withdrawn,
		r#"SELECT essay_key AS "key!: String", note_id AS "note!: String", size AS "size!: i64", youtube_id AS "youtube_id?: String", deleted_at AS "deleted_at!: String"
		   FROM (SELECT essay_key, note_id, size, youtube_id, deleted_at FROM cards_essay_video_deletion
		         WHERE subject_id = ?1 AND cause = 'take-deleted' AND step = 'video'
		         UNION ALL
		         SELECT essay_key, note_id, size, youtube_id, deleted_at FROM cards_essay_own_deletion
		         WHERE subject_id = ?1 AND cause = 'take-deleted')
		   ORDER BY essay_key"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await
}

/// Lets the essay `key` go because a later essay of its slug, and its
/// owner's, replaced it before its video was made (CE1, server#1285);
/// whether it did.
///
/// A public essay's receipts are both steps', cause `superseded`, naming no
/// one; an owner's own is one, theirs. In the caller's transaction; `size` is
/// what of it the worker held. An essay already gone keeps what it has. The
/// caller has checked it has no video: one that does is never superseded.
///
/// # Errors
/// A storage failure, or an essay home does not hold.
pub async fn supersede(conn: &mut SqliteConnection, key: &str, size: i64, now: &str) -> Result<bool, sqlx::Error> {
	let owner = held_owner(conn, Reader::Home, key).await?;
	if is_gone(conn, key).await? {
		return Ok(false);
	}
	if let Some(subject) = owner {
		sqlx::query!(
			"INSERT INTO cards_essay_own_deletion (subject_id, essay_key, cause, size, deleted_at) VALUES (?, ?, 'superseded', ?, ?)",
			subject,
			key,
			size,
			now,
		)
		.execute(&mut *conn)
		.await?;
		return Ok(true);
	}
	for (step, bytes) in [("video", 0), ("rest", size)] {
		sqlx::query!(
			"INSERT INTO cards_essay_video_deletion (essay_key, step, cause, size, deleted_at) VALUES (?, ?, 'superseded', ?, ?)",
			key,
			step,
			bytes,
			now,
		)
		.execute(&mut *conn)
		.await?;
	}
	Ok(true)
}

/// Whether the essay `key` has a receipt of either kind.
async fn is_gone(conn: &mut SqliteConnection, key: &str) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM cards_essay_video_deletion WHERE essay_key = ?1)
		       OR EXISTS (SELECT 1 FROM cards_essay_own_deletion WHERE essay_key = ?1) AS "gone!: bool""#,
		key
	)
	.fetch_one(&mut *conn)
	.await
}

/// The essays whose every file goes at once, by key.
///
/// Those withdrawn for a deleted take, or superseded by a later essay of
/// their slug (`cards_essays::pass::tidy`), unlike a let-go's, which goes
/// step by step.
///
/// # Errors
/// A storage failure.
pub async fn withdrawn_keys(conn: &mut SqliteConnection) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT essay_key AS "key!: String" FROM cards_essay_video_deletion WHERE cause IN ('take-deleted', 'superseded') AND step = 'video'
		   UNION SELECT essay_key FROM cards_essay_own_deletion ORDER BY 1"#
	)
	.fetch_all(&mut *conn)
	.await
}

/// The essays superseded by a later essay of their slug, by key: the tidy
/// keeps a video a public one of them has after all, while no take it plays
/// is deleted (`cards_essays::pass::tidy`).
///
/// # Errors
/// A storage failure.
pub async fn superseded_keys(conn: &mut SqliteConnection) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT essay_key AS "key!: String" FROM cards_essay_video_deletion WHERE cause = 'superseded' AND step = 'video'
		   UNION SELECT essay_key FROM cards_essay_own_deletion WHERE cause = 'superseded' ORDER BY 1"#
	)
	.fetch_all(&mut *conn)
	.await
}

/// The essays whose video went, withdrawn, superseded or (once
/// some-ui#2999 lets one go) let go: the render worker is never given them again, and no list
/// shows them. Keys alone, whoever's it was.
///
/// # Errors
/// A storage failure.
pub async fn gone(conn: &mut SqliteConnection) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT essay_key AS "key!: String" FROM cards_essay_video_deletion WHERE step = 'video'
		   UNION SELECT essay_key FROM cards_essay_own_deletion ORDER BY 1"#
	)
	.fetch_all(&mut *conn)
	.await
}

#[cfg(test)]
mod tests {
	use super::*;
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	fn essay<'a>(key: &'a str, body: &'a [u8], taken_at: &'a str) -> Essay<'a> {
		Essay {
			key,
			day: &key[key.len() - 10..],
			body,
			taken_at,
		}
	}

	#[tokio::test]
	async fn an_essay_is_kept_once_as_served() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		let first = br#"{"schema":"some-ui.cut-list/2"}"#;
		let at = "2026-11-14T08:00:00.000Z";
		assert_eq!(keep(&mut conn, &essay("rust-scratchpad-2026-11-14", first, at)).await.unwrap(), Kept::Added);
		let edited = br#"{"schema":"some-ui.cut-list/2","edited":true}"#;
		let later = "2026-11-14T09:00:00.000Z";
		assert_eq!(
			keep(&mut conn, &essay("rust-scratchpad-2026-11-14", edited, later)).await.unwrap(),
			Kept::Held,
			"an edit is not taken"
		);
		assert_eq!(body(&mut conn, Reader::Home, "rust-scratchpad-2026-11-14").await.unwrap().as_deref(), Some(&first[..]));
		assert_eq!(keep(&mut conn, &essay("zfs-2026-11-02", edited, later)).await.unwrap(), Kept::Added);
		assert_eq!(keep(&mut conn, &essay("nixos-upgrade-2026-11-14", edited, later)).await.unwrap(), Kept::Added);

		let keys: Vec<String> = held(&mut conn, Reader::Home).await.unwrap().into_iter().map(|held| held.key).collect();
		assert_eq!(keys, ["zfs-2026-11-02", "nixos-upgrade-2026-11-14", "rust-scratchpad-2026-11-14"], "by day, not by name");
	}

	/// A cut list stamped `day`, titled so two are told apart.
	fn cut_list(title: &str, day: &str) -> String {
		["{\"schema\":\"some-ui.cut-list/2\",\"title\":\"", title, "\",\"stamp\":{\"date\":\"", day, "\"}}"].concat()
	}

	async fn account(conn: &mut SqliteConnection, subject: &str) {
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
			.bind(subject)
			.execute(&mut *conn)
			.await
			.unwrap();
	}

	/// `body` in `subject`'s `brief` as `name`, received at 16:00 on the 18th.
	async fn file(conn: &mut SqliteConnection, subject: &str, name: &str, body: &[u8]) {
		file_at(conn, subject, name, body, "2027-01-18T16:00:00.000Z").await;
	}

	async fn file_at(conn: &mut SqliteConnection, subject: &str, name: &str, body: &[u8], pulled_at: &str) {
		sqlx::query(
			"INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at)
			 VALUES (?1, 'brief', ?2, (SELECT COUNT(*) + 1 FROM mailbox_item), 's', length(?3), ?3, ?4)",
		)
		.bind(subject)
		.bind(name)
		.bind(body)
		.bind(pulled_at)
		.execute(&mut *conn)
		.await
		.unwrap();
	}

	/// An essay from a mailbox is read by its account and home alone, and by
	/// no one once its account is gone, when its body, link and receipt are gone too. `cards_essay` never has
	/// a row of it, so a binary that reads that table alone never shows it.
	#[tokio::test]
	async fn a_private_essay_is_its_accounts_alone_and_leaves_whole_with_it() {
		const FILE: &str = "cards-essay-quickfire-2027-w02-2027-01-18.json";
		const KEY: &str = "quickfire-2027-w02-20270118160000000-2027-01-18";
		const THEIRS: &str = "quickfire-2027-w02-20270118161500123-2027-01-18";
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		for subject in ["a", "b"] {
			account(&mut conn, subject).await;
		}
		let week = cut_list("My week", "2027-01-18");
		file(&mut conn, "a", FILE, week.as_bytes()).await;
		for (who, reader, reads) in [
			("home", Reader::Home, true),
			("the owner", Reader::Account("a"), true),
			("another account", Reader::Account("b"), false),
		] {
			assert_eq!(holds(&mut conn, reader, KEY).await.unwrap(), reads, "{who}");
			assert_eq!(body(&mut conn, reader, KEY).await.unwrap().is_some(), reads, "{who}");
			let owners: Vec<_> = held(&mut conn, reader).await.unwrap().into_iter().map(|essay| essay.owner).collect();
			assert_eq!(owners.len(), usize::from(reads), "{who}");
			assert!(owners.iter().all(|owner| owner.as_deref() == Some("a")), "{who}");
			assert_eq!(titles(&mut conn, reader).await.unwrap().len(), usize::from(reads), "{who}");
		}
		let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cards_essay").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(rows, 0, "an older binary reads this table alone");

		assert_eq!(record_link(&mut conn, "b", KEY, "dQw4w9WgXcQ", "now").await.unwrap(), Linked::NoEssay);
		assert_eq!(record_link(&mut conn, "a", KEY, "dQw4w9WgXcQ", "now").await.unwrap(), Linked::Added);
		assert_eq!(record_link(&mut conn, "a", KEY, "dQw4w9WgXcQ", "now").await.unwrap(), Linked::Held);
		for (who, reader, reads) in [
			("home", Reader::Home, 1),
			("the owner", Reader::Account("a"), 1),
			("another account", Reader::Account("b"), 0),
		] {
			assert_eq!(links(&mut conn, reader).await.unwrap().len(), reads, "{who}");
		}

		// The same file reaches another account: another essay, theirs alone.
		file_at(&mut conn, "b", FILE, week.as_bytes(), "2027-01-18T16:15:00.123Z").await;
		for (who, reader, mine, theirs) in [
			("home", Reader::Home, true, true),
			("the owner", Reader::Account("a"), true, false),
			("another account", Reader::Account("b"), false, true),
		] {
			assert_eq!(holds(&mut conn, reader, KEY).await.unwrap(), mine, "{who}");
			assert_eq!(holds(&mut conn, reader, THEIRS).await.unwrap(), theirs, "{who}");
			assert_eq!(held(&mut conn, reader).await.unwrap().len(), usize::from(mine) + usize::from(theirs), "{who}");
		}

		assert!(withdraw(&mut conn, KEY, "b", "note-1", 5, "t").await.is_err(), "not theirs to withdraw");
		assert!(holds_live(&mut conn, KEY).await.unwrap());
		assert!(withdraw(&mut conn, KEY, "a", "note-1", 5, "t").await.unwrap());
		assert!(!withdraw(&mut conn, KEY, "a", "note-2", 5, "t").await.unwrap(), "once");
		assert!(!supersede(&mut conn, KEY, 5, "t").await.unwrap(), "gone already");
		assert!(!holds_live(&mut conn, KEY).await.unwrap());
		assert_eq!(gone(&mut conn).await.unwrap(), [KEY]);
		assert_eq!(withdrawn_keys(&mut conn).await.unwrap(), [KEY]);
		let mine = withdrawn(&mut conn, "a").await.unwrap();
		assert_eq!((mine[0].note.as_str(), mine[0].youtube_id.as_deref(), mine[0].size), ("note-1", Some("dQw4w9WgXcQ"), 5));
		assert!(withdrawn(&mut conn, "b").await.unwrap().is_empty());
		for table in ["cards_essay_own_link", "cards_essay_own_deletion"] {
			for statement in [["UPDATE ", table, " SET essay_key = 'x'"].concat(), ["DELETE FROM ", table].concat()] {
				assert!(sqlx::query(sqlx::AssertSqlSafe(statement.clone())).execute(&mut *conn).await.is_err(), "{statement}");
			}
		}

		sqlx::query("DELETE FROM account").execute(&mut *conn).await.unwrap();
		assert_eq!(body(&mut conn, Reader::Home, KEY).await.unwrap(), None);
		assert!(links(&mut conn, Reader::Home).await.unwrap().is_empty());
		assert!(gone(&mut conn).await.unwrap().is_empty());
		let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_item").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(left, 0);
	}

	/// A public essay and an owner's of the same slug and day are two essays,
	/// whichever came first, and stay two when the account goes. A public
	/// essay with no body is refused.
	#[tokio::test]
	async fn a_public_essay_and_an_owners_of_one_name_never_meet() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		account(&mut conn, "a").await;
		let own = cut_list("mine", "2027-01-18");
		assert_eq!(keep(&mut conn, &essay("one-2027-01-18", b"public", "now")).await.unwrap(), Kept::Added);
		for name in ["one-2027-01-18", "two-2027-01-18"] {
			file(&mut conn, "a", &item_name(name), own.as_bytes()).await;
		}
		assert_eq!(keep(&mut conn, &essay("two-2027-01-18", b"public", "now")).await.unwrap(), Kept::Added);
		for name in ["one", "two"] {
			let (public, mine) = ([name, "-2027-01-18"].concat(), [name, "-20270118160000000-2027-01-18"].concat());
			for (who, reader) in [("home", Reader::Home), ("the owner", Reader::Account("a")), ("another account", Reader::Account("b"))] {
				assert_eq!(body(&mut conn, reader, &public).await.unwrap().as_deref(), Some(&b"public"[..]), "{who}");
			}
			assert_eq!(body(&mut conn, Reader::Account("a"), &mine).await.unwrap().as_deref(), Some(own.as_bytes()));
			assert_eq!(body(&mut conn, Reader::Account("b"), &mine).await.unwrap(), None);
			assert_eq!(file_key(&mine).as_deref(), Some(public.as_str()));
			assert_eq!(file_key(&public), None);
		}
		sqlx::query("DELETE FROM account").execute(&mut *conn).await.unwrap();
		let left: Vec<_> = held(&mut conn, Reader::Home).await.unwrap().into_iter().map(|essay| essay.key).collect();
		assert_eq!(left, ["one-2027-01-18", "two-2027-01-18"]);

		assert!(keep(&mut conn, &essay("empty-2027-01-18", b"", "now")).await.is_err());
		assert!(!holds(&mut conn, Reader::Home, "empty-2027-01-18").await.unwrap());
	}

	/// The file is all there is of an owner's essay, so nothing but their
	/// account's deletion takes it; another brief of theirs has no such rule.
	#[tokio::test]
	async fn an_owners_essay_goes_only_with_their_account() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		account(&mut conn, "a").await;
		file(&mut conn, "a", &item_name("week-2027-01-18"), cut_list("w", "2027-01-18").as_bytes()).await;
		file(&mut conn, "a", "digest-2027-01-18.json", b"{}").await;
		assert!(sqlx::query("DELETE FROM mailbox_item").execute(&mut *conn).await.is_err());
		sqlx::query("DELETE FROM mailbox_item WHERE name LIKE 'digest-%'").execute(&mut *conn).await.unwrap();
		assert!(holds(&mut conn, Reader::Account("a"), "week-20270118160000000-2027-01-18").await.unwrap());
		sqlx::query("DELETE FROM account").execute(&mut *conn).await.unwrap();
		let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_item").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(left, 0);
	}

	/// An image from before owners' essays, run on this schema: its own
	/// queries, word for word, list no private essay and give none to the
	/// worker, and take and list public ones, one of a private's name included.
	#[tokio::test]
	async fn an_older_home_on_this_schema_lists_no_private_essay_and_takes_public_ones() {
		const TAKE: &str = "INSERT INTO cards_essay (essay_key, day, sha256, size, body, taken_at) VALUES (?, ?, ?, ?, ?, ?)
		 ON CONFLICT (essay_key) DO NOTHING";
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		account(&mut conn, "a").await;
		file(&mut conn, "a", &item_name("week-2027-01-18"), cut_list("w", "2027-01-18").as_bytes()).await;
		for key in ["zfs-2027-01-18", "week-2027-01-18"] {
			let body = cut_list("public", "2027-01-18");
			let done = sqlx::query(TAKE)
				.bind(key)
				.bind("2027-01-18")
				.bind(sha256_hex(body.as_bytes()))
				.bind(i64::try_from(body.len()).unwrap())
				.bind(body.as_bytes())
				.bind("t")
				.execute(&mut *conn)
				.await
				.unwrap();
			assert_eq!(done.rows_affected(), 1, "{key}");
		}
		let listed: Vec<(String, String, String)> =
			sqlx::query_as(r#"SELECT essay_key AS "key!", day AS "day!", taken_at AS "taken_at!" FROM cards_essay ORDER BY day, essay_key"#)
				.fetch_all(&mut *conn)
				.await
				.unwrap();
		assert_eq!(listed.iter().map(|(key, ..)| key.as_str()).collect::<Vec<_>>(), ["week-2027-01-18", "zfs-2027-01-18"]);
		let private: Option<Vec<u8>> = sqlx::query_scalar("SELECT body FROM cards_essay WHERE essay_key = ?")
			.bind("week-20270118160000000-2027-01-18")
			.fetch_optional(&mut *conn)
			.await
			.unwrap();
		assert_eq!(private, None);
	}

	/// A title that is not all UTF-8 is read as far as it is, and fails no list.
	#[tokio::test]
	async fn a_title_that_does_not_decode_fails_no_other() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		account(&mut conn, "a").await;
		let mut raw = cut_list("?", "2027-01-18").into_bytes();
		let at = raw.iter().position(|byte| *byte == b'?').unwrap();
		raw[at] = 0xff;
		file(&mut conn, "a", &item_name("raw-2027-01-18"), &raw).await;
		file(&mut conn, "a", &item_name("lone-2027-01-18"), cut_list("\\ud800", "2027-01-18").as_bytes()).await;
		file(&mut conn, "a", &item_name("week-2027-01-18"), cut_list("My week", "2027-01-18").as_bytes()).await;
		let mut titles: Vec<_> = titles(&mut conn, Reader::Account("a")).await.unwrap().into_iter().map(|(_, title)| title).collect();
		titles.sort();
		assert_eq!(titles.len(), 3);
		assert_eq!(titles[0].as_deref(), Some("My week"));
		assert!(titles[1..].iter().flatten().all(|title| title.starts_with('\u{fffd}')), "{titles:?}");
	}

	/// Letting an owner's own go names them, in their own table.
	#[tokio::test]
	async fn an_owners_essay_is_superseded_in_their_own_receipts() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		account(&mut conn, "a").await;
		file(&mut conn, "a", &item_name("week-2027-01-18"), cut_list("w", "2027-01-18").as_bytes()).await;
		assert!(supersede(&mut conn, "week-20270118160000000-2027-01-18", 7, "t").await.unwrap());
		assert_eq!(superseded_keys(&mut conn).await.unwrap(), ["week-20270118160000000-2027-01-18"]);
		assert!(withdrawn(&mut conn, "a").await.unwrap().is_empty(), "no take of theirs did it");
		let public: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cards_essay_video_deletion").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(public, 0);
	}

	/// No read scans the mailbox, which holds every take's files.
	#[tokio::test]
	async fn no_read_of_an_essay_scans_the_mailbox() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		for read in ["SELECT * FROM cards_essay_held", "SELECT * FROM cards_essay_own WHERE item_name = 'x'"] {
			let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(["EXPLAIN QUERY PLAN ", read].concat()))
				.fetch_all(&mut *conn)
				.await
				.unwrap();
			let mailbox: Vec<_> = plan.iter().map(|(.., step)| step).filter(|step| step.contains(" item")).collect();
			assert!(!mailbox.is_empty(), "{plan:?}");
			assert!(mailbox.iter().all(|step| step.contains("subject_id=? AND folder=? AND name")), "{read}: {mailbox:?}");
		}
	}

	#[tokio::test]
	async fn an_essay_is_held_by_its_key_and_titled_by_its_cut_list() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		let at = "2026-11-14T08:00:00.000Z";
		keep(&mut conn, &essay("nixos-upgrade-2026-11-14", br#"{"title":"A machine upgrades itself"}"#, at))
			.await
			.unwrap();
		keep(&mut conn, &essay("zfs-2026-11-02", br#"{"schema":"some-ui.cut-list/2"}"#, at)).await.unwrap();
		keep(&mut conn, &essay("btrfs-2026-11-03", br#"{"title":7}"#, at)).await.unwrap();
		keep(&mut conn, &essay("ext4-2026-11-04", b"not json", at)).await.unwrap();
		assert!(holds(&mut conn, Reader::Home, "zfs-2026-11-02").await.unwrap());
		assert!(!holds(&mut conn, Reader::Home, "zfs-2026-11-03").await.unwrap());
		let mut titles = titles(&mut conn, Reader::Home).await.unwrap();
		titles.sort();
		assert_eq!(
			titles,
			[
				(String::from("btrfs-2026-11-03"), None),
				(String::from("ext4-2026-11-04"), None),
				(String::from("nixos-upgrade-2026-11-14"), Some(String::from("A machine upgrades itself"))),
				(String::from("zfs-2026-11-02"), None),
			],
			"a title only where the cut list has one that is text"
		);
	}

	#[tokio::test]
	async fn a_key_that_is_not_its_day_is_refused() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		for key in ["NixOS-2026-11-14", "../etc-2026-11-14", "x_y-2026-11-14"] {
			assert!(keep(&mut conn, &essay(key, b"{}", "t")).await.is_err(), "{key} is refused");
		}
		let mismatched = Essay {
			key: "nixos-2026-11-14",
			day: "2026-11-15",
			body: b"{}",
			taken_at: "t",
		};
		assert!(keep(&mut conn, &mismatched).await.is_err(), "a day that is not the key's is refused");
	}

	/// CE1 (server#1285): a superseded essay leaves both receipts once,
	/// naming no one, and is gone from every list; the receipt is kept for
	/// good.
	#[tokio::test]
	async fn a_superseded_essay_is_gone_once_and_kept_for_good() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		keep(&mut conn, &essay("merge-queue-2026-11-23", b"{}", "2026-11-23T08:00:00.000Z")).await.unwrap();
		assert!(supersede(&mut conn, "merge-queue-2026-11-23", 7, "2026-11-29T08:00:00.000Z").await.unwrap());
		assert!(!supersede(&mut conn, "merge-queue-2026-11-23", 7, "2026-11-29T09:00:00.000Z").await.unwrap(), "once");
		assert_eq!(gone(&mut conn).await.unwrap(), ["merge-queue-2026-11-23"]);
		assert_eq!(withdrawn_keys(&mut conn).await.unwrap(), ["merge-queue-2026-11-23"], "its files go at once");
		assert!(supersede(&mut conn, "never-held-2026-11-23", 0, "t").await.is_err(), "only an essay home holds");
		let delete = sqlx::query("DELETE FROM cards_essay_video_deletion").execute(&mut *conn).await;
		assert!(delete.is_err(), "a receipt naming no one is kept for good");
		let shaped = sqlx::query(
			"INSERT INTO cards_essay_video_deletion (essay_key, step, cause, note_id, size, deleted_at) VALUES ('merge-queue-2026-11-23', 'video', 'superseded', 'n', 0, 't')",
		)
		.execute(&mut *conn)
		.await;
		assert!(shaped.is_err(), "a superseded receipt names no note");
	}

	/// The rebuild that added `superseded` keeps every row as it was and every
	/// trigger (docs/schema.md invariant 2), and its down refuses once a
	/// `superseded` receipt stands.
	#[tokio::test]
	async fn the_rebuild_keeps_every_receipt_and_trigger() {
		// The newest migration before the rebuild: undoing to it runs the rebuild's down.
		const BEFORE: i64 = 20_261_129_000_100;
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		keep(&mut conn, &essay("zfs-2026-11-02", b"{}", "2026-11-14T08:00:00.000Z")).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES ('s', x'73')")
			.execute(&mut *conn)
			.await
			.unwrap();
		withdraw(&mut conn, "zfs-2026-11-02", "s", "note-1", 42, "2026-11-20T08:00:00.000Z").await.unwrap();
		drop(conn);
		let rows = |pool: SqlitePool| async move {
			sqlx::query_as::<_, (String, String, String, Option<String>, Option<String>, Option<String>, i64, String)>(
				"SELECT essay_key, step, cause, subject_id, youtube_id, note_id, size, deleted_at FROM cards_essay_video_deletion ORDER BY rowid",
			)
			.fetch_all(&pool)
			.await
			.unwrap()
		};
		// The table and every trigger naming it, as SQLite keeps them: a rename
		// quotes the table's new name, so quotes are not compared.
		let schema = |pool: SqlitePool| async move {
			sqlx::query_as::<_, (String, String, String)>(
				"SELECT type, name, sql FROM sqlite_master WHERE type IN ('table', 'trigger') AND (tbl_name = 'cards_essay_video_deletion' OR sql LIKE '%cards_essay_video_deletion%') ORDER BY type, name",
			)
			.fetch_all(&pool)
			.await
			.unwrap()
			.into_iter()
			.map(|(kind, name, sql)| (kind, name, sql.replace('"', "")))
			.collect::<Vec<_>>()
		};
		let before = rows(pool.clone()).await;
		assert_eq!(before.len(), 2);
		let widened = schema(pool.clone()).await;
		assert_eq!(widened.iter().filter(|(kind, ..)| kind == "trigger").count(), 5, "every trigger stands");
		MIGRATOR.undo(&pool, BEFORE).await.unwrap();
		assert_eq!(rows(pool.clone()).await, before, "down keeps every row");
		let narrowed = schema(pool.clone()).await;
		assert_eq!(narrowed.len(), widened.len(), "down keeps every trigger");
		assert!(narrowed.iter().all(|(.., sql)| !sql.contains("superseded")), "down is the original's CHECK");
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(rows(pool.clone()).await, before, "up keeps every row, as it was");
		assert_eq!(schema(pool.clone()).await, widened, "up again is the same schema");
		let update = sqlx::query("UPDATE cards_essay_video_deletion SET size = 0").execute(&pool).await;
		assert!(update.is_err(), "still append-only");
		let mut conn = pool.acquire().await.unwrap();
		keep(&mut conn, &essay("ext4-2026-11-04", b"{}", "2026-11-14T08:00:00.000Z")).await.unwrap();
		drop(conn);
		let rest_first = sqlx::query("INSERT INTO cards_essay_video_deletion (essay_key, step, cause, size, deleted_at) VALUES ('ext4-2026-11-04', 'rest', 'superseded', 0, 't')")
			.execute(&pool)
			.await;
		assert!(rest_first.is_err(), "rest still only after its video");
		let unlinked = sqlx::query(
			"INSERT INTO cards_essay_video_deletion (essay_key, step, cause, youtube_id, size, deleted_at) VALUES ('ext4-2026-11-04', 'video', 'let-go', 'dQw4w9WgXcQ', 0, 't')",
		)
		.execute(&pool)
		.await;
		assert!(unlinked.is_err(), "a let-go still needs its link");
		sqlx::query("DELETE FROM account WHERE subject_id = 's'").execute(&pool).await.unwrap();
		assert!(rows(pool.clone()).await.is_empty(), "a take-deleted receipt still leaves with its account");

		let mut conn = pool.acquire().await.unwrap();
		keep(&mut conn, &essay("merge-queue-2026-11-23", b"{}", "2026-11-23T08:00:00.000Z")).await.unwrap();
		supersede(&mut conn, "merge-queue-2026-11-23", 0, "2026-11-29T08:00:00.000Z").await.unwrap();
		drop(conn);
		assert!(MIGRATOR.undo(&pool, BEFORE).await.is_err(), "a superseded receipt refuses the rollback");
		// Asked of the table: the newer migrations' tables are undone by now.
		let kept = rows(pool.clone()).await;
		assert!(
			kept.iter().all(|(key, _, cause, ..)| key == "merge-queue-2026-11-23" && cause == "superseded"),
			"and nothing went"
		);
		assert_eq!(kept.len(), 2);
	}

	#[tokio::test]
	async fn no_kept_essay_is_rewritten_or_deleted() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		keep(&mut conn, &essay("nixos-upgrade-2026-11-14", b"{}", "2026-11-14T08:00:00.000Z")).await.unwrap();
		let update = sqlx::query("UPDATE cards_essay SET body = x'00'").execute(&mut *conn).await;
		assert!(update.is_err(), "UPDATE is refused");
		let delete = sqlx::query("DELETE FROM cards_essay").execute(&mut *conn).await;
		assert!(delete.is_err(), "DELETE is refused");
		assert_eq!(held(&mut conn, Reader::Home).await.unwrap().len(), 1);
	}

	#[tokio::test]
	async fn a_link_is_kept_once_per_video_only_for_an_essay_held_and_never_rewritten() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		keep(&mut conn, &essay("zfs-2026-11-02", b"{}", "2026-11-14T08:00:00.000Z")).await.unwrap();
		let (first, second) = ("dQw4w9WgXcQ", "aaaaaaaaaaa");
		assert_eq!(
			record_link(&mut conn, "a", "zfs-2026-11-02", first, "2026-11-15T08:00:00.000Z").await.unwrap(),
			Linked::Added
		);
		assert_eq!(
			record_link(&mut conn, "a", "zfs-2026-11-02", first, "2026-11-15T09:00:00.000Z").await.unwrap(),
			Linked::Held
		);
		assert_eq!(
			record_link(&mut conn, "a", "zfs-2026-11-02", second, "2026-11-15T10:00:00.000Z").await.unwrap(),
			Linked::Added
		);
		assert_eq!(
			record_link(&mut conn, "a", "ext4-2026-11-03", first, "2026-11-15T10:00:00.000Z").await.unwrap(),
			Linked::NoEssay
		);
		assert!(record_link(&mut conn, "a", "zfs-2026-11-02", "not-an-id", "t").await.is_err(), "the table checks the id");
		let links = links(&mut conn, Reader::Home).await.unwrap();
		assert_eq!(
			links
				.iter()
				.map(|link| (link.key.as_str(), link.youtube_id.as_str(), link.recorded_at.as_str()))
				.collect::<Vec<_>>(),
			[
				("zfs-2026-11-02", first, "2026-11-15T08:00:00.000Z"),
				("zfs-2026-11-02", second, "2026-11-15T10:00:00.000Z")
			],
			"oldest first, a repeat kept as first recorded"
		);
		assert!(
			sqlx::query("UPDATE cards_essay_link SET recorded_at = 'x'").execute(&mut *conn).await.is_err(),
			"UPDATE is refused"
		);
		assert!(sqlx::query("DELETE FROM cards_essay_link").execute(&mut *conn).await.is_err(), "DELETE is refused");
	}

	#[tokio::test]
	async fn an_essay_whose_take_is_deleted_is_withdrawn_both_steps_at_once_linked_or_not_and_leaves_with_the_account() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		for subject in ["me", "them"] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
				.bind(subject)
				.execute(&mut *conn)
				.await
				.unwrap();
		}
		for key in ["zfs-2026-11-02", "ext4-2026-11-03", "btrfs-2026-11-04", "xfs-2026-11-05"] {
			keep(&mut conn, &essay(key, b"{}", "t")).await.unwrap();
		}
		record_link(&mut conn, "a", "ext4-2026-11-03", "dQw4w9WgXcQ", "t").await.unwrap();
		assert!(withdraw(&mut conn, "zfs-2026-11-02", "me", "note-1", 1234, "2026-11-21T00:00:00.000Z").await.unwrap());
		assert!(!withdraw(&mut conn, "zfs-2026-11-02", "me", "note-2", 1, "t").await.unwrap(), "once");
		assert!(withdraw(&mut conn, "ext4-2026-11-03", "me", "note-3", 0, "t").await.unwrap());
		assert!(withdraw(&mut conn, "btrfs-2026-11-04", "them", "note-4", 0, "t").await.unwrap());
		assert!(withdraw(&mut conn, "ufs-2026-11-06", "me", "note-5", 0, "t").await.is_err(), "no such essay");
		assert_eq!(gone(&mut conn).await.unwrap(), ["btrfs-2026-11-04", "ext4-2026-11-03", "zfs-2026-11-02"]);
		let mine = withdrawn(&mut conn, "me").await.unwrap();
		assert_eq!(
			mine.iter().map(|w| (w.key.as_str(), w.note.as_str(), w.size, w.youtube_id.as_deref())).collect::<Vec<_>>(),
			[("ext4-2026-11-03", "note-3", 0, Some("dQw4w9WgXcQ")), ("zfs-2026-11-02", "note-1", 1234, None)],
			"its link kept beside it; only mine"
		);
		for statement in [
			"UPDATE cards_essay_video_deletion SET size = 0",
			"DELETE FROM cards_essay_video_deletion",
			// On an essay not withdrawn, so each is refused by its own rule.
			"INSERT INTO cards_essay_video_deletion VALUES ('xfs-2026-11-05', 'video', 'take-deleted', 'me', NULL, NULL, 0, 't')",
			"INSERT INTO cards_essay_video_deletion VALUES ('xfs-2026-11-05', 'video', 'take-deleted', NULL, NULL, 'note-6', 0, 't')",
			"INSERT INTO cards_essay_video_deletion VALUES ('xfs-2026-11-05', 'video', 'let-go', NULL, 'aaaaaaaaaaa', NULL, 0, 't')",
			"INSERT INTO cards_essay_video_deletion VALUES ('xfs-2026-11-05', 'rest', 'take-deleted', 'me', NULL, 'note-6', 0, 't')",
		] {
			assert!(sqlx::query(statement).execute(&mut *conn).await.is_err(), "{statement}");
		}
		record_link(&mut conn, "a", "xfs-2026-11-05", "aaaaaaaaaaa", "t").await.unwrap();
		sqlx::query("INSERT INTO cards_essay_video_deletion VALUES ('xfs-2026-11-05', 'video', 'let-go', NULL, 'aaaaaaaaaaa', NULL, 0, 't')")
			.execute(&mut *conn)
			.await
			.unwrap();
		assert!(!withdraw(&mut conn, "xfs-2026-11-05", "me", "note-7", 0, "t").await.unwrap(), "let go already");

		sqlx::query("DELETE FROM account WHERE subject_id = 'me'").execute(&mut *conn).await.unwrap();
		assert!(withdrawn(&mut conn, "me").await.unwrap().is_empty(), "a receipt naming my note leaves with my account");
		assert_eq!(
			gone(&mut conn).await.unwrap(),
			["btrfs-2026-11-04", "xfs-2026-11-05"],
			"theirs stays, and a let-go names no one"
		);
	}
}
