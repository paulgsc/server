//! The Jobs notice's two tables
//! (`20261025000400_create_jobs_notice.up.sql` records the design, and
//! `20261213000100_add_reply_kind_to_jobs_notice.up.sql` its second kind):
//!
//! - **`jobs_notice_device`**, the phones that asked to be told, and of
//!   which [`Kind`]: the morning run's record, a reply that waits on the
//!   owner, or both. A standing request: [`register`] adds a kind, [`stop`]
//!   withdraws one, and [`forget`] removes the phone (it stopped asking for
//!   every kind, or FCM says it is gone). A phone holds its token once, in
//!   one row. A token is never logged (docs/identity.md invariant 24).
//! - **`jobs_notice_sent`**, append-only: one row per run record or mail
//!   reply home noticed, closed (`skipped`: told to none, and owed to none),
//!   or lost (`expired`: its window closed with no phone told, server#1176),
//!   so each one notifies, or is counted lost, at most once
//!   ([`record_sent`], [`was_noticed`]).
//!
//! Every query takes the subject and filters on it. The writers are
//! `file_host`'s `handlers::jobs` (`PUT` and `DELETE /api/v1/jobs/notice`) and
//! its `jobs_notice` pass, each under account deletion's hold.

use sqlx::SqliteConnection;

/// What a write did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
	/// It is stored now.
	Added,
	/// It was already there: nothing written.
	Unchanged,
	/// The subject has no account: nothing written.
	NoAccount,
}

/// What a phone can ask to be told of. Closed: each is a column on
/// `jobs_notice_device` and a `kind` of `jobs_notice_sent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
	/// The morning run's record arrived.
	Run,
	/// The mail pass took in a reply that waits on the owner.
	Reply,
}

impl Kind {
	/// The value `jobs_notice_sent.kind` stores.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Run => "run",
			Self::Reply => "reply",
		}
	}
}

/// What home said of one run record or mail reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
	/// The picks are at home.
	Picks,
	/// The run couldn't finish.
	Trouble,
	/// A reply waits on the owner, and a phone took the notice.
	Reply,
	/// Nothing sent, and none owed: a re-run that added nothing, on a morning
	/// another record's picks already spoke for; or a record or reply that no
	/// phone was owed: each set aside before it came (#1222), or, for a
	/// reply, none asking for replies before home took it in.
	Skipped,
	/// No phone was told before it left the notice's window: a loss, stored
	/// so it is counted once (server#1176).
	Expired,
}

impl Said {
	/// The value `jobs_notice_sent.said` stores.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Picks => "picks",
			Self::Trouble => "trouble",
			Self::Reply => "reply",
			Self::Skipped => "skipped",
			Self::Expired => "expired",
		}
	}
}

/// Tell the phone `token` of `kind` for `subject`, as of `now`: [`Change::Added`]
/// when it did not ask for that kind yet, [`Change::Unchanged`] when it had.
///
/// Asking again keeps the time it first asked for the kind, so it changes
/// nothing owed by it, and brings back a phone set aside for its own
/// failures (server#1180).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn register(conn: &mut SqliteConnection, subject: &str, token: &str, kind: Kind, now: &str) -> Result<Change, sqlx::Error> {
	let held = sqlx::query!(
		"SELECT runs_since, replies_since FROM jobs_notice_device WHERE subject_id = ?1 AND token = ?2",
		subject,
		token
	)
	.fetch_optional(&mut *conn)
	.await?;
	if let Some(held) = held {
		let asked = match kind {
			Kind::Run => held.runs_since.is_some(),
			Kind::Reply => held.replies_since.is_some(),
		};
		match kind {
			Kind::Run => {
				sqlx::query!(
					"UPDATE jobs_notice_device SET strikes = 0, set_aside_at = NULL, set_aside_why = NULL, last_probe_at = NULL,
				 runs_since = COALESCE(runs_since, ?3)
				 WHERE subject_id = ?1 AND token = ?2",
					subject,
					token,
					now
				)
				.execute(&mut *conn)
				.await?
			}
			Kind::Reply => {
				sqlx::query!(
					"UPDATE jobs_notice_device SET strikes = 0, set_aside_at = NULL, set_aside_why = NULL, last_probe_at = NULL,
				 replies_since = COALESCE(replies_since, ?3)
				 WHERE subject_id = ?1 AND token = ?2",
					subject,
					token,
					now
				)
				.execute(&mut *conn)
				.await?
			}
		};
		return Ok(if asked { Change::Unchanged } else { Change::Added });
	}
	let (runs, replies) = match kind {
		Kind::Run => (Some(now), None),
		Kind::Reply => (None, Some(now)),
	};
	let written = sqlx::query!(
		"INSERT INTO jobs_notice_device (subject_id, token, registered_at, runs_since, replies_since)
		 SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		token,
		now,
		runs,
		replies
	)
	.execute(&mut *conn)
	.await?;
	Ok(if written.rows_affected() == 0 { Change::NoAccount } else { Change::Added })
}

/// Stop telling the phone `token` of `kind`; whether it had asked. The row
/// goes once the phone asks for no kind.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn stop(conn: &mut SqliteConnection, subject: &str, token: &str, kind: Kind) -> Result<bool, sqlx::Error> {
	let changed = match kind {
		Kind::Run => {
			sqlx::query!(
				"UPDATE jobs_notice_device SET runs_since = NULL WHERE subject_id = ?1 AND token = ?2 AND runs_since IS NOT NULL",
				subject,
				token
			)
			.execute(&mut *conn)
			.await?
		}
		Kind::Reply => {
			sqlx::query!(
				"UPDATE jobs_notice_device SET replies_since = NULL WHERE subject_id = ?1 AND token = ?2 AND replies_since IS NOT NULL",
				subject,
				token
			)
			.execute(&mut *conn)
			.await?
		}
	};
	sqlx::query!(
		"DELETE FROM jobs_notice_device WHERE subject_id = ?1 AND token = ?2 AND runs_since IS NULL AND replies_since IS NULL",
		subject,
		token
	)
	.execute(&mut *conn)
	.await?;
	Ok(changed.rows_affected() > 0)
}

/// Stop telling the phone `token` names of anything; whether it was there.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn forget(conn: &mut SqliteConnection, subject: &str, token: &str) -> Result<bool, sqlx::Error> {
	let removed = sqlx::query!("DELETE FROM jobs_notice_device WHERE subject_id = ?1 AND token = ?2", subject, token)
		.execute(&mut *conn)
		.await?;
	Ok(removed.rows_affected() > 0)
}

/// A phone that asked to be told, of what, and whether it is set aside
/// (server#1180).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phone {
	/// Its FCM registration token. Never logged (docs/identity.md).
	pub token: String,
	/// ISO-8601 UTC, when it first asked for anything.
	pub registered_at: String,
	/// When it asked to be told of the morning run's record, while it wants
	/// that.
	pub runs_since: Option<String>,
	/// When it asked to be told of a reply that waits on the owner, while it
	/// wants that.
	pub replies_since: Option<String>,
	/// When it was set aside after failures of its own in a row, if it is.
	pub set_aside_at: Option<String>,
	/// When a set-aside phone was last included in a real send.
	pub last_probe_at: Option<String>,
}

/// The phones `subject` wants told of anything, oldest request first, with
/// what each asked for and whether it is set aside.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn phones(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<Phone>, sqlx::Error> {
	sqlx::query_as!(
		Phone,
		"SELECT token, registered_at, runs_since, replies_since, set_aside_at, last_probe_at FROM jobs_notice_device
		 WHERE subject_id = ?1 ORDER BY registered_at, token",
		subject
	)
	.fetch_all(&mut *conn)
	.await
}

/// A phone took a notice: its run of failures ends, and a set-aside phone
/// comes back (server#1180).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn took(conn: &mut SqliteConnection, subject: &str, token: &str) -> Result<(), sqlx::Error> {
	sqlx::query!(
		"UPDATE jobs_notice_device SET strikes = 0, set_aside_at = NULL, set_aside_why = NULL
		 WHERE subject_id = ?1 AND token = ?2",
		subject,
		token
	)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

/// A failure that was the phone's own, on a phone that is sent to.
///
/// Which failures are is `file_host::strikes` (server#1180). At the `at`th
/// in a row it is set aside, as of `now`, for `why` (a fixed label). The
/// count after this one, or `None` when the phone is gone or already set
/// aside.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn strike(conn: &mut SqliteConnection, subject: &str, token: &str, why: &str, at: i64, now: &str) -> Result<Option<i64>, sqlx::Error> {
	sqlx::query_scalar!(
		r#"UPDATE jobs_notice_device
		 SET strikes = strikes + 1,
		     set_aside_at = CASE WHEN strikes + 1 >= ?1 THEN ?2 ELSE NULL END,
		     set_aside_why = CASE WHEN strikes + 1 >= ?1 THEN ?3 ELSE NULL END
		 WHERE subject_id = ?4 AND token = ?5 AND set_aside_at IS NULL
		 RETURNING strikes AS "strikes!: i64""#,
		at,
		now,
		why,
		subject,
		token
	)
	.fetch_optional(&mut *conn)
	.await
}

/// A set-aside phone was included in a real send, as of `now`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn probed(conn: &mut SqliteConnection, subject: &str, token: &str, now: &str) -> Result<(), sqlx::Error> {
	sqlx::query!("UPDATE jobs_notice_device SET last_probe_at = ?1 WHERE subject_id = ?2 AND token = ?3", now, subject, token)
		.execute(&mut *conn)
		.await?;
	Ok(())
}

/// The tokens of the phones `subject` wants told, oldest request first.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn devices(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!("SELECT token FROM jobs_notice_device WHERE subject_id = ?1 ORDER BY registered_at, token", subject)
		.fetch_all(&mut *conn)
		.await
}

/// Whether home already noticed `name`, of `kind`: a run record by its
/// mailbox name, or a mail reply by its event id.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn was_noticed(conn: &mut SqliteConnection, subject: &str, kind: Kind, name: &str) -> Result<bool, sqlx::Error> {
	let kind = kind.as_str();
	let held = sqlx::query_scalar!(
		"SELECT COUNT(*) FROM jobs_notice_sent WHERE subject_id = ?1 AND kind = ?2 AND name = ?3",
		subject,
		kind,
		name
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(held > 0)
}

/// Record that home noticed `name`, of `kind`: what it said, and to how
/// many phones. One already noticed is left as it was.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn record_sent(conn: &mut SqliteConnection, subject: &str, kind: Kind, name: &str, said: Said, devices: i64, now: &str) -> Result<Change, sqlx::Error> {
	if was_noticed(conn, subject, kind, name).await? {
		return Ok(Change::Unchanged);
	}
	let (kind, said) = (kind.as_str(), said.as_str());
	let written = sqlx::query!(
		"INSERT INTO jobs_notice_sent (subject_id, kind, name, said, devices, at)
		 SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		kind,
		name,
		said,
		devices,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(if written.rows_affected() == 0 { Change::NoAccount } else { Change::Added })
}

#[cfg(test)]
mod tests {
	use super::{devices, forget, phones, record_sent, register, stop, was_noticed, Change, Kind, Said};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		for subject in ["a", "b"] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
		}
		pool
	}

	#[tokio::test]
	async fn a_phone_registers_once_and_is_forgotten_per_subject() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(register(&mut conn, "a", "t1", Kind::Run, "2026-10-25T19:00:00.000Z").await.unwrap(), Change::Added);
		assert_eq!(register(&mut conn, "a", "t1", Kind::Run, "2026-10-25T19:05:00.000Z").await.unwrap(), Change::Unchanged);
		assert_eq!(register(&mut conn, "a", "t2", Kind::Run, "2026-10-25T19:10:00.000Z").await.unwrap(), Change::Added);
		assert_eq!(register(&mut conn, "nobody", "t3", Kind::Run, "2026-10-25T19:10:00.000Z").await.unwrap(), Change::NoAccount);
		assert_eq!(devices(&mut conn, "a").await.unwrap(), ["t1", "t2"]);
		assert!(devices(&mut conn, "b").await.unwrap().is_empty(), "b holds none of a's");
		assert!(!forget(&mut conn, "b", "t1").await.unwrap(), "b cannot forget a's phone");
		assert!(forget(&mut conn, "a", "t1").await.unwrap());
		assert_eq!(devices(&mut conn, "a").await.unwrap(), ["t2"]);
	}

	#[tokio::test]
	async fn a_run_is_noticed_once_and_never_rewritten() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		let run = "run-jobs-20261026T145207Z.json";
		assert!(!was_noticed(&mut conn, "a", Kind::Run, run).await.unwrap());
		assert_eq!(
			record_sent(&mut conn, "a", Kind::Run, run, Said::Picks, 1, "2026-10-26T15:05:00.000Z").await.unwrap(),
			Change::Added
		);
		assert_eq!(
			record_sent(&mut conn, "a", Kind::Run, run, Said::Trouble, 2, "2026-10-26T15:20:00.000Z").await.unwrap(),
			Change::Unchanged
		);
		assert!(was_noticed(&mut conn, "a", Kind::Run, run).await.unwrap());
		assert!(!was_noticed(&mut conn, "b", Kind::Run, run).await.unwrap(), "b's runs are b's");
		let update = sqlx::query("UPDATE jobs_notice_sent SET said = 'trouble'").execute(&mut *conn).await;
		assert!(update.is_err(), "the trigger refuses a rewrite");
	}

	#[tokio::test]
	async fn both_leave_with_the_account() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		register(&mut conn, "a", "t1", Kind::Run, "now").await.unwrap();
		register(&mut conn, "b", "t1", Kind::Reply, "now").await.unwrap();
		record_sent(&mut conn, "a", Kind::Run, "run-jobs-1.json", Said::Skipped, 0, "now").await.unwrap();
		sqlx::query("DELETE FROM account WHERE subject_id = 'a'").execute(&mut *conn).await.unwrap();
		assert!(devices(&mut conn, "a").await.unwrap().is_empty());
		assert!(!was_noticed(&mut conn, "a", Kind::Run, "run-jobs-1.json").await.unwrap());
		assert_eq!(devices(&mut conn, "b").await.unwrap(), ["t1"], "b stays");
	}

	#[tokio::test]
	async fn a_phone_asks_for_each_kind_on_its_own_and_goes_when_it_wants_none() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(register(&mut conn, "a", "t1", Kind::Run, "2026-12-12T08:00:00.000Z").await.unwrap(), Change::Added);
		assert_eq!(register(&mut conn, "a", "t1", Kind::Reply, "2026-12-13T08:00:00.000Z").await.unwrap(), Change::Added);
		assert_eq!(
			register(&mut conn, "a", "t1", Kind::Reply, "2026-12-14T08:00:00.000Z").await.unwrap(),
			Change::Unchanged,
			"asking again keeps when it first asked"
		);
		let phone = phones(&mut conn, "a").await.unwrap().remove(0);
		assert_eq!(
			(phone.registered_at.as_str(), phone.runs_since.as_deref(), phone.replies_since.as_deref()),
			("2026-12-12T08:00:00.000Z", Some("2026-12-12T08:00:00.000Z"), Some("2026-12-13T08:00:00.000Z")),
			"one row, its token once"
		);
		assert!(stop(&mut conn, "a", "t1", Kind::Run).await.unwrap());
		assert!(!stop(&mut conn, "a", "t1", Kind::Run).await.unwrap(), "already stopped");
		assert!(!stop(&mut conn, "b", "t1", Kind::Reply).await.unwrap(), "b cannot stop a's phone");
		assert_eq!(devices(&mut conn, "a").await.unwrap(), ["t1"], "it still wants replies");
		assert!(stop(&mut conn, "a", "t1", Kind::Reply).await.unwrap());
		assert!(devices(&mut conn, "a").await.unwrap().is_empty(), "wanting nothing, the row goes");
	}

	#[tokio::test]
	async fn a_reply_and_a_run_are_noticed_apart() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(record_sent(&mut conn, "a", Kind::Reply, "mail-1", Said::Reply, 1, "now").await.unwrap(), Change::Added);
		assert!(was_noticed(&mut conn, "a", Kind::Reply, "mail-1").await.unwrap());
		assert!(!was_noticed(&mut conn, "a", Kind::Run, "mail-1").await.unwrap(), "a kind is its own");
		assert_eq!(
			record_sent(&mut conn, "a", Kind::Reply, "mail-1", Said::Expired, 0, "later").await.unwrap(),
			Change::Unchanged
		);
	}
}
