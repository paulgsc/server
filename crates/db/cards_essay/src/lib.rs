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
//! mailbox is its owner's: [`keep_private`] keeps its key and day here, its
//! body stays in `mailbox_item`, and every read of an essay is through the
//! view `cards_essay_held`, which says whose each is
//! (`20261229000200_create_cards_essay_held.up.sql`). A [`Reader`] says who
//! is asking.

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
	/// It is one account's, from its mailbox, and not public.
	pub private: bool,
}

/// An essay in an account's mailbox home has not taken yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
	/// What its name gives, `cards-essay-<key>.json`: the caller's to check.
	pub key: String,
	pub body: Vec<u8>,
}

/// The essays in `subject`'s mailbox (`brief/cards-essay-<key>.json`) whose
/// key home holds no essay of, by name.
///
/// The range of those names, one a week, each probed by `cards_essay`'s key.
///
/// # Errors
/// A storage failure.
pub async fn offered(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<Offered>, sqlx::Error> {
	sqlx::query_as!(
		Offered,
		r#"SELECT substr(name, 13, length(name) - 17) AS "key!: String", body AS "body!: Vec<u8>"
		   FROM mailbox_item
		   WHERE subject_id = ? AND folder = 'brief' AND name > 'cards-essay-' AND name < 'cards-essay.' AND name GLOB 'cards-essay-?*.json'
		     AND NOT EXISTS (SELECT 1 FROM cards_essay WHERE essay_key = substr(name, 13, length(name) - 17))
		   ORDER BY name"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await
}

/// Takes the essay `key` of `day` from an account's mailbox, unless home
/// already holds one of its key, a public one included: its body stays
/// there, and is read there.
///
/// # Errors
/// A storage failure, or a key the table's checks refuse.
pub async fn keep_private(conn: &mut SqliteConnection, key: &str, day: &str, taken_at: &str) -> Result<Kept, sqlx::Error> {
	insert(conn, (key, day), Cut::InMailbox, taken_at).await
}

/// Lowercase hex SHA-256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
	hex::encode(Sha256::digest(bytes))
}

/// Where an essay's cut list is: the two kinds of row `cards_essay` holds.
///
/// Written here and read by the view `cards_essay_held`, which are the only
/// two places that know an owner's own is kept as an empty body.
#[derive(Debug, Clone, Copy)]
enum Cut<'a> {
	/// A public essay's, in the row.
	Public(&'a [u8]),
	/// An owner's own, in their `mailbox_item`.
	InMailbox,
}

impl<'a> Cut<'a> {
	/// The row's body, or an error for a public essay with none, which would
	/// read as an owner's own.
	fn stored(self) -> Result<&'a [u8], sqlx::Error> {
		match self {
			Self::Public([]) => Err(sqlx::Error::Protocol(String::from("a public cards essay arrived empty"))),
			Self::Public(body) => Ok(body),
			Self::InMailbox => Ok(&[]),
		}
	}
}

/// Stores the public `essay` unless home already holds one of its key, an
/// owner's own included: neither ever replaces the other.
///
/// # Errors
/// A storage failure, an empty body, or an essay the table's checks refuse (a
/// key that is not `<slug>-<YYYY-MM-DD>` of its day).
pub async fn keep(conn: &mut SqliteConnection, essay: &Essay<'_>) -> Result<Kept, sqlx::Error> {
	insert(conn, (essay.key, essay.day), Cut::Public(essay.body), essay.taken_at).await
}

async fn insert(conn: &mut SqliteConnection, (key, day): (&str, &str), cut: Cut<'_>, taken_at: &str) -> Result<Kept, sqlx::Error> {
	let body = cut.stored()?;
	let sha256 = sha256_hex(body);
	let size = i64::try_from(body.len()).unwrap_or(i64::MAX);
	let done = sqlx::query!(
		"INSERT INTO cards_essay (essay_key, day, sha256, size, body, taken_at) VALUES (?, ?, ?, ?, ?, ?)
		 ON CONFLICT (essay_key) DO NOTHING",
		key,
		day,
		sha256,
		size,
		body,
		taken_at,
	)
	.execute(&mut *conn)
	.await?;
	Ok(if done.rows_affected() == 1 { Kept::Added } else { Kept::Held })
}

/// Every key an essay has been kept under, whoever may read it: none is
/// taken again.
///
/// # Errors
/// A storage failure.
pub async fn keys(conn: &mut SqliteConnection) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(r#"SELECT essay_key AS "key!: String" FROM cards_essay"#).fetch_all(&mut *conn).await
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
		r#"SELECT essay_key AS "key!: String", day AS "day!: String", taken_at AS "taken_at!: String", subject_id IS NOT NULL AS "private!: bool"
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
	let account = reader.account();
	sqlx::query_scalar!(
		r#"SELECT body AS "body!: Vec<u8>" FROM cards_essay_held WHERE essay_key = ?1 AND (subject_id IS NULL OR ?2 IS NULL OR subject_id = ?2)"#,
		key,
		account
	)
	.fetch_optional(&mut *conn)
	.await
}

/// Whether `reader` may read an essay of `key`.
///
/// # Errors
/// A storage failure.
pub async fn holds(conn: &mut SqliteConnection, reader: Reader<'_>, key: &str) -> Result<bool, sqlx::Error> {
	let account = reader.account();
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM cards_essay_held WHERE essay_key = ?1 AND (subject_id IS NULL OR ?2 IS NULL OR subject_id = ?2)) AS "held!: bool""#,
		key,
		account
	)
	.fetch_one(&mut *conn)
	.await
}

/// Every essay that is no one's to read, by key: one taken from a mailbox
/// whose account is gone, or that more than one account holds. Its files on
/// the drive go (`cards_essays::pass::tidy`).
///
/// # Errors
/// A storage failure.
pub async fn ownerless(conn: &mut SqliteConnection) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT essay_key AS "key!: String" FROM cards_essay
		   WHERE essay_key NOT IN (SELECT essay_key FROM cards_essay_held) ORDER BY essay_key"#
	)
	.fetch_all(&mut *conn)
	.await
}

/// Whether an essay holds `key` and its video is not gone (withdrawn,
/// superseded or let go): the key is still its, so nothing else is given it.
///
/// # Errors
/// A storage failure.
pub async fn holds_live(conn: &mut SqliteConnection, key: &str) -> Result<bool, sqlx::Error> {
	Ok(
		sqlx::query_scalar!(
			r#"SELECT 1 AS "one!: i64" FROM cards_essay
		   WHERE essay_key = ?1
		     AND NOT EXISTS (SELECT 1 FROM cards_essay_video_deletion WHERE essay_key = ?1 AND step = 'video')"#,
			key
		)
		.fetch_optional(&mut *conn)
		.await?
		.is_some(),
	)
}

/// The title of each essay `reader` may read, by key.
///
/// Its cut list's top-level `title` when that is a string, extracted by
/// `SQLite` so no body crosses into the server (`SQLite` still parses each one,
/// so a call is O(essays held), as the feed's list already is); `None` for
/// an essay whose cut list has none (or one that is not text).
///
/// # Errors
/// A storage failure.
pub async fn titles(conn: &mut SqliteConnection, reader: Reader<'_>) -> Result<Vec<(String, Option<String>)>, sqlx::Error> {
	let account = reader.account();
	let rows = sqlx::query!(
		r#"SELECT essay_key AS "key!: String",
		          CASE WHEN json_valid(CAST(body AS TEXT))
		               THEN CASE WHEN json_type(CAST(body AS TEXT), '$.title') = 'text'
		                         THEN json_extract(CAST(body AS TEXT), '$.title') END
		          END AS "title?: String"
		   FROM cards_essay_held WHERE subject_id IS NULL OR ?1 IS NULL OR subject_id = ?1"#,
		account
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(rows.into_iter().map(|row| (row.key, row.title)).collect())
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
	let private = held(conn, Reader::Account(subject))
		.await?
		.into_iter()
		.find(|essay| essay.key == key)
		.map(|essay| essay.private);
	let done = match private {
		None => return Ok(Linked::NoEssay),
		Some(true) => {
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
		Some(false) => {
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

/// Whether an essay is kept under `key`, whoever may read it.
///
/// # Errors
/// A storage failure.
pub async fn is_kept(conn: &mut SqliteConnection, key: &str) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM cards_essay WHERE essay_key = ?) AS "kept!: bool""#, key)
		.fetch_one(&mut *conn)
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
/// Both steps' receipts, in the caller's transaction, as the Rust Rounds
/// essay's are (`rust_round_repo::essay_video::withdraw`), with the link it
/// had. An essay already gone (withdrawn, or let go) keeps what it has.
///
/// # Errors
/// A storage failure, or an essay home does not hold.
pub async fn withdraw(conn: &mut SqliteConnection, key: &str, subject: &str, note: &str, size: i64, now: &str) -> Result<bool, sqlx::Error> {
	let had = sqlx::query_scalar!(r#"SELECT COUNT(*) AS "n!: i64" FROM cards_essay_video_deletion WHERE essay_key = ?"#, key)
		.fetch_one(&mut *conn)
		.await?;
	if had > 0 {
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

/// Every essay withdrawn for `subject`'s deleted take, by key.
///
/// # Errors
/// A storage failure.
pub async fn withdrawn(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<Withdrawn>, sqlx::Error> {
	sqlx::query_as!(
		Withdrawn,
		r#"SELECT essay_key AS "key!", note_id AS "note!", size AS "size!: i64", youtube_id, deleted_at AS "deleted_at!"
		   FROM cards_essay_video_deletion
		   WHERE subject_id = ? AND cause = 'take-deleted' AND step = 'video' ORDER BY essay_key"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await
}

/// Lets the essay `key` go because a later essay of its slug replaced it
/// before its video was made (CE1, server#1285); whether it did.
///
/// Both steps' receipts, cause `superseded`, naming no one, in the caller's
/// transaction; `size` is what of it the worker held. An essay already gone
/// keeps what it has. The caller has checked it has no video: one that does
/// is never superseded.
///
/// # Errors
/// A storage failure, or an essay home does not hold.
pub async fn supersede(conn: &mut SqliteConnection, key: &str, size: i64, now: &str) -> Result<bool, sqlx::Error> {
	let had = sqlx::query_scalar!(r#"SELECT COUNT(*) AS "n!: i64" FROM cards_essay_video_deletion WHERE essay_key = ?"#, key)
		.fetch_one(&mut *conn)
		.await?;
	if had > 0 {
		return Ok(false);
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

/// The essays whose every file goes at once, by key.
///
/// Those withdrawn for a deleted take, or superseded by a later essay of
/// their slug (`cards_essays::pass::tidy`), unlike a let-go's, which goes
/// step by step.
///
/// # Errors
/// A storage failure.
pub async fn withdrawn_keys(conn: &mut SqliteConnection) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(r#"SELECT essay_key AS "key!" FROM cards_essay_video_deletion WHERE cause IN ('take-deleted', 'superseded') AND step = 'video' ORDER BY essay_key"#)
		.fetch_all(&mut *conn)
		.await
}

/// The essays superseded by a later essay of their slug, by key: the tidy
/// keeps a video one of them has after all (`cards_essays::pass::tidy`).
///
/// # Errors
/// A storage failure.
pub async fn superseded_keys(conn: &mut SqliteConnection) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(r#"SELECT essay_key AS "key!" FROM cards_essay_video_deletion WHERE cause = 'superseded' AND step = 'video' ORDER BY essay_key"#)
		.fetch_all(&mut *conn)
		.await
}

/// The essays whose video went, withdrawn, superseded or (once
/// some-ui#2999 lets one go) let go: the render worker is never given them again, and no list
/// shows them. Keys alone, whoever's take it was.
///
/// # Errors
/// A storage failure.
pub async fn gone(conn: &mut SqliteConnection) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(r#"SELECT essay_key AS "key!" FROM cards_essay_video_deletion WHERE step = 'video' ORDER BY essay_key"#)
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

	/// An essay from a mailbox is read by its account and home alone, by none
	/// once two accounts hold it, and by no one once its account is gone,
	/// when its body is gone too; its link goes too; its row names no one and stays.
	#[tokio::test]
	async fn a_private_essay_is_its_accounts_alone_and_its_body_leaves_with_it() {
		const KEY: &str = "quickfire-2027-w02-2027-01-18";
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		let offer = |subject: &'static str| {
			sqlx::query(
				"INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at)
				 VALUES (?1, 'brief', 'cards-essay-quickfire-2027-w02-2027-01-18.json', 1, 's', 20, CAST('{\"title\":\"My week\"}' AS BLOB), 'now')",
			)
			.bind(subject)
		};
		for subject in ["a", "b"] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
				.bind(subject)
				.execute(&mut *conn)
				.await
				.unwrap();
		}
		offer("a").execute(&mut *conn).await.unwrap();
		assert_eq!(offered(&mut conn, "a").await.unwrap()[0].key, KEY);
		assert!(offered(&mut conn, "b").await.unwrap().is_empty());
		assert_eq!(keep_private(&mut conn, KEY, "2027-01-18", "now").await.unwrap(), Kept::Added);
		assert!(offered(&mut conn, "a").await.unwrap().is_empty(), "taken once");
		let copies: i64 = sqlx::query_scalar("SELECT SUM(size) FROM cards_essay").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(copies, 0, "no second copy of its body");

		for (reader, reads) in [(Reader::Home, true), (Reader::Account("a"), true), (Reader::Account("b"), false)] {
			assert_eq!(holds(&mut conn, reader, KEY).await.unwrap(), reads, "{reader:?}");
			assert_eq!(body(&mut conn, reader, KEY).await.unwrap().is_some(), reads, "{reader:?}");
			assert_eq!(
				held(&mut conn, reader).await.unwrap().iter().filter(|essay| essay.private).count(),
				usize::from(reads),
				"{reader:?}"
			);
			assert_eq!(titles(&mut conn, reader).await.unwrap().len(), usize::from(reads), "{reader:?}");
		}
		assert!(ownerless(&mut conn).await.unwrap().is_empty());
		assert_eq!(record_link(&mut conn, "b", KEY, "dQw4w9WgXcQ", "now").await.unwrap(), Linked::NoEssay);
		assert_eq!(record_link(&mut conn, "a", KEY, "dQw4w9WgXcQ", "now").await.unwrap(), Linked::Added);
		assert_eq!(record_link(&mut conn, "a", KEY, "dQw4w9WgXcQ", "now").await.unwrap(), Linked::Held);
		for (reader, reads) in [(Reader::Home, 1), (Reader::Account("a"), 1), (Reader::Account("b"), 0)] {
			assert_eq!(links(&mut conn, reader).await.unwrap().len(), reads, "{reader:?}");
		}
		for statement in ["UPDATE cards_essay_own_link SET recorded_at = 'x'", "DELETE FROM cards_essay_own_link"] {
			assert!(sqlx::query(statement).execute(&mut *conn).await.is_err(), "{statement}");
		}

		offer("b").execute(&mut *conn).await.unwrap();
		for reader in [Reader::Home, Reader::Account("a"), Reader::Account("b")] {
			assert!(!holds(&mut conn, reader, KEY).await.unwrap(), "two hold it: {reader:?}");
		}
		assert_eq!(ownerless(&mut conn).await.unwrap(), [KEY]);
		sqlx::query("DELETE FROM account WHERE subject_id = 'b'").execute(&mut *conn).await.unwrap();
		assert!(holds(&mut conn, Reader::Account("a"), KEY).await.unwrap());

		sqlx::query("DELETE FROM account").execute(&mut *conn).await.unwrap();
		assert_eq!(body(&mut conn, Reader::Home, KEY).await.unwrap(), None);
		assert_eq!(ownerless(&mut conn).await.unwrap(), [KEY]);
		let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_item").fetch_one(&mut *conn).await.unwrap();
		assert_eq!(left, 0);
		assert!(links(&mut conn, Reader::Home).await.unwrap().is_empty(), "the owner's link leaves with them");
	}

	/// Whichever is taken first keeps its key: a public essay never replaces
	/// an owner's own or makes it public, even once its account is gone, nor
	/// the reverse. A public essay with no body is refused, never read as an
	/// owner's.
	#[tokio::test]
	async fn a_public_essay_and_an_owners_never_take_each_others_key() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES ('a', 'a')")
			.execute(&mut *conn)
			.await
			.unwrap();
		for (seq, key) in [(1, "mine-2027-01-18"), (2, "ours-2027-01-18")] {
			sqlx::query(
				"INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at)
				 VALUES ('a', 'brief', 'cards-essay-' || ?1 || '.json', ?2, 's', 4, CAST('mine' AS BLOB), 'now')",
			)
			.bind(key)
			.bind(seq)
			.execute(&mut *conn)
			.await
			.unwrap();
		}
		keep_private(&mut conn, "mine-2027-01-18", "2027-01-18", "now").await.unwrap();
		assert_eq!(keep(&mut conn, &essay("mine-2027-01-18", b"public", "now")).await.unwrap(), Kept::Held);
		assert_eq!(body(&mut conn, Reader::Account("a"), "mine-2027-01-18").await.unwrap().as_deref(), Some(&b"mine"[..]));
		assert_eq!(body(&mut conn, Reader::Account("b"), "mine-2027-01-18").await.unwrap(), None);

		keep(&mut conn, &essay("ours-2027-01-18", b"public", "now")).await.unwrap();
		assert!(offered(&mut conn, "a").await.unwrap().is_empty(), "a key home holds is not offered");
		assert_eq!(keep_private(&mut conn, "ours-2027-01-18", "2027-01-18", "now").await.unwrap(), Kept::Held);
		assert_eq!(body(&mut conn, Reader::Account("a"), "ours-2027-01-18").await.unwrap().as_deref(), Some(&b"public"[..]));

		sqlx::query("DELETE FROM account").execute(&mut *conn).await.unwrap();
		assert_eq!(keep(&mut conn, &essay("mine-2027-01-18", b"public", "now")).await.unwrap(), Kept::Held);
		assert_eq!(body(&mut conn, Reader::Home, "mine-2027-01-18").await.unwrap(), None);
		assert_eq!(keys(&mut conn).await.unwrap().len(), 2);

		assert!(keep(&mut conn, &essay("empty-2027-01-18", b"", "now")).await.is_err());
		assert!(!holds(&mut conn, Reader::Home, "empty-2027-01-18").await.unwrap());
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
		assert_eq!(gone(&mut pool.acquire().await.unwrap()).await.unwrap(), ["merge-queue-2026-11-23"], "and nothing went");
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
