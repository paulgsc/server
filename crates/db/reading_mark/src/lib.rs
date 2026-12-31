//! What the owner says of each reading (paulgsc/some-ui#4684, RR46; #4692,
//! RR47): home's web app lists what there is to read. One marked read leaves
//! the list, and one whose page they saved on their computer shows only the
//! command that opens it.
//!
//! `20261231000100_create_reading_mark.up.sql` and
//! `20261231000200_add_kind_to_reading_mark.up.sql` record the design; in short:
//!
//! - **Append-only.** [`mark`] adds a row, or nothing when the reading stands
//!   so already; the newest row of a name and [`Kind`] says how it stands, and
//!   none means it doesn't. Undoing a mark is another row. Rows go with the account alone.
//! - **A name, a kind and a yes or no, nothing else.** What a reading is called and
//!   says is the web app's: home checks a name's shape ([`is_name`]) and not
//!   that such a reading exists.
//! - **Per subject.** Every query takes the subject and filters on it.
//! - **No background writer.** The one caller of [`mark`] is `file_host`'s
//!   `handlers::readings`.

use serde::Serialize;
use sqlx::SqliteConnection;

/// The longest name a reading may have.
pub const NAME_MAX: usize = 64;

/// The most rows an account may hold before no reading takes another mark.
///
/// By hand nobody gets near it, so a page that marks in a loop is what it stops.
/// Undoing one is still taken, since it answers a mark that stands and so adds
/// at most a row a reading and kind.
pub const MARKS_MAX: i64 = 10_000;

/// Why a mark is refused at [`MARKS_MAX`].
pub const FULL: &str = "home holds the most reading marks it may";

/// Why a name is refused.
pub const NOT_A_NAME: &str = "is 1 to 64 lowercase letters, digits and dashes, beginning with a letter or a digit";

/// What a mark says of a reading. The two stand apart: what one implies of
/// the other is the web app's to say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
	/// They read it.
	Read,
	/// Its page is on their computer: they say so, since home can't see it.
	Saved,
}

impl Kind {
	/// As the table holds it.
	const fn as_str(self) -> &'static str {
		match self {
			Self::Read => "read",
			Self::Saved => "saved",
		}
	}
}

/// A reading a mark stands on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadMark {
	pub name: String,
	/// ISO-8601 UTC, when it was marked.
	pub at: String,
}

/// What [`mark`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
	Added,
	/// It stood so already: nothing written.
	Unchanged,
}

impl Change {
	/// The wire name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Added => "added",
			Self::Unchanged => "unchanged",
		}
	}
}

/// Why [`mark`] wrote nothing.
#[derive(Debug)]
pub enum MarkError {
	NotAName,
	Full,
	Storage(sqlx::Error),
}

impl std::fmt::Display for MarkError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::NotAName => write!(f, "a reading's name {NOT_A_NAME}"),
			Self::Full => f.write_str(FULL),
			Self::Storage(err) => write!(f, "database error: {err}"),
		}
	}
}

impl std::error::Error for MarkError {}

impl From<sqlx::Error> for MarkError {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err)
	}
}

/// Whether `name` is one a reading may have.
///
/// The web app holds its own names to the same rule (paulgsc/some-ui
/// `apps/www/src/lib/readings`), with the same examples in its test.
#[must_use]
pub fn is_name(name: &str) -> bool {
	name.len() <= NAME_MAX
		&& name.bytes().next().is_some_and(|first| first != b'-')
		&& name.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Marks `subject`'s reading `name` as `kind`, or takes that back, as of `now`.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the read that decides and
/// the write see one snapshot.
///
/// # Errors
/// [`MarkError::NotAName`], [`MarkError::Full`] for a mark that isn't an undo at [`MARKS_MAX`] rows, or
/// [`MarkError::Storage`] for any `sqlx` failure; each writes nothing.
pub async fn mark(conn: &mut SqliteConnection, subject: &str, name: &str, kind: Kind, stands: bool, now: &str) -> Result<Change, MarkError> {
	if !is_name(name) {
		return Err(MarkError::NotAName);
	}
	let kind = kind.as_str();
	let stood = sqlx::query_scalar!(
		r#"SELECT is_on AS "is_on: bool" FROM reading_mark WHERE subject_id = ?1 AND name = ?2 AND kind = ?3 ORDER BY mark_id DESC LIMIT 1"#,
		subject,
		name,
		kind
	)
	.fetch_optional(&mut *conn)
	.await?;
	if stood.unwrap_or(false) == stands {
		return Ok(Change::Unchanged);
	}
	let added = sqlx::query!(
		"INSERT INTO reading_mark (subject_id, name, is_on, marked_at, kind)
		 SELECT ?1, ?2, ?3, ?4, ?6
		 WHERE ?3 = 0 OR (SELECT COUNT(*) FROM reading_mark WHERE subject_id = ?1) < ?5",
		subject,
		name,
		stands,
		now,
		MARKS_MAX,
		kind
	)
	.execute(&mut *conn)
	.await?
	.rows_affected();
	if added == 0 {
		return Err(MarkError::Full);
	}
	Ok(Change::Added)
}

/// `subject`'s readings a mark of `kind` stands on, by name.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn standing(conn: &mut SqliteConnection, subject: &str, kind: Kind) -> Result<Vec<ReadMark>, sqlx::Error> {
	let kind = kind.as_str();
	sqlx::query_as!(
		ReadMark,
		"SELECT name, marked_at AS at FROM reading_mark AS newest
		 WHERE subject_id = ?1 AND kind = ?2 AND is_on = 1
		   AND mark_id = (SELECT MAX(mark_id) FROM reading_mark WHERE subject_id = ?1 AND name = newest.name AND kind = ?2)
		 ORDER BY name",
		subject,
		kind
	)
	.fetch_all(&mut *conn)
	.await
}

#[cfg(test)]
mod tests {
	use super::{is_name, mark, standing, Change, Kind, MarkError, MARKS_MAX};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	/// The migration before `20261231000100_create_reading_mark`.
	const PREVIOUS_MIGRATION: i64 = 20_261_230_000_200;
	/// The migration before `20261231000200_add_kind_to_reading_mark`.
	const BEFORE_KINDS: i64 = 20_261_231_000_100;
	const A: &str = "subject-a";
	const B: &str = "subject-b";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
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

	async fn set(pool: &SqlitePool, subject: &str, name: &str, is_read: bool, at: &str) -> Result<Change, MarkError> {
		mark(&mut pool.acquire().await.unwrap(), subject, name, Kind::Read, is_read, at).await
	}

	async fn names(pool: &SqlitePool, subject: &str) -> Vec<(String, String)> {
		let marks = standing(&mut pool.acquire().await.unwrap(), subject, Kind::Read).await.unwrap();
		marks.into_iter().map(|mark| (mark.name, mark.at)).collect()
	}

	async fn rows(pool: &SqlitePool) -> i64 {
		sqlx::query_scalar("SELECT COUNT(*) FROM reading_mark").fetch_one(pool).await.unwrap()
	}

	#[tokio::test]
	async fn a_mark_and_its_undo_are_each_a_row_and_the_newest_counts() {
		let pool = pool().await;
		assert_eq!(set(&pool, A, "quickfire", false, "t0").await.unwrap(), Change::Unchanged, "unread before any mark");
		assert_eq!(set(&pool, A, "quickfire", true, "t1").await.unwrap(), Change::Added);
		assert_eq!(set(&pool, A, "quickfire", true, "t2").await.unwrap(), Change::Unchanged, "a retry writes nothing");
		assert_eq!(set(&pool, A, "desk", true, "t2").await.unwrap(), Change::Added);
		assert_eq!(names(&pool, A).await, [("desk".into(), "t2".into()), ("quickfire".into(), "t1".into())]);
		assert_eq!(names(&pool, B).await, [], "B's marks are B's");
		assert_eq!(set(&pool, A, "quickfire", false, "t3").await.unwrap(), Change::Added);
		assert_eq!(names(&pool, A).await, [("desk".into(), "t2".into())]);
		// The clock's order isn't what counts: a clock set back changes nothing.
		assert_eq!(set(&pool, A, "quickfire", true, "t0").await.unwrap(), Change::Added);
		assert_eq!(names(&pool, A).await.len(), 2);
		assert_eq!(rows(&pool).await, 4, "every mark stays");
	}

	/// Each kind stands by its own newest row, and a row from before kinds is a
	/// read, untouched by the migration that added them.
	#[tokio::test]
	async fn read_and_saved_stand_apart_and_an_older_row_is_a_read() {
		let pool = pool().await;
		MIGRATOR.undo(&pool, BEFORE_KINDS).await.unwrap();
		sqlx::query("INSERT INTO reading_mark (subject_id, name, is_read, marked_at) VALUES (?1, 'quickfire', 1, 't0')")
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(mark(&mut conn, A, "desk", Kind::Saved, true, "t1").await.unwrap(), Change::Added);
		assert_eq!(mark(&mut conn, A, "desk", Kind::Saved, true, "t2").await.unwrap(), Change::Unchanged);
		let mut stand = Vec::new();
		for kind in [Kind::Read, Kind::Saved] {
			let marks = standing(&mut conn, A, kind).await.unwrap();
			stand.push(marks.into_iter().map(|mark| (mark.name, mark.at)).collect::<Vec<_>>());
		}
		assert_eq!(stand, [vec![("quickfire".to_owned(), "t0".to_owned())], vec![("desk".to_owned(), "t1".to_owned())]]);
		assert_eq!(mark(&mut conn, A, "desk", Kind::Read, true, "t3").await.unwrap(), Change::Added);
		assert_eq!(mark(&mut conn, A, "desk", Kind::Read, false, "t4").await.unwrap(), Change::Added);
		assert_eq!(standing(&mut conn, A, Kind::Saved).await.unwrap().len(), 1, "unread again is still saved");
		drop(conn);
		assert!(MIGRATOR.undo(&pool, BEFORE_KINDS).await.is_err(), "a saved page must not turn into a read one");
		assert_eq!(rows(&pool).await, 4);
	}

	#[tokio::test]
	async fn a_mark_is_never_rewritten_and_goes_only_with_its_account() {
		let pool = pool().await;
		for subject in [A, B] {
			set(&pool, subject, "quickfire", true, "t1").await.unwrap();
		}
		for statement in ["UPDATE reading_mark SET is_on = 0", "DELETE FROM reading_mark"] {
			assert!(sqlx::query(statement).execute(&pool).await.unwrap_err().to_string().contains("append-only"), "{statement}");
		}
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		assert_eq!((names(&pool, A).await.len(), names(&pool, B).await.len()), (0, 1));
	}

	/// The same names, taken and refused, as paulgsc/some-ui's
	/// `apps/www/src/lib/readings/index.test.ts` holds its own rule to.
	#[test]
	fn a_name_is_short_lowercase_and_plain() {
		for name in ["quickfire", "desk", "2027-w01", "a", &"a".repeat(64)] {
			assert!(is_name(name), "{name}");
		}
		for name in ["", "-a", "Desk", "a b", "a_b", "a/b", "../a", "a.typ", "a\n", "é", &"a".repeat(65)] {
			assert!(!is_name(name), "{name:?}");
		}
	}

	#[tokio::test]
	async fn a_name_that_is_none_and_one_too_many_write_nothing_and_an_undo_is_always_taken() {
		let pool = pool().await;
		assert!(matches!(set(&pool, A, "No Name", true, "t1").await, Err(MarkError::NotAName)));
		sqlx::query(
			"WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?2)
			 INSERT INTO reading_mark (subject_id, name, is_on, marked_at) SELECT ?1, 'r', i % 2 = 0, 't' FROM n",
		)
		.bind(A)
		.bind(MARKS_MAX)
		.execute(&pool)
		.await
		.unwrap();
		assert!(matches!(set(&pool, A, "another", true, "t1").await, Err(MarkError::Full)));
		assert_eq!(set(&pool, A, "r", false, "t1").await.unwrap(), Change::Added, "a mark can always be undone");
		let saved = mark(&mut pool.acquire().await.unwrap(), A, "r", Kind::Saved, true, "t1").await;
		assert!(matches!(saved, Err(MarkError::Full)), "the most is of both kinds together");
		assert!(matches!(set(&pool, A, "r", true, "t1").await, Err(MarkError::Full)));
		assert_eq!(set(&pool, B, "r", true, "t1").await.unwrap(), Change::Added, "one account's marks fill only its own");
		assert_eq!(rows(&pool).await, MARKS_MAX + 2);
	}

	/// The columns the migration describes and no others: a new one is a
	/// decision about what the server learns.
	#[tokio::test]
	async fn the_table_holds_exactly_its_described_columns() {
		let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('reading_mark') ORDER BY cid")
			.fetch_all(&pool().await)
			.await
			.unwrap();
		assert_eq!(columns, ["mark_id", "subject_id", "name", "is_on", "marked_at", "kind"]);
	}

	#[tokio::test]
	async fn the_migration_round_trips_and_refuses_to_drop_a_record() {
		let pool = pool().await;
		MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		set(&pool, A, "quickfire", true, "t1").await.unwrap();
		assert!(MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.is_err());
		assert_eq!(rows(&pool).await, 1);
	}
}
