//! The owner's Jobs record (paulgsc/some-ui `apps/www/src/lib/jobs`): an
//! append-only log of what the owner did with each day's job picks, and what
//! came of it.
//!
//! `20261018000100_create_jobs_record.up.sql` records the design; in short:
//!
//! - **Append-only.** [`put_event`] stores an event under its id, or nothing
//!   when that id already holds the same event; a different body under a
//!   held id is refused ([`JobsError::Rewritten`]), never stored. No row is
//!   ever updated (a trigger aborts an `UPDATE`), and nothing here deletes.
//!   Account deletion is the one delete: its generic sweep of
//!   `SUBJECT_SCOPED_TABLES`, and the migration's trigger on `account`.
//! - **The phone's rules, held here too.** A write passes [`parse_event`]:
//!   the event's shape and each field's, as the phone records them.
//! - **No audio.** An event names its voice notes by the phone's ids; the
//!   notes themselves stay on the phone and in the owner's Drive.
//! - **Per subject, and only per subject.** Every query takes the subject and
//!   filters on it; nothing reads across subjects.
//! - **One background writer, for what mail said alone.** The callers are
//!   `file_host`'s `handlers::jobs` (`PUT /api/v1/jobs/events/:id`) and
//!   `handlers::sync` (`POST /api/v1/sync/jobs/batch`, each event as that
//!   route), which the phone sends once paired, and its `mailbox::pass`,
//!   which records what the owner's Jobs routine read in their mail, each
//!   with `"source": "mail"`: an application, as an `applied` event, what
//!   came of one, as an `outcome` event, a reply that waits on the owner
//!   but matches no application, as a `mail-waiting` event, and how a next
//!   step the owner left owed settled, as a `step-settled` event
//!   (docs/identity.md invariant 16, paulgsc/some-ui#3789). A `git grep -n put_event -- '*.rs'` shows no
//!   other writer.

pub mod brief;
mod model;

pub use model::{
	fingerprint, instant, parse_event, Answer, Board, DebriefResult, DeclineReason, Event, Evidence, Family, Friction, Outcome, PassReason, PostedOn, Problem, Readiness, Scout,
	Settled, ShareKind, Source, Track, Waiting, EVENT_BODY_CEILING,
};
use serde::Serialize;
use sqlx::SqliteConnection;

/// What a put did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
	/// The record did not hold it: it is stored now.
	Added,
	/// The record already holds this very event: nothing written.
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

/// Why a put wrote nothing.
#[derive(Debug)]
pub enum JobsError {
	/// The write breaks a rule; every problem, by field.
	Invalid(Vec<Problem>),
	/// The id already holds a different event, which is never replaced.
	Rewritten,
	/// A stored body this crate wrote does not read back.
	Unreadable,
	Storage(sqlx::Error),
}

impl std::fmt::Display for JobsError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Invalid(problems) => {
				f.write_str("not a write the Jobs record takes:")?;
				for (field, why) in problems {
					write!(f, " {field} {why};")?;
				}
				Ok(())
			}
			Self::Rewritten => f.write_str(REWRITTEN),
			Self::Unreadable => f.write_str("a stored Jobs event does not read back"),
			Self::Storage(err) => write!(f, "database error: {err}"),
		}
	}
}

impl std::error::Error for JobsError {}

impl From<sqlx::Error> for JobsError {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err)
	}
}

/// What [`JobsError::Rewritten`] says.
pub const REWRITTEN: &str = "this event id already holds a different event: the Jobs record is append-only";

/// The record as it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Record {
	/// In the order the phone recorded them: by `at`, then the order they
	/// reached home, which is the phone's log order (its outbox sends in order).
	pub events: Vec<Event>,
}

fn read_body(body: &str) -> Result<Event, JobsError> {
	serde_json::from_str(body).map_err(|_| JobsError::Unreadable)
}

/// Who writes an event: what it may say of where it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Writer {
	/// The phone (`file_host`'s `handlers::jobs` and `handlers::sync`): any
	/// event, but never one that says where it came from.
	Phone,
	/// `file_host`'s mailbox poller: an application (`applied`), an
	/// `outcome`, a reply that waits on the owner and matches no application
	/// (`mail-waiting`), or how a next step the owner left owed settled
	/// (`step-settled`), each read in their mail by their Jobs routine,
	/// saying so, and nothing else (docs/identity.md invariant 16).
	Mail,
}

impl Writer {
	/// Whether `event` is one this writer may write.
	const fn may_write(self, event: &Event) -> bool {
		match self {
			Self::Phone => !matches!(
				event,
				Event::Outcome { source: Some(_), .. } | Event::Applied { .. } | Event::MailWaiting { .. } | Event::StepSettled { .. }
			),
			Self::Mail => matches!(
				event,
				Event::Outcome { source: Some(Source::Mail), .. }
					| Event::Applied { source: Source::Mail, .. }
					| Event::MailWaiting { source: Source::Mail, .. }
					| Event::StepSettled { source: Source::Mail, .. }
			),
		}
	}
}

/// Stores `body` as event `id` for `subject`, as of `now`, from `writer`,
/// and answers what it did with the event as it now stands.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the read that decides and
/// the write see one snapshot.
///
/// # Errors
/// [`JobsError::Invalid`] naming every problem [`parse_event`] finds, or
/// `source` when `writer` may not write a new event ([`Writer`]; the same
/// event, held already, is `unchanged` from either), or `outcomeId` for an
/// answer to an outcome, or a reply waiting on the owner, the record does
/// not hold,
/// [`JobsError::Rewritten`] when `id` already holds a different event, and
/// [`JobsError::Storage`] for any `sqlx` failure. A refusal is decided before
/// anything is written, so a caller that goes on after one (a batch,
/// `file_host`'s `handlers::sync`) keeps nothing of it.
pub async fn put_event(conn: &mut SqliteConnection, writer: Writer, subject: &str, id: &str, body: &[u8], now: &str) -> Result<(Change, Event), JobsError> {
	let event = parse_event(id, body).map_err(JobsError::Invalid)?;
	let standing = sqlx::query_scalar!("SELECT body FROM jobs_event WHERE subject_id = ?1 AND event_id = ?2", subject, id)
		.fetch_optional(&mut *conn)
		.await?;
	if let Some(standing) = standing {
		return if read_body(&standing)? == event {
			Ok((Change::Unchanged, event))
		} else {
			Err(JobsError::Rewritten)
		};
	}
	// After the held event: the phone sending back one home recorded from
	// mail, unchanged, writes nothing and is no refusal.
	if !writer.may_write(&event) {
		return Err(JobsError::Invalid(vec![("source", "is said only of what the Jobs routine read in mail, by home")]));
	}
	if let Event::Answered { outcome_id, .. } = &event {
		if !holds_outcome(conn, subject, outcome_id).await? {
			return Err(JobsError::Invalid(vec![(
				"outcomeId",
				"must name an outcome, or a reply waiting on the owner, the record holds",
			)]));
		}
	}
	let at = instant(event.at()).ok_or(JobsError::Unreadable)?;
	let text = serde_json::to_value(&event).map(|json| json.to_string()).map_err(|_| JobsError::Unreadable)?;
	sqlx::query!(
		"INSERT INTO jobs_event (subject_id, event_id, at, body, written_at) VALUES (?1, ?2, ?3, ?4, ?5)",
		subject,
		id,
		at,
		text,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok((Change::Added, event))
}

/// `subject`'s record as it stands.
///
/// Unbounded on purpose: it is one person's log, a few dozen events a day at
/// most, and the phone reads it whole to rebuild its own.
///
/// # Errors
/// [`JobsError::Unreadable`] for a stored body that does not read back, and
/// [`JobsError::Storage`] for any `sqlx` failure.
pub async fn record(conn: &mut SqliteConnection, subject: &str) -> Result<Record, JobsError> {
	let bodies = sqlx::query_scalar!("SELECT body FROM jobs_event WHERE subject_id = ?1 ORDER BY at, rowid", subject)
		.fetch_all(&mut *conn)
		.await?;
	let events = bodies.iter().map(|body| read_body(body)).collect::<Result<Vec<Event>, JobsError>>()?;
	Ok(Record { events })
}

/// `subject`'s events from mail, in the order [`record`] serves them.
///
/// Those with `"source": "mail"` (the applications, the outcomes, the
/// replies waiting on the owner and the steps settled the Jobs routine read
/// in mail), which `file_host`'s mailbox poller alone
/// writes: the part of the record the phone did not write, so a phone that
/// holds the rest reads only these (`GET /jobs?source=mail`,
/// paulgsc/some-ui#3789).
///
/// # Errors
/// [`JobsError::Unreadable`] for a stored body that does not read back, and
/// [`JobsError::Storage`] for any `sqlx` failure.
pub async fn from_mail(conn: &mut SqliteConnection, subject: &str) -> Result<Record, JobsError> {
	let bodies = sqlx::query_scalar!(
		"SELECT body FROM jobs_event WHERE subject_id = ?1 AND json_extract(body, '$.source') = 'mail' ORDER BY at, rowid",
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	let events = bodies.iter().map(|body| read_body(body)).collect::<Result<Vec<Event>, JobsError>>()?;
	Ok(Record { events })
}

/// An event as home took it in: its id, when home wrote it, and the event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
	pub id: String,
	/// ISO-8601 UTC, when home stored it (`jobs_event.written_at`).
	pub written_at: String,
	pub event: Event,
}

/// `subject`'s events whose `at` is `from` or later, as `at` is stored
/// ([`instant`]), in the order [`record`] serves them, each with when home
/// took it in.
///
/// One range read of `jobs_event_order`, bounded by `from`: `file_host`'s
/// Jobs notice reads a week of it each pass to find the replies that wait on
/// the owner and the answers to them.
///
/// # Errors
/// [`JobsError::Unreadable`] for a stored body that does not read back, and
/// [`JobsError::Storage`] for any `sqlx` failure.
pub async fn since(conn: &mut SqliteConnection, subject: &str, from: &str) -> Result<Vec<Taken>, JobsError> {
	let rows = sqlx::query!(
		"SELECT event_id, written_at, body FROM jobs_event WHERE subject_id = ?1 AND at >= ?2 ORDER BY at, rowid",
		subject,
		from
	)
	.fetch_all(&mut *conn)
	.await?;
	rows
		.into_iter()
		.map(|row| {
			Ok(Taken {
				id: row.event_id,
				written_at: row.written_at,
				event: read_body(&row.body)?,
			})
		})
		.collect()
}

/// The friction (1 to 5) of every `debrief` `subject` said between `from`
/// (included) and `to` (excluded), as `at` is stored, lowest first; a
/// debrief whose friction went unsaid is not one.
///
/// The one figure of the record the walkthrough's friction measures read
/// (paulgsc/some-ui WALK5, the owner's C861: "Applying's median debrief
/// friction"): no pick, company, chip or word leaves here. One range read of
/// `jobs_event_order`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn debrief_frictions(conn: &mut SqliteConnection, subject: &str, from: &str, to: &str) -> Result<Vec<i64>, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT friction AS "friction!: i64"
		FROM (SELECT json_extract(body, '$.friction') AS friction FROM jobs_event
			WHERE subject_id = ?1 AND at >= ?2 AND at < ?3 AND json_extract(body, '$.type') = 'debrief')
		WHERE friction IS NOT NULL
		ORDER BY friction"#,
		subject,
		from,
		to
	)
	.fetch_all(&mut *conn)
	.await
}

/// Whether `subject`'s record holds an event under `id`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn holds(conn: &mut SqliteConnection, subject: &str, id: &str) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM jobs_event WHERE subject_id = ?1 AND event_id = ?2) AS "held!: bool""#,
		subject,
		id
	)
	.fetch_one(&mut *conn)
	.await
}

/// Whether `subject`'s record holds an `outcome` event under `id`, or a
/// `mail-waiting` one: what an answer may name (C1955).
async fn holds_outcome(conn: &mut SqliteConnection, subject: &str, id: &str) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM jobs_event
			WHERE subject_id = ?1 AND event_id = ?2 AND json_extract(body, '$.type') IN ('outcome', 'mail-waiting')) AS "held!: bool""#,
		subject,
		id
	)
	.fetch_one(&mut *conn)
	.await
}

/// Whether `subject`'s record holds an application for `fingerprint`.
///
/// That is a `taken` event for the posting `fingerprint` names, as the
/// phone's `applicationsOf` finds one (paulgsc/some-ui `apps/www/src/lib/jobs`,
/// which keys an application's outcomes by the fingerprint of the pick taken),
/// or an `applied` event for it: an application the Jobs routine read in the
/// owner's mail, through Indeed or anywhere the phone never picked
/// (paulgsc/some-ui#3789, the owner, 2026-12-09).
///
/// What the Jobs routine read in the owner's mail is recorded only against
/// one (`file_host`'s `mailbox::pass`, paulgsc/some-ui#3789): never guessed.
/// One range read of `jobs_event_order`, over one person's record.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn applied_to(conn: &mut SqliteConnection, subject: &str, fingerprint: &str) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM jobs_event
			WHERE subject_id = ?1 AND json_extract(body, '$.type') IN ('taken', 'applied')
				AND json_extract(body, '$.fingerprint') = ?2) AS "held!: bool""#,
		subject,
		fingerprint
	)
	.fetch_one(&mut *conn)
	.await
}

#[cfg(test)]
mod tests {
	use super::{put_event, record, Change, JobsError, Writer};
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const PREVIOUS_MIGRATION: i64 = 20_261_017_000_100;
	const NOW: &str = "2026-10-18T23:00:00.000Z";
	const A: &str = "subject-a";
	const B: &str = "subject-b";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	fn taken(id: &str, at: &str) -> Value {
		json!({
			"id": id, "at": at, "type": "taken",
			"day": "2026-10-18", "pickId": "blu-7f2a", "fingerprint": "bluesight|data analyst|remote"
		})
	}

	async fn put(pool: &SqlitePool, subject: &str, value: &Value) -> Result<Change, JobsError> {
		let id = value["id"].as_str().unwrap();
		put_event(&mut pool.acquire().await.unwrap(), Writer::Phone, subject, id, value.to_string().as_bytes(), NOW)
			.await
			.map(|(change, _)| change)
	}

	async fn rows(pool: &SqlitePool) -> i64 {
		sqlx::query_scalar("SELECT COUNT(*) FROM jobs_event").fetch_one(pool).await.unwrap()
	}

	#[tokio::test]
	async fn the_migration_round_trips() {
		let pool = pool().await;
		let tables = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'jobs_event'");
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 1);
		MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap();
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 0, "down drops it");
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 1, "up recreates it");
	}

	/// The columns the migration describes and no others: a new one is a
	/// decision about what the server learns from the record.
	#[tokio::test]
	async fn the_table_holds_exactly_its_described_columns() {
		let pool = pool().await;
		let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('jobs_event') ORDER BY cid")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(columns, ["subject_id", "event_id", "at", "body", "written_at"]);
	}

	#[tokio::test]
	async fn an_event_is_stored_once_and_never_replaced() {
		let pool = pool().await;
		let first = taken("e1", "2026-10-18T22:10:00.000Z");
		assert_eq!(put(&pool, A, &first).await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &first).await.unwrap(), Change::Unchanged, "the same event writes nothing");
		let mut other = first.clone();
		other["type"] = json!("resume-ready");
		assert!(matches!(put(&pool, A, &other).await, Err(JobsError::Rewritten)), "a different event under a held id");
		assert_eq!(rows(&pool).await, 1);
		assert_eq!(put(&pool, B, &other).await.unwrap(), Change::Added, "B's ids are B's");

		let update = sqlx::query("UPDATE jobs_event SET body = '{}'").execute(&pool).await;
		assert!(update.unwrap_err().to_string().contains("append-only"), "no row is ever updated");
	}

	#[tokio::test]
	async fn the_record_reads_back_in_the_order_it_was_recorded() {
		let pool = pool().await;
		for event in [
			taken("e3", "2026-10-18T22:10:00.000Z"),
			taken("e1", "2026-10-18T15:20:00-07:00"),
			taken("e2", "2026-10-18T22:10:00.000Z"),
		] {
			put(&pool, A, &event).await.unwrap();
		}
		let held = record(&mut pool.acquire().await.unwrap(), A).await.unwrap();
		let ids: Vec<&str> = held.events.iter().map(super::Event::id).collect();
		assert_eq!(ids, ["e3", "e2", "e1"], "by instant in UTC, then as they arrived: e3 reached home before e2");
		assert_eq!(
			serde_json::to_value(&held.events[2]).unwrap(),
			taken("e1", "2026-10-18T15:20:00-07:00"),
			"the body as the phone wrote it"
		);
		assert!(
			record(&mut pool.acquire().await.unwrap(), B).await.unwrap().events.is_empty(),
			"another subject's record is empty"
		);
	}

	/// Only home's mailbox poller says an outcome came from mail, and it says
	/// nothing else (docs/identity.md invariant 16).
	#[tokio::test]
	async fn only_the_mail_writer_says_an_outcome_came_from_mail() {
		let pool = pool().await;
		let mail = json!({
			"id": "mail-1", "at": "2026-12-08T14:00:00Z", "type": "outcome", "fingerprint": "a|b|c",
			"event": "rejected", "on": "2026-12-08", "note": "", "source": "mail"
		});
		let body = mail.to_string();
		let mut conn = pool.acquire().await.unwrap();
		let phone = put_event(&mut conn, Writer::Phone, A, "mail-1", body.as_bytes(), NOW).await;
		assert!(matches!(phone, Err(JobsError::Invalid(problems)) if problems.iter().any(|(field, _)| *field == "source")));
		let held = taken("e1", "2026-10-18T22:10:00.000Z").to_string();
		assert!(matches!(
			put_event(&mut conn, Writer::Mail, A, "e1", held.as_bytes(), NOW).await,
			Err(JobsError::Invalid(_))
		));
		assert_eq!(put_event(&mut conn, Writer::Mail, A, "mail-1", body.as_bytes(), NOW).await.unwrap().0, Change::Added);
		assert_eq!(
			put_event(&mut conn, Writer::Phone, A, "mail-1", body.as_bytes(), NOW).await.unwrap().0,
			Change::Unchanged,
			"the phone sending back what home recorded writes nothing, and is no refusal"
		);
		let second = taken("e2", "2026-10-18T22:10:00.000Z").to_string();
		put_event(&mut conn, Writer::Phone, A, "e2", second.as_bytes(), NOW).await.unwrap();
		let ids: Vec<String> = super::from_mail(&mut conn, A).await.unwrap().events.iter().map(|event| event.id().to_owned()).collect();
		assert_eq!(ids, ["mail-1"], "only what the poller wrote");
		assert!(super::from_mail(&mut conn, B).await.unwrap().events.is_empty());
		drop(conn);
		assert_eq!(rows(&pool).await, 2);
	}

	/// An answer names an outcome the record holds, of its own subject: none
	/// is kept for an outcome not held, or for another kind of event under
	/// that id (C1955). Only the phone answers.
	#[tokio::test]
	async fn an_answer_names_an_outcome_the_record_holds() {
		let pool = pool().await;
		let answered = json!({ "id": "a1", "at": "2026-12-09T10:00:00.000Z", "type": "answered", "outcomeId": "o1", "answer": "no-go", "reason": "interview" });
		let refused = |result: Result<Change, JobsError>| matches!(result, Err(JobsError::Invalid(problems)) if problems.iter().any(|(field, _)| *field == "outcomeId"));
		assert!(refused(put(&pool, A, &answered).await), "no outcome yet");
		put(&pool, A, &taken("o1", "2026-10-18T22:10:00.000Z")).await.unwrap();
		assert!(refused(put(&pool, A, &answered).await), "o1 is no outcome");
		let outcome = json!({ "id": "o2", "at": "2026-12-08T14:00:00Z", "type": "outcome", "fingerprint": "a|b|c", "event": "screen", "on": "2026-12-08", "note": "" });
		put(&pool, B, &outcome).await.unwrap();
		let mut answered = answered;
		answered["outcomeId"] = json!("o2");
		assert!(refused(put(&pool, A, &answered).await), "B's outcome is not A's");
		put(&pool, A, &outcome).await.unwrap();
		assert_eq!(put(&pool, A, &answered).await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &answered).await.unwrap(), Change::Unchanged);
		let mut conn = pool.acquire().await.unwrap();
		let mail = put_event(&mut conn, Writer::Mail, A, "a2", answered.to_string().replace("\"a1\"", "\"a2\"").as_bytes(), NOW).await;
		assert!(matches!(mail, Err(JobsError::Invalid(_))), "home's mail pass never answers");
		drop(conn);
		assert_eq!(rows(&pool).await, 4);
	}

	/// Only home's mailbox poller writes an application read in mail, and it
	/// is an application as a pick taken is (docs/identity.md invariant 16,
	/// paulgsc/some-ui#3789).
	#[tokio::test]
	async fn only_the_mail_writer_records_an_application_from_mail() {
		let pool = pool().await;
		let applied = json!({
			"id": "mail-2", "at": "2026-12-08T14:00:00Z", "type": "applied", "fingerprint": "indeed co|analyst|remote",
			"company": "Indeed Co", "title": "Analyst", "location": "Remote", "board": "indeed",
			"on": "2026-12-08", "note": "Applied, by email", "source": "mail"
		});
		let body = applied.to_string();
		let mut conn = pool.acquire().await.unwrap();
		let phone = put_event(&mut conn, Writer::Phone, A, "mail-2", body.as_bytes(), NOW).await;
		assert!(matches!(phone, Err(JobsError::Invalid(problems)) if problems.iter().any(|(field, _)| *field == "source")));
		assert!(!super::applied_to(&mut conn, A, "indeed co|analyst|remote").await.unwrap());
		assert_eq!(put_event(&mut conn, Writer::Mail, A, "mail-2", body.as_bytes(), NOW).await.unwrap().0, Change::Added);
		assert!(
			super::applied_to(&mut conn, A, "indeed co|analyst|remote").await.unwrap(),
			"an application, as a pick taken is"
		);
		assert!(!super::applied_to(&mut conn, B, "indeed co|analyst|remote").await.unwrap(), "A's alone");
		assert_eq!(
			put_event(&mut conn, Writer::Phone, A, "mail-2", body.as_bytes(), NOW).await.unwrap().0,
			Change::Unchanged,
			"the phone sending back what home recorded writes nothing"
		);
		let ids: Vec<String> = super::from_mail(&mut conn, A).await.unwrap().events.iter().map(|event| event.id().to_owned()).collect();
		assert_eq!(ids, ["mail-2"]);
	}

	/// A reply waiting on the owner that matches no application is written
	/// by home's mail pass alone, served with what mail said, and an answer
	/// may name it as it names an outcome (C1955, paulgsc/some-ui#3789).
	#[tokio::test]
	async fn a_reply_waiting_from_mail_is_the_mail_writers_and_can_be_answered() {
		let pool = pool().await;
		let waiting = json!({
			"id": "mail-3", "at": "2026-12-08T14:00:00Z", "type": "mail-waiting", "company": "Acme",
			"event": "interview", "on": "2026-12-08", "note": "An interview asked for by email", "source": "mail"
		});
		let body = waiting.to_string();
		let mut conn = pool.acquire().await.unwrap();
		let phone = put_event(&mut conn, Writer::Phone, A, "mail-3", body.as_bytes(), NOW).await;
		assert!(matches!(phone, Err(JobsError::Invalid(problems)) if problems.iter().any(|(field, _)| *field == "source")));
		assert_eq!(put_event(&mut conn, Writer::Mail, A, "mail-3", body.as_bytes(), NOW).await.unwrap().0, Change::Added);
		let ids: Vec<String> = super::from_mail(&mut conn, A).await.unwrap().events.iter().map(|event| event.id().to_owned()).collect();
		assert_eq!(ids, ["mail-3"]);
		drop(conn);
		let answered = json!({ "id": "a1", "at": "2026-12-09T10:00:00.000Z", "type": "answered", "outcomeId": "mail-3", "answer": "go", "readiness": "unsure" });
		assert_eq!(put(&pool, A, &answered).await.unwrap(), Change::Added);
		assert!(matches!(put(&pool, B, &answered).await, Err(JobsError::Invalid(_))), "A's alone");

		// Under an application's id, as under a pick taken's, there is
		// nothing to answer.
		let applied = json!({
			"id": "mail-4", "at": "2026-12-08T14:00:00Z", "type": "applied", "fingerprint": "acme|analyst|remote",
			"company": "Acme", "title": "Analyst", "location": "Remote", "board": "lever",
			"on": "2026-12-08", "note": "Applied, by email", "source": "mail"
		});
		let mut conn = pool.acquire().await.unwrap();
		put_event(&mut conn, Writer::Mail, A, "mail-4", applied.to_string().as_bytes(), NOW).await.unwrap();
		drop(conn);
		let mut answered = answered;
		answered["id"] = json!("a2");
		answered["outcomeId"] = json!("mail-4");
		let refused = put(&pool, A, &answered).await;
		assert!(matches!(refused, Err(JobsError::Invalid(problems)) if problems.iter().any(|(field, _)| *field == "outcomeId")));
	}

	/// paulgsc/some-ui#3789 (JOBMAIL-ACT): how a step the owner left owed
	/// settled is the mail writer's alone, and is served with what else home
	/// read in mail.
	#[tokio::test]
	async fn a_step_settled_is_the_mail_writers_and_served_from_mail() {
		let pool = pool().await;
		let settled = json!({
			"id": "step-mail-5", "at": "2026-12-13T18:00:00.000Z", "type": "step-settled", "outcomeId": "mail-5",
			"due": "2026-12-12", "settled": "done", "evidence": "completed", "source": "mail"
		});
		let body = settled.to_string();
		let mut conn = pool.acquire().await.unwrap();
		let phone = put_event(&mut conn, Writer::Phone, A, "step-mail-5", body.as_bytes(), NOW).await;
		assert!(matches!(phone, Err(JobsError::Invalid(problems)) if problems.iter().any(|(field, _)| *field == "source")));
		assert_eq!(put_event(&mut conn, Writer::Mail, A, "step-mail-5", body.as_bytes(), NOW).await.unwrap().0, Change::Added);
		let ids: Vec<String> = super::from_mail(&mut conn, A).await.unwrap().events.iter().map(|event| event.id().to_owned()).collect();
		assert_eq!(ids, ["step-mail-5"]);
		assert_eq!(
			put_event(&mut conn, Writer::Phone, A, "step-mail-5", body.as_bytes(), NOW).await.unwrap().0,
			Change::Unchanged,
			"the phone sending back what home recorded writes nothing"
		);
	}

	/// A scout's posted day left out and `null` are different events: each
	/// is stored and read back as sent, and one never stands in for the other.
	#[tokio::test]
	async fn a_scouts_unsaid_and_undated_posted_day_stay_apart() {
		let pool = pool().await;
		let scout = |id: &str, extra: Value| {
			let mut event = json!({ "id": id, "at": "2026-10-18T22:10:00.000Z", "type": "scout", "voice": [], "scout": {
				"id": "sc-a1b2c3d4", "url": "https://www.indeed.com/viewjob?jk=0123", "title": "SDET",
				"why": "", "postingText": null, "track": "software", "family": null
			} });
			for (key, value) in extra.as_object().unwrap() {
				event["scout"][key] = value.clone();
			}
			event
		};
		let unsaid = scout("e1", json!({}));
		let undated = scout("e2", json!({ "location": "Remote", "postedOn": null }));
		let dated = scout("e3", json!({ "postedOn": "2026-10-15" }));
		for event in [&unsaid, &undated, &dated] {
			assert_eq!(put(&pool, A, event).await.unwrap(), Change::Added);
			assert_eq!(put(&pool, A, event).await.unwrap(), Change::Unchanged, "a resend writes nothing");
		}
		let mut now_undated = unsaid.clone();
		now_undated["scout"]["postedOn"] = Value::Null;
		assert!(matches!(put(&pool, A, &now_undated).await, Err(JobsError::Rewritten)), "unsaid is not later made undated");
		let held = record(&mut pool.acquire().await.unwrap(), A).await.unwrap();
		let bodies: Vec<Value> = held.events.iter().map(|event| serde_json::to_value(event).unwrap()).collect();
		assert_eq!(bodies, [unsaid, undated, dated], "each as the phone sent it");
	}

	/// paulgsc/some-ui#4395: the days a share says were left untouched are
	/// stored and read back as sent, and one that didn't say is never later
	/// made to say none.
	#[tokio::test]
	async fn a_shares_untouched_days_are_kept_as_sent() {
		let pool = pool().await;
		let share = |id: &str| {
			json!({ "id": id, "at": "2026-10-20T15:05:00.000Z", "type": "shared", "kind": "decisions", "day": "2026-10-20",
				"file": "decisions-2026-10-20.json", "through": 7, "voice": [] })
		};
		let (unsaid, mut none, mut some) = (share("e1"), share("e2"), share("e3"));
		none["untouched"] = json!([]);
		some["untouched"] = json!(["2026-10-19", "2026-10-18"]);
		for event in [&unsaid, &none, &some] {
			assert_eq!(put(&pool, A, event).await.unwrap(), Change::Added);
			assert_eq!(put(&pool, A, event).await.unwrap(), Change::Unchanged, "a resend writes nothing");
		}
		let mut now_none = unsaid.clone();
		now_none["untouched"] = json!([]);
		assert!(matches!(put(&pool, A, &now_none).await, Err(JobsError::Rewritten)));
		let held = record(&mut pool.acquire().await.unwrap(), A).await.unwrap();
		let bodies: Vec<Value> = held.events.iter().map(|event| serde_json::to_value(event).unwrap()).collect();
		assert_eq!(bodies, [unsaid, none, some], "each as the phone sent it");
	}

	#[tokio::test]
	async fn a_refused_event_writes_nothing() {
		let pool = pool().await;
		let mut bad = taken("e1", "2026-10-18T22:10:00.000Z");
		bad["fingerprint"] = json!("one part");
		assert!(matches!(put(&pool, A, &bad).await, Err(JobsError::Invalid(problems)) if problems.iter().any(|(field, _)| *field == "fingerprint")));
		assert_eq!(rows(&pool).await, 0);
	}

	#[tokio::test]
	async fn the_record_leaves_with_the_account() {
		let pool = pool().await;
		for subject in [A, B] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
				.bind(subject)
				.bind(subject.as_bytes())
				.execute(&pool)
				.await
				.unwrap();
			put(&pool, subject, &taken("e1", "2026-10-18T22:10:00.000Z")).await.unwrap();
		}
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		let left: Vec<String> = sqlx::query_scalar("SELECT subject_id FROM jobs_event").fetch_all(&pool).await.unwrap();
		assert_eq!(left, [B], "A's record went with A's account, B's stayed");
	}
}
