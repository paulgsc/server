//! Handlers for a week's record and the card-era log (RR14).
//!
//! These are `routes::rust_rounds`' validate-and-answer half
//! (paulgsc/some-ui#2689). What a week sent, a paste and a session must be, and the store's
//! rules (a draft until the deadline and final at it (RR22), append-only, a session grows by
//! revisions), are
//! `rust_round_repo`'s `sent` and `log`.
//!
//! **A week's record is read, never stored whole.** It is the week (the
//! routine's, in the mailbox), what the owner sent of it (the draft before
//! the deadline, the final after it), the takes of the week's opening it
//! plays (paulgsc/some-ui#3269, C736: for each question, the newest kept
//! take of its answer from that week or an earlier one), the errors pasted
//! in it, the friction, focus and reflections said in it (RR33, RR34,
//! RR40, from the voice notes), each
//! ticket's hand-offs as the send kept them (RR35: when it was handed off to
//! work it through with a model, and when and with which it came back; no
//! words), and how often each ticket was opened, read from the phone's
//! engagement events in `app_event` (CK2, ENG4) rather than a counter of
//! its own. A ticket no take answered by the deadline is a silence, and the
//! record says so whether or not the phone ever sent anything: not answering
//! is an answer.
//!
//! **Everything is the caller's.** Every handler takes a [`Paired`] phone
//! and reads and writes only under its subject: another subject's week is
//! a `404`, and its Send, pastes and sessions are not there (docs/identity.md
//! invariant 28). The [`Paired`] extractor holds off account deletion while
//! a handler runs (invariant 9). Nothing of a body reaches a log line: the
//! spans skip every argument (invariant 6).

use crate::handlers::db::activities::{etag_value, if_none_match_hits, not_modified};
use crate::handlers::rust_rounds::{current_week, mailbox_failure, now, tagged};
use crate::handlers::rust_work_spans::RefusalBody;
use crate::subject::Paired;
use crate::FileHostError;
use axum::{
	body::Bytes,
	extract::{Path, Query, State},
	http::{header::ETAG, HeaderMap, StatusCode},
	response::{IntoResponse, Response},
	Json,
};
use chrono::{DateTime, SecondsFormat, Utc};
use rust_round_repo::log::{LogChange, SessionEntry, SESSION_REWRITTEN};
use rust_round_repo::sent::{Answer, HandOff, Paste, Sent, StoredPaste, PASTED_TWICE, SENT_OVER_ANOTHER, SENT_TWICE};
use rust_round_repo::sent::{DraftChange, DraftError, Over};
use rust_round_repo::week::Week;
use rust_round_repo::{instant_order, Change, RoundError};
use serde::{Deserialize, Serialize};
use sqlx::{Connection, SqliteConnection, SqlitePool};
use std::cmp::Ordering;
use tracing::instrument;

/// The pipeline and affordance the phone's ticket opens are engagement
/// events of (paulgsc/some-ui `packages/engagement`, the `rust-rounds`
/// pipeline): one `left` at the ticket's place, `ticket-<n>` by the week's
/// order, each time a ticket's card is swiped away or the screen goes.
const PIPELINE: &str = "rust-rounds";
const TICKET_AFFORDANCE: &str = "week-ticket";

/// The place a week's `n`th ticket (from 1) is left at.
fn ticket_place(n: usize) -> String {
	String::from("ticket-") + &n.to_string()
}

/// `PUT /rust-weeks/:id/sent`.
#[derive(Debug, Serialize)]
pub(crate) struct SentWritten {
	/// `added`, `replaced`, `unchanged` or `superseded`.
	pub change: &'static str,
	/// The week's draft as home keeps it after this send: this send, or for
	/// `superseded` the later one that stands.
	pub sent: Sent,
}

/// The query of a week's send, for both kinds of week: which draft it was
/// joined over (paulgsc/server#1653).
#[derive(Debug, Deserialize)]
pub(crate) struct SentQuery {
	/// The `at` of the draft the phone joined its send with, or `none` when
	/// home held none; absent from a phone that does not say.
	over: Option<String>,
}

impl SentQuery {
	/// The draft it names, if it says.
	///
	/// # Errors
	/// 422 naming `over` when it is neither `none` nor an instant.
	pub(crate) fn over(&self) -> Result<Option<Over>, FileHostError> {
		match self.over.as_deref().map(Over::named) {
			None => Ok(None),
			Some(Ok(over)) => Ok(Some(over)),
			Some(Err(_)) => Err(FileHostError::unprocessable_entity([(
				"over",
				"must be the `at` of the draft the send was joined over, or `none`",
			)])),
		}
	}
}

/// A send joined over another draft than the one home holds: the error
/// envelope every refusal carries, and the draft that stands beside it.
#[derive(Debug, Serialize)]
struct MovedRefusal<S> {
	error: RefusalBody,
	/// The draft that stands, whole, or null when home holds none.
	sent: Option<Box<S>>,
}

/// The answer to a send of either kind of week that [`DraftError`] refused:
/// a `412` with the draft that stands, a `409` or a `500`.
///
/// # Errors
/// As above, but for the `412`, which is an answer.
pub(crate) fn draft_refused<S: Serialize>(err: DraftError<S>) -> Result<Response, FileHostError> {
	match err {
		DraftError::Moved(sent) => {
			// Two phones sending one week, as they may: no fault of either.
			tracing::info!(kind = "draft_moved", "a week's send joined over another draft than the one that stands");
			let body = MovedRefusal {
				error: RefusalBody {
					code: "precondition_failed",
					message: SENT_OVER_ANOTHER,
				},
				sent,
			};
			Ok((StatusCode::PRECONDITION_FAILED, Json(body)).into_response())
		}
		DraftError::Rewritten => Err(FileHostError::Conflict(SENT_TWICE)),
		DraftError::Storage(err) => Err(FileHostError::Sqlite(err)),
	}
}

/// `PUT /rust-weeks/:id/pastes/:at`.
#[derive(Debug, Serialize)]
pub(crate) struct PasteWritten {
	/// `added` or `unchanged`.
	pub change: &'static str,
	/// The paste as home keeps it: `at`, `text` and `note`.
	pub paste: Paste,
}

/// `GET /rust-weeks/:id/record`: the week's record, silence included.
#[derive(Debug, Serialize)]
pub struct WeekRecord {
	pub week: String,
	/// When the week opened, as the week writes it.
	pub opens: String,
	/// The deadline, as the week writes it.
	pub due: String,
	/// Home's clock is past `due`: nothing sent after it counts.
	pub closed: bool,
	/// The week's send that stands: its draft before the deadline, its final
	/// after it, or null when home holds none (after the deadline, nothing
	/// was sent by it).
	pub sent: Option<SentAt>,
	/// Each ticket, in the week's order.
	pub tickets: Vec<TicketRecord>,
	/// The takes of the week's opening it plays, by question
	/// (paulgsc/some-ui#3269, C736): for each, the newest kept take of its
	/// answer any send of this week or an earlier one names under the week's
	/// opening version, so a week with no new take reuses the last, and
	/// deleting one gives way to the next older. A question with none is
	/// absent; a week with no opening has none.
	pub opening: Vec<OpeningRecord>,
	/// The tickets no take answered, in the week's order: every one when
	/// nothing was sent.
	pub unanswered: Vec<String>,
	/// The errors pasted in the week, in the order they were made.
	pub pastes: Vec<StoredPaste>,
	/// The takes said in it that answer nothing, as `friction`, `focus` and
	/// `reflections` (`voice_repo::WeekTakes`): a send naming one as an
	/// answer is refused.
	#[serde(flatten)]
	pub takes: voice_repo::WeekTakes,
}

/// `GET /rust-weeks/:id/replies`: what came of the
/// reflections said on the week's readings (RR40, paulgsc/some-ui#4156;
/// contract epoch 45).
#[derive(Debug, Serialize)]
pub(crate) struct WeekReplies {
	pub week: String,
	/// Each reflection the routine replied to or refused, in the order asked;
	/// empty when there is none.
	pub replies: Vec<drama_prompt_repo::Reply>,
}

/// When a week was sent.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SentAt {
	/// When Send was pressed on the phone.
	pub at: String,
	/// When it reached home.
	pub received_at: String,
	/// A draft, which a later send before the deadline replaces; false for
	/// the week's final.
	pub draft: bool,
}

/// One ticket of a week's record.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketRecord {
	pub ticket: String,
	/// Answered whole or by any of its points.
	pub answered: bool,
	/// The take of the whole ticket's voice-note id, when one was sent: it
	/// answers every point (a phone from before RR24 sends only these).
	pub take: Option<String>,
	/// When that take was recorded.
	pub recorded_at: Option<String>,
	/// Each point answered by a take of its own (RR24, paulgsc/some-ui#3248),
	/// in the point's order; empty when none was. The point is the one the
	/// take's `ref` names, never one inferred from what was said.
	pub points: Vec<PointRecord>,
	/// The decision at each of its forks the send carried (RR29,
	/// paulgsc/some-ui#3257; contract epoch 24), by fork; empty when the
	/// send carried none, as a phone from before it and the phone on a `/1`
	/// week send. Home doesn't refuse one for a `/1` week: it doesn't hold
	/// which format a week came in, only each ticket's points.
	pub decisions: Vec<ForkDecision>,
	/// How many times its card was opened between the week's opening and its
	/// deadline.
	pub opens: i64,
	/// Each time it was handed off to work it through with a model, with its
	/// return (RR35, paulgsc/some-ui#4057; contract epoch 43), oldest
	/// first; omitted when it never was. A hand-off is never an answer.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub hand_offs: Vec<HandOffRecord>,
}

/// One hand-off of a ticket, as the send kept it ([`TicketRecord::hand_offs`]).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandOffRecord {
	/// When it was handed off.
	pub at: String,
	/// What it came back with, and when; absent until it did.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub came_back: Option<rust_round_repo::sent::CameBack>,
}

/// `ticket`'s hand-offs among `hand_offs`, oldest first as instants
/// ([`TicketRecord::hand_offs`]); `read_sent` took only instants.
fn hand_offs_of(hand_offs: &[HandOff], ticket: &str) -> Vec<HandOffRecord> {
	let mut of_ticket: Vec<&HandOff> = hand_offs.iter().filter(|hand_off| hand_off.ticket == ticket).collect();
	of_ticket.sort_by(|a, b| instant_order(&a.at, &b.at).unwrap_or(Ordering::Equal));
	of_ticket
		.into_iter()
		.map(|hand_off| HandOffRecord {
			at: hand_off.at.clone(),
			came_back: hand_off.came_back.clone(),
		})
		.collect()
}

/// The take of one opening question's answer a week plays
/// ([`WeekRecord::opening`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpeningRecord {
	/// The question, from 1.
	pub n: u8,
	/// The take's voice-note id.
	pub take: String,
	/// When it was recorded.
	pub recorded_at: String,
	/// The week it was said in, whose send names it: this week or an
	/// earlier one.
	pub week: String,
	/// The opening's version it was read under: the week's.
	pub version: u32,
	/// How long it runs, in milliseconds, as the phone measured it; absent
	/// when it didn't say.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub ms: Option<u64>,
}

/// One fork's decision, as the send named it (`<week>:<ticket>:<n>:verdict`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkDecision {
	/// The fork, counted from 1.
	pub fork: u8,
	pub decision: rust_round_repo::sent::Decision,
}

/// One speak-to point answered by a take of its own.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PointRecord {
	/// The point, counted from 1.
	pub point: u8,
	/// The take's voice-note id.
	pub take: String,
	/// When it was recorded.
	pub recorded_at: String,
}

/// `PUT /rust-round-log/sessions/:id`.
#[derive(Debug, Serialize)]
pub(crate) struct SessionWritten {
	/// `added`, `unchanged` or `extended`.
	pub change: &'static str,
	pub id: String,
	/// The revision home now holds as the session's last.
	pub revision: i64,
}

/// `GET /rust-round-log/sessions`.
#[derive(Debug, Serialize)]
pub(crate) struct SessionList {
	pub sessions: Vec<SessionEntry>,
}

/// The week `id` under `subject`, with a window, or a `404`.
async fn held_week(conn: &mut SqliteConnection, subject: &str, id: &str) -> Result<Week, FileHostError> {
	if !rust_round_repo::week::is_week_id(id) {
		return Err(FileHostError::NotFound);
	}
	let (_, week) = current_week(conn, subject, id).await.map_err(mailbox_failure)?.ok_or(FileHostError::NotFound)?;
	Ok(week)
}

pub(crate) fn refused(err: RoundError, words: &'static str) -> FileHostError {
	match err {
		RoundError::Rewritten => FileHostError::Conflict(words),
		RoundError::Storage(err) => FileHostError::Sqlite(err),
	}
}

pub(crate) const fn change_word(change: Change) -> (StatusCode, &'static str) {
	match change {
		Change::Added => (StatusCode::CREATED, "added"),
		Change::Unchanged => (StatusCode::OK, "unchanged"),
	}
}

/// An instant as `app_event.at` is stored: UTC, to the millisecond.
fn stored_instant(at: &str) -> Option<String> {
	let at = DateTime::parse_from_rfc3339(at).ok()?;
	Some(at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// `PUT /rust-weeks/:id/sent`, the body being the phone's `WeekSent`.
///
/// The week's draft until its deadline, in a `BEGIN IMMEDIATE` transaction.
/// A send refused because the week is final makes it final first. With
/// `?over=`, it is kept only when that names the draft home holds.
///
/// # Errors
/// 401 without a session, 403 for a browser's or from an untrusted origin,
/// 404 for a week the caller's subject does not hold, 422 naming each
/// refused field (`at` after the deadline, `week` once home's clock is
/// past it, a take held as said for another ticket or point, and an opening
/// take held as said for anything but its question of this week's opening,
/// among them, and an `over` that names no draft), 412 with the draft that
/// stands when `over` names another, 409 for another body at the draft's
/// moment, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_week_sent_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_sent(
	paired: Paired,
	State(db): State<SqlitePool>,
	Path(id): Path<String>,
	Query(query): Query<SentQuery>,
	body: Bytes,
) -> Result<Response, FileHostError> {
	let over = query.over()?;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	// Read once the write lock is held: a finalization that committed while
	// this send waited for it did so after the deadline, so this `now` is too,
	// and the send is refused rather than drafted beside the final.
	let now = now();
	let week = held_week(&mut tx, paired.subject.as_str(), &id).await?;
	if rust_round_repo::sent::is_final(&mut tx, paired.subject.as_str(), &week.id).await? {
		return Err(FileHostError::unprocessable_entity(vec![(
			String::from("week"),
			"is final: its deadline has passed, and what stood then is the record",
		)]));
	}
	let sent = match rust_round_repo::sent::read_sent(&body, &week, &now) {
		Ok(sent) => sent,
		Err(problems) => {
			finalize(&mut tx, paired.subject.as_str(), &week, &now).await?;
			tx.commit().await?;
			return Err(FileHostError::unprocessable_entity(problems));
		}
	};
	// RR24: each answer's ticket and point are its take's own `ref`, and
	// each opening take's question too (paulgsc/some-ui#3269).
	let mut held = Vec::new();
	let takes = sent
		.answers
		.iter()
		.map(|answer| answer.take.as_str())
		.chain(sent.opening.iter().map(|take| take.take.as_str()));
	for take in takes {
		if let Some(of_ref) = voice_repo::ref_of(&mut tx, paired.subject.as_str(), take, voice_repo::Of::RustRound).await? {
			held.push((take, of_ref));
		}
	}
	let held: Vec<(&str, Option<&str>)> = held.iter().map(|(take, of_ref)| (*take, of_ref.as_deref())).collect();
	let elsewhere = rust_round_repo::sent::take_refs(&sent, &held);
	if !elsewhere.is_empty() {
		return Err(FileHostError::unprocessable_entity(elsewhere));
	}
	let (change, sent) = match rust_round_repo::sent::put_draft(&mut tx, paired.subject.as_str(), &sent, over, &now).await {
		Ok(kept) => kept,
		Err(err) => return draft_refused(err),
	};
	tx.commit().await?;
	let status = if change == DraftChange::Added { StatusCode::CREATED } else { StatusCode::OK };
	Ok((status, Json(SentWritten { change: change.as_str(), sent })).into_response())
}

/// Make `week` final for `subject` when home's clock is past its deadline
/// (`rust_round_repo::sent::finalize`), in the caller's transaction.
async fn finalize(conn: &mut SqliteConnection, subject: &str, week: &Week, now: &str) -> Result<(), FileHostError> {
	if let Some(window) = &week.window {
		rust_round_repo::sent::finalize(conn, subject, &week.id, &window.due, now).await?;
	}
	Ok(())
}

/// Make final every week `subject` holds a draft of whose deadline home's
/// clock has passed, in one `BEGIN IMMEDIATE` transaction: one row per week
/// not yet final, read by the draft table's key. A draft whose week home no
/// longer holds, or cannot read, is left as it is.
///
/// # Errors
/// 500 for a storage failure.
pub(crate) async fn finalize_due(db: &SqlitePool, subject: &str) -> Result<(), FileHostError> {
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let now = now();
	for id in rust_round_repo::sent::drafted_weeks(&mut tx, subject).await? {
		match held_week(&mut tx, subject, &id).await {
			Ok(week) => finalize(&mut tx, subject, &week, &now).await?,
			Err(FileHostError::NotFound) => {}
			Err(err) => return Err(err),
		}
	}
	tx.commit().await?;
	Ok(())
}

/// `PUT /rust-weeks/:id/pastes/:at`, the body being the paste as the phone
/// keeps it, less its week.
///
/// A new paste a held `try` ask names is filed, in the same transaction,
/// for the mailbox's `prompt` folder (`mailbox::pass::paste_file`), once
/// per ask: the first paste filed for an ask stands.
///
/// # Errors
/// 401 without a session, 403 for a browser's or from an untrusted origin,
/// 404 for a week the caller's subject does not hold, 422 naming each
/// refused field, 409 for another paste at the same moment, 500 for a
/// storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_week_paste_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_paste(
	paired: Paired,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	Path((id, at)): Path<(String, String)>,
	body: Bytes,
) -> Result<Response, FileHostError> {
	let now = now();
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let week = held_week(&mut tx, paired.subject.as_str(), &id).await?;
	let paste = rust_round_repo::sent::read_paste(&body, &at, &now).map_err(FileHostError::unprocessable_entity)?;
	let change = rust_round_repo::sent::put_paste(&mut tx, paired.subject.as_str(), &week.id, &paste, &now)
		.await
		.map_err(|err| refused(err, PASTED_TWICE))?;
	// The paste a held `try` ask names, filed for the mailbox's `prompt`
	// folder beside it (paulgsc/server#1584): the ask came first.
	let mut filed = false;
	if change == Change::Added {
		for ask in drama_prompt_repo::asks_naming_paste(&mut tx, paired.subject.as_str(), &week.id, &paste.at).await? {
			let (name, bytes) = crate::mailbox::pass::paste_file(&ask, &paste.text);
			let sha256 = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes));
			match mailbox_repo::file_outgoing(&mut tx, paired.subject.as_str(), mailbox_repo::PROMPT, &name, &sha256, &bytes, &now).await {
				Ok(mailbox_repo::Change::Added) => filed = true,
				// Rewritten: another paste at the same instant, written in
				// another form (`+01:00`, or below the millisecond), was
				// filed for this ask first, and it stands; this one is kept,
				// and is not the ask's. The read that found it wrote nothing.
				Ok(mailbox_repo::Change::Unchanged | mailbox_repo::Change::NoAccount) | Err(mailbox_repo::MailboxError::Rewritten) => {}
				Err(mailbox_repo::MailboxError::Storage(err)) => return Err(FileHostError::Sqlite(err)),
			}
		}
	}
	tx.commit().await?;
	if filed {
		outbox.filed();
	}
	let (status, change) = change_word(change);
	Ok((status, Json(PasteWritten { change, paste })).into_response())
}

/// `GET /rust-weeks/:id/record`: the week, what was sent of it, its pastes,
/// and each ticket's opens.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a week the caller's
/// subject does not hold or whose deadline home cannot read, 500 for a
/// storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_week_record", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_record(paired: Paired, State(db): State<SqlitePool>, Path(id): Path<String>) -> Result<Json<WeekRecord>, FileHostError> {
	let subject = paired.subject.as_str();
	let now = now();
	let mut conn = db.acquire().await?;
	let week = held_week(&mut conn, subject, &id).await?;
	if week.window.is_none() {
		tracing::error!(kind = "no_window", "a week home holds has no deadline it can read; no record");
		return Err(FileHostError::NotFound);
	}
	if is_closed(&week, &now) {
		let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
		finalize(&mut tx, subject, &week, &now).await?;
		tx.commit().await?;
	}
	let record = week_record(&mut conn, subject, week, &now).await?;
	record.map(Json).ok_or(FileHostError::NotFound)
}

/// `GET /rust-weeks/:id/replies`: each reflection the caller said on a
/// reading of the week that the routine replied to, or refused
/// (`drama_prompt_repo::replies`).
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a week the caller's
/// subject does not hold, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_week_replies", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_replies(paired: Paired, State(db): State<SqlitePool>, Path(id): Path<String>) -> Result<Json<WeekReplies>, FileHostError> {
	let mut conn = db.acquire().await?;
	let week = held_week(&mut conn, paired.subject.as_str(), &id).await?;
	let replies = drama_prompt_repo::replies(&mut conn, paired.subject.as_str(), &week.id).await?;
	Ok(Json(WeekReplies { week: week.id, replies }))
}

/// Whether home's clock, at `now`, is past `week`'s deadline: nothing sent
/// after it counts. A week with no deadline home can read is never closed.
pub(crate) fn is_closed(week: &Week, now: &str) -> bool {
	week
		.window
		.as_ref()
		.is_some_and(|window| rust_round_repo::instant_order(now, &window.due) == Some(std::cmp::Ordering::Greater))
}

/// `week`'s record for `subject` with home's clock at `now`, as
/// `GET /rust-weeks/:id/record` answers it and the mailbox's `rust` index
/// carries it (`mailbox::index::rust`). It only reads: a closed week's draft
/// is made final by the caller first ([`rust_round_repo::sent::finalize`]).
/// `None` for a week with no deadline home can read.
///
/// # Errors
/// Any `sqlx` failure, or a stored send or event that no longer reads.
pub(crate) async fn week_record(conn: &mut SqliteConnection, subject: &str, week: Week, now: &str) -> Result<Option<WeekRecord>, sqlx::Error> {
	let Some(window) = week.window.clone() else {
		return Ok(None);
	};
	let (Some(from), Some(to)) = (stored_instant(&window.opens), stored_instant(&window.due)) else {
		return Ok(None);
	};
	let closed = is_closed(&week, now);
	let sent = rust_round_repo::sent::standing(&mut *conn, subject, &week.id).await?;
	let pastes = rust_round_repo::sent::pastes(&mut *conn, subject, &week.id).await?;
	// The week-ticket affordance's lefts on any surface, each at the ticket's
	// place: counted per place below. A week with more than the read's cap
	// of them is said, never undercounted.
	let asked = [app_event_repo::Asked {
		pipeline: String::from(PIPELINE),
		affordance: String::from(TICKET_AFFORDANCE),
		surface: None,
	}];
	let opens = app_event_repo::lefts(&mut *conn, subject, &asked, &from, &to).await.map_err(|err| match err {
		app_event_repo::EventError::Storage(err) => err,
		other @ (app_event_repo::EventError::Invalid(_) | app_event_repo::EventError::Rewritten | app_event_repo::EventError::Unreadable) => {
			sqlx::Error::Protocol(other.to_string())
		}
	})?;
	if opens.partial {
		return Err(sqlx::Error::Protocol(String::from(
			"more ticket opens in one week than app_event_repo::WINDOW_READ: the week's counts would be short",
		)));
	}
	let answers: &[Answer] = sent.as_ref().map_or(&[], |held| held.sent.answers.as_slice());
	let mut tickets = Vec::with_capacity(week.programs.len());
	let mut unanswered = Vec::new();
	for (index, program) in week.programs.iter().enumerate() {
		let place = ticket_place(index + 1);
		let opened: i64 = opens.lefts.iter().filter(|each| each.place == place).map(|_| 1).sum();
		let whole = answers.iter().find(|answer| answer.ticket == program.ticket && answer.point.is_none());
		let mut points: Vec<PointRecord> = answers
			.iter()
			.filter(|answer| answer.ticket == program.ticket)
			.filter_map(|answer| {
				answer.point.map(|point| PointRecord {
					point,
					take: answer.take.clone(),
					recorded_at: answer.recorded_at.clone(),
				})
			})
			.collect();
		points.sort_by_key(|each| each.point);
		let mut decisions: Vec<ForkDecision> = sent
			.as_ref()
			.map_or(&[][..], |held| held.sent.verdicts.as_slice())
			.iter()
			.filter_map(|verdict| {
				let (ticket, fork) = rust_round_repo::sent::verdict_of(&week.id, &verdict.of_ref)?;
				(ticket == program.ticket).then(|| ForkDecision {
					fork,
					decision: verdict.decision.clone(),
				})
			})
			.collect();
		decisions.sort_by_key(|each| each.fork);
		let hand_offs = hand_offs_of(sent.as_ref().map_or(&[][..], |held| held.sent.hand_offs.as_slice()), &program.ticket);
		let answered = whole.is_some() || !points.is_empty();
		if !answered {
			unanswered.push(program.ticket.clone());
		}
		tickets.push(TicketRecord {
			ticket: program.ticket.clone(),
			answered,
			take: whole.map(|answer| answer.take.clone()),
			recorded_at: whole.map(|answer| answer.recorded_at.clone()),
			points,
			decisions,
			opens: opened,
			hand_offs,
		});
	}
	let opening = opening(&mut *conn, subject, &week).await?;
	let takes = voice_repo::week_takes(&mut *conn, subject, &week.id).await?;
	Ok(Some(WeekRecord {
		week: week.id,
		opens: window.opens,
		due: window.due,
		closed,
		sent: sent.map(|held| SentAt {
			at: held.sent.at,
			received_at: held.received_at,
			draft: held.draft,
		}),
		tickets,
		opening,
		unanswered,
		pastes,
		takes,
	}))
}

/// The takes of `week`'s opening it plays for `subject`
/// ([`WeekRecord::opening`], paulgsc/some-ui#3269, C736): for each question,
/// the newest take of its answer that a send of `week` or an earlier one
/// names under the week's opening version
/// (`rust_round_repo::sent::opening_takes`) and that is still kept. A take
/// deleted from My data is not kept, nor one home holds as said for
/// anything but that question of the week its send names; one home does not
/// hold yet is, since a take and the send reach home on their own. Nor is one
/// home couldn't hear (some-ui#3304): the next older take answers instead.
/// None for a week with no opening.
///
/// # Errors
/// Any `sqlx` failure, or a stored send that no longer reads.
pub(crate) async fn opening(conn: &mut SqliteConnection, subject: &str, week: &Week) -> Result<Vec<OpeningRecord>, sqlx::Error> {
	let Some(set) = week.opening else {
		return Ok(Vec::new());
	};
	let candidates = rust_round_repo::sent::opening_takes(&mut *conn, subject, &week.id, set.version).await?;
	let mut opening = Vec::new();
	for n in 1..=set.questions {
		for candidate in candidates.iter().filter(|candidate| candidate.take.n == n) {
			let take = &candidate.take.take;
			if voice_repo::delete::receipt(&mut *conn, subject, take).await.map_err(voice_storage)?.is_some() {
				continue;
			}
			// The owner's rule (paulgsc/some-ui#3304): a take home couldn't
			// hear (garbled, nothing said, every attempt failed) gives way to
			// the next older one, so a bad attempt never costs the week its
			// answer. One not judged yet stays: the essay waits on it.
			if voice_repo::verdict::of_note(&mut *conn, subject, take)
				.await
				.map_err(voice_storage)?
				.is_some_and(|verdict| verdict.kind != voice_repo::verdict::Kind::Heard)
			{
				continue;
			}
			let of_ref = voice_repo::ref_of(&mut *conn, subject, take, voice_repo::Of::RustRound).await?;
			if of_ref.is_some_and(|of_ref| of_ref.as_deref() != Some(rust_round_repo::sent::opening_ref(&candidate.week, n).as_str())) {
				continue;
			}
			opening.push(OpeningRecord {
				n,
				take: take.clone(),
				recorded_at: candidate.take.recorded_at.clone(),
				week: candidate.week.clone(),
				version: candidate.take.version,
				ms: candidate.take.ms,
			});
			break;
		}
	}
	Ok(opening)
}

/// A voice store failure as the `sqlx` one it is; any other as a protocol
/// error, since a receipt that doesn't read is a broken store.
fn voice_storage(err: voice_repo::VoiceError) -> sqlx::Error {
	match err {
		voice_repo::VoiceError::Storage(err) => err,
		other @ (voice_repo::VoiceError::Rewritten | voice_repo::VoiceError::Unreadable) => sqlx::Error::Protocol(other.to_string()),
	}
}

/// `PUT /rust-round-log/sessions/:id`, the body being one session of the
/// phone's card-era log, as it holds it.
///
/// # Errors
/// 401 without a session, 403 for a browser's or from an untrusted origin,
/// 422 naming each refused field, 409 for a session that drops or changes
/// what home holds of it, 413 for a body longer than one byte past
/// `SESSION_CEILING` (the route's `DefaultBodyLimit`), 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_round_log_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_session(paired: Paired, State(db): State<SqlitePool>, Path(id): Path<String>, body: Bytes) -> Result<Response, FileHostError> {
	let session = rust_round_repo::log::read_session(&body, &id).map_err(FileHostError::unprocessable_entity)?;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let (change, revision) = rust_round_repo::log::put_session(&mut tx, paired.subject.as_str(), &session, &now())
		.await
		.map_err(|err| refused(err, SESSION_REWRITTEN))?;
	tx.commit().await?;
	let status = if change == LogChange::Unchanged { StatusCode::OK } else { StatusCode::CREATED };
	let written = SessionWritten {
		change: change.as_str(),
		id: session.id,
		revision,
	};
	Ok((status, Json(written)).into_response())
}

/// `GET /rust-round-log/sessions`: every session the caller's subject holds,
/// each by its last revision, in the order they started.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_round_log_list", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn list_sessions(paired: Paired, State(db): State<SqlitePool>) -> Result<Json<SessionList>, FileHostError> {
	let mut conn = db.acquire().await?;
	let sessions = rust_round_repo::log::sessions(&mut conn, paired.subject.as_str()).await?;
	Ok(Json(SessionList { sessions }))
}

/// `GET /rust-round-log/sessions/:id`: the session's last revision, byte for
/// byte as the phone sent it, with its hash as the `ETag`.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a session the
/// caller's subject does not hold, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_round_log_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_session(paired: Paired, State(db): State<SqlitePool>, headers: HeaderMap, Path(id): Path<String>) -> Result<Response, FileHostError> {
	let mut conn = db.acquire().await?;
	let body = rust_round_repo::log::session(&mut conn, paired.subject.as_str(), &id)
		.await?
		.ok_or(FileHostError::NotFound)?;
	tagged(&headers, body.into_bytes())
}

/// `GET /rust-round-log/played`: each card, note and paste the caller's
/// sessions name, once.
///
/// The `ETag` is the sessions held and the hash of each one's last revision
/// (`rust_round_repo::log::Heads::tag`), so a phone that has the answer
/// already is told so without a session being read.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "rust_round_log_played", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_played(paired: Paired, State(db): State<SqlitePool>, headers: HeaderMap) -> Result<Response, FileHostError> {
	// One read snapshot, so the tag is of the sessions the answer is made from.
	let mut tx = db.begin().await?;
	let heads = rust_round_repo::log::heads(&mut tx, paired.subject.as_str()).await?;
	let etag = etag_value(&heads.tag())?;
	if if_none_match_hits(&headers, &etag) {
		return Ok(not_modified(etag));
	}
	let played = rust_round_repo::log::played(&mut tx, paired.subject.as_str(), &heads).await?;
	Ok(([(ETAG, etag)], Json(played)).into_response())
}
