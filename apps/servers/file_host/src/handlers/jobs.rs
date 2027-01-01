//! Handlers for `routes::jobs`: the validate-and-answer half. The record's own
//! rules (append-only, what an event holds) are `jobs_repo`'s.
//!
//! **Refusals.** An event that breaks a rule is a `422` naming each field and
//! why, and a different event under an id the record holds is a `409`. Both
//! write nothing, so the phone can say which event home refused and keep it.
//!
//! **No audio.** An event names its voice notes by the phone's ids, and so
//! does a file for the mailbox. A note's audio reaches home by one route only,
//! `PUT /voice-notes/:id` (`handlers::voice`, docs/identity.md invariant 23);
//! nothing here takes it, and an id is text (invariant 16).
//!
//! **The deletion hold.** Each handler takes a [`SubjectId`] first and keeps
//! it until it returns, so a write holds off `DELETE /auth/account` as every
//! other subject-scoped write does (docs/identity.md, invariant 9).
//!
//! **One other writer.** [`put_event`] and a batch's events
//! (`handlers::sync`) are the phone's callers of `jobs_repo::put_event`; the
//! only other is the `mailbox` poller, for an application, an outcome or a
//! reply waiting on the owner that their Jobs routine read in their mail,
//! and nothing else
//! (`mailbox::pass`, docs/identity.md invariant 16).
//!
//! **Digests come from the mailbox copy.** [`get_digests`] serves the daily
//! job digests home read from the Jobs mailbox, which only the `mailbox`
//! poller writes (`mailbox_repo`, docs/identity.md invariant 19), and
//! [`get_runs`] the jobs routine's run records from the same copy. Both read,
//! and write nothing; `jobs_event` still has no writer but those above.
//!
//! **Files for the mailbox are text.** [`put_file`] files the phone's
//! decisions or scouts file for the poller to hand to the mailbox, voice
//! notes named by id included: home transcribes each note and files the
//! transcript (`mailbox::pass`, invariant 19), and the routine reads it by
//! that id, so nothing in the file points at audio and no file is routed
//! through Drive (paulgsc/some-ui#2174: home is the default).

use crate::subject::SubjectId;
use crate::FileHostError;
use axum::{
	body::Bytes,
	extract::{Path, Query, State},
	Json,
};
use chrono::{NaiveDate, SecondsFormat, Utc};
use jobs_repo::{Event, JobsError, Record, REWRITTEN, UNREADABLE};
use serde::{Deserialize, Serialize};
use serde_json::{value::RawValue, Value};
use sha2::{Digest as _, Sha256};
use sqlx::SqlitePool;
use tracing::instrument;

/// `PUT /jobs/events/:id`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct EventWritten {
	/// `added` or `unchanged` — `jobs_repo::Change`.
	pub change: &'static str,
	/// The event as the record holds it, which the phone compares with what
	/// it sent before it counts the event as home's.
	pub event: Event,
}

fn now() -> String {
	// Fixed width, as `handlers::aph`'s.
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn refusal(err: JobsError) -> FileHostError {
	match err {
		JobsError::Invalid(problems) => FileHostError::unprocessable_entity(problems),
		JobsError::Rewritten => FileHostError::Conflict(REWRITTEN),
		JobsError::Unreadable => FileHostError::Conflict(UNREADABLE),
		JobsError::Storage(err) => FileHostError::Sqlite(err),
	}
}

/// What `GET /jobs` may narrow its answer to.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordQuery {
	/// `mail`: only what home recorded from the owner's mail
	/// (`jobs_repo::from_mail`), the part of the record a phone holding the
	/// rest lacks (paulgsc/some-ui#3789). Absent: the whole record.
	source: Option<jobs_repo::Source>,
}

/// `GET /jobs`, or `GET /jobs?source=mail` for what home recorded from the
/// owner's mail alone (`jobs_repo::from_mail`),
/// in the same shape. An event this build of home can't read is left out,
/// and `unread` names it by its id: with any, the record is not whole.
///
/// # Errors
/// 400 for any other query, 401 without a session, and 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "jobs_record", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_record(subject: SubjectId, State(db): State<SqlitePool>, Query(query): Query<RecordQuery>) -> Result<Json<Record>, FileHostError> {
	let mut conn = db.acquire().await?;
	match query.source {
		Some(jobs_repo::Source::Mail) => jobs_repo::from_mail(&mut conn, subject.as_str()).await,
		None => jobs_repo::record(&mut conn, subject.as_str()).await,
	}
	.map(Json)
	.map_err(FileHostError::Sqlite)
}

/// `PUT /jobs/events/:id`, the request body being the event itself.
/// `BEGIN IMMEDIATE`, so the read that decides and the write see one
/// snapshot.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 naming each
/// refused field, 409 for a different event under a held id, or one this
/// build can't read, and 500 for a
/// storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "jobs_event_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_event(subject: SubjectId, State(db): State<SqlitePool>, Path(id): Path<String>, body: Bytes) -> Result<Json<EventWritten>, FileHostError> {
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let (change, event) = jobs_repo::put_event(&mut tx, jobs_repo::Writer::Phone, subject.as_str(), &id, &body, &now())
		.await
		.map_err(refusal)?;
	tx.commit().await?;
	Ok(Json(EventWritten { change: change.as_str(), event }))
}

/// The most digests one answer holds: the phone's own cap on what one run
/// takes (`DIGESTS_PER_RUN` in paulgsc/some-ui `apps/www/src/lib/jobs/model.ts`).
pub(crate) const DIGESTS_PER_ANSWER: i64 = 7;

/// `GET /jobs/digests`' query: the newest day the phone holds, if any.
#[derive(Debug, Deserialize)]
pub(crate) struct DigestsQuery {
	after: Option<String>,
}

/// `GET /jobs/digests`
#[derive(Debug, Serialize)]
pub(crate) struct Digests {
	/// Oldest day first.
	pub digests: Vec<HeldDigest>,
}

#[derive(Debug, Serialize)]
pub(crate) struct HeldDigest {
	/// `YYYY-MM-DD`, always a real date.
	pub day: String,
	/// The digest file as the mailbox held it, verbatim.
	pub digest: Box<RawValue>,
}

/// Whether `text` is a day as the phone writes one: `YYYY-MM-DD`, a real date.
fn is_day(text: &str) -> bool {
	let shape = text.len() == 10
		&& text
			.bytes()
			.enumerate()
			.all(|(at, byte)| if at == 4 || at == 7 { byte == b'-' } else { byte.is_ascii_digit() });
	shape && NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

/// `GET /jobs/digests?after=YYYY-MM-DD`: the daily job digests home holds
/// for the caller, oldest first, at most [`DIGESTS_PER_ANSWER`]. With
/// `after`, the days after it; without, the newest days.
///
/// # Errors
/// 401 without a session, 422 for an `after` that is not a day, and 500 for
/// a storage failure or a held digest that does not read back.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "jobs_digests", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_digests(subject: SubjectId, State(db): State<SqlitePool>, Query(query): Query<DigestsQuery>) -> Result<Json<Digests>, FileHostError> {
	if let Some(after) = &query.after {
		if !is_day(after) {
			return Err(FileHostError::unprocessable_entity([("after", "not a day as YYYY-MM-DD")]));
		}
	}
	let mut conn = db.acquire().await?;
	let held = mailbox_repo::digests_after(&mut conn, subject.as_str(), query.after.as_deref(), DIGESTS_PER_ANSWER).await?;
	let digests = held
		.into_iter()
		.map(|held| {
			let text = String::from_utf8(held.body).map_err(|_| ())?;
			let digest = RawValue::from_string(text).map_err(|_| ())?;
			Ok(HeldDigest { day: held.day, digest })
		})
		.collect::<Result<Vec<_>, ()>>()
		.map_err(|()| FileHostError::OperationError("a held digest does not read back".to_owned()))?;
	Ok(Json(Digests { digests }))
}

/// The most briefs and prep plans one answer holds: a page, read again from
/// the last name for more.
pub(crate) const BRIEFS_PER_ANSWER: i64 = 20;

/// `GET /jobs/briefs`' query: the last name the phone holds, if any.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BriefsQuery {
	after: Option<String>,
}

/// `GET /jobs/briefs`
#[derive(Debug, Serialize)]
pub(crate) struct Briefs {
	/// In the order they arrived.
	pub briefs: Vec<HeldBrief>,
}

#[derive(Debug, Serialize)]
pub(crate) struct HeldBrief {
	/// `job-brief-<outcomeId>(-r<n>).json` or `job-prep-…`.
	pub name: String,
	/// The file as the mailbox held it, verbatim.
	pub body: Box<RawValue>,
}

/// `GET /jobs/briefs?after=<name>`: the briefs and prep plans the Jobs brief
/// routine wrote for jobs that wait on the caller (paulgsc/some-ui#3789,
/// JOBMAIL-BRIEF), in the order they arrived, at most
/// [`BRIEFS_PER_ANSWER`]: those that arrived after the one `after` names
/// (the last the phone holds), or from the very first without it: the phone
/// sends the name of the last file it got, and on a `422` (it names a file
/// home holds for no one by that name, as after an account is made anew)
/// starts over with no `after`. An `after` naming a file home holds always
/// answers. Never in name
/// order: a correction (`-r2`) sorts before the file it corrects, and
/// would never be served after it. A correction comes under a new name,
/// beside the file it corrects. Read only: the `mailbox` poller is their one
/// writer, and keeps only those that read as one.
///
/// # Errors
/// 401 without a session, 422 for an `after` that names no brief or prep
/// plan the caller holds, and 500 for a storage failure or a held file that
/// does not read back.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "jobs_briefs", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_briefs(subject: SubjectId, State(db): State<SqlitePool>, Query(query): Query<BriefsQuery>) -> Result<Json<Briefs>, FileHostError> {
	if let Some(after) = &query.after {
		if !jobs_repo::brief::is_brief_name(after) || after.len() > 128 {
			return Err(FileHostError::unprocessable_entity([("after", "not a brief's or a prep plan's name")]));
		}
	}
	let mut conn = db.acquire().await?;
	let Some(held) = mailbox_repo::briefs_after(&mut conn, subject.as_str(), query.after.as_deref(), BRIEFS_PER_ANSWER).await? else {
		return Err(FileHostError::unprocessable_entity([("after", "names no brief or prep plan home holds for you")]));
	};
	// The cause, never the file: it names a company and a role.
	let unreadable = |why: String| FileHostError::OperationError(String::from("a held brief does not read back: ") + &why);
	let briefs = held
		.into_iter()
		.map(|held| {
			let text = String::from_utf8(held.body).map_err(|err| unreadable(err.utf8_error().to_string()))?;
			let body = RawValue::from_string(text).map_err(|err| unreadable(err.to_string()))?;
			Ok(HeldBrief { name: held.name, body })
		})
		.collect::<Result<Vec<_>, FileHostError>>()?;
	Ok(Json(Briefs { briefs }))
}

/// The most run records one answer holds: a week of mornings, as many as the
/// phone keeps (`RUNS_KEPT` in paulgsc/some-ui `apps/www/src/lib/jobs/model.ts`).
pub(crate) const RUNS_PER_ANSWER: i64 = 7;

/// `GET /jobs/runs`
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Runs {
	/// Newest first.
	pub runs: Vec<HeldRun>,
	/// Whether an email that asks something of the owner couldn't be kept and
	/// is still in their inbox (`mail_watch::asks_left`); left out when not.
	#[serde(skip_serializing_if = "std::ops::Not::not")]
	pub asks_left: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct HeldRun {
	/// Its name in the mailbox, `run-jobs-<stamp>.json`.
	pub name: String,
	/// The run record as the mailbox held it, verbatim.
	pub run: Box<RawValue>,
}

/// `GET /jobs/runs`: the jobs routine's newest run records home holds.
///
/// The caller's, newest first, at most [`RUNS_PER_ANSWER`]: what each
/// morning run found and added, and what it couldn't do, a stopped run
/// included. And, from the mail check's records, which are served to no one,
/// one yes ([`Runs::asks_left`]; docs/identity.md invariant 47).
///
/// A held record that does not read back as JSON is left out and logged, so
/// one bad record never hides the rest.
///
/// # Errors
/// 401 without a session, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "jobs_runs", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_runs(subject: SubjectId, State(db): State<SqlitePool>) -> Result<Json<Runs>, FileHostError> {
	let mut conn = db.acquire().await?;
	let held = mailbox_repo::runs(&mut conn, subject.as_str(), mailbox_repo::Routine::Jobs, RUNS_PER_ANSWER).await?;
	let runs = held
		.into_iter()
		.filter_map(|held| {
			// The poller kept only JSON (invariant 19), so a body that fails
			// here was written some other way: say so by name, never by body.
			let run = String::from_utf8(held.body)
				.map_err(|_| "utf8")
				.and_then(|text| RawValue::from_string(text).map_err(|_| "json"));
			match run {
				Ok(run) => Some(HeldRun { name: held.name, run }),
				Err(kind) => {
					tracing::error!(name = %held.name, kind, "a held jobs run record does not read back; left out");
					None
				}
			}
		})
		.collect();
	drop(conn);
	let asks_left = crate::mail_watch::asks_left(&db, subject.as_str(), chrono::Utc::now()).await?;
	Ok(Json(Runs { runs, asks_left }))
}

/// The longest FCM registration token taken: `jobs_notice_device`'s own
/// ceiling. Tokens are about 160 characters today.
pub(crate) const NOTICE_TOKEN_CEILING: usize = 4096;

/// `PUT` and `DELETE /jobs/notice`: one phone's FCM registration token, and
/// which notice: `run` (the morning run's record) or `reply` (a reply that
/// waits on the owner). A `PUT` without one asks for `run`; a `DELETE`
/// without one stops every kind for the phone.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoticeDevice {
	pub token: String,
	#[serde(default)]
	pub kind: Option<String>,
}

/// `PUT` and `DELETE /jobs/notice`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct NoticeChanged {
	/// `added` or `unchanged` for a `PUT`, `removed` or `unchanged` for a
	/// `DELETE`.
	pub change: &'static str,
}

/// The token in `body`, if it reads as one: `{ "token": … }`, printable
/// ASCII, no spaces, at most [`NOTICE_TOKEN_CEILING`], and the kind it
/// names, if any. Read from the bytes, as the other Jobs writes are, so a
/// phone's request needs no content type. What it says is never logged
/// (docs/identity.md invariant 24).
fn notice_token(body: &[u8]) -> Result<(String, Option<notice_repo::Kind>), FileHostError> {
	let refused = || FileHostError::unprocessable_entity([("token", "not an FCM registration token")]);
	let device: NoticeDevice = serde_json::from_slice(body).map_err(|_| refused())?;
	let token = device.token;
	if token.is_empty() || token.len() > NOTICE_TOKEN_CEILING || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
		return Err(refused());
	}
	let kind = match device.kind.as_deref() {
		None => None,
		Some("run") => Some(notice_repo::Kind::Run),
		Some("reply") => Some(notice_repo::Kind::Reply),
		Some(_) => return Err(FileHostError::unprocessable_entity([("kind", "must be run or reply")])),
	};
	Ok((token, kind))
}

/// `PUT /jobs/notice`: tell this phone when a morning run's record arrives,
/// or, with `kind: "reply"`, when the mail pass takes in a reply that waits
/// on the owner (`jobs_notice`). Asking again changes nothing.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 for a token that
/// is not one, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "jobs_notice_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_notice(subject: SubjectId, State(db): State<SqlitePool>, body: Bytes) -> Result<Json<NoticeChanged>, FileHostError> {
	let (token, kind) = notice_token(&body)?;
	let kind = kind.unwrap_or(notice_repo::Kind::Run);
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let change = match notice_repo::register(&mut tx, subject.as_str(), &token, kind, &now()).await? {
		notice_repo::Change::Added => "added",
		notice_repo::Change::Unchanged => "unchanged",
		// `SubjectId` found the account, so this is not reachable; if it
		// were, nothing was written.
		notice_repo::Change::NoAccount => return Err(FileHostError::OperationError("the account is gone".to_owned())),
	};
	tx.commit().await?;
	Ok(Json(NoticeChanged { change }))
}

/// `DELETE /jobs/notice`: stop telling this phone of the kind it names, or,
/// naming none, of anything.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 for a token that
/// is not one, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "jobs_notice_delete", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn delete_notice(subject: SubjectId, State(db): State<SqlitePool>, body: Bytes) -> Result<Json<NoticeChanged>, FileHostError> {
	let (token, kind) = notice_token(&body)?;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let removed = match kind {
		Some(kind) => notice_repo::stop(&mut tx, subject.as_str(), &token, kind).await?,
		None => notice_repo::forget(&mut tx, subject.as_str(), &token).await?,
	};
	tx.commit().await?;
	Ok(Json(NoticeChanged {
		change: if removed { "removed" } else { "unchanged" },
	}))
}

/// The most a filed file may hold: the Jobs record's own body ceiling.
pub(crate) const FILE_CEILING: usize = jobs_repo::EVENT_BODY_CEILING;

/// `PUT /jobs/files/:name`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FileFiled {
	/// `added` or `unchanged`.
	pub change: &'static str,
}

/// The mailbox folder a file's name puts it in, and the schema it must
/// carry: `decisions-YYYY-MM-DD(-n).json` or `scouts-YYYYMMDDTHHMMSS.json`,
/// the mailbox's own patterns (paulgsc/some-ui `apps/mailbox`).
fn folder_of(name: &str) -> Option<(&'static str, &'static str)> {
	// The patterns are ASCII, and the byte offsets below assume it.
	if !name.is_ascii() {
		return None;
	}
	let digits = |text: &str, count: usize| text.len() == count && text.bytes().all(|byte| byte.is_ascii_digit());
	if let Some(rest) = name.strip_prefix("decisions-").and_then(|rest| rest.strip_suffix(".json")) {
		let (day, nth) = rest.split_at(rest.len().min(10));
		let nth_ok = nth.is_empty()
			|| nth
				.strip_prefix('-')
				.is_some_and(|n| !n.is_empty() && n.len() <= 6 && n.bytes().all(|byte| byte.is_ascii_digit()));
		return (is_day(day) && nth_ok).then_some(("decisions", "some-ui.job-decisions/1"));
	}
	let stamp = name.strip_prefix("scouts-")?.strip_suffix(".json")?;
	let (date, time) = stamp.split_once('T')?;
	(digits(date, 8) && digits(time, 6)).then_some(("scout", "some-ui.job-scouts/1"))
}

/// Reads a body that holds each object's members once. A duplicate member is
/// refused rather than read the way `serde_json::Value` does (the last one
/// wins): the bytes stored and handed on are the body as sent, so what is
/// checked (the `schema`) has to be every member those bytes hold.
struct UniqueMembers;

impl<'de> Deserialize<'de> for UniqueMembers {
	fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		deserializer.deserialize_any(Self)
	}
}

impl<'de> serde::de::Visitor<'de> for UniqueMembers {
	type Value = Self;

	fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("JSON with no duplicate member")
	}

	fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
		let mut seen = std::collections::HashSet::new();
		while let Some(key) = map.next_key::<String>()? {
			if !seen.insert(key) {
				return Err(serde::de::Error::custom("a duplicate member"));
			}
			map.next_value::<Self>()?;
		}
		Ok(Self)
	}

	fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self, A::Error> {
		while seq.next_element::<Self>()?.is_some() {}
		Ok(Self)
	}

	fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
		Ok(Self)
	}

	fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
		Ok(Self)
	}

	fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
		Ok(Self)
	}

	fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
		Ok(Self)
	}

	fn visit_str<E>(self, _: &str) -> Result<Self, E> {
		Ok(Self)
	}

	fn visit_unit<E>(self) -> Result<Self, E> {
		Ok(Self)
	}
}

/// `PUT /jobs/files/:name`, the body being the file itself.
///
/// A decisions or scouts file, filed as sent for the mailbox poller to hand
/// on; a voice note it names by id is text, and its transcript goes the same
/// way. `BEGIN IMMEDIATE`, so the read that decides and the write see one
/// snapshot.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 naming what is
/// wrong (`name`, `body` or `schema`), 409 for other bytes under a
/// filed name, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "jobs_file_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_file(
	subject: SubjectId,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	Path(name): Path<String>,
	body: Bytes,
) -> Result<Json<FileFiled>, FileHostError> {
	let Some((folder, schema)) = folder_of(&name) else {
		return Err(FileHostError::unprocessable_entity([("name", "not a decisions or scouts file name")]));
	};
	if body.len() > FILE_CEILING {
		return Err(FileHostError::unprocessable_entity([("body", "over 256 KiB")]));
	}
	let Ok(file) = serde_json::from_slice::<Value>(&body) else {
		return Err(FileHostError::unprocessable_entity([("body", "not JSON")]));
	};
	if serde_json::from_slice::<UniqueMembers>(&body).is_err() {
		return Err(FileHostError::unprocessable_entity([("body", "an object holds a member twice")]));
	}
	if file.get("schema").and_then(Value::as_str) != Some(schema) {
		return Err(FileHostError::unprocessable_entity([("schema", "not the schema this file's name calls for")]));
	}
	let sha256 = hex::encode(Sha256::digest(&body));
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let change = mailbox_repo::file_outgoing(&mut tx, subject.as_str(), folder, &name, &sha256, &body, &now())
		.await
		.map_err(|err| match err {
			mailbox_repo::MailboxError::Rewritten => FileHostError::Conflict("this name already holds a different file: what home hands the mailbox is never replaced"),
			mailbox_repo::MailboxError::Storage(err) => FileHostError::Sqlite(err),
		})?;
	let change = match change {
		mailbox_repo::Change::Added => "added",
		mailbox_repo::Change::Unchanged => "unchanged",
		// `SubjectId` holds the deletion lock and found the account, so this
		// is not reachable; if it were, nothing was written.
		mailbox_repo::Change::NoAccount => return Err(FileHostError::OperationError("the account is gone".to_owned())),
	};
	tx.commit().await?;
	if change == "added" {
		outbox.filed();
	}
	Ok(Json(FileFiled { change }))
}

#[cfg(test)]
mod tests {
	//! Through the real router, with a real phone session (a bearer token, as
	//! a paired phone sends) and a browser's.

	use crate::auth::{
		cookie::{Carrier, SessionToken},
		now, AuthContext,
	};
	use crate::routes::table::Module;
	use axum::{
		body::Body,
		extract::FromRef,
		http::{
			header::{AUTHORIZATION, COOKIE},
			Method, Request, StatusCode,
		},
		Router,
	};
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use tower::ServiceExt;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const B: &str = "subject-b";

	#[derive(Clone)]
	struct TestState {
		pool: SqlitePool,
		auth: AuthContext,
		wake: std::sync::Arc<crate::mailbox::bell::Wake>,
	}

	impl FromRef<TestState> for SqlitePool {
		fn from_ref(state: &TestState) -> Self {
			state.pool.clone()
		}
	}

	impl FromRef<TestState> for crate::mailbox::Outbox {
		fn from_ref(state: &TestState) -> Self {
			Self::waking(std::sync::Arc::clone(&state.wake))
		}
	}

	impl FromRef<TestState> for AuthContext {
		fn from_ref(state: &TestState) -> Self {
			state.auth.clone()
		}
	}

	fn module() -> Module<TestState> {
		crate::routes::jobs::jobs()
	}

	async fn state() -> TestState {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			pool,
			wake: std::sync::Arc::default(),
		}
	}

	/// An account for `subject` and a live session on it, carried as `carrier`
	/// carries it: the header a request sends it in.
	async fn session(state: &TestState, subject: &str, carrier: Carrier) -> (axum::http::HeaderName, String) {
		sqlx::query("INSERT OR IGNORE INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(subject)
			.bind(subject.as_bytes())
			.execute(&state.pool)
			.await
			.unwrap();
		let token = SessionToken::mint();
		let now = now();
		assert!(state.auth.repository().create_session(&token.hash(carrier), subject, now + 3_600, now).await.unwrap());
		match carrier {
			Carrier::Bearer => (AUTHORIZATION, String::from("Bearer ") + &token.encoded()),
			Carrier::Cookie => (COOKIE, token.set_cookie(3_600).to_str().unwrap().split(';').next().unwrap().to_owned()),
		}
	}

	fn app(state: TestState) -> Router {
		module().into_table_router().with_state(state)
	}

	async fn call(app: &Router, method: Method, path: &str, auth: Option<&(axum::http::HeaderName, String)>, body: &Value) -> (StatusCode, Value) {
		let mut request = Request::builder().method(method).uri(path);
		if let Some((name, value)) = auth {
			request = request.header(name, value);
		}
		let text = if body.is_null() { String::new() } else { body.to_string() };
		let response = app.clone().oneshot(request.body(Body::from(text)).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	fn passed(id: &str) -> Value {
		json!({
			"id": id, "at": "2026-10-18T22:10:00.000Z", "type": "passed",
			"day": "2026-10-18", "pickId": "avm-0b77", "fingerprint": "avmet applications|software engineer|remote",
			"reasons": ["seniority"], "note": "Clearance for most contracts", "voice": ["0b6f0f8e-1f2a-4c55-9d7e-3a1b2c3d4e5f"]
		})
	}

	#[tokio::test]
	async fn every_route_needs_a_session_and_writes_need_a_trusted_origin() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let routes: Vec<(Method, String)> = module()
			.descriptors()
			.map(|route| {
				(
					Method::from_bytes(route.method.as_bytes()).unwrap(),
					route.path.replace(":id", "e1").replace(":name", "decisions-2026-10-23.json"),
				)
			})
			.collect();
		assert_eq!(routes.len(), 8, "{routes:?}");
		for (method, path) in routes {
			assert_eq!(call(&app, method.clone(), &path, None, &json!({})).await.0, StatusCode::UNAUTHORIZED, "{method} {path}");
		}
		let request = Request::builder()
			.method(Method::PUT)
			.uri("/jobs/events/e1")
			.header(&phone.0, &phone.1)
			.header("origin", "https://evil.app.test")
			.header("sec-fetch-site", "cross-site")
			.body(Body::from(passed("e1").to_string()))
			.unwrap();
		assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
	}

	/// The phone's whole round: an empty record, an event added, the same
	/// event unchanged, and the record read back. A browser session on the
	/// same account reads the same record.
	#[tokio::test]
	async fn a_paired_phone_keeps_its_record_and_reads_it_back() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let app = app(state);

		assert_eq!(
			call(&app, Method::GET, "/jobs", Some(&phone), &Value::Null).await,
			(StatusCode::OK, json!({ "events": [], "unread": [] }))
		);
		assert_eq!(
			call(&app, Method::PUT, "/jobs/events/e1", Some(&phone), &passed("e1")).await,
			(StatusCode::OK, json!({ "change": "added", "event": passed("e1") }))
		);
		assert_eq!(call(&app, Method::PUT, "/jobs/events/e1", Some(&phone), &passed("e1")).await.1["change"], "unchanged");
		let record = json!({ "events": [passed("e1")], "unread": [] });
		assert_eq!(call(&app, Method::GET, "/jobs", Some(&phone), &Value::Null).await, (StatusCode::OK, record.clone()));
		assert_eq!(call(&app, Method::GET, "/jobs", Some(&browser), &Value::Null).await, (StatusCode::OK, record));
	}

	/// paulgsc/some-ui#3789: the phone may not say where an event came from,
	/// and `GET /jobs?source=mail` reads only the outcomes home recorded from
	/// the owner's mail, in the record's shape; any other query is a 400.
	#[tokio::test]
	async fn the_phone_reads_what_home_recorded_from_mail_and_cannot_write_it() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let db = state.pool.clone();
		let app = app(state);
		let mail = json!({
			"id": "mail-1", "at": "2026-12-08T14:00:00Z", "type": "outcome", "fingerprint": "a|b|c",
			"event": "screen", "on": "2026-12-08", "note": "", "source": "mail"
		});
		let (status, answer) = call(&app, Method::PUT, "/jobs/events/mail-1", Some(&phone), &mail).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
		assert!(answer["error"]["details"].get("source").is_some(), "{answer}");

		let mut conn = db.acquire().await.unwrap();
		jobs_repo::put_event(&mut conn, jobs_repo::Writer::Mail, A, "mail-1", mail.to_string().as_bytes(), "2026-12-08T15:00:00.000Z")
			.await
			.unwrap();
		drop(conn);
		assert_eq!(call(&app, Method::PUT, "/jobs/events/e1", Some(&phone), &passed("e1")).await.0, StatusCode::OK);
		assert_eq!(
			call(&app, Method::GET, "/jobs?source=mail", Some(&phone), &Value::Null).await,
			(StatusCode::OK, json!({ "events": [mail], "unread": [] }))
		);
		assert_eq!(call(&app, Method::GET, "/jobs", Some(&phone), &Value::Null).await.1["events"].as_array().unwrap().len(), 2);
		assert_eq!(call(&app, Method::GET, "/jobs?source=phone", Some(&phone), &Value::Null).await.0, StatusCode::BAD_REQUEST);
		assert_eq!(call(&app, Method::GET, "/jobs?after=1", Some(&phone), &Value::Null).await.0, StatusCode::BAD_REQUEST);
	}

	/// After a rollback, the record answers with what this build reads and
	/// names the rest, and a write under a named id is a 409, never a 500 the
	/// phone would send again for good, alone or in a batch with others.
	#[tokio::test]
	async fn an_event_this_build_cannot_read_is_named_and_stops_no_write() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		sqlx::query("INSERT INTO jobs_event (subject_id, event_id, at, body, written_at) VALUES (?1, 'n1', '2026-12-01T10:00:00.000Z', ?2, 'then')")
			.bind(A)
			.bind(r#"{"id":"n1","at":"2026-12-01T10:00:00.000Z","type":"of-a-new-kind","source":"mail"}"#)
			.execute(&state.pool)
			.await
			.unwrap();
		let app = app(state);
		assert_eq!(call(&app, Method::PUT, "/jobs/events/e1", Some(&phone), &passed("e1")).await.0, StatusCode::OK);
		assert_eq!(
			call(&app, Method::GET, "/jobs", Some(&phone), &Value::Null).await,
			(StatusCode::OK, json!({ "events": [passed("e1")], "unread": ["n1"] }))
		);
		assert_eq!(
			call(&app, Method::GET, "/jobs?source=mail", Some(&phone), &Value::Null).await.1,
			json!({ "events": [], "unread": ["n1"] })
		);
		assert_eq!(call(&app, Method::PUT, "/jobs/events/n1", Some(&phone), &passed("n1")).await.0, StatusCode::CONFLICT);
	}

	/// A record that can't be read at all is an error, never an empty one the
	/// phone would take as home's.
	#[tokio::test]
	async fn a_storage_failure_is_no_empty_record() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		sqlx::query("ALTER TABLE jobs_event RENAME TO gone").execute(&state.pool).await.unwrap();
		let app = app(state);
		for path in ["/jobs", "/jobs?source=mail"] {
			assert_eq!(
				call(&app, Method::GET, path, Some(&phone), &Value::Null).await.0,
				StatusCode::INTERNAL_SERVER_ERROR,
				"{path}"
			);
		}
	}

	/// A write that breaks a rule is a 422 naming each field, a different
	/// event under a held id is a 409, and one subject's record is never
	/// another's.
	#[tokio::test]
	async fn refusals_name_their_fields_and_records_stay_apart() {
		let state = state().await;
		let a = session(&state, A, Carrier::Bearer).await;
		let b = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(call(&app, Method::PUT, "/jobs/events/e1", Some(&a), &passed("e1")).await.0, StatusCode::OK);

		let named = |answer: (StatusCode, Value)| {
			assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.1);
			let mut fields: Vec<String> = answer.1["error"]["details"].as_object().unwrap().keys().cloned().collect();
			fields.sort();
			fields
		};
		let mut wrong = passed("e2");
		wrong["day"] = json!("tomorrow");
		wrong["note"] = json!("x".repeat(2_001));
		assert_eq!(named(call(&app, Method::PUT, "/jobs/events/e2", Some(&a), &wrong).await), ["day", "note"]);
		assert_eq!(named(call(&app, Method::PUT, "/jobs/events/other", Some(&a), &passed("e3")).await), ["id"]);
		assert_eq!(named(call(&app, Method::PUT, "/jobs/events/e4", Some(&a), &json!("event")).await), ["body"]);

		let mut rewritten = passed("e1");
		rewritten["reasons"] = json!(["pay"]);
		let (status, answer) = call(&app, Method::PUT, "/jobs/events/e1", Some(&a), &rewritten).await;
		assert_eq!(status, StatusCode::CONFLICT, "{answer}");
		assert_eq!(answer["error"]["code"], "conflict");

		assert_eq!(
			call(&app, Method::GET, "/jobs", Some(&b), &Value::Null).await.1,
			json!({ "events": [], "unread": [] }),
			"B reads none of A's"
		);
		assert_eq!(
			call(&app, Method::GET, "/jobs", Some(&a), &Value::Null).await.1,
			json!({ "events": [passed("e1")], "unread": [] }),
			"nothing refused was written"
		);
	}

	/// A scout carrying the place and posted day its page shows (paulgsc/some-ui#2058)
	/// is taken and read back as sent; a bad one is refused by field, never
	/// repeating what it held.
	#[tokio::test]
	async fn a_scout_keeps_its_place_and_posted_day() {
		let state = state().await;
		let a = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let scout = |id: &str, location: &str, posted_on: Value| {
			json!({ "id": id, "at": "2026-10-18T22:10:00.000Z", "type": "scout", "voice": [], "scout": {
				"id": "sc-a1b2c3d4", "url": "https://www.indeed.com/viewjob?jk=0123", "title": "SDET",
				"why": "", "postingText": null, "track": "software", "family": null,
				"location": location, "postedOn": posted_on
			} })
		};
		let undated = scout("e1", "Remote", Value::Null);
		assert_eq!(call(&app, Method::PUT, "/jobs/events/e1", Some(&a), &undated).await.0, StatusCode::OK);

		let place = "Lisbon".repeat(40);
		let (status, answer) = call(&app, Method::PUT, "/jobs/events/e2", Some(&a), &scout("e2", &place, json!("2026-02-30"))).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
		let mut fields: Vec<&String> = answer["error"]["details"].as_object().unwrap().keys().collect();
		fields.sort();
		assert_eq!(fields, ["scout.location", "scout.postedOn"]);
		let said = answer.to_string();
		assert!(!said.contains("Lisbon") && !said.contains("2026-02-30"), "{said}");

		assert_eq!(
			call(&app, Method::GET, "/jobs", Some(&a), &Value::Null).await.1,
			json!({ "events": [undated], "unread": [] }),
			"kept as sent, null and all; nothing refused was written"
		);
	}

	/// A digest home read from the mailbox for `subject`, as the poller keeps
	/// one (`mailbox_repo::keep_item`).
	async fn hold(state: &TestState, subject: &str, day: &str) -> Value {
		let digest = json!({ "schema": "some-ui.job-digest/1", "day": day, "picks": [{ "id": String::from("p-") + day }] });
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'brief', ?2, ?3, 's', 0, ?4, 'now')")
			.bind(subject)
			.bind(String::from("digest-") + day + ".json")
			.bind(day.replace('-', "").parse::<i64>().unwrap())
			.bind(digest.to_string().into_bytes())
			.execute(&state.pool)
			.await
			.unwrap();
		json!({ "day": day, "digest": digest })
	}

	fn days(answer: &Value) -> Vec<&str> {
		answer["digests"].as_array().unwrap().iter().map(|held| held["day"].as_str().unwrap()).collect()
	}

	#[tokio::test]
	async fn digests_needs_a_session() {
		let state = state().await;
		hold(&state, A, "2026-10-22").await;
		let app = app(state);
		assert_eq!(call(&app, Method::GET, "/jobs/digests", None, &Value::Null).await.0, StatusCode::UNAUTHORIZED);
	}

	#[tokio::test]
	async fn digests_answers_nothing_when_none_are_held() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(
			call(&app, Method::GET, "/jobs/digests", Some(&phone), &Value::Null).await,
			(StatusCode::OK, json!({ "digests": [] }))
		);
	}

	/// The phone asks after the newest day it holds, and takes each digest
	/// verbatim: the body is the file the mailbox held, not a re-encoding.
	#[tokio::test]
	async fn digests_after_a_day_answers_only_later_days_oldest_first() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let mut held = Vec::new();
		for day in ["2026-10-23", "2026-10-21", "2026-10-22"] {
			held.push(hold(&state, A, day).await);
		}
		let app = app(state);
		let (status, answer) = call(&app, Method::GET, "/jobs/digests?after=2026-10-21", Some(&phone), &Value::Null).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(answer, json!({ "digests": [held[2], held[0]] }));
		let newest = call(&app, Method::GET, "/jobs/digests?after=2026-10-23", Some(&phone), &Value::Null).await;
		assert_eq!(newest, (StatusCode::OK, json!({ "digests": [] })));
	}

	#[tokio::test]
	async fn digests_answers_at_most_seven() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		for day in 10..=19 {
			hold(&state, A, &(String::from("2026-10-") + &day.to_string())).await;
		}
		let app = app(state);
		let (_, after) = call(&app, Method::GET, "/jobs/digests?after=2026-10-09", Some(&phone), &Value::Null).await;
		assert_eq!(
			days(&after),
			["2026-10-10", "2026-10-11", "2026-10-12", "2026-10-13", "2026-10-14", "2026-10-15", "2026-10-16"],
			"the oldest seven after the day"
		);
		let (_, newest) = call(&app, Method::GET, "/jobs/digests", Some(&phone), &Value::Null).await;
		assert_eq!(
			days(&newest),
			["2026-10-13", "2026-10-14", "2026-10-15", "2026-10-16", "2026-10-17", "2026-10-18", "2026-10-19"],
			"with no day, the newest seven"
		);
	}

	#[tokio::test]
	async fn digests_answers_only_the_callers_own() {
		let state = state().await;
		let a = session(&state, A, Carrier::Bearer).await;
		let b = session(&state, B, Carrier::Bearer).await;
		hold(&state, A, "2026-10-22").await;
		let app = app(state);
		assert_eq!(days(&call(&app, Method::GET, "/jobs/digests", Some(&a), &Value::Null).await.1), ["2026-10-22"]);
		assert_eq!(
			call(&app, Method::GET, "/jobs/digests", Some(&b), &Value::Null).await.1,
			json!({ "digests": [] }),
			"B reads none of A's"
		);
	}

	#[tokio::test]
	async fn digests_refuses_a_malformed_after() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		for after in ["", "2026-10-2", "2026-13-01", "2026-02-30", "20261022", "2026-10-22T00:00", "tomorrow"] {
			let (status, answer) = call(&app, Method::GET, &(String::from("/jobs/digests?after=") + after), Some(&phone), &Value::Null).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{after}: {answer}");
			assert!(answer["error"]["details"]["after"].is_array(), "{answer}");
		}
	}

	/// A brief or prep plan home read from the mailbox's `brief` folder for
	/// `subject`, as the poller keeps one.
	async fn hold_brief(state: &TestState, subject: &str, name: &str, seq: i64) -> Value {
		let body = json!({ "schema": "some-ui.job-brief/1", "name": name });
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'brief', ?2, ?3, 's', 0, ?4, 'now')")
			.bind(subject)
			.bind(name)
			.bind(seq)
			.bind(body.to_string().into_bytes())
			.execute(&state.pool)
			.await
			.unwrap();
		json!({ "name": name, "body": body })
	}

	/// paulgsc/some-ui#3789 (JOBMAIL-BRIEF): the phone reads the briefs and
	/// prep plans home holds, verbatim, in the order they arrived after the
	/// last it holds, a page at a time; only its own, never a digest, and
	/// `after` must name one it holds.
	#[tokio::test]
	async fn briefs_are_served_verbatim_in_arrival_order_a_page_at_a_time() {
		let state = state().await;
		let a = session(&state, A, Carrier::Bearer).await;
		let b = session(&state, B, Carrier::Bearer).await;
		hold(&state, A, "2026-12-09").await;
		let prep = hold_brief(&state, A, "job-prep-mail-1.json", 1).await;
		let brief = hold_brief(&state, A, "job-brief-mail-1.json", 2).await;
		let correction = hold_brief(&state, A, "job-brief-mail-1-r2.json", 3).await;
		for n in 0..20 {
			hold_brief(&state, A, &(String::from("job-prep-mail-") + &(900 + n).to_string() + ".json"), 10 + n).await;
		}
		hold_brief(&state, B, "job-brief-mail-b.json", 1).await;
		let app = app(state);
		assert_eq!(call(&app, Method::GET, "/jobs/briefs", None, &Value::Null).await.0, StatusCode::UNAUTHORIZED);

		let (status, first) = call(&app, Method::GET, "/jobs/briefs", Some(&a), &Value::Null).await;
		assert_eq!(status, StatusCode::OK, "{first}");
		let held = first["briefs"].as_array().unwrap();
		assert_eq!(held.len(), 20, "a page");
		assert_eq!(held[..3], [prep, brief, correction], "in the order they arrived, each as the mailbox held it");
		let last = held[19]["name"].as_str().unwrap();
		let (_, next) = call(&app, Method::GET, &(String::from("/jobs/briefs?after=") + last), Some(&a), &Value::Null).await;
		let rest: Vec<&str> = next["briefs"].as_array().unwrap().iter().map(|held| held["name"].as_str().unwrap()).collect();
		assert_eq!(rest, ["job-prep-mail-917.json", "job-prep-mail-918.json", "job-prep-mail-919.json"]);
		let (_, theirs) = call(&app, Method::GET, "/jobs/briefs", Some(&b), &Value::Null).await;
		assert_eq!(theirs["briefs"][0]["name"], "job-brief-mail-b.json", "B reads only B's");
		assert_eq!(theirs["briefs"].as_array().unwrap().len(), 1);

		for after in ["digest-2026-12-09.json", "", "mail-1", "job-brief-mail-b.json", "job-brief-mail-404.json"] {
			let (status, answer) = call(&app, Method::GET, &(String::from("/jobs/briefs?after=") + after), Some(&a), &Value::Null).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{after}: {answer}");
		}
	}

	/// A run record home read from the mailbox's `run` folder for `subject`,
	/// under `name`, as the poller keeps one.
	async fn hold_run(state: &TestState, subject: &str, name: &str, seq: i64, body: &[u8]) {
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'run', ?2, ?3, 's', 0, ?4, 'now')")
			.bind(subject)
			.bind(name)
			.bind(seq)
			.bind(body)
			.execute(&state.pool)
			.await
			.unwrap();
	}

	fn run(outcome: &str) -> Value {
		json!({ "schema": "some-ui.routine-run/1", "routine": "jobs", "outcome": outcome, "problems": [] })
	}

	fn names(answer: &Value) -> Vec<&str> {
		answer["runs"].as_array().unwrap().iter().map(|held| held["name"].as_str().unwrap()).collect()
	}

	/// Only the jobs routine's records, only the caller's, newest first, each
	/// verbatim: the reflections routine's runs share the folder.
	#[tokio::test]
	async fn runs_answer_the_callers_jobs_runs_newest_first() {
		let state = state().await;
		let a = session(&state, A, Carrier::Bearer).await;
		let b = session(&state, B, Carrier::Bearer).await;
		hold_run(&state, A, "run-jobs-20261025T145200Z.json", 1, run("done").to_string().as_bytes()).await;
		hold_run(&state, A, "run-reflections-20261025T160454Z.json", 2, b"{\"routine\":\"reflections\"}").await;
		hold_run(&state, A, "run-jobs-20261025T170000Z.json", 3, run("stopped").to_string().as_bytes()).await;
		hold(&state, A, "2026-10-25").await;
		let app = app(state);
		let (status, answer) = call(&app, Method::GET, "/jobs/runs", Some(&a), &Value::Null).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(
			answer,
			json!({ "runs": [
				{ "name": "run-jobs-20261025T170000Z.json", "run": run("stopped") },
				{ "name": "run-jobs-20261025T145200Z.json", "run": run("done") },
			] })
		);
		assert_eq!(
			call(&app, Method::GET, "/jobs/runs", Some(&b), &Value::Null).await.1,
			json!({ "runs": [] }),
			"B reads none of A's"
		);
	}

	/// paulgsc/some-ui C3221: one yes of the mail check's records, the
	/// caller's own, and nothing else of them.
	#[tokio::test]
	async fn runs_say_an_ask_was_left_in_the_inbox_and_nothing_else_of_the_mail_check() {
		let state = state().await;
		let a = session(&state, A, Carrier::Bearer).await;
		let b = session(&state, B, Carrier::Bearer).await;
		let check = |ago: i64, asks_left: bool| {
			let began = chrono::Utc::now() - chrono::Duration::minutes(ago);
			let body = json!({
				"schema": "some-ui.routine-run/1", "routine": "mail", "startedAt": began.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
				"finishedAt": began.format("%Y-%m-%dT%H:%M:%SZ").to_string(), "outcome": "done", "why": null, "found": 3, "reached": 3,
				"classes": { "waits": 0, "nothing-to-do": 2 }, "unsettled": 1, "unreadSince": null,
				"trash": { "planned": 0, "held": 0, "tried": 0, "seen": 0, "refused": 0, "unknown": 0 }, "asksLeft": asks_left
			});
			(began.format("run-mail-%Y%m%dT%H%M%SZ.json").to_string(), body.to_string())
		};
		let (name, body) = check(20, true);
		hold_run(&state, A, &name, 1, body.as_bytes()).await;
		let (next, later) = check(10, false);
		// One that couldn't look since says nothing either way.
		let began = (chrono::Utc::now() - chrono::Duration::minutes(15)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
		let stopped = json!({
			"schema": "some-ui.routine-run/1", "routine": "mail", "startedAt": began, "finishedAt": began, "outcome": "stopped",
			"why": "no-mail", "found": null, "reached": 0, "classes": { "waits": 0, "nothing-to-do": 0 }, "unsettled": 0, "unreadSince": null,
			"trash": { "planned": 0, "held": 0, "tried": 0, "seen": 0, "refused": 0, "unknown": 0 }
		});
		let name = String::from("run-mail-") + &began.replace(['-', ':'], "") + ".json";
		hold_run(&state, A, &name, 3, stopped.to_string().as_bytes()).await;
		let pool = state.pool.clone();
		let app = app(state);
		assert_eq!(
			call(&app, Method::GET, "/jobs/runs", Some(&a), &Value::Null).await.1,
			json!({ "runs": [], "asksLeft": true })
		);
		assert_eq!(
			call(&app, Method::GET, "/jobs/runs", Some(&b), &Value::Null).await.1,
			json!({ "runs": [] }),
			"A's is not B's"
		);
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'run', ?2, 2, 's', 0, ?3, 'now')")
			.bind(A)
			.bind(next)
			.bind(later.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		assert_eq!(call(&app, Method::GET, "/jobs/runs", Some(&a), &Value::Null).await.1, json!({ "runs": [] }));
	}

	#[tokio::test]
	async fn runs_answer_at_most_a_week_and_skip_one_that_does_not_read() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		for seq in 1..=10 {
			hold_run(
				&state,
				A,
				&(String::from("run-jobs-") + &seq.to_string() + ".json"),
				seq,
				run("done").to_string().as_bytes(),
			)
			.await;
		}
		hold_run(&state, A, "run-jobs-11.json", 11, b"not json").await;
		let app = app(state);
		let (status, answer) = call(&app, Method::GET, "/jobs/runs", Some(&phone), &Value::Null).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(
			names(&answer),
			[
				"run-jobs-10.json",
				"run-jobs-9.json",
				"run-jobs-8.json",
				"run-jobs-7.json",
				"run-jobs-6.json",
				"run-jobs-5.json"
			],
			"the newest seven, less the one that does not read"
		);
	}

	#[tokio::test]
	async fn a_phone_asks_to_be_told_once_and_can_stop() {
		let state = state().await;
		let a = session(&state, A, Carrier::Bearer).await;
		let b = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		let token = json!({ "token": "dK3x:APA91bH-phone_token.1" });
		assert_eq!(
			call(&app, Method::PUT, "/jobs/notice", Some(&a), &token).await,
			(StatusCode::OK, json!({ "change": "added" }))
		);
		assert_eq!(
			call(&app, Method::PUT, "/jobs/notice", Some(&a), &token).await,
			(StatusCode::OK, json!({ "change": "unchanged" }))
		);
		assert_eq!(
			call(&app, Method::DELETE, "/jobs/notice", Some(&b), &token).await,
			(StatusCode::OK, json!({ "change": "unchanged" })),
			"B cannot stop A's phone"
		);
		assert_eq!(
			call(&app, Method::DELETE, "/jobs/notice", Some(&a), &token).await,
			(StatusCode::OK, json!({ "change": "removed" }))
		);
		assert_eq!(
			call(&app, Method::DELETE, "/jobs/notice", Some(&a), &token).await,
			(StatusCode::OK, json!({ "change": "unchanged" }))
		);
	}

	/// A phone asks for each kind on its own: `reply` beside `run` (a `PUT`
	/// naming none), each stopped alone, and a `DELETE` naming no kind stops
	/// both.
	#[tokio::test]
	async fn a_phone_asks_for_replies_beside_runs_and_stops_each_alone() {
		let state = state().await;
		let a = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let token = "dK3x:APA91bH-phone_token.1";
		let run = json!({ "token": token, "kind": "run" });
		let reply = json!({ "token": token, "kind": "reply" });
		let phone = json!({ "token": token });
		for (method, body, change) in [
			(Method::PUT, &phone, "added"),
			(Method::PUT, &run, "unchanged"),
			(Method::PUT, &reply, "added"),
			(Method::PUT, &reply, "unchanged"),
			(Method::DELETE, &reply, "removed"),
			(Method::DELETE, &reply, "unchanged"),
			(Method::PUT, &reply, "added"),
			(Method::DELETE, &run, "removed"),
			(Method::DELETE, &run, "unchanged"),
			// Runs stopped, replies still asked for: the phone stays.
			(Method::PUT, &reply, "unchanged"),
			(Method::DELETE, &phone, "removed"),
			(Method::DELETE, &reply, "unchanged"),
		] {
			assert_eq!(
				call(&app, method.clone(), "/jobs/notice", Some(&a), body).await,
				(StatusCode::OK, json!({ "change": change })),
				"{method} {body}"
			);
		}
		let (status, answer) = call(&app, Method::PUT, "/jobs/notice", Some(&a), &json!({ "token": token, "kind": "digest" })).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(answer["error"]["details"]["kind"].is_array(), "{answer}");
	}

	#[tokio::test]
	async fn notice_refuses_what_is_not_a_token() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let long = "x".repeat(super::NOTICE_TOKEN_CEILING + 1);
		for token in ["", "has a space", "line\nbreak", long.as_str()] {
			for method in [Method::PUT, Method::DELETE] {
				let (status, answer) = call(&app, method.clone(), "/jobs/notice", Some(&phone), &json!({ "token": token })).await;
				assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{method} {token:?}: {answer}");
				assert!(answer["error"]["details"]["token"].is_array(), "{answer}");
			}
		}
		let (status, _) = call(&app, Method::PUT, "/jobs/notice", Some(&phone), &json!({ "token": "t", "topics": [] })).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "an unknown field is refused");
	}

	fn decisions(day: &str, voice: &[&str]) -> Value {
		json!({
			"schema": "some-ui.job-decisions/1", "day": day, "digestDay": day, "sharedAt": "2026-10-23T22:00:00.000Z",
			"picks": [{
				"day": day, "pickId": "blu-7f2a", "fingerprint": "bluesight|data analyst|remote", "id": "e1",
				"decision": "taken", "reasons": [], "note": "", "voice": [],
				"debrief": { "id": "e2", "minutes": 20, "friction": 2, "frictionChips": [], "what": "", "voice": voice, "result": "submitted" },
				"fit": []
			}],
			"disagreements": [], "outcomes": []
		})
	}

	async fn filed(state: &TestState) -> Vec<(String, String)> {
		sqlx::query_as("SELECT folder, name FROM mailbox_outgoing ORDER BY rowid")
			.fetch_all(&state.pool)
			.await
			.unwrap()
	}

	#[tokio::test]
	async fn files_take_a_file_once_and_never_replace_it() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state.clone());
		let path = "/jobs/files/decisions-2026-10-23.json";
		assert_eq!(
			call(&app, Method::PUT, path, Some(&phone), &decisions("2026-10-23", &[])).await,
			(StatusCode::OK, json!({ "change": "added" }))
		);
		// A file filed wakes the mailbox's pass at once (MBP2); the same file
		// again files nothing, so wakes nothing.
		assert_eq!(state.wake.take(), Some(crate::mailbox::bell::Cause::Local));
		assert_eq!(
			call(&app, Method::PUT, path, Some(&phone), &decisions("2026-10-23", &[])).await.1,
			json!({ "change": "unchanged" })
		);
		assert_eq!(state.wake.take(), None);
		let (status, answer) = call(&app, Method::PUT, path, Some(&phone), &decisions("2026-10-22", &[])).await;
		assert_eq!((status, &answer["error"]["code"]), (StatusCode::CONFLICT, &json!("conflict")), "{answer}");
		let scouts = json!({ "schema": "some-ui.job-scouts/1", "sharedAt": "2026-10-23T22:00:00.000Z", "scouts": [{ "voice": [] }] });
		assert_eq!(
			call(&app, Method::PUT, "/jobs/files/scouts-20261023T101500.json", Some(&phone), &scouts).await.0,
			StatusCode::OK
		);
		assert_eq!(
			filed(&state).await,
			[
				(String::from("decisions"), String::from("decisions-2026-10-23.json")),
				(String::from("scout"), String::from("scouts-20261023T101500.json")),
			]
		);
	}

	/// A voice note is named by id, and home holds its transcript for the
	/// routine (invariant 19), so a file naming one is filed as any other,
	/// its bytes as sent, for the pass to put in the mailbox's `decisions`
	/// folder (`mailbox::pass`'s `a_filed_file_is_handed_over_as_filed`).
	#[tokio::test]
	async fn files_take_a_file_that_names_a_voice_note() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state.clone());
		let file = decisions("2026-10-23", &["0b6f0f8e-1f2a-4c55-9d7e-3a1b2c3d4e5f"]);
		assert_eq!(
			call(&app, Method::PUT, "/jobs/files/decisions-2026-10-23.json", Some(&phone), &file).await,
			(StatusCode::OK, json!({ "change": "added" }))
		);
		assert_eq!(filed(&state).await, [(String::from("decisions"), String::from("decisions-2026-10-23.json"))]);
		let body: Vec<u8> = sqlx::query_scalar("SELECT body FROM mailbox_outgoing").fetch_one(&state.pool).await.unwrap();
		assert_eq!(body, file.to_string().into_bytes(), "filed as sent, the note's id with it");
	}

	#[tokio::test]
	async fn files_refuse_a_wrong_name_schema_or_body() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state.clone());
		let file = decisions("2026-10-23", &[]);
		for (path, body, field) in [
			("/jobs/files/digest-2026-10-23.json", file.clone(), "name"),
			("/jobs/files/decisions-2026-13-01.json", file.clone(), "name"),
			("/jobs/files/decisions-2026-10-23-x.json", file.clone(), "name"),
			("/jobs/files/scouts-20261023.json", file.clone(), "name"),
			("/jobs/files/decisions-2026-10-2%C3%A9.json", file.clone(), "name"),
			("/jobs/files/scouts-20261023T101500.json", file.clone(), "schema"),
			("/jobs/files/decisions-2026-10-23.json", json!("text"), "schema"),
			("/jobs/files/decisions-2026-10-23-2.json", json!({ "padding": "x".repeat(super::FILE_CEILING) }), "body"),
		] {
			let (status, answer) = call(&app, Method::PUT, path, Some(&phone), &body).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {answer}");
			assert!(answer["error"]["details"][field].is_array(), "{path}: {answer}");
		}
		assert!(filed(&state).await.is_empty());
	}

	/// `Value` keeps the last of two members with one name, so a schema named
	/// by the first would pass a check of the parsed file and still be in
	/// the bytes stored and handed on. A duplicate member is refused.
	#[tokio::test]
	async fn files_refuse_a_member_named_twice() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state.clone());
		let body = r#"{"schema":"some-ui.job-scouts/1","schema":"some-ui.job-decisions/1","picks":[]}"#;
		let request = Request::builder()
			.method(Method::PUT)
			.uri("/jobs/files/decisions-2026-10-23.json")
			.header(&phone.0, &phone.1)
			.body(Body::from(body))
			.unwrap();
		let response = app.clone().oneshot(request).await.unwrap();
		assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
		assert!(filed(&state).await.is_empty());
	}
}
