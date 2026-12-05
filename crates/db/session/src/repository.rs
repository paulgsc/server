use crate::model::{LayoutMode, SessionOrigin, SessionRecord, SessionStatus};
use sqlx::{FromRow, SqlitePool};

/// The row as `SQLite` hands it back.
///
/// The three JSON columns arrive as `TEXT` and are parsed on the way out
/// rather than by sqlx, because `layout` needs the absent-versus-explicit-null
/// distinction that a `Json<T>` column type would flatten.
#[derive(FromRow)]
struct SessionRow {
	id: String,
	name: String,
	status: String,
	origin: String,
	layout_mode: String,
	total_duration_ms: i64,
	created_at: String,
	updated_at: String,
	started_at: Option<String>,
	completed_at: Option<String>,
	final_elapsed_ms: Option<i64>,
	activities: String,
	scenes: String,
	layout: Option<String>,
}

/// A row this schema did not write.
#[derive(Debug)]
pub enum RowError {
	/// `status` held something outside the five-value vocabulary.
	UnknownStatus(String),
	/// `origin` held something outside `"user"`/`"system"` — see
	/// `SessionOrigin::parse`'s own doc comment for why this is refused
	/// rather than read as `user`.
	UnknownOrigin(String),
	/// One of the JSON columns did not parse.
	MalformedJson(&'static str, serde_json::Error),
}

impl std::fmt::Display for RowError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::UnknownStatus(raw) => write!(f, "unknown session status: {raw}"),
			Self::UnknownOrigin(raw) => write!(f, "unknown session origin: {raw}"),
			Self::MalformedJson(column, err) => write!(f, "malformed JSON in `{column}`: {err}"),
		}
	}
}

impl std::error::Error for RowError {}

fn parse_json<T: serde::de::DeserializeOwned>(column: &'static str, raw: &str) -> Result<T, RowError> {
	serde_json::from_str(raw).map_err(|err| RowError::MalformedJson(column, err))
}

impl TryFrom<SessionRow> for SessionRecord {
	type Error = RowError;

	fn try_from(row: SessionRow) -> Result<Self, Self::Error> {
		Ok(Self {
			status: SessionStatus::parse(&row.status).ok_or_else(|| RowError::UnknownStatus(row.status.clone()))?,
			origin: SessionOrigin::parse(&row.origin).ok_or_else(|| RowError::UnknownOrigin(row.origin.clone()))?,
			layout_mode: LayoutMode::parse(&row.layout_mode),
			activities: parse_json("activities", &row.activities)?,
			scenes: parse_json("scenes", &row.scenes)?,
			// SQL NULL is "absent"; the literal text `null` is an explicit null.
			layout: row.layout.map(|raw| parse_json("layout", &raw)).transpose()?,
			id: row.id,
			name: row.name,
			total_duration_ms: row.total_duration_ms,
			created_at: row.created_at,
			updated_at: row.updated_at,
			started_at: row.started_at,
			completed_at: row.completed_at,
			final_elapsed_ms: row.final_elapsed_ms,
		})
	}
}

/// Anything that can go wrong reading or writing a session.
#[derive(Debug)]
pub enum SessionRepoError {
	Sqlx(sqlx::Error),
	Row(RowError),
	/// Serializing one of the JSON columns on the way in.
	Serialize(serde_json::Error),
	/// `upsert` targeted an id that already exists under a different subject.
	///
	/// Not folded into `Sqlx`: nothing failed at the database layer — the
	/// `ON CONFLICT ... WHERE` guard did exactly what it was asked and left
	/// the row untouched. Surfacing that as a distinct, named outcome is what
	/// makes "silently no-op" impossible for a caller to mistake for success;
	/// see `upsert`'s own doc comment for the mechanism.
	SubjectMismatch {
		id: String,
	},
}

impl std::fmt::Display for SessionRepoError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Sqlx(err) => write!(f, "{err}"),
			Self::Row(err) => write!(f, "{err}"),
			Self::Serialize(err) => write!(f, "could not serialize session JSON: {err}"),
			Self::SubjectMismatch { id } => write!(f, "session `{id}` exists under a different subject; refusing to move it"),
		}
	}
}

impl std::error::Error for SessionRepoError {}

impl From<sqlx::Error> for SessionRepoError {
	fn from(err: sqlx::Error) -> Self {
		Self::Sqlx(err)
	}
}

impl From<RowError> for SessionRepoError {
	fn from(err: RowError) -> Self {
		Self::Row(err)
	}
}

impl From<serde_json::Error> for SessionRepoError {
	fn from(err: serde_json::Error) -> Self {
		Self::Serialize(err)
	}
}

/// A record's columns as stored: its enums by name, its JSON as text.
struct Encoded {
	status: &'static str,
	origin: &'static str,
	layout_mode: &'static str,
	activities: String,
	scenes: String,
	layout: Option<String>,
}

fn encode(record: &SessionRecord) -> Result<Encoded, serde_json::Error> {
	// `serde_json::to_string` is on clippy.toml's disallowed list to keep
	// eager serialization out of tracing calls. These three are the
	// database write itself, which is the one place the string is the
	// point.
	#[allow(clippy::disallowed_methods)]
	Ok(Encoded {
		status: record.status.as_str(),
		origin: record.origin.as_str(),
		layout_mode: record.layout_mode.as_str(),
		activities: serde_json::to_string(&record.activities)?,
		scenes: serde_json::to_string(&record.scenes)?,
		layout: record.layout.as_ref().map(serde_json::to_string).transpose()?,
	})
}

/// How [`SessionRepository::insert_if_absent`] went.
#[derive(Debug)]
pub enum Created {
	Inserted,
	/// This subject already holds the id: the record as it is now.
	Held(Box<SessionRecord>),
	/// Another subject holds the id.
	Taken,
}

pub struct SessionRepository {
	pool: SqlitePool,
}

impl SessionRepository {
	#[must_use]
	pub const fn new(pool: SqlitePool) -> Self {
		Self { pool }
	}

	/// Every session belonging to one subject, newest first.
	///
	/// Unpaginated: the client paginates this list in memory, and a page
	/// parameter nobody sends is a contract nobody tests. `subject_id`
	/// (#260/SUB2) narrows the scan to one person's rows but does not bound
	/// its size.
	///
	/// # Errors
	/// Fails on any `sqlx` error, or if a stored row does not parse.
	pub async fn list(&self, subject_id: &str) -> Result<Vec<SessionRecord>, SessionRepoError> {
		let rows = sqlx::query_as!(
			SessionRow,
			r#"
			SELECT
			    id as "id!", name, status, origin, layout_mode, total_duration_ms,
			    created_at, updated_at, started_at, completed_at, final_elapsed_ms,
			    activities, scenes, layout
			FROM sessions
			WHERE subject_id = ?
			ORDER BY created_at DESC
			"#,
			subject_id
		)
		.fetch_all(&self.pool)
		.await?;

		rows.into_iter().map(|row| SessionRecord::try_from(row).map_err(Into::into)).collect()
	}

	/// One session, or `None` if there is no such id **owned by this subject**.
	///
	/// An id belonging to another subject returns `None`, the same as an id
	/// that does not exist at all — deliberately indistinguishable from the
	/// caller's side. An id is not a capability: if a foreign id returned a
	/// distinguishable "exists, but not yours" outcome, that difference would
	/// itself leak whether the id is in use, which is exactly the kind of
	/// answer this method should not be able to give.
	///
	/// # Errors
	/// Fails on any `sqlx` error, or if the stored row does not parse.
	pub async fn get(&self, subject_id: &str, id: &str) -> Result<Option<SessionRecord>, SessionRepoError> {
		Self::read(&self.pool, subject_id, id).await
	}

	/// [`Self::get`] on `executor`: the pool, or a transaction's connection.
	async fn read<'e>(executor: impl sqlx::SqliteExecutor<'e>, subject_id: &str, id: &str) -> Result<Option<SessionRecord>, SessionRepoError> {
		let row = sqlx::query_as!(
			SessionRow,
			r#"
			SELECT
			    id as "id!", name, status, origin, layout_mode, total_duration_ms,
			    created_at, updated_at, started_at, completed_at, final_elapsed_ms,
			    activities, scenes, layout
			FROM sessions
			WHERE id = ? AND subject_id = ?
			"#,
			id,
			subject_id
		)
		.fetch_optional(executor)
		.await?;

		row.map(|row| SessionRecord::try_from(row).map_err(Into::into)).transpose()
	}

	/// Write a record, creating or replacing. The caller owns the record's
	/// timestamps: it knows whether this is a create, an edit, or a migration
	/// carrying a browser's existing `createdAt` across, and this layer should
	/// not overwrite any of those with `now`.
	///
	/// `subject_id` is not a `SessionRecord` field: the record type mirrors
	/// the client's wire shape field-for-field (see this crate's docs), and
	/// ownership is a server-only concept the client never sends. It is
	/// written on `INSERT` and, deliberately, **never on the `UPDATE` half**
	/// of the upsert — `subject_id` does not appear in the `SET` list, so an
	/// edit of an owned row cannot change who owns it even if the caller
	/// passed a different one by mistake.
	///
	/// A conflict on an id owned by a *different* subject is refused outright
	/// rather than silently skipped: the `ON CONFLICT ... WHERE` guard makes
	/// the `DO UPDATE` a no-op in that case, which `SQLite` reports as zero rows
	/// affected. Zero is otherwise unreachable here — a fresh id always
	/// inserts one row, and a conflict on an id this subject owns always
	/// updates one — so it uniquely identifies the mismatch, and this method
	/// turns it into [`SessionRepoError::SubjectMismatch`] instead of letting
	/// a caller read "zero rows changed" as "nothing to do."
	///
	/// **`origin` moves in one direction: `system → user`, never `user →
	/// system`** (`#283`). Unlike `subject_id`, `origin` *is* in the `SET`
	/// list — a legitimate promotion has to reach the stored row somehow —
	/// but the value written is `CASE WHEN sessions.origin = 'user' THEN
	/// 'user' ELSE excluded.origin END` rather than a bare `excluded.origin`:
	/// once a row is `user`, no later write can move it back to `system`,
	/// regardless of what `record.origin` says. A proposal a person edited
	/// stays theirs even if some future caller re-sends the original
	/// `system` value by mistake; there is deliberately no error for this
	/// case (unlike [`SessionRepoError::SubjectMismatch`]) — silently
	/// keeping the stronger claim is the same shape of policy as
	/// `origin`'s own one-way promotion, not a caller mistake worth
	/// surfacing.
	///
	/// # Errors
	/// Fails on any `sqlx` error, if the record's JSON does not serialize, or
	/// with [`SessionRepoError::SubjectMismatch`] if `id` already belongs to
	/// another subject.
	pub async fn upsert(&self, subject_id: &str, record: &SessionRecord) -> Result<(), SessionRepoError> {
		let Encoded {
			status,
			origin,
			layout_mode,
			activities,
			scenes,
			layout,
		} = encode(record)?;

		let result = sqlx::query!(
			r#"
			INSERT INTO sessions (
			    id, subject_id, name, status, origin, layout_mode, total_duration_ms,
			    created_at, updated_at, started_at, completed_at, final_elapsed_ms,
			    activities, scenes, layout
			)
			VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
			ON CONFLICT(id) DO UPDATE SET
			    name              = excluded.name,
			    status            = excluded.status,
			    origin            = CASE WHEN sessions.origin = 'user' THEN 'user' ELSE excluded.origin END,
			    layout_mode       = excluded.layout_mode,
			    total_duration_ms = excluded.total_duration_ms,
			    updated_at        = excluded.updated_at,
			    started_at        = excluded.started_at,
			    completed_at      = excluded.completed_at,
			    final_elapsed_ms  = excluded.final_elapsed_ms,
			    activities        = excluded.activities,
			    scenes            = excluded.scenes,
			    layout            = excluded.layout
			WHERE sessions.subject_id = excluded.subject_id
			"#,
			record.id,
			subject_id,
			record.name,
			status,
			origin,
			layout_mode,
			record.total_duration_ms,
			record.created_at,
			record.updated_at,
			record.started_at,
			record.completed_at,
			record.final_elapsed_ms,
			activities,
			scenes,
			layout,
		)
		.execute(&self.pool)
		.await?;

		if result.rows_affected() == 0 {
			return Err(SessionRepoError::SubjectMismatch { id: record.id.clone() });
		}

		Ok(())
	}

	/// Date one session **owned by this subject** by when it was made where
	/// it was made, for a copy whose patch carries it
	/// (`handlers::db::session::update_session`). The one write that moves
	/// `created_at`: [`Self::upsert`] never does. Returns whether a row
	/// matched.
	///
	/// It leaves `updated_at` alone: the patch that calls it has just set
	/// that to home's now.
	///
	/// # Errors
	/// Fails on any `sqlx` error.
	pub async fn set_created_at(&self, subject_id: &str, id: &str, created_at: &str) -> Result<bool, SessionRepoError> {
		let result = sqlx::query!("UPDATE sessions SET created_at = ? WHERE id = ? AND subject_id = ?", created_at, id, subject_id)
			.execute(&self.pool)
			.await?;
		Ok(result.rows_affected() > 0)
	}

	/// Write a new record under its id, once: a repeated create (a send
	/// whose answer was lost, sent again) finds the record the first one made
	/// and changes nothing. Once only while that record stands: a create
	/// sent again after the session was deleted makes it anew, so a client
	/// sends it again only until its first answer.
	///
	/// [`Created::Taken`] is an id another subject holds. Saying so tells the
	/// caller that id is in use, which [`Self::get`] never does; a client
	/// names only an id it minted at random for this copy, so the answer
	/// reaches no one who did not already hold the id. The write and the read
	/// are one `BEGIN IMMEDIATE` transaction, so a delete between them cannot
	/// make a free id read as taken.
	///
	/// # Errors
	/// Fails on any `sqlx` error, or if the record's JSON does not serialize.
	pub async fn insert_if_absent(&self, subject_id: &str, record: &SessionRecord) -> Result<Created, SessionRepoError> {
		let Encoded {
			status,
			origin,
			layout_mode,
			activities,
			scenes,
			layout,
		} = encode(record)?;

		let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
		let result = sqlx::query!(
			r#"
			INSERT INTO sessions (
			    id, subject_id, name, status, origin, layout_mode, total_duration_ms,
			    created_at, updated_at, started_at, completed_at, final_elapsed_ms,
			    activities, scenes, layout
			)
			VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
			ON CONFLICT(id) DO NOTHING
			"#,
			record.id,
			subject_id,
			record.name,
			status,
			origin,
			layout_mode,
			record.total_duration_ms,
			record.created_at,
			record.updated_at,
			record.started_at,
			record.completed_at,
			record.final_elapsed_ms,
			activities,
			scenes,
			layout,
		)
		.execute(&mut *tx)
		.await?;

		let created = if result.rows_affected() == 1 {
			Created::Inserted
		} else {
			Self::read(&mut *tx, subject_id, &record.id)
				.await?
				.map_or(Created::Taken, |held| Created::Held(Box::new(held)))
		};
		tx.commit().await?;
		Ok(created)
	}

	/// Remove one session **owned by this subject**. Returns whether a row was
	/// actually removed, so a caller that cares about 404 can tell.
	///
	/// A foreign id is a no-op, not a deletion — the `WHERE` clause simply
	/// matches nothing, and the caller sees `Ok(false)`, the same outcome as
	/// an id that never existed.
	///
	/// # Errors
	/// Propagates any `sqlx` failure from the underlying statement.
	pub async fn delete(&self, subject_id: &str, id: &str) -> Result<bool, SessionRepoError> {
		let result = sqlx::query!("DELETE FROM sessions WHERE id = ? AND subject_id = ?", id, subject_id)
			.execute(&self.pool)
			.await?;
		Ok(result.rows_affected() > 0)
	}

	/// Remove several **owned by this subject**, in one transaction so a
	/// partial delete cannot survive a failure halfway through.
	///
	/// A foreign id among `ids` is skipped, not deleted, and does not count
	/// toward the returned total — the same scoping as [`Self::delete`],
	/// applied per row.
	///
	/// # Errors
	/// Propagates any `sqlx` failure from the underlying statements.
	pub async fn delete_many(&self, subject_id: &str, ids: &[String]) -> Result<u64, SessionRepoError> {
		let mut tx = self.pool.begin().await?;
		let mut deleted = 0_u64;

		for id in ids {
			deleted += sqlx::query!("DELETE FROM sessions WHERE id = ? AND subject_id = ?", id, subject_id)
				.execute(&mut *tx)
				.await?
				.rows_affected();
		}

		tx.commit().await?;
		Ok(deleted)
	}

	/// Set one status across a group **owned by this subject**, and return the
	/// affected records.
	///
	/// Status is the only field it is coherent to set identically across an
	/// arbitrary group — the client's `updateStatusMany` makes the same
	/// argument, and this is its server half.
	///
	/// A foreign id among `ids` is left untouched by the `UPDATE` and then
	/// excluded by [`Self::get`]'s own subject scoping, so it is silently
	/// absent from the returned `Vec` rather than reported as an error —
	/// consistent with `ids` already being allowed to name ids that do not
	/// exist at all. The length of the returned `Vec` is how many of `ids`
	/// were actually owned and updated.
	///
	/// # Errors
	/// Fails on any `sqlx` error, or if a stored row does not parse.
	pub async fn set_status_many(&self, subject_id: &str, ids: &[String], status: SessionStatus, now: &str) -> Result<Vec<SessionRecord>, SessionRepoError> {
		let status_text = status.as_str();
		let mut tx = self.pool.begin().await?;

		for id in ids {
			sqlx::query!(
				"UPDATE sessions SET status = ?, updated_at = ? WHERE id = ? AND subject_id = ?",
				status_text,
				now,
				id,
				subject_id
			)
			.execute(&mut *tx)
			.await?;
		}

		tx.commit().await?;

		let mut updated = Vec::with_capacity(ids.len());
		for id in ids {
			if let Some(record) = self.get(subject_id, id).await? {
				updated.push(record);
			}
		}

		Ok(updated)
	}
}

/// #260 (SUB2): every method above is scoped to a subject; these tests are
/// what "scoped" means made concrete — a foreign subject's calls must not be
/// able to read, mutate, or move a row they do not own.
///
/// Run against a fresh in-memory database per test rather than the
/// externally-applied `DATABASE_URL` scratch database `cargo test` already
/// needs for `sqlx::query!` to compile: that database is one file shared by
/// every crate's tests in one `rust_ci` run, and cross-subject isolation is
/// exactly the kind of property a shared, accumulating table would make
/// unreliable to assert. `sqlx::migrate!` embeds the same `.up.sql`/`.down.sql`
/// pairs this workspace already has at compile time. A plain
/// `#[tokio::test]` is enough: there is no synchronous metrics-recorder API
/// here to wrap the runtime around.
#[cfg(test)]
mod tests {
	use super::{Created, SessionRepoError, SessionRepository};
	use crate::model::{LayoutMode, SessionOrigin, SessionRecord, SessionStatus};
	use sqlx::sqlite::SqlitePoolOptions;
	use sqlx::SqlitePool;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

	async fn pool() -> SqlitePool {
		// One connection: SQLite's `:memory:` database is private to the
		// connection that opened it, so a pool free to open a second one
		// could silently hand a query an empty, unmigrated schema.
		let pool = SqlitePoolOptions::new()
			.max_connections(1)
			.connect("sqlite::memory:")
			.await
			.expect("open an in-memory sqlite database");
		MIGRATOR.run(&pool).await.expect("run the workspace migration history");
		pool
	}

	fn fixture(id: &str) -> SessionRecord {
		let mut name = id.to_owned();
		name.push_str(" name");
		SessionRecord {
			id: id.to_owned(),
			name,
			status: SessionStatus::Draft,
			origin: SessionOrigin::User,
			activities: Vec::new(),
			scenes: Vec::new(),
			layout_mode: LayoutMode::Basic,
			layout: None,
			total_duration_ms: 0,
			created_at: "2026-01-01T00:00:00Z".to_owned(),
			updated_at: "2026-01-01T00:00:00Z".to_owned(),
			started_at: None,
			completed_at: None,
			final_elapsed_ms: None,
		}
	}

	#[tokio::test]
	async fn a_create_under_a_held_id_changes_nothing_and_names_whose_it_is() {
		let pool = pool().await;
		let repo = SessionRepository::new(pool);
		let first = fixture("session-0b6f0f8e-1f2a-4c55-9d7e-3a1b2c3d4e5f");
		assert!(matches!(repo.insert_if_absent("subject-a", &first).await.unwrap(), Created::Inserted));

		let mut again = fixture("session-0b6f0f8e-1f2a-4c55-9d7e-3a1b2c3d4e5f");
		again.name = String::from("sent again");
		match repo.insert_if_absent("subject-a", &again).await.unwrap() {
			Created::Held(record) => assert_eq!(record.name, first.name),
			other => panic!("expected the held record, got {other:?}"),
		}
		assert_eq!(repo.list("subject-a").await.unwrap().len(), 1);

		assert!(matches!(repo.insert_if_absent("subject-b", &again).await.unwrap(), Created::Taken));
		assert!(repo.list("subject-b").await.unwrap().is_empty());
	}

	/// A copy is dated by when it was made, and listed by it; nothing else on
	/// the row moves, and another subject's id is not dated.
	#[tokio::test]
	async fn a_copy_is_dated_by_when_it_was_made_and_listed_by_it() {
		let repo = SessionRepository::new(pool().await);
		let mut copy = fixture("session-copy");
		copy.created_at = String::from("2026-03-01T00:00:00+00:00");
		copy.updated_at = copy.created_at.clone();
		repo.upsert("subject-a", &copy).await.unwrap();
		let mut older = fixture("session-older");
		older.created_at = String::from("2026-02-01T00:00:00+00:00");
		repo.upsert("subject-a", &older).await.unwrap();

		assert!(repo.set_created_at("subject-a", "session-copy", "2026-01-15T09:00:00+00:00").await.unwrap());
		assert!(!repo.set_created_at("subject-b", "session-older", "2020-01-01T00:00:00+00:00").await.unwrap());

		let listed = repo.list("subject-a").await.unwrap();
		assert_eq!(listed.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["session-older", "session-copy"]);
		assert_eq!(listed[0].created_at, "2026-02-01T00:00:00+00:00", "another subject's write moved nothing");
		assert_eq!(listed[1].created_at, "2026-01-15T09:00:00+00:00");
		assert_eq!(listed[1].updated_at, "2026-03-01T00:00:00+00:00", "dating a copy is no edit of it");
	}

	#[tokio::test]
	async fn list_returns_only_this_subjects_sessions() {
		let pool = pool().await;
		let repo = SessionRepository::new(pool);

		repo.upsert("subject-a", &fixture("session-a")).await.expect("seed subject-a's session");
		repo.upsert("subject-b", &fixture("session-b")).await.expect("seed subject-b's session");

		let a_sessions = repo.list("subject-a").await.expect("list subject-a's sessions");
		assert_eq!(a_sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["session-a"]);
	}

	#[tokio::test]
	async fn get_returns_none_for_a_well_formed_id_owned_by_a_different_subject() {
		let pool = pool().await;
		let repo = SessionRepository::new(pool);
		repo.upsert("subject-a", &fixture("session-1")).await.expect("seed subject-a's session");

		assert!(
			repo.get("subject-b", "session-1").await.expect("query should not fail").is_none(),
			"a foreign subject must not be able to read the row"
		);
		assert!(
			repo.get("subject-a", "session-1").await.expect("query should not fail").is_some(),
			"the owning subject must still be able to read it"
		);
	}

	#[tokio::test]
	async fn delete_cannot_remove_a_row_owned_by_another_subject() {
		let pool = pool().await;
		let repo = SessionRepository::new(pool);
		repo.upsert("subject-a", &fixture("session-1")).await.expect("seed subject-a's session");

		let removed = repo.delete("subject-b", "session-1").await.expect("query should not fail");
		assert!(!removed, "a foreign subject's delete must report nothing removed");
		assert!(
			repo.get("subject-a", "session-1").await.expect("query should not fail").is_some(),
			"the row must survive a foreign delete attempt"
		);
	}

	#[tokio::test]
	async fn delete_many_skips_foreign_ids_and_reports_only_the_owned_count() {
		let pool = pool().await;
		let repo = SessionRepository::new(pool);
		repo.upsert("subject-a", &fixture("session-a")).await.expect("seed subject-a's session");
		repo.upsert("subject-b", &fixture("session-b")).await.expect("seed subject-b's session");

		let deleted = repo
			.delete_many("subject-a", &["session-a".to_owned(), "session-b".to_owned()])
			.await
			.expect("query should not fail");

		assert_eq!(deleted, 1, "only the id subject-a actually owns should count");
		assert!(
			repo.get("subject-b", "session-b").await.expect("query should not fail").is_some(),
			"subject-b's session must survive"
		);
	}

	#[tokio::test]
	async fn upsert_refuses_to_move_an_existing_row_to_a_different_subject() {
		let pool = pool().await;
		let repo = SessionRepository::new(pool);
		repo.upsert("subject-a", &fixture("session-1")).await.expect("seed subject-a's session");

		let hijack_attempt = repo.upsert("subject-b", &fixture("session-1")).await;
		assert!(
			matches!(hijack_attempt, Err(SessionRepoError::SubjectMismatch { .. })),
			"an upsert against an id owned by another subject must fail, not silently move it: got {hijack_attempt:?}"
		);

		assert!(
			repo.get("subject-a", "session-1").await.expect("query should not fail").is_some(),
			"the row must still belong to its original owner"
		);
		assert!(
			repo.get("subject-b", "session-1").await.expect("query should not fail").is_none(),
			"the failed attempt must not have moved the row"
		);
	}

	/// `#283`'s own acceptance criterion: `system → user` is a real
	/// promotion, `user → system` is refused silently at the repository
	/// layer regardless of what the caller sends.
	#[tokio::test]
	async fn upsert_allows_a_system_origin_to_become_user_but_never_the_reverse() {
		let pool = pool().await;
		let repo = SessionRepository::new(pool);

		let system_record = SessionRecord {
			origin: SessionOrigin::System,
			..fixture("session-1")
		};
		repo.upsert("subject-a", &system_record).await.unwrap();

		let promoted = SessionRecord {
			origin: SessionOrigin::User,
			..system_record.clone()
		};
		repo.upsert("subject-a", &promoted).await.unwrap();
		let after_promotion = repo.get("subject-a", "session-1").await.unwrap().unwrap();
		assert!(
			matches!(after_promotion.origin, SessionOrigin::User),
			"system → user must be a real transition, not silently ignored"
		);

		let demotion_attempt = SessionRecord {
			origin: SessionOrigin::System,
			..promoted
		};
		repo.upsert("subject-a", &demotion_attempt).await.unwrap();
		let after_demotion_attempt = repo.get("subject-a", "session-1").await.unwrap().unwrap();
		assert!(
			matches!(after_demotion_attempt.origin, SessionOrigin::User),
			"user → system must be refused at the repository layer, even though the write itself succeeds"
		);
	}

	#[tokio::test]
	async fn set_status_many_updates_only_the_ids_this_subject_owns() {
		let pool = pool().await;
		let repo = SessionRepository::new(pool);
		repo.upsert("subject-a", &fixture("session-a")).await.expect("seed subject-a's session");
		repo.upsert("subject-b", &fixture("session-b")).await.expect("seed subject-b's session");

		let updated = repo
			.set_status_many(
				"subject-a",
				&["session-a".to_owned(), "session-b".to_owned()],
				SessionStatus::Scheduled,
				"2026-01-02T00:00:00Z",
			)
			.await
			.expect("query should not fail");

		assert_eq!(updated.len(), 1, "only the id subject-a actually owns should be reported as updated");
		assert_eq!(updated[0].id, "session-a");

		let foreign_after = repo
			.get("subject-b", "session-b")
			.await
			.expect("query should not fail")
			.expect("subject-b's session still exists");
		assert!(
			matches!(foreign_after.status, SessionStatus::Draft),
			"a foreign id in the batch must not have its status changed"
		);
	}
}
