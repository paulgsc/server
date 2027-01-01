//! Handlers for `routes::voice`: the validate-and-answer half. The notes' own
//! rules (append-only, what a note holds, where its audio sits) are
//! `voice_repo`'s.
//!
//! **Refusals.** A note that breaks a rule is a `422` naming each field and
//! why, and other bytes or another description under an id home holds are a
//! `409`. Both write nothing, so the phone can say which note home refused
//! and keep it.
//!
//! **The one way audio reaches home** (docs/identity.md invariant 23):
//! [`put_note`] is the only caller of `voice_repo::put_note`, and nothing
//! writes `voice_note`, `voice_note_audio` or `game_bite` in the background.
//! [`put_set_aside`], which writes no note, and [`put_note`], for a note let
//! go before it reached home, are likewise the only callers of
//! `voice_repo::set_aside::set_aside`, the one writer of
//! `voice_note_set_aside`.
//! Neither the audio, nor its hash, nor a bite's strip or context line
//! reaches a log line: the span skips every argument, and a refusal names
//! fields with fixed words, never what was said.
//!
//! [`post_station`] is the only caller of `voice_repo::conveyor::advance`
//! but the mailbox poller, which records the routine's answer to a pickup
//! (`voice_repo::conveyor::pick_up`) and puts back a take no run picked up
//! (`voice_repo::conveyor::put_back`); between them they are the one writer
//! of `studio_take_move`, and neither writes a note. A move's labels,
//! comment and issue reach no log line: the span skips every argument.
//!
//! **The one way a note is deleted but with the account** (docs/identity.md
//! invariant 23): [`delete_note`] is the only caller of
//! `voice_repo::delete::delete`, for a kind the owner switched on, and the
//! only writer of `voice_note_deletion`.
//!
//! [`get_attention`] and [`post_attention`] are the reconciliation page's
//! (paulgsc/server#912, HEARD3): the only reader of the takes that need
//! attention (`voice_repo::attention::needing`), and, with [`delete_note`]
//! (through `voice_repo::delete::delete`), the only callers of
//! `voice_repo::attention::act`, the one writer of `voice_note_attention`.
//!
//! [`get_deleted`] is the only reader of the whole list of receipts
//! (`voice_repo::delete::receipts`), for My data's list of what was deleted.
//!
//! **The one way audio leaves home** (docs/identity.md invariant 23):
//! [`get_audio`] is the only route that calls `voice_repo::audio_head` and
//! `voice_repo::audio_body`, for the kinds `voice_repo::PLAYED_BACK` lists,
//! and its span skips every argument (`rust_essays` is their one other
//! caller, copying an essay's `rust-round` or `interview` takes on home's own
//! drive).
//!
//! [`get_takes`] is the only reader of the take library
//! (`voice_repo::takes`): what each Studio take is and the words home heard
//! in it, never its audio, and never a vector of the meaning index it
//! searches (docs/identity.md invariant 35).
//!
//! **The deletion hold.** The handler takes a [`SubjectId`] first and keeps
//! it until it returns, so a write holds off `DELETE /auth/account` as every
//! other subject-scoped write does (docs/identity.md, invariant 9).

use crate::handlers::db::activities::{etag_value, if_none_match_hits, not_modified};
use crate::meaning::MeaningContext;
use crate::subject::{Paired, SubjectId};
use crate::transcribe::Hears;
use crate::FileHostError;
use axum::{
	body::Bytes,
	extract::{Path, Query, State},
	http::{
		header::{CONTENT_TYPE, ETAG},
		HeaderMap, StatusCode,
	},
	response::{IntoResponse, Response},
	Json,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::borrow::Cow;
use tracing::instrument;
use voice_repo::{
	attention::{Act, Acted, Take as TakeNeedingAttention},
	conveyor::{Advanced, AtStation, Said as MoveSaid, Station, TakeStation},
	delete::{self as deletion, Deleted, Receipt, SWITCHED_ON},
	fast_track::{Act as FastAct, Acted as FastActed},
	kept::{KindKept, NoteKept, WeekKept},
	set_aside::SetAside,
	spoken::SaidAbout,
	takes::{Ask, Library},
	transcript::{Hearing, Transcript},
	Note, Of, Said, SaidBite, VoiceError, PLAYED_BACK, REWRITTEN,
};

/// `PUT /voice-notes/:id`'s query: what the phone says the note is.
#[derive(Debug, Deserialize)]
pub(crate) struct NoteQuery {
	of: Option<String>,
	#[serde(rename = "ref")]
	of_ref: Option<String>,
	at: Option<String>,
	/// When the owner let the note go, if it was before the phone sent it.
	aside: Option<String>,
	/// A game bite's own fields, as `voice_repo::SaidBite` lists them: for
	/// `of=game` only.
	scenario: Option<String>,
	how: Option<String>,
	seq: Option<String>,
	strip: Option<String>,
	context: Option<String>,
	watching: Option<String>,
	started: Option<String>,
	offset: Option<String>,
	mode: Option<String>,
	catalog: Option<String>,
	unit: Option<String>,
	#[serde(rename = "unitSide")]
	unit_side: Option<String>,
	/// A day bite's UTC offset in east-positive minutes (GWB22).
	tz: Option<String>,
}

/// `PUT /voice-notes/:id`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct NoteWritten {
	/// `added` or `unchanged` — `voice_repo::Change`.
	pub change: &'static str,
	/// The note as home holds it, its SHA-256 included, which the phone
	/// compares with what it sent before it counts the note as home's.
	pub note: Note,
}

fn now() -> String {
	// Fixed width, as `handlers::jobs`'.
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn refusal(err: VoiceError) -> FileHostError {
	match err {
		VoiceError::Rewritten => FileHostError::Conflict(REWRITTEN),
		VoiceError::Unreadable => FileHostError::OperationError("a stored voice note does not read back".to_owned()),
		VoiceError::Storage(err) => FileHostError::Sqlite(err),
	}
}

/// `PUT /voice-notes/:id?of=&ref=&at=&aside=`, the request body being the audio
/// itself and its `Content-Type` its container.
///
/// `aside` is when the owner let the note go, for one let go before it reached
/// home: the note and its mark (`voice_repo::set_aside`) are written in one
/// transaction, so home never holds it unmarked, for the transcriber to hear
/// or the mailbox to be given. A note home holds already is marked by it, and
/// the first mark stands, as [`put_set_aside`] has it. The answer's `change`
/// is the note's alone: `unchanged` may have added a mark. A home below contract
/// epoch 53 ignores it and says nothing, so the phone asks which one it is.
///
/// A game bite (`of=game`, `ref` the game's id, or `day:YYYY-MM-DD` for one
/// said with no game known, GWB22) also says its bite's fields
/// (`voice_repo::SaidBite`, `tz` only on a day bite), stored beside the note
/// in the same transaction.
/// A Studio take (`of=studio`, `ref` the take as `<project>:<shot>:<take>`)
/// says nothing more, as a reflection does; a redo is a new note. A take a
/// list of Drive's takes home already holds names is recorded as on Drive
/// in the same transaction (`voice_repo::on_drive::match_take`,
/// paulgsc/some-ui#2416).
///
/// `BEGIN IMMEDIATE`, so the read that decides and both writes see one
/// snapshot.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 naming each
/// refused field (`id`, `of`, `ref`, `at`, `aside`, `contentType`, `body`, and a
/// bite's fields: missing or wrong for a game note, said at all for any
/// other), 409 for
/// another note under a held id (`conflict`) or a note deleted for good
/// (`deleted_for_good`), 413 for a body past the server's limit, and 500 for
/// a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_note_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_note(
	subject: SubjectId,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	headers: HeaderMap,
	Path(id): Path<String>,
	Query(query): Query<NoteQuery>,
	body: Bytes,
) -> Result<Json<NoteWritten>, FileHostError> {
	let said = Said {
		of: query.of.as_deref(),
		of_ref: query.of_ref.as_deref(),
		at: query.at.as_deref(),
		content_type: headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok()),
		bite: SaidBite {
			scenario: query.scenario.as_deref(),
			how: query.how.as_deref(),
			seq: query.seq.as_deref(),
			strip: query.strip.as_deref(),
			context: query.context.as_deref(),
			watching: query.watching.as_deref(),
			started: query.started.as_deref(),
			offset: query.offset.as_deref(),
			mode: query.mode.as_deref(),
			catalog: query.catalog.as_deref(),
			unit: query.unit.as_deref(),
			unit_side: query.unit_side.as_deref(),
			tz: query.tz.as_deref(),
		},
	};
	let aside = query
		.aside
		.as_deref()
		.map(|at| voice_repo::set_aside::when(at).ok_or(("aside", "not an RFC 3339 instant")))
		.transpose();
	let (note, aside) = match (voice_repo::describe(&id, said, &body), aside) {
		(Ok(note), Ok(aside)) => (note, aside),
		(note, aside) => {
			let mut problems = note.err().unwrap_or_default();
			problems.extend(aside.err());
			return Err(FileHostError::unprocessable_entity(problems));
		}
	};
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	// A note deleted for good from My data stays deleted: a phone that still
	// holds its copy and sends it again is refused, not taken back.
	if voice_repo::delete::receipt(&mut tx, subject.as_str(), &note.id).await.map_err(refusal)?.is_some() {
		return Err(FileHostError::DeletedForGood);
	}
	let now = now();
	let change = voice_repo::put_note(&mut tx, subject.as_str(), &note, &body, &now).await.map_err(refusal)?;
	let marked = match aside {
		Some(at) => Some(voice_repo::set_aside::set_aside(&mut tx, subject.as_str(), &note.id, &at, &now).await.map_err(refusal)?),
		None => None,
	};
	tx.commit().await?;
	// As `put_set_aside` does, for a note home held already.
	if marked == Some(SetAside::Marked) {
		outbox.filed();
	}
	Ok(Json(NoteWritten { change: change.as_str(), note }))
}

/// One take home knows Drive holds too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TakeOnDrive {
	/// The phone's id for the take.
	pub note: String,
	/// When the build-journal session that first listed it there looked.
	pub listed_at: String,
}

/// `GET /voice-notes/on-drive`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TakesOnDrive {
	/// Each asked-about take home knows Drive holds, in the order asked.
	pub on_drive: Vec<TakeOnDrive>,
}

/// `GET /voice-notes/on-drive?ids=<id>,<id>`
///
/// Which of the phone's Studio takes home knows Drive holds too
/// (paulgsc/some-ui#2401, HF11), from the build-journal session's lists in
/// the mailbox (`voice_repo::on_drive`).
///
/// Reads only; it writes nothing and sends nothing. The ids are the phone's,
/// as `PUT /voice-notes/:id` took them; one home does not know as on Drive,
/// or does not hold, is simply not in the answer.
///
/// The query is read as its pairs, so `ids` said twice is refused as any
/// other wrong `ids` is, not by the extractor; other keys are ignored.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 for no ids, more
/// than `voice_repo::on_drive::MAX_IDS`, one that is not a note's id, or
/// `ids` said more than once, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_on_drive_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_on_drive(subject: SubjectId, State(db): State<SqlitePool>, Query(query): Query<Vec<(String, String)>>) -> Result<Json<TakesOnDrive>, FileHostError> {
	let mut said = query.iter().filter(|(key, _)| key == "ids").map(|(_, value)| value.as_str());
	let asked = said.next().unwrap_or_default();
	let ids: Vec<&str> = asked.split(',').filter(|id| !id.is_empty()).collect();
	if said.next().is_some() || ids.is_empty() || ids.len() > voice_repo::on_drive::MAX_IDS || !ids.iter().all(|id| voice_repo::is_note_id(id)) {
		let max = voice_repo::on_drive::MAX_IDS.to_string();
		let message = String::from("between 1 and ") + &max + " of the phone's note ids, comma-separated, said once";
		return Err(FileHostError::unprocessable_entity([("ids", message)]));
	}
	let mut conn = db.acquire().await?;
	let found = voice_repo::on_drive::on_drive(&mut conn, subject.as_str(), &ids).await?;
	Ok(Json(TakesOnDrive {
		on_drive: found
			.into_iter()
			.map(|take| TakeOnDrive {
				note: take.note,
				listed_at: take.listed_at,
			})
			.collect(),
	}))
}

/// `GET /voice-notes/:id/heard`
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct NoteHeard {
	/// Null while home holds the note and has not heard it yet.
	pub heard: Option<Transcript>,
	/// What home made of it (paulgsc/server#908, HEARD1): the verdict of the
	/// transcript in `heard`, or `failed` when every attempt failed (and
	/// `heard` stays null); null while home may yet hear it, and for a
	/// transcript kept before verdicts were.
	pub verdict: Option<voice_repo::verdict::Verdict>,
}

/// `GET /voice-notes/:id/heard`
///
/// What home heard in the caller's note `id` (paulgsc/some-ui#2428, MIC10):
/// the newest transcript that heard speech, or, when none did, the newest
/// that found the note silent, as empty text (`voice_repo::transcript::heard`).
/// `heard` is null while no model has ended the note, and stays null for one
/// every attempt failed on, or one but a Jobs note set aside
/// (`PUT /voice-notes/:id/set-aside`) before any model ended it, since the
/// transcriber skips those; the phone keeps the take either way.
///
/// Reads only; it writes nothing, sends nothing, and reads no audio and no
/// word. The text never reaches a log line: the span skips every argument.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 404 for a note the
/// caller's subject does not hold (another subject's included), and 500 for
/// a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_heard_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_heard(subject: SubjectId, State(db): State<SqlitePool>, Path(id): Path<String>) -> Result<Json<NoteHeard>, FileHostError> {
	// One snapshot, so each transcript and its verdict (HEARD1) are read together.
	let mut conn = db.begin().await?;
	let heard = match voice_repo::transcript::heard(&mut conn, subject.as_str(), &id).await.map_err(refusal)? {
		Hearing::NotHeld => return Err(FileHostError::NotFound),
		Hearing::Waiting => None,
		Hearing::Heard(transcript) => Some(transcript),
	};
	let verdict = voice_repo::verdict::of_note(&mut conn, subject.as_str(), &id).await.map_err(refusal)?;
	Ok(Json(NoteHeard { heard, verdict }))
}

/// `GET /voice-notes/:id/day`: what home made of a day said for Clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(crate) enum DayHeard {
	/// Home has not heard the note yet.
	Waiting,
	/// Home heard it: the rows the rules read (`clock_repo::heard`), each
	/// with the words it came from, and every clause they did not read, as
	/// heard.
	Heard { rows: Vec<clock_repo::heard::Heard>, unread: Vec<String> },
	/// Home could not hear it: the newest verdict's kind (`garbled`,
	/// `nothing_said` or `failed`) and its reasons, as Needs-your-attention
	/// names them (`voice_repo::attention`).
	Unheard { verdict: &'static str, reasons: Vec<String> },
}

/// `GET /voice-notes/:id/day`'s query: `now`, the wall minute of the day the
/// phone says the note was said, which starts a check-in ("I'm driving
/// now"). Home knows no zone, so the phone gives it; without it, a check-in
/// is left unread.
#[derive(Debug, Deserialize)]
pub(crate) struct DayAsk {
	now: Option<String>,
}

/// `GET /voice-notes/:id/day?now=`
///
/// The caller's day note `id` (`of=day`, paulgsc/some-ui#3712, CLK9), read
/// into Clock rows: `waiting` until home has heard it, then `heard` with the
/// rows and what was left unread, or `unheard` with why. A case of
/// [`get_heard`]: the same snapshot of the note's ending and its verdict,
/// with the words read by `clock_repo::heard::read` on every ask. Nothing is
/// stored from the rows, and home writes no Clock record from them: the
/// owner's tick on the phone, sent as an ordinary record, is the only write.
///
/// A day note set aside before any model ended it stays `waiting`, as
/// [`get_heard`] says: the transcriber skips it.
///
/// Reads only. The words never reach a log line: the span skips every
/// argument.
///
/// # Errors
/// 401 without a session, 403 for a browser's (Clock is the APK's) or from
/// an untrusted origin, 404 for a note the caller's subject does not hold
/// or one said for anything but a day, 422 for a `now` that is not a minute
/// of the day (0 to 1439), and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_day_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_day(paired: Paired, State(db): State<SqlitePool>, Path(id): Path<String>, Query(ask): Query<DayAsk>) -> Result<Json<DayHeard>, FileHostError> {
	let now = match ask.now.as_deref().map(str::parse::<i64>) {
		None => None,
		Some(Ok(minute)) if (0..24 * 60).contains(&minute) => Some(minute),
		Some(_) => return Err(FileHostError::unprocessable_entity([("now", "must be a minute of the day: 0 to 1439")])),
	};
	let subject = paired.subject.as_str();
	// One snapshot, so the note's ending and its verdict are read together.
	let mut conn = db.begin().await?;
	if voice_repo::ref_of(&mut conn, subject, &id, Of::Day).await?.flatten().is_none() {
		return Err(FileHostError::NotFound);
	}
	let hearing = voice_repo::transcript::heard(&mut conn, subject, &id).await.map_err(refusal)?;
	let verdict = voice_repo::verdict::of_note(&mut conn, subject, &id).await.map_err(refusal)?;
	Ok(Json(match (hearing, verdict) {
		(Hearing::NotHeld, _) => return Err(FileHostError::NotFound),
		(_, Some(verdict)) if verdict.kind != voice_repo::verdict::Kind::Heard => DayHeard::Unheard {
			verdict: verdict.kind.as_str(),
			reasons: verdict.reasons,
		},
		(Hearing::Heard(transcript), _) => {
			let read = clock_repo::heard::read(&transcript.text, now);
			DayHeard::Heard {
				rows: read.rows,
				unread: read.unread,
			}
		}
		(Hearing::Waiting, _) => DayHeard::Waiting,
	}))
}

/// `GET /voice-notes/:id/audio`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NoteAudio {
	/// The phone's id for the note.
	pub id: String,
	/// Its container, one of `voice_repo::CONTENT_TYPES`.
	pub content_type: &'static str,
	/// The lowercase hex SHA-256 of its bytes, which the phone checks before
	/// it plays or keeps them.
	pub sha256: String,
	/// Its bytes as the phone sent them, as standard base64.
	pub audio: String,
}

/// `GET /voice-notes/:id/audio`
///
/// The caller's note `id` back from home, when it is of a kind in
/// `voice_repo::PLAYED_BACK` (every kind, since My data plays any recording
/// home keeps), for the reasons that list gives.
///
/// The audio comes inside JSON, as base64 beside its container and SHA-256,
/// because the phone reads every answer from home as text
/// (paulgsc/some-ui `lib/device-backend/native-http`). Its `ETag` is the
/// note's SHA-256: a note is never rewritten, so the tag never changes, and
/// `If-None-Match` naming it answers `304`.
///
/// Reads only; it writes nothing and sends nothing elsewhere.
///
/// # Errors
/// 401 without a session, 403 for a browser's (only a paired phone reads a
/// note's audio), 404 for a note the caller's subject does not hold
/// (another subject's included) and for one of a kind not in
/// `voice_repo::PLAYED_BACK` (none today), and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_audio_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_audio(paired: Paired, State(db): State<SqlitePool>, headers: HeaderMap, Path(id): Path<String>) -> Result<Response, FileHostError> {
	let mut conn = db.acquire().await?;
	let subject = paired.subject.as_str();
	let mut found = None;
	for of in PLAYED_BACK {
		if let Some(head) = voice_repo::audio_head(&mut conn, subject, &id, of).await.map_err(refusal)? {
			found = Some((of, head));
			break;
		}
	}
	let (of, head) = found.ok_or(FileHostError::NotFound)?;
	let etag = etag_value(&head.sha256)?;
	// Decided from the head, so a 304 reads no audio.
	if if_none_match_hits(&headers, &etag) {
		return Ok(not_modified(etag));
	}
	// The head reads only a note whose recording is held, so a body missing
	// here was let go since (`voice_repo::delete::let_go_audio`, IW8): there
	// is nothing to play.
	let body = voice_repo::audio_body(&mut conn, subject, &id, of).await.map_err(refusal)?.ok_or(FileHostError::NotFound)?;
	let mut response = Json(NoteAudio {
		id,
		content_type: head.content_type,
		sha256: head.sha256,
		audio: STANDARD.encode(&body),
	})
	.into_response();
	response.headers_mut().insert(ETAG, etag);
	Ok(response)
}

/// `GET /voice-notes/kept`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Kept {
	/// What home keeps of each kind, in `voice_repo::Of`'s order; a kind it
	/// holds none of is not listed.
	pub kinds: Vec<KindKept>,
	/// How many notes home holds of kinds this build doesn't know, as after a
	/// rollback: kept as they are, and in none of `kinds`.
	pub unread: i64,
	/// What reached home week by week, oldest first.
	pub weeks: Vec<WeekKept>,
	/// With `of`, that kind's newest notes, at most
	/// `voice_repo::kept::NEWEST`; null without it.
	pub notes: Option<Vec<NoteKept>>,
}

/// `GET /voice-notes/kept[?of=<kind>[&note=<id>]]`
///
/// What home keeps of the caller's voice notes, for the phone's My data
/// page (paulgsc/some-ui#2476, MY-DATA MD2): how many of each kind, their
/// room, how many were set aside and since when, what reached home each
/// week, and, when `of` names a kind, that kind's newest notes, with the
/// one `note` names when it is older (`voice_repo::kept`). Each note says
/// how long it ran and the first words home heard in it, the ones
/// [`get_heard`] answers, cut at about `voice_repo::kept::HEARD_CHARS`
/// characters, so the owner can tell what they would delete (MY-DATA,
/// 2026-11-13). What was said goes only to the caller's own paired phone. It
/// answers no audio and no `ref`.
///
/// Read in one transaction, so its parts agree. The query is read as its pairs, so `of` or `note`
/// said twice is refused as an unknown kind is; other keys are ignored.
///
/// # Errors
/// 401 without a session, 403 for a browser's (only a paired phone reads
/// it), 422 for an `of` that names no kind or is said more than once, or a
/// `note` that is no note's id, is said more than once or comes without
/// `of`, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_kept_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_kept(
	paired: Paired,
	State(from): State<crate::take_uses::UsesFrom>,
	State(db): State<SqlitePool>,
	Query(query): Query<Vec<(String, String)>>,
) -> Result<Json<Kept>, FileHostError> {
	let refused = || FileHostError::unprocessable_entity([("of", "a kind of voice note, said once")]);
	let said = |name: &str| query.iter().filter(|(key, _)| key == name).map(|(_, value)| value.as_str()).collect::<Vec<&str>>();
	let of = match said("of").as_slice() {
		[] => None,
		[name] => Some(Of::named(name).ok_or_else(refused)?),
		_ => return Err(refused()),
	};
	let unnamed = || FileHostError::unprocessable_entity([("note", "a voice note's id, said once, with of")]);
	let also = match said("note").as_slice() {
		[] => None,
		[id] if of.is_some() && voice_repo::is_note_id(id) => Some((*id).to_owned()),
		_ => return Err(unnamed()),
	};
	let subject = paired.subject.as_str();
	// Read before the transaction, which holds a connection of its own.
	let sources = crate::take_uses::Sources::read(&db, &from).await?;
	let mut tx = db.begin().await?;
	let kinds = voice_repo::kept::kinds(&mut tx, subject).await.map_err(refusal)?;
	let weeks = voice_repo::kept::weeks(&mut tx, subject).await.map_err(refusal)?;
	let mut notes = match of {
		Some(of) => Some(voice_repo::kept::newest(&mut tx, subject, of, SWITCHED_ON, also.as_deref()).await.map_err(refusal)?),
		None => None,
	};
	if let Some(notes) = notes.as_mut().filter(|notes| !notes.is_empty()) {
		let uses = crate::take_uses::of(&mut tx, subject, &sources).await?;
		for note in notes {
			note.used_by = uses.get(&note.id).cloned().unwrap_or_default();
		}
	}
	tx.commit().await?;
	Ok(Json(Kept {
		kinds: kinds.known,
		unread: kinds.unread,
		weeks,
		notes,
	}))
}

/// `GET /voice-notes/takes[?kind=&from=&to=&about=&q=&sort=&after=]`
///
/// The caller's take library (paulgsc/some-ui#2590, ST32; the owner's
/// decision 8 on paulgsc/some-ui#2248), every kind of take in one shape
/// (paulgsc/some-ui#3219, TAKES20): each take with the words home heard in
/// it, what became of it, and what it is about by its kind
/// (`voice_repo::about`). Without `kind` it is the read the phone before
/// TAKES20 makes: Studio takes alone, and no take deleted for good. With
/// `kind` (a kind's name, or `all`, as often as asked) it is those kinds,
/// takes deleted for good among them by their receipts. `from` and `to`
/// bound when they were recorded, `about` keeps one key's takes, `sort`
/// orders them `newest` (the default) or `oldest`, and `after` (a page's
/// `next`) starts the page past the take that page ended on. With `q`, the takes it
/// finds (`voice_repo::takes`): by meaning when the meaning index is on and
/// holds every heard take listed, the asked words embedded here, on the
/// request's path (`crate::meaning`); else the takes whose words hold every
/// term of it. `by` says which. It answers what each take is, never its
/// audio, which `GET /voice-notes/:id/audio` plays, and never a vector.
///
/// The query is read as its pairs, so a key said twice where once is meant
/// is refused; other keys are ignored.
///
/// # Errors
/// 401 without a session, 403 for a browser's (only a paired phone reads
/// it), 422 naming each field refused (`voice_repo::takes::Ask::parse`), an
/// `after` a search ranked by meaning no longer finds, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_takes_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_takes(
	paired: Paired,
	State(from): State<crate::take_uses::UsesFrom>,
	State(db): State<SqlitePool>,
	State(meaning): State<Option<MeaningContext>>,
	State(Hears(hears)): State<Hears>,
	Query(query): Query<Vec<(String, String)>>,
) -> Result<Json<Library>, FileHostError> {
	let ask = Ask::parse(&query).map_err(FileHostError::unprocessable_entity)?;
	let ask = match (meaning, ask.asked().map(str::to_owned)) {
		(Some(meaning), Some(words)) => ask.with_meaning(meaning.model.model(), meaning.model.embed(&words)),
		_ => ask,
	};
	// Read before the transaction, which holds a connection of its own.
	let sources = crate::take_uses::Sources::read(&db, &from).await?;
	// One snapshot, so each transcript and its verdict (HEARD1) and what uses
	// each take are read together.
	let mut conn = db.begin().await?;
	let (plain, verbatim) = crate::transcribe::keys();
	let keys = voice_repo::transcript::Keys {
		plain: &plain,
		verbatim: &verbatim,
	};
	let subject = paired.subject.as_str();
	let mut library = voice_repo::takes::library(&mut conn, subject, hears.then_some(keys), &now(), &ask)
		.await
		.map_err(refusal)?
		.ok_or_else(|| FileHostError::unprocessable_entity([("after", "a take this search still finds")]))?;
	if !library.takes.is_empty() {
		let uses = crate::take_uses::of(&mut conn, subject, &sources).await?;
		for take in &mut library.takes {
			take.used_by = uses.get(&take.id).cloned().unwrap_or_default();
		}
	}
	Ok(Json(library))
}
/// `PUT /voice-notes/:id/set-aside`'s query: when the owner let the note go.
#[derive(Debug, Deserialize)]
pub(crate) struct SetAsideQuery {
	at: Option<String>,
}

/// `PUT /voice-notes/:id/set-aside?at=`
///
/// The owner let the caller's note `id` go on the phone (the owner's D3 on
/// paulgsc/some-ui epic #2368, MIC2 paulgsc/some-ui#2372): home sets it
/// aside and keeps it (`voice_repo::set_aside`). The note, its audio and any
/// transcript stay; the transcriber's queue, the transcripts filed for the
/// mailbox and the reflections index skip it from then on, unless it is a
/// Jobs note, which a decisions or scouts file naming it still waits on.
///
/// Idempotent: the first mark stands, so a repeat (a retry, or another
/// device's) is a `204` that changes nothing, its time included. There is
/// no route that un-sets a mark: the phone has no undo for Let go.
///
/// `BEGIN IMMEDIATE`, so the write and the read that tells an earlier mark
/// from no note see one snapshot. No body, in either direction.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 naming `at` when
/// it is missing or not an RFC 3339 instant, 404 for a note the caller's
/// subject does not hold (another subject's included), and 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_set_aside_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_set_aside(
	subject: SubjectId,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	Path(id): Path<String>,
	Query(query): Query<SetAsideQuery>,
) -> Result<StatusCode, FileHostError> {
	let Some(at) = query.at.as_deref().and_then(voice_repo::set_aside::when) else {
		return Err(FileHostError::unprocessable_entity([("at", "not an RFC 3339 instant")]));
	};
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let marked = voice_repo::set_aside::set_aside(&mut tx, subject.as_str(), &id, &at, &now()).await.map_err(refusal)?;
	tx.commit().await?;
	match marked {
		SetAside::Marked => {
			// Words of it a routine could still read are taken back now, not at
			// the backstop's hour.
			outbox.filed();
			Ok(StatusCode::NO_CONTENT)
		}
		SetAside::AlreadyMarked => Ok(StatusCode::NO_CONTENT),
		SetAside::NotHeld => Err(FileHostError::NotFound),
	}
}

/// `PUT /voice-notes/:id/about`'s query: what the owner said, and when.
#[derive(Debug, Deserialize)]
pub(crate) struct AboutQuery {
	is: Option<String>,
	at: Option<String>,
}

/// `PUT /voice-notes/:id/about?is=this|app&at=`
///
/// The owner said what the caller's note `id`, said with Speak, is about:
/// what was on the screen, or the app itself (paulgsc/some-ui#4724;
/// `voice_repo::spoken`). The word said last stands, whatever order they
/// reach home in; a repeat is a `204` that changes nothing. It decides
/// whether a note said in Self or Clock leaves home at all, and the routine
/// is told it with the note's words (`mailbox_repo::unfiled_transcripts`).
/// No body, in either direction.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 naming `is` or
/// `at` when it is missing or not one, or `at` when it is over a minute ahead
/// of home's clock (kept, no later word could take it back), 404 for a note the caller's subject
/// does not hold or that was not said with Speak, and 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_about_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_about(
	subject: SubjectId,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	Path(id): Path<String>,
	Query(query): Query<AboutQuery>,
) -> Result<StatusCode, FileHostError> {
	let Some(about) = query.is.as_deref().and_then(SaidAbout::named) else {
		return Err(FileHostError::unprocessable_entity([("is", "neither this nor app")]));
	};
	let Some(at) = query.at.as_deref().and_then(voice_repo::set_aside::when) else {
		return Err(FileHostError::unprocessable_entity([("at", "not an RFC 3339 instant")]));
	};
	if voice_repo::spoken::is_ahead(&at, Utc::now()) {
		return Err(FileHostError::unprocessable_entity([("at", "later than home's clock")]));
	}
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let kept = voice_repo::spoken::say_about(&mut tx, subject.as_str(), &id, about, &at, &now()).await.map_err(refusal)?;
	tx.commit().await?;
	match kept {
		voice_repo::spoken::Kept::Said => {
			// What may leave home, or is taken back, is the mailbox's next
			// pass's: run it now, not at the backstop's hour.
			outbox.filed();
			Ok(StatusCode::NO_CONTENT)
		}
		voice_repo::spoken::Kept::NotHeld => Err(FileHostError::NotFound),
	}
}

/// `GET /voice-notes/:id/station`: where the caller's Studio take `id` is.
///
/// On the conveyor, with its labels and every move that put it there, oldest
/// first (paulgsc/some-ui epic #2872, CONVEYOR1; `voice_repo::conveyor`). A take
/// no move has touched is `in-the-oven`, with no history.
///
/// # Errors
/// 401 without a session, 404 for a take the caller's subject does not hold
/// on the conveyor (another subject's, a note of another kind, an idea's
/// answer or a take let go of included), and 500 for a storage failure or a move that does not read
/// back.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_station_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_station(subject: SubjectId, State(db): State<SqlitePool>, Path(id): Path<String>) -> Result<Json<TakeStation>, FileHostError> {
	// One transaction, so whether the take is held and its moves agree.
	let mut tx = db.begin().await?;
	let held = voice_repo::conveyor::station(&mut tx, subject.as_str(), &id).await.map_err(refusal)?;
	tx.commit().await?;
	held.map(Json).ok_or(FileHostError::NotFound)
}

/// `GET /voice-notes/conveyor`'s query: which station.
#[derive(Debug, Deserialize)]
pub(crate) struct ConveyorQuery {
	station: Option<String>,
}

/// `GET /voice-notes/conveyor?station=`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Conveyor {
	/// The station read.
	pub station: Station,
	/// Its takes, newest move first, at most `voice_repo::conveyor::AT_STATION`.
	pub takes: Vec<AtStation>,
	/// How many takes are there in all.
	pub total: i64,
}

/// `GET /voice-notes/conveyor?station=`: the caller's Studio takes at a
/// station.
///
/// For the conveyor page and the routine's pickup
/// (`voice_repo::conveyor::at_station`). Read in one transaction, so the
/// list and the total agree.
///
/// # Errors
/// 401 without a session, 422 naming `station` when it is missing or not a
/// station, and 500 for a storage failure or labels that do not read back.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_conveyor_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_conveyor(subject: SubjectId, State(db): State<SqlitePool>, Query(query): Query<ConveyorQuery>) -> Result<Json<Conveyor>, FileHostError> {
	let Some(station) = query.station.as_deref().and_then(Station::parse) else {
		return Err(FileHostError::unprocessable_entity([("station", "not a station")]));
	};
	let mut tx = db.begin().await?;
	let (takes, total) = voice_repo::conveyor::at_station(&mut tx, subject.as_str(), station).await.map_err(refusal)?;
	tx.commit().await?;
	Ok(Json(Conveyor { station, takes, total }))
}

/// `POST /voice-notes/:id/station`'s body: the move.
#[derive(Debug, Deserialize)]
pub(crate) struct MoveBody {
	seq: i64,
	from: String,
	to: String,
	at: String,
	labels: Option<Vec<String>>,
	comment: Option<String>,
	issue: Option<String>,
}

/// `POST /voice-notes/:id/station`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct TakeMoved {
	/// `moved`, or `unchanged` when the take's newest move is this one.
	pub change: &'static str,
	/// Where the take is now, and every move.
	pub take: TakeStation,
}

/// What a move made without seeing the take's newest move answers with.
const STALE: &str = "the take has moved since this move's mover saw it";

/// `POST /voice-notes/:id/station`: moves the caller's Studio take `id`.
///
/// The body is `{ seq, from, to, at, labels?, comment?, issue? }`; the take
/// moves along the conveyor (paulgsc/some-ui epic #2872, CONVEYOR1;
/// `voice_repo::conveyor::advance`), and the answer is where it is now.
///
/// Moves are ordered by their number, never by a clock (docs/conveyor.md).
/// A move names the take's newest move number as the mover saw it (`seq`, 0
/// for a take in the oven) and where the take was; one that names anything
/// else is a `409` whose `details.station` and `details.seq` say where the
/// take is and its newest move, so a phone that missed a move, or resends
/// one late, cannot skip or undo it. A retry of the move that became the
/// take's newest is a `200` with `change: "unchanged"` that writes nothing.
/// `at` is shown, never compared, and may be at most five minutes ahead of
/// home's clock. Nothing moves back to `in-the-oven`, a take reaches
/// `picked-up` only from `ready-for-pickup` and with its `issue`, and stays
/// there. A move to `ready-for-pickup` wakes the mailbox's pass, which files
/// the take's pickup once home has heard it (CONVEYOR3).
///
/// `BEGIN IMMEDIATE`, so the read that finds where the take is and the write
/// see one snapshot.
///
/// # Errors
/// 401 without a session, 403 from an untrusted origin, 422 naming `body`
/// when it is not a move, or each refused field (`seq`, `from`, `to`, `at`,
/// `labels`, `comment`, `issue`), 404 for a take the caller's subject does
/// not hold, 409 for a move that does not name the take's newest move and
/// station, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_station_post", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn post_station(
	subject: SubjectId,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	Path(id): Path<String>,
	body: Bytes,
) -> Result<Json<TakeMoved>, FileHostError> {
	let Ok(body) = serde_json::from_slice::<MoveBody>(&body) else {
		return Err(FileHostError::unprocessable_entity([("body", "not a move")]));
	};
	let now = now();
	let asked = voice_repo::conveyor::ask(
		&MoveSaid {
			seq: body.seq,
			from: &body.from,
			to: &body.to,
			at: &body.at,
			labels: body.labels.as_deref(),
			comment: body.comment.as_deref(),
			issue: body.issue.as_deref(),
		},
		&now,
	)
	.map_err(FileHostError::unprocessable_entity)?;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let advanced = voice_repo::conveyor::advance(&mut tx, subject.as_str(), &id, &asked, &now).await.map_err(refusal)?;
	tx.commit().await?;
	match advanced {
		Advanced::Moved(take) => {
			// A take ready for pickup is filed by the mailbox's next pass
			// once heard (`mailbox::pass`, CONVEYOR3): run it now, not at
			// the backstop's hour.
			if take.station == Station::ReadyForPickup {
				outbox.filed();
			}
			Ok(Json(TakeMoved { change: "moved", take }))
		}
		Advanced::Unchanged(take) => Ok(Json(TakeMoved { change: "unchanged", take })),
		Advanced::Stale(at, seq) => Err(FileHostError::ConflictNaming {
			reason: STALE,
			details: [
				(Cow::Borrowed("station"), vec![Cow::Borrowed(at.as_str())]),
				(Cow::Borrowed("seq"), vec![Cow::Owned(seq.to_string())]),
			]
			.into_iter()
			.collect(),
		}),
		Advanced::NotHeld => Err(FileHostError::NotFound),
	}
}

/// `DELETE /voice-notes/:id`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct NoteDeleted {
	/// What home keeps of the note now: its receipt.
	pub receipt: Receipt,
}

/// What a delete of a note home keeps answers with.
const SWITCHED_OFF: &str = "this kind of voice note can't be deleted until the owner switches it on";
/// What a delete of a note kept for good answers with.
const KEPT_FOR_GOOD: &str = "this voice note is kept for good";
/// What a delete of a note of a kind this build doesn't know answers with.
const KEPT_UNREAD: &str = "this voice note is of a kind this home can't read, so it is kept";

/// `DELETE /voice-notes/:id`: deletes the caller's note `id` for good.
///
/// Its audio and what home heard in it go with it, and the answer is its
/// receipt (paulgsc/some-ui#2477, MD3). Only from a paired phone (My data,
/// which offers it by kind, or the reconciliation page, which offers it for
/// a note home could not hear), and only of a kind the owner switched on
/// (`voice_repo::delete::SWITCHED_ON`: Studio takes, idea answers, and a
/// note of any kind home could not hear, its newest verdict `garbled`, `failed`
/// or `nothing_said`, paulgsc/some-ui#3076): every other note is kept and
/// nothing is written. A delete of a note home could not hear is the owner's
/// act on its verdict too (`voice_repo::attention`, HEARD3).
///
/// Idempotent: a repeat for a note already deleted answers with the same
/// receipt, so a phone whose answer was lost learns it is gone.
///
/// `BEGIN IMMEDIATE`, so the read, the deletes and the receipt see one
/// snapshot and land together.
///
/// # Errors
/// 401 without a session, 403 for a browser's session or an untrusted
/// origin, 404 for a note the caller's subject neither holds nor deleted
/// (another subject's included), 409 for a note home keeps (its kind
/// switched off, kept for good, or one this build doesn't know), and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_note_delete", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn delete_note(
	paired: Paired,
	State(db): State<SqlitePool>,
	State(outbox): State<crate::mailbox::Outbox>,
	Path(id): Path<String>,
) -> Result<Json<NoteDeleted>, FileHostError> {
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let deleted = voice_repo::delete::delete(&mut tx, paired.subject.as_str(), &id, SWITCHED_ON, &now())
		.await
		.map_err(refusal)?;
	tx.commit().await?;
	match deleted {
		Deleted::Gone(receipt) => {
			// As for one let go of (`put_set_aside`).
			outbox.filed();
			Ok(Json(NoteDeleted { receipt }))
		}
		Deleted::Kept(deletion::Kept::SwitchedOff) => Err(FileHostError::Conflict(SWITCHED_OFF)),
		Deleted::Kept(deletion::Kept::ForGood) => Err(FileHostError::Conflict(KEPT_FOR_GOOD)),
		Deleted::Kept(deletion::Kept::Unread) => Err(FileHostError::Conflict(KEPT_UNREAD)),
		Deleted::NotHeld => Err(FileHostError::NotFound),
	}
}

/// `GET /voice-notes/deleted`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct NotesDeleted {
	/// The newest receipts, newest deleted first, at most
	/// `voice_repo::delete::RECEIPTS`.
	pub receipts: Vec<Receipt>,
	/// How many receipts home keeps in all.
	pub total: i64,
}

/// `GET /voice-notes/deleted`: the receipts of the caller's notes deleted for
/// good, for My data's list of what was deleted (paulgsc/server#667,
/// paulgsc/some-ui#2477 MD3).
///
/// Each is the receipt `DELETE /voice-notes/:id` answered with: the note's
/// id and kind, when it was recorded, reached home and was deleted, its
/// size, and what went and what stayed in fixed words. A receipt holds
/// nothing said, no `ref` and no audio, so neither does this. Read in one
/// transaction, so the list and the total agree.
///
/// # Errors
/// 401 without a session, 403 for a browser's (only a paired phone reads
/// it), and 500 for a storage failure or a receipt that does not read back.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_deleted_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_deleted(paired: Paired, State(db): State<SqlitePool>) -> Result<Json<NotesDeleted>, FileHostError> {
	let mut tx = db.begin().await?;
	let (receipts, total) = voice_repo::delete::receipts(&mut tx, paired.subject.as_str()).await.map_err(refusal)?;
	tx.commit().await?;
	Ok(Json(NotesDeleted { receipts, total }))
}

/// `GET /voice-notes/attention`
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Attention {
	/// The takes that need attention, newest recorded first, at most
	/// `voice_repo::attention::LISTED`.
	pub takes: Vec<TakeNeedingAttention>,
	/// How many takes need attention in all.
	pub total: i64,
}

/// `GET /voice-notes/attention`: the caller's takes home could not hear and
/// the owner has not reconciled yet (paulgsc/server#912, HEARD3), for the
/// phone's reconciliation page.
///
/// Every note home holds, of any kind, whose newest verdict (HEARD1) is
/// `garbled`, `failed` or `nothing_said` and that no act answers yet
/// (`voice_repo::attention::needing`): its id, kind, `ref`, when it was
/// recorded, what home heard in it (null when no attempt ended it), that
/// verdict, codes and signals, and `hearAgain` (paulgsc/some-ui#3339):
/// `open` when `hear-again` would be taken now, `hearing` while home hears
/// it again, `askedAt`, and `nextAt` while the snooze lasts. Its `of` and
/// `ref` are the take's source, as the take library keeps them (a Studio
/// take's `<project>:<shot>:<take>`). A take home hears again leaves the
/// list, and the verdict it answered is skipped, until its fresh key's
/// verdict comes (`GET /voice-notes/takes` says it is being heard). Not paged: the newest
/// `voice_repo::attention::LISTED` and how many in all, read in one
/// transaction so the two agree. Reads only, and no audio; the span skips
/// every argument, so no word reaches a log line.
///
/// # Errors
/// 401 without a session, 403 for a browser's (only a paired phone reads
/// it), and 500 for a storage failure or a verdict that does not read back.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_attention_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_attention(paired: Paired, State(db): State<SqlitePool>, State(Hears(hears)): State<Hears>) -> Result<Json<Attention>, FileHostError> {
	let mut tx = db.begin().await?;
	let (plain, verbatim) = crate::transcribe::keys();
	let keys = voice_repo::transcript::Keys {
		plain: &plain,
		verbatim: &verbatim,
	};
	let (takes, total) = voice_repo::attention::needing(&mut tx, paired.subject.as_str(), hears.then_some(keys), &now())
		.await
		.map_err(refusal)?;
	tx.commit().await?;
	Ok(Json(Attention { takes, total }))
}

/// `POST /voice-notes/:id/attention`'s body: the act.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AttentionBody {
	act: String,
}

/// `POST /voice-notes/:id/attention`
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Reconciled {
	/// `recorded`, or `unchanged` when this act already answers the verdict.
	pub change: &'static str,
	/// The act, as the phone sent it.
	pub act: &'static str,
	/// The verdict it answers.
	pub verdict: voice_repo::verdict::Verdict,
}

/// What an act on a take that asks for none answers with.
const NOTHING_ASKED: &str = "home heard this take, or has not judged it yet: there is nothing to reconcile";

/// What a request to hear again a take home has not judged yet answers with.
const NOT_JUDGED: &str = "home has not judged this take yet: it is still hearing it the first time";

/// What a request to hear again a take home would not hear answers with.
const NOT_HEARABLE: &str = "home would not hear this take again: its recording was let go, or it was set aside";

/// What a request to hear a take again answers with on a home that runs no
/// transcriber.
const NOT_HEARING: &str = "home isn't hearing takes right now: its transcriber is off";

/// What a request to hear a take again inside the snooze answers with; its
/// `details.nextAt` says when it may be asked.
const SNOOZED: &str = "home was asked to hear this take again a short while ago: ask again from nextAt";

/// `POST /voice-notes/:id/attention`: the owner's act on their take `id`
/// that home could not hear (paulgsc/server#912, HEARD3).
///
/// The body is `{"act": "keep" | "again" | "hear-again"}`: the owner keeps
/// the take as it is, will record it again, or asks home to hear it again
/// (paulgsc/some-ui#3339): any take home has judged, a heard one included,
/// gets a fresh transcription, a new key with a fresh set of the
/// transcriber's attempts. Asked at most once per
/// `voice_repo::attention::HEAR_AGAIN_SNOOZE` on a take: inside it, a `409`
/// whose `details.nextAt` says when; on a take home would not hear (its
/// recording let go, or set aside), or while home runs no transcriber, a
/// `409`. While home hears it again its old words stay as they were, marked
/// `hearAgain.hearing`; the fresh words replace them once heard, and if every
/// fresh attempt fails the old words stay (the owner, 2026-11-22). The act answers the take's
/// newest verdict and is appended to `voice_note_attention` with that verdict's key and
/// when home recorded it (`voice_repo::attention::act`): `201` with
/// `change: "recorded"`. Nothing is edited: a different act later is a new
/// row. A retry, the same act on the same verdict, writes nothing and is a
/// `200` with `change: "unchanged"`, so the phone may resend. Deleting the
/// take is `DELETE /voice-notes/:id`, My data's, which records its own act.
///
/// `BEGIN IMMEDIATE`, so the read and the write see one snapshot.
///
/// # Errors
/// 401 without a session, 403 for a browser's or an untrusted origin, 422
/// naming `act` when the body is not one, 404 for a note the caller's
/// subject does not hold, 409 for one whose newest verdict asks for nothing
/// (heard, or not judged yet; for `hear-again`, not judged yet), or, for
/// `hear-again`, one home would not hear or asked within the snooze, and 500
/// for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_attention_post", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn post_attention(
	paired: Paired,
	State(db): State<SqlitePool>,
	State(Hears(hears)): State<Hears>,
	Path(id): Path<String>,
	body: Bytes,
) -> Result<Response, FileHostError> {
	let said = serde_json::from_slice::<AttentionBody>(&body).ok();
	let (act, name) = match said.as_ref().map(|body| body.act.as_str()) {
		Some("keep") => (Act::Kept, "keep"),
		Some("again") => (Act::RecordAgain, "again"),
		Some("hear-again") => (Act::HearAgain, "hear-again"),
		_ => return Err(FileHostError::unprocessable_entity([("act", "keep, again or hear-again")])),
	};
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let acted = if act == Act::HearAgain {
		let (plain, verbatim) = crate::transcribe::keys();
		let keys = voice_repo::transcript::Keys {
			plain: &plain,
			verbatim: &verbatim,
		};
		voice_repo::attention::hear_again(&mut tx, paired.subject.as_str(), &id, hears.then_some(keys), &now()).await
	} else {
		voice_repo::attention::act(&mut tx, paired.subject.as_str(), &id, act, &now()).await
	}
	.map_err(refusal)?;
	tx.commit().await?;
	let (status, change, verdict) = match acted {
		Acted::Recorded(verdict) => (StatusCode::CREATED, "recorded", verdict),
		Acted::Unchanged(verdict) => (StatusCode::OK, "unchanged", verdict),
		Acted::NothingAsked if act == Act::HearAgain => return Err(FileHostError::Conflict(NOT_JUDGED)),
		Acted::NothingAsked => return Err(FileHostError::Conflict(NOTHING_ASKED)),
		Acted::NotHearable(_) => return Err(FileHostError::Conflict(NOT_HEARABLE)),
		Acted::NotHearing(_) => return Err(FileHostError::Conflict(NOT_HEARING)),
		Acted::Snoozed { next_at, .. } => {
			return Err(FileHostError::ConflictNaming {
				reason: SNOOZED,
				details: std::collections::HashMap::from([(std::borrow::Cow::Borrowed("nextAt"), vec![std::borrow::Cow::Owned(next_at)])]),
			})
		}
		Acted::NotHeld => return Err(FileHostError::NotFound),
	};
	Ok((status, Json(Reconciled { change, act: name, verdict })).into_response())
}

/// `POST /voice-notes/:id/fast-track`'s body: whether to put the take first.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FastTrackBody {
	fast: bool,
}

/// `POST /voice-notes/:id/fast-track`
#[derive(Debug, Serialize)]
pub(crate) struct FastTracked {
	/// `recorded`, or `unchanged` when the take's newest act already says so.
	pub change: &'static str,
	/// Whether the take is fast-tracked now.
	pub fast: bool,
}

/// What putting first a take home has already heard answers with.
const ALREADY_HEARD: &str = "home has already heard this take: there is nothing to put first";

/// What putting first a take home is not going to hear answers with.
const NOT_WAITING: &str = "home won't hear this take as it stands (set aside, its recording let go, or every attempt spent)";

/// `POST /voice-notes/:id/fast-track`: the owner puts their take `id` at the
/// front of the transcriber's line, or takes that back (paulgsc/server#1090,
/// paulgsc/server#1091).
///
/// The body is `{"fast": true | false}`. The act is appended to
/// `voice_note_fast_track` (`voice_repo::fast_track::act`): `201` with
/// `change: "recorded"`. A retry, the act the take's newest already is,
/// writes nothing and is a `200` with `change: "unchanged"`. A mark is one
/// try: while the queue's model has never tried the note, it is heard before
/// every other waiting note but the one the contention guard is excusing,
/// and the lane's give does not hold that try (the owner's ruling on #1090,
/// 2026-11-21); once tried, or marked again after a try, it waits behind
/// every note tried fewer times, ahead of those tried as often that no one
/// waits on (`voice_repo::transcript::waiting_first`). Any kind of the
/// caller's notes may be marked.
///
/// `BEGIN IMMEDIATE`, so the read and the write see one snapshot.
///
/// # Errors
/// 401 without a session, 403 for a browser's or an untrusted origin, 422
/// naming `fast` when the body is not one, 404 for a note the caller's
/// subject does not hold, 409 for one home has already heard or found
/// silent (either act), or, for `fast: true` only, won't hear as it stands
/// (set aside, its recording let go, every attempt spent; a model bump can
/// change it), and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "voice_fast_track_post", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn post_fast_track(paired: Paired, State(db): State<SqlitePool>, Path(id): Path<String>, body: Bytes) -> Result<Response, FileHostError> {
	let Some(FastTrackBody { fast }) = serde_json::from_slice::<FastTrackBody>(&body).ok() else {
		return Err(FileHostError::unprocessable_entity([("fast", "true or false")]));
	};
	let act = if fast { FastAct::Fast } else { FastAct::Cancel };
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let (plain, verbatim) = crate::transcribe::keys();
	let keys = voice_repo::transcript::Keys {
		plain: &plain,
		verbatim: &verbatim,
	};
	let acted = voice_repo::fast_track::act(&mut tx, paired.subject.as_str(), &id, act, keys, crate::transcribe::pass::ATTEMPTS, &now())
		.await
		.map_err(refusal)?;
	tx.commit().await?;
	let (status, change) = match acted {
		FastActed::Recorded => (StatusCode::CREATED, "recorded"),
		FastActed::Unchanged => (StatusCode::OK, "unchanged"),
		FastActed::Ended => return Err(FileHostError::Conflict(ALREADY_HEARD)),
		FastActed::NotWaiting => return Err(FileHostError::Conflict(NOT_WAITING)),
		FastActed::NotHeld => return Err(FileHostError::NotFound),
	};
	Ok((status, Json(FastTracked { change, fast })).into_response())
}

#[cfg(test)]
mod tests {
	//! Through the real router, with real phone sessions (bearer tokens, as a
	//! paired phone sends) and a browser's.

	use crate::auth::{
		cookie::{Carrier, SessionToken},
		now, AuthContext,
	};
	use crate::meaning::MeaningContext;
	use crate::routes::table::Module;
	use axum::{
		body::Body,
		extract::FromRef,
		http::{
			header::{AUTHORIZATION, CONTENT_TYPE, COOKIE},
			HeaderName, Method, Request, StatusCode,
		},
		Router,
	};
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use tower::ServiceExt;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const B: &str = "subject-b";
	const NOTE: &str = "/voice-notes/n1?of=reflection&ref=session-7f2a&at=2026-10-24T20:10:00-07:00";
	const TAKE: &[u8] = b"opus frames";
	const SMALL: &str = "ggml-small-q5_1.bin";
	/// SHA-256 of `TAKE`.
	const TAKE_SHA256: &str = "23db732c0eb6cefc9a7cccf43093477df991eb223245bb88e8221a6bd59837a8";

	#[derive(Clone)]
	struct TestState {
		pool: SqlitePool,
		auth: AuthContext,
		meaning: Option<MeaningContext>,
		outbox: crate::mailbox::Outbox,
		/// Whether its home runs the transcriber.
		hears: bool,
		/// Where what uses a take is read from.
		uses: crate::take_uses::UsesFrom,
	}

	impl FromRef<TestState> for crate::take_uses::UsesFrom {
		fn from_ref(state: &TestState) -> Self {
			state.uses.clone()
		}
	}

	impl FromRef<TestState> for crate::transcribe::Hears {
		fn from_ref(state: &TestState) -> Self {
			Self(state.hears)
		}
	}

	impl FromRef<TestState> for Option<MeaningContext> {
		fn from_ref(state: &TestState) -> Self {
			state.meaning.clone()
		}
	}

	impl FromRef<TestState> for SqlitePool {
		fn from_ref(state: &TestState) -> Self {
			state.pool.clone()
		}
	}

	impl FromRef<TestState> for crate::mailbox::Outbox {
		fn from_ref(state: &TestState) -> Self {
			state.outbox.clone()
		}
	}

	impl FromRef<TestState> for AuthContext {
		fn from_ref(state: &TestState) -> Self {
			state.auth.clone()
		}
	}

	fn module() -> Module<TestState> {
		crate::routes::voice::voice()
	}

	async fn state() -> TestState {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			pool,
			meaning: None,
			outbox: crate::mailbox::Outbox::default(),
			hears: true,
			uses: crate::take_uses::UsesFrom {
				essays: Vec::new(),
				configured: None,
			},
		}
	}

	/// An account for `subject` and a live session on it, carried as `carrier`
	/// carries it: the header a request sends it in.
	async fn session(state: &TestState, subject: &str, carrier: Carrier) -> (HeaderName, String) {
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

	async fn put(app: &Router, path: &str, auth: Option<&(HeaderName, String)>, content_type: &str, body: &[u8]) -> (StatusCode, Value) {
		let mut request = Request::builder().method(Method::PUT).uri(path).header(CONTENT_TYPE, content_type);
		if let Some((name, value)) = auth {
			request = request.header(name, value);
		}
		let response = app.clone().oneshot(request.body(Body::from(body.to_vec())).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	fn held(change: &str) -> Value {
		json!({
			"change": change,
			"note": {
				"id": "n1", "of": "reflection", "ref": "session-7f2a", "at": "2026-10-25T03:10:00.000Z",
				"contentType": "audio/webm", "size": TAKE.len(), "sha256": TAKE_SHA256
			}
		})
	}

	#[tokio::test]
	async fn the_route_needs_a_session_and_a_trusted_origin() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(module().descriptors().count(), 17);
		// A route named under `/voice-notes/` takes that name from the notes'
		// ids, so `voice_repo` must refuse it as one (`ROUTE_NAMES`).
		for route in module().descriptors() {
			let name = route.path.strip_prefix("/voice-notes/").unwrap();
			if !name.contains('/') && !name.starts_with(':') {
				assert!(!voice_repo::is_note_id(name), "{name} is a route and must not be a note's id");
			}
		}
		assert_eq!(put(&app, NOTE, None, "audio/webm", TAKE).await.0, StatusCode::UNAUTHORIZED);
		let request = Request::builder()
			.method(Method::PUT)
			.uri(NOTE)
			.header(&phone.0, &phone.1)
			.header(CONTENT_TYPE, "audio/webm")
			.header("origin", "https://evil.app.test")
			.header("sec-fetch-site", "cross-site")
			.body(Body::from(TAKE))
			.unwrap();
		assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
	}

	/// The phone's round: a note added, the same note unchanged, its audio
	/// kept byte for byte, and a browser session on the same account seeing
	/// the same note as held.
	#[tokio::test]
	async fn a_paired_phone_sends_a_note_home_once() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let app = app(state);

		let (status, answer) = put(&app, NOTE, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
		assert_eq!(status, StatusCode::OK, "{answer}");
		assert_eq!(answer, held("added"));
		assert_eq!(put(&app, NOTE, Some(&phone), "audio/webm", TAKE).await, (StatusCode::OK, held("unchanged")));
		assert_eq!(put(&app, NOTE, Some(&browser), "audio/webm", TAKE).await.1["change"], "unchanged");

		let audio: Vec<u8> = sqlx::query_scalar("SELECT body FROM voice_note_audio WHERE subject_id = ?1 AND note_id = 'n1'")
			.bind(A)
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(audio, TAKE);
	}

	/// A note that breaks a rule is a 422 naming each field, another note
	/// under a held id is a 409, and one subject's notes are never another's.
	#[tokio::test]
	async fn refusals_name_their_fields_and_notes_stay_apart() {
		let state = state().await;
		let pool = state.pool.clone();
		let a = session(&state, A, Carrier::Bearer).await;
		let b = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(put(&app, NOTE, Some(&a), "audio/webm", TAKE).await.0, StatusCode::OK);

		let named = |answer: (StatusCode, Value)| {
			assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.1);
			let mut fields: Vec<String> = answer.1["error"]["details"].as_object().unwrap().keys().cloned().collect();
			fields.sort();
			fields
		};
		assert_eq!(
			named(put(&app, "/voice-notes/n2?of=diary&at=soon", Some(&a), "video/mp4", b"").await),
			["at", "body", "contentType", "of", "ref"]
		);
		assert_eq!(
			named(
				put(
					&app,
					"/voice-notes/n2?of=jobs&ref=pick-1&at=2026-10-25T03:10:00Z",
					Some(&a),
					"audio/ogg",
					&vec![0; voice_repo::NOTE_CEILING + 1]
				)
				.await
			),
			["body"]
		);

		let (status, answer) = put(&app, NOTE, Some(&a), "audio/webm", b"another take").await;
		assert_eq!(status, StatusCode::CONFLICT, "{answer}");
		assert_eq!(answer["error"]["code"], "conflict");

		assert_eq!(put(&app, NOTE, Some(&b), "audio/webm", b"another take").await.1["change"], "added", "B's ids are B's");
		let held: Vec<(String, i64)> = sqlx::query_as("SELECT subject_id, size FROM voice_note ORDER BY subject_id")
			.fetch_all(&pool)
			.await
			.unwrap();
		let take = i64::try_from(TAKE.len()).unwrap();
		assert_eq!(held, [(A.to_owned(), take), (B.to_owned(), 12)], "nothing refused was written");
	}

	/// A Studio take is sent home as any note is, and is held said for
	/// `studio`; its own rules are `voice_repo`'s tests.
	#[tokio::test]
	async fn a_studio_take_reaches_home_as_a_note() {
		const TAKE_PATH: &str = "/voice-notes/t1?of=studio&ref=build-journal-ep04:s3:2&at=2026-10-30T18:20:00Z";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);

		let (status, answer) = put(&app, TAKE_PATH, Some(&phone), "audio/mp4", TAKE).await;
		assert_eq!(status, StatusCode::OK, "{answer}");
		assert_eq!(
			answer,
			json!({
				"change": "added",
				"note": {
					"id": "t1", "of": "studio", "ref": "build-journal-ep04:s3:2", "at": "2026-10-30T18:20:00.000Z",
					"contentType": "audio/mp4", "size": TAKE.len(), "sha256": TAKE_SHA256
				}
			})
		);
		let held: (String, String) = sqlx::query_as("SELECT of_kind, of_ref FROM voice_note WHERE subject_id = ?1 AND note_id = 't1'")
			.bind(A)
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(held, (String::from("studio"), String::from("build-journal-ep04:s3:2")));
	}

	async fn get(app: &Router, path: &str, auth: Option<&(HeaderName, String)>) -> (StatusCode, Value) {
		let mut request = Request::builder().method(Method::GET).uri(path);
		if let Some((name, value)) = auth {
			request = request.header(name, value);
		}
		let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	/// `GET /voice-notes/:id/day` answers only a paired phone, only for its
	/// own note of kind `day`, and refuses a `now` that is no minute of the
	/// day. (A day note's own states: `a_day_note_is_read_into_clock_rows_once_heard`.)
	#[tokio::test]
	async fn the_day_read_is_a_paired_phones_and_a_day_notes_only() {
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let app = app(state);
		assert_eq!(put(&app, NOTE, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);
		assert_eq!(get(&app, "/voice-notes/n1/day", None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(get(&app, "/voice-notes/n1/day", Some(&browser)).await.0, StatusCode::FORBIDDEN, "Clock is the APK's");
		assert_eq!(get(&app, "/voice-notes/n1/day", Some(&phone)).await.0, StatusCode::NOT_FOUND, "a reflection is no day note");
		assert_eq!(get(&app, "/voice-notes/n9/day", Some(&phone)).await.0, StatusCode::NOT_FOUND);
		assert_eq!(get(&app, "/voice-notes/n1/day", Some(&other)).await.0, StatusCode::NOT_FOUND);
		for now in ["0", "1439"] {
			let path = String::from("/voice-notes/n1/day?now=") + now;
			assert_eq!(get(&app, &path, Some(&phone)).await.0, StatusCode::NOT_FOUND, "now={now} is a minute of the day");
		}
		for now in ["-1", "1440", "x", ""] {
			let (status, answer) = get(&app, &(String::from("/voice-notes/n1/day?now=") + now), Some(&phone)).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "now={now}");
			assert!(answer.to_string().contains("now"), "{answer}");
		}
	}

	async fn post(app: &Router, path: &str, auth: Option<&(HeaderName, String)>, body: &Value) -> (StatusCode, Value) {
		let mut request = Request::builder().method(Method::POST).uri(path).header(CONTENT_TYPE, "application/json");
		if let Some((name, value)) = auth {
			request = request.header(name, value);
		}
		let response = app.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	async fn remove(app: &Router, path: &str, auth: &(HeaderName, String)) -> (StatusCode, Value) {
		let request = Request::builder().method(Method::DELETE).uri(path).header(&auth.0, &auth.1);
		let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	/// Home's ending of `model` on `subject`'s note `id`, judged `verdict`
	/// (with `reasons`), at `at`: heard words for `heard` and `garbled`, else
	/// silence.
	async fn judged(pool: &SqlitePool, id: &str, model: &str, verdict: &str, reasons: &str, at: &str) {
		let spoke = verdict == "heard" || verdict == "garbled";
		sqlx::query(
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, ?2, ?3, 'e', 1, ?4, ?5, ?6, 1000, ?7, 1, ?8)",
		)
		.bind(A)
		.bind(id)
		.bind(model)
		.bind(if spoke { "heard" } else { "silent" })
		.bind(spoke.then_some("en"))
		.bind(spoke.then_some(0.9))
		.bind(spoke.then_some("mumble"))
		.bind(at)
		.execute(pool)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at)
			 VALUES (?1, ?2, ?3, 1, 'heard-1', ?4, ?5, ?6, ?7)",
		)
		.bind(A)
		.bind(id)
		.bind(model)
		.bind(verdict)
		.bind(reasons)
		.bind(spoke.then_some(1000))
		.bind(at)
		.execute(pool)
		.await
		.unwrap();
	}

	/// HEARD3 (paulgsc/server#912): a take home could not hear is listed with
	/// its verdict until the owner acts on it; an act is a 201, a retry a 200
	/// that writes nothing, a heard take a 409; and a take deleted from My
	/// data leaves the list while its verdict and acts stay. A browser's
	/// session is a 403, another subject's take a 404.
	#[tokio::test]
	async fn the_owner_reconciles_a_take_home_could_not_hear() {
		const ATTENTION: &str = "/voice-notes/attention";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		for path in [NOTE, "/voice-notes/t1?of=studio&ref=ep05:s1:1&at=2026-11-12T18:20:00Z"] {
			assert_eq!(put(&app, path, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);
		}
		judged(&pool, "n1", "m", "garbled", "low_confidence sparse", "2026-11-14T00:00:00Z").await;
		judged(&pool, "t1", "m", "nothing_said", "", "2026-11-14T00:00:00Z").await;

		assert_eq!(get(&app, ATTENTION, None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(get(&app, ATTENTION, Some(&browser)).await.0, StatusCode::FORBIDDEN, "a paired phone's only");
		let (status, listed) = get(&app, ATTENTION, Some(&phone)).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(listed["total"], json!(2));
		let takes = listed["takes"].as_array().unwrap();
		assert_eq!(
			takes.iter().map(|take| take["id"].clone()).collect::<Vec<_>>(),
			[json!("t1"), json!("n1")],
			"newest recorded first"
		);
		let n1 = takes.get(1).unwrap();
		assert_eq!(
			(&n1["of"], &n1["ref"], &n1["recordedAt"]),
			(&json!("reflection"), &json!("session-7f2a"), &json!("2026-10-25T03:10:00.000Z"))
		);
		assert_eq!(n1["heard"]["text"], json!("mumble"));
		assert_eq!(n1["verdict"]["kind"], json!("garbled"));
		assert_eq!(n1["verdict"]["reasons"], json!(["low_confidence", "sparse"]));
		assert_eq!(takes.first().unwrap()["verdict"]["kind"], json!("nothing_said"));
		assert_eq!(get(&app, ATTENTION, Some(&other)).await.1, json!({ "takes": [], "total": 0 }));

		let keep = json!({ "act": "keep" });
		assert_eq!(post(&app, "/voice-notes/n1/attention", Some(&other), &keep).await.0, StatusCode::NOT_FOUND);
		for bad in [json!({ "act": "delete" }), json!({}), json!({ "act": "keep", "more": 1 })] {
			assert_eq!(
				post(&app, "/voice-notes/n1/attention", Some(&phone), &bad).await.0,
				StatusCode::UNPROCESSABLE_ENTITY,
				"{bad}"
			);
		}
		let (status, answer) = post(&app, "/voice-notes/n1/attention", Some(&phone), &keep).await;
		assert_eq!((status, &answer["change"], &answer["act"]), (StatusCode::CREATED, &json!("recorded"), &json!("keep")));
		assert_eq!(answer["verdict"]["kind"], json!("garbled"));
		let (status, again) = post(&app, "/voice-notes/n1/attention", Some(&phone), &keep).await;
		assert_eq!((status, &again["change"]), (StatusCode::OK, &json!("unchanged")), "a retry writes nothing");
		let (status, _) = post(&app, "/voice-notes/n1/attention", Some(&phone), &json!({ "act": "again" })).await;
		assert_eq!(status, StatusCode::CREATED, "a later act is a new row");
		let acts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note_attention").fetch_one(&pool).await.unwrap();
		assert_eq!(acts, 2);
		assert_eq!(get(&app, ATTENTION, Some(&phone)).await.1["total"], json!(1));

		// My data's delete takes the Studio take off the list, as an act.
		let (status, receipt) = remove(&app, "/voice-notes/t1", &phone).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(receipt["receipt"]["stayed"], json!(["verdict", "reconciliation"]));
		assert_eq!(get(&app, ATTENTION, Some(&phone)).await.1, json!({ "takes": [], "total": 0 }));
		assert_eq!(post(&app, "/voice-notes/t1/attention", Some(&phone), &keep).await.0, StatusCode::NOT_FOUND, "gone");
		let kept: (i64, i64) = sqlx::query_as(
			"SELECT (SELECT COUNT(*) FROM voice_transcript_verdict WHERE note_id = 't1'),
			        (SELECT COUNT(*) FROM voice_note_attention WHERE note_id = 't1' AND act = 'deleted')",
		)
		.fetch_one(&pool)
		.await
		.unwrap();
		assert_eq!(kept, (1, 1), "its verdict and the act stay");

		// Any kind home could not hear may be deleted (paulgsc/some-ui#3076).
		assert_eq!(
			put(
				&app,
				"/voice-notes/n2?of=reflection&ref=session-7f2b&at=2026-10-26T20:10:00Z",
				Some(&phone),
				"audio/webm",
				TAKE
			)
			.await
			.0,
			StatusCode::OK
		);
		judged(&pool, "n2", "m", "nothing_said", "", "2026-11-14T00:00:00Z").await;
		let (status, gone) = remove(&app, "/voice-notes/n2", &phone).await;
		assert_eq!((status, &gone["receipt"]["of"]), (StatusCode::OK, &json!("reflection")), "an unheard reflection goes");

		// A take heard since asks for nothing, and a heard reflection is kept.
		judged(&pool, "n1", "better", "heard", "", "2026-11-15T00:00:00Z").await;
		assert_eq!(post(&app, "/voice-notes/n1/attention", Some(&phone), &keep).await.0, StatusCode::CONFLICT);
		assert_eq!(remove(&app, "/voice-notes/n1", &phone).await.0, StatusCode::CONFLICT, "heard: kept for good");
	}

	/// paulgsc/server#1090: a paired phone puts its own take first and takes
	/// it back; a retry changes nothing, another's take is not found, a bad
	/// body is refused, and a take home has heard is not put first.
	#[tokio::test]
	async fn the_owner_puts_a_take_first_and_takes_it_back() {
		const FAST: &str = "/voice-notes/t1/fast-track";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		let path = "/voice-notes/t1?of=studio&ref=ep05:s1:1&at=2026-11-12T18:20:00Z";
		assert_eq!(put(&app, path, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);
		let fast = json!({ "fast": true });

		assert_eq!(post(&app, FAST, None, &fast).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(post(&app, FAST, Some(&browser), &fast).await.0, StatusCode::FORBIDDEN, "a paired phone's only");
		assert_eq!(post(&app, FAST, Some(&other), &fast).await.0, StatusCode::NOT_FOUND, "A's take is A's");
		for bad in [json!({}), json!({ "fast": "yes" }), json!({ "fast": true, "extra": 1 })] {
			assert_eq!(post(&app, FAST, Some(&phone), &bad).await.0, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
		}
		assert_eq!(
			post(&app, FAST, Some(&phone), &fast).await,
			(StatusCode::CREATED, json!({ "change": "recorded", "fast": true }))
		);
		assert_eq!(
			post(&app, FAST, Some(&phone), &fast).await,
			(StatusCode::OK, json!({ "change": "unchanged", "fast": true }))
		);
		let back = json!({ "fast": false });
		assert_eq!(
			post(&app, FAST, Some(&phone), &back).await,
			(StatusCode::CREATED, json!({ "change": "recorded", "fast": false }))
		);

		hear(&pool, A, "t1", "m", voice_repo::transcript::Outcome::Silent, "2026-11-14T00:00:00Z").await;
		assert_eq!(post(&app, FAST, Some(&phone), &fast).await.0, StatusCode::CONFLICT, "heard: nothing to put first");
	}

	/// `model`'s failed attempt `n` on `id`, judged `failed` when `last`.
	async fn failed(pool: &SqlitePool, id: &str, model: &str, n: i64, last: bool, at: &str) {
		sqlx::query(
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, took_ms, heard_at)
			 VALUES (?1, ?2, ?3, 'e', ?4, 'deadline', 1, ?5)",
		)
		.bind(A)
		.bind(id)
		.bind(model)
		.bind(n)
		.bind(at)
		.execute(pool)
		.await
		.unwrap();
		if last {
			sqlx::query(
				"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at)
				 VALUES (?1, ?2, ?3, ?4, 'heard-1', 'failed', 'deadline', ?5)",
			)
			.bind(A)
			.bind(id)
			.bind(model)
			.bind(n)
			.bind(at)
			.execute(pool)
			.await
			.unwrap();
		}
	}

	/// paulgsc/some-ui#3339: the owner asks home to hear a failed take again.
	/// It is a 201 that takes it off the list while home hears it again (the
	/// takes read says so), a resend a 200, a garbled take a 201 too,
	/// and, once the fresh set has failed too and the take is back, a second
	/// ask inside the snooze a 409 naming `nextAt`.
	#[tokio::test]
	async fn the_owner_asks_home_to_hear_a_failed_take_again_once_per_snooze() {
		const ATTENTION: &str = "/voice-notes/attention";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		for path in [NOTE, "/voice-notes/t1?of=studio&ref=ep05:s1:1&at=2026-11-12T18:20:00Z"] {
			assert_eq!(put(&app, path, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);
		}
		for n in 1..=3 {
			failed(&pool, "t1", "m", n, n == 3, "2026-11-14T00:00:00Z").await;
		}
		judged(&pool, "n1", "m", "garbled", "low_confidence", "2026-11-14T00:00:00Z").await;
		let again = json!({ "act": "hear-again" });

		let listed = get(&app, ATTENTION, Some(&phone)).await.1;
		let t1 = listed["takes"].as_array().unwrap().iter().find(|take| take["id"] == "t1").unwrap().clone();
		assert_eq!(t1["hearAgain"], json!({ "open": true, "hearing": false, "askedAt": null, "nextAt": null }));
		assert_eq!((&t1["of"], &t1["ref"]), (&json!("studio"), &json!("ep05:s1:1")), "its source, as the take carries it");
		let n1 = listed["takes"].as_array().unwrap().iter().find(|take| take["id"] == "n1").unwrap().clone();
		assert_eq!(n1["hearAgain"]["open"], json!(true), "a garbled take may be heard again too (C924)");

		let (status, answer) = post(&app, "/voice-notes/t1/attention", Some(&phone), &again).await;
		assert_eq!((status, &answer["change"], &answer["act"]), (StatusCode::CREATED, &json!("recorded"), &json!("hear-again")));
		assert_eq!(post(&app, "/voice-notes/t1/attention", Some(&phone), &again).await.0, StatusCode::OK, "a resend");
		let listed = get(&app, ATTENTION, Some(&phone)).await.1;
		assert!(
			listed["takes"].as_array().unwrap().iter().all(|take| take["id"] != "t1"),
			"answered, and being heard again: off the list"
		);
		let library = get(&app, "/voice-notes/takes", Some(&phone)).await.1;
		let t1 = library["takes"].as_array().unwrap().iter().find(|take| take["id"] == "t1").unwrap().clone();
		assert_eq!(
			(&t1["hearAgain"]["hearing"], &t1["hearAgain"]["open"], &t1["verdict"]["kind"]),
			(&json!(true), &json!(false), &json!("failed")),
			"the takes read says home is hearing it again, the verdict it had still shown (answer (b))"
		);
		assert!(t1["hearAgain"]["nextAt"].is_string());
		assert_eq!(
			post(&app, "/voice-notes/n1/attention", Some(&phone), &again).await.0,
			StatusCode::CREATED,
			"garbled: heard again under a fresh key"
		);

		// Its fresh set fails too: back on the list, asked again inside the
		// snooze.
		// Heard again under the key home hears with, `+again1`.
		let fresh = crate::transcribe::keys().0 + "+again1";
		for n in 1..=3 {
			failed(&pool, "t1", &fresh, n, n == 3, "2026-11-14T01:00:00Z").await;
		}
		let listed = get(&app, ATTENTION, Some(&phone)).await.1;
		let t1 = listed["takes"].as_array().unwrap().iter().find(|take| take["id"] == "t1").unwrap().clone();
		assert_eq!((&t1["hearAgain"]["hearing"], &t1["hearAgain"]["open"]), (&json!(false), &json!(false)), "snoozed");
		let (status, refused) = post(&app, "/voice-notes/t1/attention", Some(&phone), &again).await;
		assert_eq!((status, &refused["error"]["code"]), (StatusCode::CONFLICT, &json!("conflict")));
		assert!(refused["error"]["details"]["nextAt"][0].is_string(), "{refused}");
		let acts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note_attention WHERE act = 'hear_again' AND note_id = 't1'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(acts, 1, "a refusal writes nothing");
	}

	/// Round 4 of paulgsc/some-ui#3339: on a home that runs no transcriber, a
	/// request to hear a take again is refused and the take is never offered
	/// one, nor read as "being heard again", since nothing would hear it.
	#[tokio::test]
	async fn a_home_that_runs_no_transcriber_is_never_asked_to_hear_a_take_again() {
		let state = TestState { hears: false, ..state().await };
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(
			put(&app, "/voice-notes/t1?of=studio&ref=ep05:s1:1&at=2026-11-12T18:20:00Z", Some(&phone), "audio/webm", TAKE)
				.await
				.0,
			StatusCode::OK
		);
		for n in 1..=3 {
			failed(&pool, "t1", "m", n, n == 3, "2026-11-14T00:00:00Z").await;
		}
		let listed = get(&app, "/voice-notes/attention", Some(&phone)).await.1;
		assert_eq!(listed["takes"][0]["hearAgain"]["open"], json!(false), "{listed}");
		let (status, refused) = post(&app, "/voice-notes/t1/attention", Some(&phone), &json!({ "act": "hear-again" })).await;
		assert_eq!(status, StatusCode::CONFLICT, "{refused}");
		let acts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note_attention").fetch_one(&pool).await.unwrap();
		assert_eq!(acts, 0, "nothing written");
	}

	/// CONVEYOR1 (paulgsc/some-ui epic #2872): a take lands in the oven, moves
	/// only from where it is, a retry changes nothing, and the station lists
	/// follow. Another subject's take, an unknown one and a bad move are
	/// refused and write nothing.
	#[tokio::test]
	async fn the_owner_moves_a_take_along_the_conveyor() {
		const TAKE_PATH: &str = "/voice-notes/t1?of=studio&ref=ep05:s1:1&at=2026-11-12T18:20:00Z";
		const STATION: &str = "/voice-notes/t1/station";
		let wake = std::sync::Arc::new(crate::mailbox::bell::Wake::default());
		let state = TestState {
			outbox: crate::mailbox::Outbox::waking(std::sync::Arc::clone(&wake)),
			..state().await
		};
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(put(&app, TAKE_PATH, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);
		let written = || async { sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM studio_take_move").fetch_one(&pool).await.unwrap() };

		assert_eq!(get(&app, STATION, None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(
			get(&app, STATION, Some(&phone)).await,
			(StatusCode::OK, json!({ "id": "t1", "station": "in-the-oven", "seq": 0, "labels": [], "history": [] }))
		);
		assert_eq!(
			get(&app, "/voice-notes/conveyor?station=in-the-oven", Some(&phone)).await,
			(
				StatusCode::OK,
				json!({ "station": "in-the-oven", "total": 1, "takes": [
					{ "id": "t1", "ref": "ep05:s1:1", "recordedAt": "2026-11-12T18:20:00.000Z", "movedAt": null, "seq": 0, "labels": [], "issue": null, "unpicked": false }
				] })
			)
		);
		for bad in ["/voice-notes/conveyor", "/voice-notes/conveyor?station=oven"] {
			let (status, refused) = get(&app, bad, Some(&phone)).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
			assert!(refused["error"]["details"]["station"].is_array(), "{refused}");
		}

		let first = json!({ "seq": 0, "from": "in-the-oven", "to": "cooking", "at": "2026-11-13T01:00:00-08:00", "labels": ["hook"], "comment": "opener?" });
		assert_eq!(post(&app, STATION, None, &first).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(get(&app, STATION, Some(&other)).await.0, StatusCode::NOT_FOUND, "A's take is not B's");
		assert_eq!(post(&app, STATION, Some(&other), &first).await.0, StatusCode::NOT_FOUND);
		assert_eq!(post(&app, "/voice-notes/t9/station", Some(&phone), &first).await.0, StatusCode::NOT_FOUND);
		let (status, refused) = post(&app, STATION, Some(&phone), &json!({ "from": "cooking" })).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(refused["error"]["details"]["body"].is_array(), "{refused}");
		let (status, refused) = post(&app, STATION, Some(&phone), &json!({ "seq": 0, "from": "cooking", "to": "in-the-oven", "at": "soon" })).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(refused["error"]["details"]["to"].is_array() && refused["error"]["details"]["at"].is_array(), "{refused}");
		assert_eq!(written().await, 0, "nothing refused was written");

		let expected = json!({
			"id": "t1", "station": "cooking", "seq": 1, "labels": ["hook"],
			"history": [{
				"seq": 1, "from": "in-the-oven", "to": "cooking", "at": "2026-11-13T09:00:00.000Z",
				"labels": ["hook"], "comment": "opener?", "issue": null, "unpicked": false, "storedAt": "x"
			}]
		});
		let normalised = |mut body: Value| {
			body["take"]["history"][0]["storedAt"] = json!("x");
			body
		};
		let (status, body) = post(&app, STATION, Some(&phone), &first).await;
		assert_eq!((status, normalised(body)), (StatusCode::OK, json!({ "change": "moved", "take": expected })));
		let (status, body) = post(&app, STATION, Some(&phone), &first).await;
		assert_eq!((status, normalised(body)), (StatusCode::OK, json!({ "change": "unchanged", "take": expected })), "a retry");
		assert_eq!(written().await, 1);

		let behind = json!({ "seq": 0, "from": "in-the-oven", "to": "canned", "at": "2026-11-13T10:00:00Z" });
		let (status, refused) = post(&app, STATION, Some(&phone), &behind).await;
		assert_eq!(status, StatusCode::CONFLICT);
		assert_eq!(refused["error"]["details"]["station"], json!(["cooking"]), "{refused}");
		assert_eq!(refused["error"]["details"]["seq"], json!(["1"]), "{refused}");
		let ahead = json!({ "seq": 1, "from": "cooking", "to": "canned", "at": "2099-01-01T00:00:00Z" });
		let (status, refused) = post(&app, STATION, Some(&phone), &ahead).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "a clock far ahead of home's");
		assert!(refused["error"]["details"]["at"].is_array(), "{refused}");
		assert_eq!(written().await, 1);
		assert_eq!(wake.take(), None, "only a take ready for pickup wakes the mailbox");

		let ready = json!({ "seq": 1, "from": "cooking", "to": "ready-for-pickup", "at": "2026-11-13T10:00:00Z" });
		assert_eq!(post(&app, STATION, Some(&phone), &ready).await.0, StatusCode::OK);
		// CONVEYOR3: the mailbox's pass files its pickup once heard, now.
		assert_eq!(wake.take(), Some(crate::mailbox::bell::Cause::Local));
		let (status, listed) = get(&app, "/voice-notes/conveyor?station=ready-for-pickup", Some(&phone)).await;
		assert_eq!((status, listed["total"].clone()), (StatusCode::OK, json!(1)));
		assert_eq!(listed["takes"][0]["labels"], json!(["hook"]), "labels carry forward");
		assert_eq!(get(&app, "/voice-notes/conveyor?station=in-the-oven", Some(&phone)).await.1["total"], json!(0));
		assert_eq!(get(&app, "/voice-notes/conveyor?station=ready-for-pickup", Some(&other)).await.1["total"], json!(0));
		let library = get(&app, "/voice-notes/takes", Some(&phone)).await.1;
		assert_eq!(
			(
				library["takes"][0]["station"].clone(),
				library["takes"][0]["stationAt"].clone(),
				library["takes"][0]["stationSeq"].clone()
			),
			(json!("ready-for-pickup"), json!("2026-11-13T10:00:00.000Z"), json!(2)),
			"the take library says where each take is"
		);
	}

	/// HF11 (paulgsc/some-ui#2401): the phone reads which of its takes home
	/// knows Drive holds, its own only, and the id route still takes a note.
	#[tokio::test]
	async fn the_phone_reads_which_of_its_takes_home_knows_drive_holds() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		for path in [
			"/voice-notes/t1?of=studio&ref=ep04:s1:t1&at=2026-10-30T18:20:00Z",
			"/voice-notes/t2?of=studio&ref=ep04:s2:t2&at=2026-10-30T18:21:00Z",
		] {
			let body: &[u8] = if path.contains("t1?") { TAKE } else { b"other frames" };
			assert_eq!(put(&app, path, Some(&phone), "audio/webm", body).await.0, StatusCode::OK);
		}
		let sha256 = vec![String::from(TAKE_SHA256)];
		let listed = voice_repo::on_drive::Listed {
			at: "2026-11-01T09:15:00.000Z",
			name: "drive-takes-20261101T091500Z.json",
			sha256: &sha256,
		};
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(voice_repo::on_drive::record(&mut conn, A, listed, "now").await.unwrap(), 1);
		drop(conn);

		let (status, answer) = get(&app, "/voice-notes/on-drive?ids=t2,t1,nope", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{answer}");
		assert_eq!(answer, json!({ "onDrive": [{ "note": "t1", "listedAt": "2026-11-01T09:15:00.000Z" }] }));
		// Another subject's read finds none of A's.
		assert_eq!(get(&app, "/voice-notes/on-drive?ids=t1", Some(&other)).await.1, json!({ "onDrive": [] }));
		assert_eq!(get(&app, "/voice-notes/on-drive?ids=t1", None).await.0, StatusCode::UNAUTHORIZED);
		let many = vec!["t"; 101].join(",");
		for bad in ["", "?ids=", "?ids=a/b", "?ids=,,", "?ids=t1&ids=t2", "?ids=t1,on-drive"] {
			let path = String::from("/voice-notes/on-drive") + bad;
			assert_eq!(get(&app, &path, Some(&phone)).await.0, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
		}
		let path = String::from("/voice-notes/on-drive?ids=") + &many;
		let (status, refused) = get(&app, &path, Some(&phone)).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		let said = String::from("between 1 and ") + &voice_repo::on_drive::MAX_IDS.to_string() + " of the phone's note ids";
		assert!(refused["error"]["details"]["ids"][0].as_str().unwrap().starts_with(&said), "{refused}");
	}

	/// One attempt by `model` on `subject`'s note `note`, ended at `at`.
	async fn hear(pool: &SqlitePool, subject: &str, note: &str, model: &str, outcome: voice_repo::transcript::Outcome, at: &str) {
		let attempt = voice_repo::transcript::Attempt {
			model,
			engine: "whisper.cpp 1.8.3",
			outcome,
			duration_ms: Some(1_200),
			took_ms: 900,
		};
		let mut conn = pool.acquire().await.unwrap();
		let kept = voice_repo::transcript::keep_attempt(&mut conn, subject, note, &attempt, at).await.unwrap();
		assert!(matches!(kept, voice_repo::transcript::Kept::Added(_)), "{kept:?}");
	}

	fn said(text: &str, language: &str) -> voice_repo::transcript::Outcome {
		voice_repo::transcript::Outcome::Heard {
			language: language.to_owned(),
			language_p: 0.97,
			text: text.to_owned(),
			words: Vec::new(),
		}
	}

	/// MIC10 (paulgsc/some-ui#2428): the phone reads back what home heard in
	/// its own note: null until a model ends it (a failure is not an ending),
	/// then the newest transcript that heard speech, which a later silent
	/// ending does not hide; another subject's note is not found, as an
	/// unknown one is.
	#[tokio::test]
	async fn the_phone_reads_back_what_home_heard_in_its_note() {
		use voice_repo::transcript::Outcome;
		const MEDIUM: &str = "ggml-medium-q5_0.bin";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(put(&app, NOTE, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);

		assert_eq!(get(&app, "/voice-notes/n1/heard", None).await.0, StatusCode::UNAUTHORIZED);
		let (status, unknown) = get(&app, "/voice-notes/n9/heard", Some(&phone)).await;
		assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
		assert_eq!(get(&app, "/voice-notes/on-drive/heard", Some(&phone)).await.0, StatusCode::NOT_FOUND);

		assert_eq!(
			get(&app, "/voice-notes/n1/heard", Some(&phone)).await,
			(StatusCode::OK, json!({ "heard": null, "verdict": null }))
		);
		hear(&pool, A, "n1", SMALL, Outcome::Deadline, "2026-10-25T16:00:00.000Z").await;
		assert_eq!(
			get(&app, "/voice-notes/n1/heard", Some(&phone)).await.1,
			json!({ "heard": null, "verdict": null }),
			"a failed attempt heard nothing"
		);

		hear(&pool, A, "n1", SMALL, said("a small idea", "en"), "2026-10-25T16:05:00.000Z").await;
		let small = json!({
			"heard": { "text": "a small idea", "language": "en", "model": SMALL, "heardAt": "2026-10-25T16:05:00.000Z" },
			"verdict": null
		});
		assert_eq!(get(&app, "/voice-notes/n1/heard", Some(&phone)).await, (StatusCode::OK, small));

		hear(&pool, A, "n1", MEDIUM, said("a smaller idea", "en"), "2026-10-26T09:00:00.000Z").await;
		let medium = json!({
			"heard": { "text": "a smaller idea", "language": "en", "model": MEDIUM, "heardAt": "2026-10-26T09:00:00.000Z" },
			"verdict": null
		});
		assert_eq!(get(&app, "/voice-notes/n1/heard", Some(&phone)).await.1, medium, "the newest transcript is read");
		hear(&pool, A, "n1", "ggml-large.bin", Outcome::Silent, "2026-10-27T09:00:00.000Z").await;
		assert_eq!(get(&app, "/voice-notes/n1/heard", Some(&phone)).await.1, medium, "words are not hidden by a later silence");

		let (status, hidden) = get(&app, "/voice-notes/n1/heard", Some(&other)).await;
		assert_eq!(status, StatusCode::NOT_FOUND, "another subject's note is not theirs to read: {hidden}");
		assert!(!hidden.to_string().contains("idea"), "{hidden}");

		// A note home found silent, and nothing else, reads as heard with no words.
		assert_eq!(put(&app, NOTE, Some(&other), "audio/webm", TAKE).await.0, StatusCode::OK);
		hear(&pool, B, "n1", SMALL, Outcome::Silent, "2026-10-25T17:00:00.000Z").await;
		assert_eq!(
			get(&app, "/voice-notes/n1/heard", Some(&other)).await.1,
			json!({ "heard": { "text": "", "language": null, "model": SMALL, "heardAt": "2026-10-25T17:00:00.000Z" }, "verdict": null })
		);
	}

	/// CLK9 (paulgsc/some-ui#3712): a day note reads `waiting` until home
	/// hears it, then the spec's own sentence as its two rows; a note whose
	/// newest verdict is not `heard` (here `nothing_said`) reads `unheard`
	/// with that verdict and its reasons.
	#[tokio::test]
	async fn a_day_note_is_read_into_clock_rows_once_heard() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		for id in ["d1", "d2"] {
			let path = String::from("/voice-notes/") + id + "?of=day&ref=2026-12-07&at=2026-12-07T21:30:00-08:00";
			assert_eq!(put(&app, &path, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);
		}
		assert_eq!(get(&app, "/voice-notes/d1/day", Some(&phone)).await, (StatusCode::OK, json!({ "state": "waiting" })));

		hear(
			&pool,
			A,
			"d1",
			SMALL,
			said("Slept till half six. Work ran eight to four thirty", "en"),
			"2026-12-08T05:31:00.000Z",
		)
		.await;
		assert_eq!(
			get(&app, "/voice-notes/d1/day?now=1290", Some(&phone)).await,
			(
				StatusCode::OK,
				json!({
					"state": "heard",
					"rows": [
						{ "id": "1", "words": "Slept till half six", "row": "span", "kind": "sleep", "until": 390 },
						{ "id": "2", "words": "Work ran eight to four thirty", "row": "shift", "from": 480, "until": 990 },
					],
					"unread": [],
				})
			)
		);

		hear(&pool, A, "d2", SMALL, voice_repo::transcript::Outcome::Silent, "2026-12-08T05:32:00.000Z").await;
		let silent = voice_repo::verdict::Verdict {
			kind: voice_repo::verdict::Kind::NothingSaid,
			reasons: Vec::new(),
			rule: String::from("heard-1"),
			signals: None,
		};
		let judged = voice_repo::verdict::Judged {
			subject: A,
			note_id: "d2",
			model: SMALL,
			attempt: 1,
		};
		voice_repo::verdict::keep(&mut pool.acquire().await.unwrap(), judged, &silent, "2026-12-08T05:32:00.000Z")
			.await
			.unwrap();
		assert_eq!(
			get(&app, "/voice-notes/d2/day", Some(&phone)).await,
			(StatusCode::OK, json!({ "state": "unheard", "verdict": "nothing_said", "reasons": [] }))
		);
	}

	async fn marks(pool: &SqlitePool) -> Vec<(String, String)> {
		sqlx::query_as("SELECT note_id, set_aside_at FROM voice_note_set_aside WHERE subject_id = ?1 ORDER BY note_id")
			.bind(A)
			.fetch_all(pool)
			.await
			.unwrap()
	}

	/// paulgsc/some-ui#4423: a note let go before it reached home comes with
	/// its mark, in one write. A mark that does not read, or a note that is
	/// refused, writes neither; a note home holds already is marked by it, and
	/// the first mark stands.
	#[tokio::test]
	async fn a_note_let_go_before_it_reached_home_comes_set_aside() {
		let wake = std::sync::Arc::new(crate::mailbox::bell::Wake::default());
		let state = TestState {
			outbox: crate::mailbox::Outbox::waking(std::sync::Arc::clone(&wake)),
			..state().await
		};
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		let with = |aside: &str| [NOTE, "&aside=", aside].concat();
		let mark = |id: &str, at: &str| (String::from(id), String::from(at));

		for bad in ["soon", ""] {
			let (status, refused) = put(&app, &with(bad), Some(&phone), "audio/webm", TAKE).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
			assert_eq!(refused["error"]["details"].as_object().unwrap().keys().collect::<Vec<_>>(), ["aside"], "{refused}");
		}
		let (_, refused) = put(&app, "/voice-notes/n1?of=song&ref=x&at=2026-11-01T09:15:00Z&aside=soon", Some(&phone), "audio/webm", TAKE).await;
		let mut fields: Vec<&String> = refused["error"]["details"].as_object().unwrap().keys().collect();
		fields.sort();
		assert_eq!(fields, ["aside", "of"], "every refused field is named");
		let held_notes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note").fetch_one(&pool).await.unwrap();
		assert_eq!((held_notes, marks(&pool).await), (0, Vec::new()), "nothing refused was written");

		// The note and its mark, or neither: a home that can't write the mark
		// does not keep the note without it.
		sqlx::query("CREATE TRIGGER no_mark BEFORE INSERT ON voice_note_set_aside BEGIN SELECT RAISE(ABORT, 'no'); END")
			.execute(&pool)
			.await
			.unwrap();
		let sent = put(&app, &with("2026-11-01T02:15:00-07:00"), Some(&phone), "audio/webm", TAKE).await;
		assert_eq!(sent.0, StatusCode::INTERNAL_SERVER_ERROR);
		let kept: i64 = sqlx::query_scalar("SELECT (SELECT COUNT(*) FROM voice_note) + (SELECT COUNT(*) FROM voice_note_audio)")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(kept, 0, "the note was kept without its mark");
		sqlx::query("DROP TRIGGER no_mark").execute(&pool).await.unwrap();

		let sent = put(&app, &with("2026-11-01T02:15:00-07:00"), Some(&phone), "audio/webm", TAKE).await;
		assert_eq!(sent, (StatusCode::OK, held("added")));
		let first = vec![mark("n1", "2026-11-01T09:15:00.000Z")];
		assert_eq!(marks(&pool).await, first);
		for again in [NOTE.to_owned(), with("2026-11-02T09:15:00Z")] {
			assert_eq!(put(&app, &again, Some(&phone), "audio/webm", TAKE).await, (StatusCode::OK, held("unchanged")));
			assert_eq!(marks(&pool).await, first, "the first mark stands");
		}

		// Home had it, unmarked: sent again with its mark, it is set aside.
		let n2 = "/voice-notes/n2?of=studio&ref=ep05:s1:1&at=2026-11-12T18:20:00Z";
		assert_eq!(put(&app, n2, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);
		assert_eq!(marks(&pool).await, first);
		let n2_aside = [n2, "&aside=2026-11-12T18:21:00Z"].concat();
		assert_eq!(put(&app, &n2_aside, Some(&phone), "audio/webm", b"other bytes").await.0, StatusCode::CONFLICT);
		assert_eq!(marks(&pool).await, first, "another note under a held id marks nothing");
		wake.take();
		assert_eq!(put(&app, &n2_aside, Some(&phone), "audio/webm", TAKE).await.1["change"], json!("unchanged"));
		assert_eq!(wake.take(), Some(crate::mailbox::bell::Cause::Local), "its words are taken back now");
		assert_eq!(marks(&pool).await.get(1), Some(&mark("n2", "2026-11-12T18:21:00.000Z")));
	}

	/// Of each kind, one note comes with its mark and one without. The
	/// transcriber leaves the marked one be and, though heard all the same, it
	/// is never among the transcripts home files. A Jobs note is, as with a
	/// mark that comes later (`mailbox_repo::set_aside_from_routines`).
	#[tokio::test]
	async fn no_routine_reads_a_note_that_came_set_aside() {
		const BITE: &str = "&scenario=in.third-long&how=offered&seq=12&strip=KC%2017&context=Mahomes&watching=1&started=2026-10-26T20:41:07.250Z&offset=-1350&mode=standard&catalog=2&unit=coaching&unitSide=BUF";
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		for of in voice_repo::Of::ALL {
			let (of_ref, more) = match of {
				voice_repo::Of::Game => ("401772981", BITE),
				voice_repo::Of::RustRound => ("borrowing:c1", ""),
				voice_repo::Of::Interview => ("2026-w49:q1", ""),
				voice_repo::Of::Day => ("2026-12-07", ""),
				voice_repo::Of::Quickfire => ("2027-w02-react:q1", ""),
				voice_repo::Of::Reflection
				| voice_repo::Of::Jobs
				| voice_repo::Of::Scene
				| voice_repo::Of::Studio
				| voice_repo::Of::Soundbite
				| voice_repo::Of::Lens
				| voice_repo::Of::Leetype
				| voice_repo::Of::Hunch
				| voice_repo::Of::JobsAnswer => ("x", ""),
			};
			for (id, aside) in [("plain", ""), ("aside", "&aside=2026-11-01T09:15:00Z")] {
				let id = [of.as_str(), "-", id].concat();
				let path = ["/voice-notes/", &id, "?of=", of.as_str(), "&ref=", of_ref, "&at=2026-11-01T09:14:00Z", more, aside].concat();
				let (status, answer) = put(&app, &path, Some(&phone), "audio/webm", TAKE).await;
				assert_eq!(status, StatusCode::OK, "{path}: {answer}");
			}
		}
		let keys = voice_repo::transcript::Keys { plain: SMALL, verbatim: SMALL };
		let waiting = voice_repo::transcript::waiting(&mut pool.acquire().await.unwrap(), keys, 3, 100).await.unwrap();
		let mut waiting: Vec<String> = waiting.into_iter().map(|note| note.note_id).collect();
		waiting.sort();
		let mut unmarked: Vec<String> = voice_repo::Of::ALL.iter().map(|of| [of.as_str(), "-plain"].concat()).collect();
		unmarked.push(String::from("jobs-aside"));
		unmarked.sort();
		assert_eq!(waiting, unmarked);

		for of in voice_repo::Of::ALL {
			for id in ["-plain", "-aside"] {
				hear(&pool, A, &[of.as_str(), id].concat(), SMALL, said("words", "en"), "2026-11-01T09:16:00.000Z").await;
			}
		}
		let filed = mailbox_repo::unfiled_transcripts(&mut pool.acquire().await.unwrap(), A, 100).await.unwrap();
		let filed: Vec<&str> = filed.iter().map(|heard| heard.note_id.as_str()).collect();
		assert_eq!(
			filed,
			[
				"interview-plain",
				"jobs-aside",
				"jobs-plain",
				"quickfire-plain",
				"reflection-plain",
				"rust-round-plain",
				"scene-plain",
				"studio-plain"
			]
		);
	}

	/// The mark comes with the note sent again, after home read the note's
	/// transcript to file it and before it filed it: nothing is filed. What
	/// files is `mailbox::pass`'s own.
	#[tokio::test]
	async fn a_note_sent_again_with_its_mark_stops_a_filing_under_way() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(put(&app, NOTE, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);
		hear(&pool, A, "n1", SMALL, said("words", "en"), "2026-11-01T09:16:00.000Z").await;
		let read = mailbox_repo::unfiled_transcripts(&mut pool.acquire().await.unwrap(), A, 100).await.unwrap();
		assert_eq!(read.len(), 1, "home was about to file it");

		let marked = [NOTE, "&aside=2026-11-01T09:15:00Z"].concat();
		assert_eq!(put(&app, &marked, Some(&phone), "audio/webm", TAKE).await, (StatusCode::OK, held("unchanged")));
		let lock = crate::auth::DeletionLock::default();
		let filed = crate::mailbox::pass::file_transcript(&pool, &lock, A, &read[0], "2026-11-01T09:17:00.000Z").await.unwrap();
		assert_eq!(filed, None);
		let numbered: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_transcript").fetch_one(&pool).await.unwrap();
		assert_eq!(numbered, 0, "nothing for the mailbox");
	}

	/// paulgsc/some-ui#4724: the phone says what its own note said with Speak is
	/// about, and the take library answers the word said last. Another
	/// subject's note, a note of another kind and a soundbite from before Speak
	/// are a 404; a missing or wrong `is` or `at` is a 422; and the route needs
	/// a session.
	#[tokio::test]
	async fn the_phone_says_what_its_own_spoken_note_is_about() {
		let wake = std::sync::Arc::new(crate::mailbox::bell::Wake::default());
		let state = TestState {
			outbox: crate::mailbox::Outbox::waking(std::sync::Arc::clone(&wake)),
			..state().await
		};
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		let at = "&at=2026-10-31T02:15:00.000Z";
		for (id, of, of_ref) in [("said", "soundbite", "self:history"), ("old", "soundbite", "direct"), ("pick", "jobs", "pick-1")] {
			let path = ["/voice-notes/", id, "?of=", of, "&ref=", of_ref, at].concat();
			assert_eq!(put(&app, &path, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK, "{path}");
		}
		let say = |path: &str| [path, at].concat();
		let status = |path: String, who: Option<(HeaderName, String)>| {
			let app = app.clone();
			async move { put(&app, &path, who.as_ref(), "text/plain", b"").await.0 }
		};
		assert_eq!(status(say("/voice-notes/said/about?is=app"), None).await, StatusCode::UNAUTHORIZED);
		for id in ["old", "pick", "unknown"] {
			assert_eq!(
				status(say(&["/voice-notes/", id, "/about?is=app"].concat()), Some(phone.clone())).await,
				StatusCode::NOT_FOUND,
				"{id}"
			);
		}
		assert_eq!(status(say("/voice-notes/said/about?is=app"), Some(other)).await, StatusCode::NOT_FOUND);
		for bad in [
			"/voice-notes/said/about?is=both",
			"/voice-notes/said/about?is=app&at=soon",
			"/voice-notes/said/about?is=app",
		] {
			assert_eq!(status(bad.to_owned(), Some(phone.clone())).await, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
		}
		assert_eq!(
			status(String::from("/voice-notes/said/about?is=app&at=2026-10-31T03:00:00Z"), Some(phone.clone())).await,
			StatusCode::NO_CONTENT
		);
		assert_eq!(
			status(say("/voice-notes/said/about?is=this"), Some(phone.clone())).await,
			StatusCode::NO_CONTENT,
			"said before, sent after"
		);
		assert_eq!(wake.take(), Some(crate::mailbox::bell::Cause::Local), "the mailbox's next pass is now");
		assert_eq!(
			status(String::from("/voice-notes/said/about?is=this&at=2099-01-01T00:00:00Z"), Some(phone.clone())).await,
			StatusCode::UNPROCESSABLE_ENTITY,
			"from a clock far ahead: no later word could follow it"
		);
		assert_eq!(wake.take(), None);
		let (status, library) = get(&app, "/voice-notes/takes?kind=soundbite", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK);
		let said: std::collections::BTreeMap<&str, &Value> = library["takes"]
			.as_array()
			.unwrap()
			.iter()
			.map(|take| (take["id"].as_str().unwrap(), &take["about"]["saidAbout"]))
			.collect();
		assert_eq!(said["said"], "app", "the word said last, not the one that came last");
		assert!(said["old"].is_null());
	}

	/// MIC2 (paulgsc/some-ui#2372, D3): Let go sets the caller's own note aside
	/// and keeps it. A repeat is a 204 that leaves the first mark's time; an
	/// unknown note and another subject's are a 404; a missing or wrong `at`
	/// is a 422; and the route needs a session and a trusted origin.
	#[tokio::test]
	async fn the_phone_sets_its_own_note_aside_once_and_home_keeps_it() {
		const SET_ASIDE: &str = "/voice-notes/n1/set-aside?at=2026-11-01T02:15:00-07:00";
		let wake = std::sync::Arc::new(crate::mailbox::bell::Wake::default());
		let state = TestState {
			outbox: crate::mailbox::Outbox::waking(std::sync::Arc::clone(&wake)),
			..state().await
		};
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(put(&app, NOTE, Some(&phone), "audio/webm", TAKE).await.0, StatusCode::OK);
		let marks = || async {
			sqlx::query_as::<_, (String, String, String)>("SELECT subject_id, note_id, set_aside_at FROM voice_note_set_aside ORDER BY subject_id")
				.fetch_all(&pool)
				.await
				.unwrap()
		};

		assert_eq!(put(&app, SET_ASIDE, None, "text/plain", b"").await.0, StatusCode::UNAUTHORIZED);
		let request = Request::builder()
			.method(Method::PUT)
			.uri(SET_ASIDE)
			.header(&phone.0, &phone.1)
			.header("origin", "https://evil.app.test")
			.header("sec-fetch-site", "cross-site")
			.body(Body::empty())
			.unwrap();
		assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
		assert!(marks().await.is_empty(), "nothing refused was written");

		let (status, refused) = put(&app, SET_ASIDE, Some(&other), "text/plain", b"").await;
		assert_eq!(status, StatusCode::NOT_FOUND, "another subject's note is not theirs to set aside: {refused}");
		assert_eq!(
			put(&app, "/voice-notes/n9/set-aside?at=2026-11-01T09:15:00Z", Some(&phone), "text/plain", b"").await.0,
			StatusCode::NOT_FOUND
		);
		assert_eq!(
			put(&app, "/voice-notes/on-drive/set-aside?at=2026-11-01T09:15:00Z", Some(&phone), "text/plain", b"")
				.await
				.0,
			StatusCode::NOT_FOUND
		);
		for bad in ["/voice-notes/n1/set-aside", "/voice-notes/n1/set-aside?at=soon"] {
			let (status, refused) = put(&app, bad, Some(&phone), "text/plain", b"").await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
			assert!(refused["error"]["details"]["at"].is_array(), "{refused}");
		}
		assert!(marks().await.is_empty());

		// What home heard in the note before it was let go.
		hear(&pool, A, "n1", "ggml-small-q5_1.bin", said("an idea let go", "en"), "2026-11-01T09:00:00.000Z").await;
		let heard = json!({
			"heard": { "text": "an idea let go", "language": "en", "model": "ggml-small-q5_1.bin", "heardAt": "2026-11-01T09:00:00.000Z" },
			"verdict": null
		});
		assert_eq!(get(&app, "/voice-notes/n1/heard", Some(&phone)).await, (StatusCode::OK, heard.clone()));

		assert_eq!(wake.take(), None);
		let (status, body) = put(&app, SET_ASIDE, Some(&phone), "text/plain", b"").await;
		assert_eq!((status, body), (StatusCode::NO_CONTENT, Value::Null));
		assert_eq!(wake.take(), Some(crate::mailbox::bell::Cause::Local), "its words are taken back now");
		let first = vec![(A.to_owned(), String::from("n1"), String::from("2026-11-01T09:15:00.000Z"))];
		assert_eq!(marks().await, first);
		let again = put(&app, "/voice-notes/n1/set-aside?at=2026-11-02T09:15:00Z", Some(&phone), "text/plain", b"").await;
		assert_eq!(again, (StatusCode::NO_CONTENT, Value::Null), "a repeat is idempotent");
		assert_eq!(marks().await, first, "the first mark's time stands");

		// Home keeps the note: its audio, and what it heard in it, as before.
		let audio: Vec<u8> = sqlx::query_scalar("SELECT body FROM voice_note_audio WHERE subject_id = ?1 AND note_id = 'n1'")
			.bind(A)
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(audio, TAKE);
		assert_eq!(get(&app, "/voice-notes/n1/heard", Some(&phone)).await, (StatusCode::OK, heard), "its transcript is kept");
		assert_eq!(put(&app, NOTE, Some(&phone), "audio/webm", TAKE).await.1["change"], "unchanged");
	}

	/// RR6 (paulgsc/some-ui#2237, D4): a paired phone reads its own Rust
	/// Rounds note's audio back, byte for byte, with the note's SHA-256 as the
	/// `ETag` and a `304` for it. No session is a 401, a browser's a 403, and
	/// another subject's note a 404. Which notes are read is `voice_repo`'s
	/// tests.
	#[tokio::test]
	async fn a_paired_phone_reads_its_own_rust_round_notes_audio_back() {
		use axum::http::header::{ETAG, IF_NONE_MATCH};
		use base64::{engine::general_purpose::STANDARD, Engine};
		const ROUND_NOTE: &str = "/voice-notes/r1?of=rust-round&ref=indexing-01:a&at=2026-11-02T18:20:00Z";
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		let (status, answer) = put(&app, ROUND_NOTE, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
		assert_eq!(status, StatusCode::OK, "{answer}");

		let (status, body) = get(&app, "/voice-notes/r1/audio", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(
			body,
			json!({ "id": "r1", "contentType": "audio/webm", "sha256": TAKE_SHA256, "audio": STANDARD.encode(TAKE) })
		);
		let request = |headers: &[(HeaderName, &str)]| {
			let mut request = Request::builder().method(Method::GET).uri("/voice-notes/r1/audio");
			for (name, value) in headers {
				request = request.header(name, *value);
			}
			request.body(Body::empty()).unwrap()
		};
		let response = app.clone().oneshot(request(&[(phone.0.clone(), phone.1.as_str())])).await.unwrap();
		let etag = String::from("\"") + TAKE_SHA256 + "\"";
		assert_eq!(response.headers()[ETAG], etag.as_str());
		let response = app
			.clone()
			.oneshot(request(&[(phone.0.clone(), phone.1.as_str()), (IF_NONE_MATCH, etag.as_str())]))
			.await
			.unwrap();
		assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
		assert_eq!(response.headers()[ETAG], etag.as_str());

		assert_eq!(get(&app, "/voice-notes/r1/audio", None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(get(&app, "/voice-notes/r1/audio", Some(&browser)).await.0, StatusCode::FORBIDDEN, "a paired phone's only");
		let (status, hidden) = get(&app, "/voice-notes/r1/audio", Some(&other)).await;
		assert_eq!(status, StatusCode::NOT_FOUND, "another subject's note is not theirs to hear: {hidden}");
	}

	/// ST32 (paulgsc/some-ui#2590; the owner's decision 8 on
	/// paulgsc/some-ui#2248): a Studio take is played from home too, to a
	/// paired phone; and since MY-DATA (the owner, 2026-11-13, on
	/// paulgsc/some-ui#2473) so is every other kind, so My data can play what
	/// it would delete. Who may read it is the Rust Rounds test's.
	#[tokio::test]
	async fn a_paired_phone_plays_its_studio_take_and_every_other_kind_from_home() {
		use base64::{engine::general_purpose::STANDARD, Engine};
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		for path in ["/voice-notes/t1?of=studio&ref=library:t1&at=2026-11-04T18:20:00Z", NOTE] {
			let (status, answer) = put(&app, path, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
			assert_eq!(status, StatusCode::OK, "{answer}");
		}

		let (status, body) = get(&app, "/voice-notes/t1/audio", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(
			body,
			json!({ "id": "t1", "contentType": "audio/webm", "sha256": TAKE_SHA256, "audio": STANDARD.encode(TAKE) })
		);
		let (status, body) = get(&app, "/voice-notes/n1/audio", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "a reflection plays back too: {body}");
		assert_eq!(body["id"], json!("n1"));
	}

	/// IW1 (paulgsc/some-ui#2932): an interview take, an answer or a
	/// teleprompter read, is kept and played from home to a paired phone as a
	/// Rust Rounds note is, and one whose `ref` names neither is a `422`.
	/// Who may read it is the Rust Rounds test's.
	#[tokio::test]
	async fn a_paired_phone_plays_its_interview_takes_from_home() {
		use base64::{engine::general_purpose::STANDARD, Engine};
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let pool = state.pool.clone();
		let app = app(state);
		for (id, path, audio) in [
			("i1", "/voice-notes/i1?of=interview&ref=2026-w47:about-you&at=2026-11-13T18:20:00Z", "/voice-notes/i1/audio"),
			(
				"i2",
				"/voice-notes/i2?of=interview&ref=2026-w47:read:home-first&at=2026-11-13T18:20:00Z",
				"/voice-notes/i2/audio",
			),
		] {
			let (status, answer) = put(&app, path, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
			assert_eq!(status, StatusCode::OK, "{answer}");
			let (status, body) = get(&app, audio, Some(&phone)).await;
			assert_eq!(status, StatusCode::OK, "{body}");
			assert_eq!(
				body,
				json!({ "id": id, "contentType": "audio/webm", "sha256": TAKE_SHA256, "audio": STANDARD.encode(TAKE) })
			);
		}
		let (status, refused) = put(&app, "/voice-notes/i3?of=interview&ref=about-you&at=2026-11-13T18:20:00Z", Some(&phone), "audio/webm", TAKE).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
		// IW8: a middle take whose recording was let go has nothing to play.
		let gone = voice_repo::delete::let_go_audio(&mut pool.acquire().await.unwrap(), A, "i1", voice_repo::delete::SWITCHED_ON, "2026-11-23T09:00:00.000Z")
			.await
			.unwrap();
		assert!(matches!(gone, voice_repo::delete::Deleted::Gone(_)));
		assert_eq!(get(&app, "/voice-notes/i1/audio", Some(&phone)).await.0, StatusCode::NOT_FOUND, "a 404, never a 500");
	}

	/// INUSE (C1380–C1384): every note on the two lists says what uses it,
	/// read by the rule each pass withdraws by (`take_uses`). A cards essay
	/// whose spoken card plays a take withdraws on its delete; a queued Studio
	/// video naming it does not, and still shows. Only the caller's own: the
	/// cards essays are the mailbox subject's, a Studio video its subject's.
	#[tokio::test]
	async fn each_take_says_what_uses_it_and_whether_its_delete_withdraws_that() {
		let mut state = state().await;
		state.uses = crate::take_uses::UsesFrom {
			essays: Vec::new(),
			configured: Some(String::from(A)),
		};
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		for (path, who) in [
			("/voice-notes/t1?of=studio&ref=ep04:s1:1&at=2026-11-04T18:20:00Z", &phone),
			("/voice-notes/t2?of=studio&ref=ep04:s1:2&at=2026-11-04T18:21:00Z", &phone),
			("/voice-notes/t3?of=studio&ref=ep04:s1:3&at=2026-11-04T18:22:00Z", &phone),
			// Another subject's note under the same id is not the one either names.
			("/voice-notes/t1?of=studio&ref=ep04:s1:1&at=2026-11-04T18:20:00Z", &other),
		] {
			assert!(put(&app, path, Some(who), "audio/webm;codecs=opus", TAKE).await.0.is_success(), "{path}");
		}
		let dna = json!({
			"schema": "some-ui.video-dna/1", "video": "v1", "rev": 1, "title": "Episode 4",
			"queuedAt": "2026-11-05T10:00:00.000Z",
			"template": { "kind": "show-format", "id": "playoff-delta", "version": 2 },
			"takes": [{ "scene": "division", "note": "t1" }, { "scene": "outro", "note": "t3" }],
			"shape": { "scenes": [] }, "data": {}
		})
		.to_string();
		studio_video_repo::queue(&mut pool.acquire().await.unwrap(), A, "v1", "1", dna.as_bytes(), "2026-11-05T10:00:01.000Z")
			.await
			.unwrap();
		let spoken = |take: &str| {
			json!({ "spoken": { "role": "spoken", "exchanges": [
			{ "ask": { "voice": "kokoro", "said": "Why?" }, "answer": { "voice": "owner", "take": take } }
		] } })
		};
		let card = json!({ "title": "ZFS in a week", "shots": [spoken("t1"), spoken("t2")] }).to_string();
		let kept = cards_essay_repo::Essay {
			key: "zfs-2026-11-02",
			day: "2026-11-02",
			body: card.as_bytes(),
			taken_at: "2026-11-02T08:00:00.000Z",
		};
		cards_essay_repo::keep(&mut pool.acquire().await.unwrap(), &kept).await.unwrap();

		let essay = json!({ "kind": "essay", "key": "zfs-2026-11-02", "title": "ZFS in a week", "at": "2026-11-02T08:00:00.000Z", "withdrawsOnDelete": true });
		let studio = json!({ "kind": "studio-video", "key": "v1", "title": "Episode 4", "at": "2026-11-05T10:00:00.000Z", "withdrawsOnDelete": false });
		let used = |body: &Value, list: &str| -> Vec<(String, Value)> {
			body[list]
				.as_array()
				.unwrap()
				.iter()
				.map(|note| (note["id"].as_str().unwrap().to_owned(), note["usedBy"].clone()))
				.collect()
		};
		let (status, library) = get(&app, "/voice-notes/takes?sort=oldest", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(
			used(&library, "takes"),
			[
				(String::from("t1"), json!([essay, studio])),
				(String::from("t2"), json!([essay])),
				(String::from("t3"), json!([studio])),
			],
			"each video once per take, essays before Studio videos"
		);
		let (status, kept) = get(&app, "/voice-notes/kept?of=studio", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK);
		let mut on_kept = used(&kept, "notes");
		on_kept.sort_by(|a, b| a.0.cmp(&b.0));
		assert_eq!(on_kept, used(&library, "takes"), "My data says the same as the library");
		let (_, theirs) = get(&app, "/voice-notes/takes", Some(&other)).await;
		assert_eq!(used(&theirs, "takes"), [(String::from("t1"), json!([]))], "nothing of another subject's");

		// The delete itself withdraws nothing, and its receipt is unchanged;
		// the cards pass's next tick withdraws the essay by the same takes.
		let (status, deleted) = remove(&app, "/voice-notes/t2", &phone).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(deleted["receipt"]["went"], json!(["recording"]));
		let body = cards_essay_repo::body(&mut pool.acquire().await.unwrap(), cards_essay_repo::Reader::Home, "zfs-2026-11-02")
			.await
			.unwrap()
			.unwrap();
		assert!(
			crate::cards_essays::pass::spoken_takes(&body).contains(&String::from("t2")),
			"the rule the pass withdraws by names it"
		);
		cards_essay_repo::withdraw(&mut pool.acquire().await.unwrap(), "zfs-2026-11-02", A, "t2", 0, "2026-11-23T00:00:00.000Z")
			.await
			.unwrap();
		let (_, library) = get(&app, "/voice-notes/takes?sort=oldest", Some(&phone)).await;
		assert_eq!(
			used(&library, "takes"),
			[(String::from("t1"), json!([studio])), (String::from("t3"), json!([studio]))],
			"a withdrawn essay uses nothing; a Studio video stays"
		);
	}

	/// ST32 (paulgsc/some-ui#2590): the take library lists the caller's
	/// Studio takes with what home heard in each, searches their words, and
	/// is a paired phone's only. Which takes and words are chosen is
	/// `voice_repo::takes`'s tests.
	#[tokio::test]
	async fn a_paired_phone_reads_and_searches_its_take_library() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		for path in [
			"/voice-notes/t1?of=studio&ref=ep04:s1:1&at=2026-11-04T18:20:00Z",
			"/voice-notes/t2?of=studio&ref=library:t2&at=2026-11-04T18:21:00Z",
			NOTE,
		] {
			let (status, answer) = put(&app, path, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
			assert_eq!(status, StatusCode::OK, "{answer}");
		}
		sqlx::query(
			"INSERT INTO voice_transcript
			   (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, 't1', 'small', 'whisper.cpp', 1, 'heard', 'en', 0.9, 1000, 'the brand intro', 5, '2026-11-04T18:30:00Z')",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();

		let (status, all) = get(&app, "/voice-notes/takes", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{all}");
		assert_eq!(
			all,
			json!({
				"takes": [
					{ "id": "t2", "kind": "studio", "ref": "library:t2", "recordedAt": "2026-11-04T18:21:00.000Z", "storedAt": all["takes"][0]["storedAt"],
						"size": TAKE.len(), "durationMs": null, "setAsideAt": null, "heard": null, "verdict": null,
						"status": "kept", "receipt": null, "kept": { "home": true, "drive": false }, "onConveyor": true,
						"station": "in-the-oven", "stationAt": null, "stationSeq": 0, "stationUnpicked": false,
						"about": { "key": "studio:library:t2", "form": "loose", "ref": "library:t2" },
						"hearAgain": { "open": false, "hearing": false, "askedAt": null, "nextAt": null }, "usedBy": [] },
					{ "id": "t1", "kind": "studio", "ref": "ep04:s1:1", "recordedAt": "2026-11-04T18:20:00.000Z", "storedAt": all["takes"][1]["storedAt"],
						"size": TAKE.len(), "durationMs": 1000, "setAsideAt": null,
						"heard": { "text": "the brand intro", "language": "en", "model": "small", "heardAt": "2026-11-04T18:30:00Z" }, "verdict": null,
						"status": "kept", "receipt": null, "kept": { "home": true, "drive": false }, "onConveyor": true,
						"station": "in-the-oven", "stationAt": null, "stationSeq": 0, "stationUnpicked": false,
						"about": { "key": "studio:ep04", "form": "scene", "project": "ep04", "shot": "s1", "take": "1" },
						"hearAgain": { "open": false, "hearing": false, "askedAt": null, "nextAt": null }, "usedBy": [] }
				],
				"total": 2, "unread": 0, "matched": null, "by": "newest", "next": null
			}),
			"the reflection is no take"
		);
		let (status, found) = get(&app, "/voice-notes/takes?q=Brand", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{found}");
		assert_eq!(
			(&found["takes"][0]["id"], &found["total"], &found["matched"], &found["by"]),
			(&json!("t1"), &json!(2), &json!(1), &json!("words"))
		);
		assert_eq!(found["takes"].as_array().map(Vec::len), Some(1));

		// TAKES20 (paulgsc/some-ui#3219): asked a kind, every kind is listed.
		let (status, every) = get(&app, "/voice-notes/takes?kind=all", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{every}");
		let reflection = every["takes"].as_array().unwrap().iter().find(|take| take["kind"] == "reflection").unwrap();
		assert_eq!(
			(&reflection["about"], &reflection["onConveyor"], &every["total"]),
			(&json!({ "key": "reflection:session-7f2a", "session": "session-7f2a" }), &json!(false), &json!(3))
		);
		let (status, one) = get(&app, "/voice-notes/takes?kind=all&about=studio:ep04", Some(&phone)).await;
		assert_eq!((status, &one["takes"][0]["id"], &one["total"]), (StatusCode::OK, &json!("t1"), &json!(1)));

		for refused in [
			"/voice-notes/takes?q=%20",
			"/voice-notes/takes?q=a&q=b",
			"/voice-notes/takes?kind=diary",
			"/voice-notes/takes?sort=best",
			"/voice-notes/takes?from=yesterday",
			"/voice-notes/takes?kind=all&after=nowhere",
		] {
			let (status, body) = get(&app, refused, Some(&phone)).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}: {body}");
		}
		let long = String::from("/voice-notes/takes?q=") + &"a".repeat(voice_repo::takes::MAX_SEARCH_CHARS + 1);
		assert_eq!(get(&app, &long, Some(&phone)).await.0, StatusCode::UNPROCESSABLE_ENTITY);
		assert_eq!(get(&app, "/voice-notes/takes", None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(get(&app, "/voice-notes/takes", Some(&browser)).await.0, StatusCode::FORBIDDEN, "a paired phone's only");
		let (status, theirs) = get(&app, "/voice-notes/takes", Some(&other)).await;
		assert_eq!((status, &theirs["total"]), (StatusCode::OK, &json!(0)), "one subject's takes are never another's");
	}

	/// ST32 (docs/take-library.md): with the meaning index on, `q` is
	/// embedded on the request's path and the takes come back nearest its
	/// meaning first, `by` saying `meaning`, with no vector in the answer;
	/// while a heard take has no vector yet, the search is by words.
	#[tokio::test]
	async fn a_paired_phone_searches_its_takes_by_meaning() {
		let mut state = state().await;
		let model = std::sync::Arc::new(crate::meaning::tests::fixture());
		let phrases = crate::phrases::Phrases::from_text(
			r#"{"schema": "some-ui.phrase-intents/1", "source": "test", "phrases": [{"id": "ph.brand", "intents": ["the brand"]}]}"#,
			&*model,
		)
		.unwrap();
		state.meaning = Some(MeaningContext::new(model, Some(std::sync::Arc::new(phrases))));
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state.clone());
		for (id, path, words) in [
			("t1", "/voice-notes/t1?of=studio&ref=ep04:s1:1&at=2026-11-04T18:20:00Z", "our new logo"),
			("t2", "/voice-notes/t2?of=studio&ref=ep04:s1:2&at=2026-11-04T18:21:00Z", "한국어 again"),
		] {
			let (status, answer) = put(&app, path, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
			assert_eq!(status, StatusCode::OK, "{answer}");
			sqlx::query(
				"INSERT INTO voice_transcript
				   (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
				 VALUES (?1, ?2, 'small', 'whisper.cpp', 1, 'heard', 'en', 0.9, 1000, ?3, 5, '2026-11-04T18:30:00Z')",
			)
			.bind(A)
			.bind(id)
			.bind(words)
			.execute(&pool)
			.await
			.unwrap();
		}

		let (status, found) = get(&app, "/voice-notes/takes?q=Brand", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{found}");
		assert_eq!(
			(&found["by"], &found["matched"]),
			(&json!("words"), &json!(0)),
			"not indexed yet: words, and none hold `brand`"
		);

		let mut conn = pool.acquire().await.unwrap();
		for id in ["t1", "t2"] {
			voice_repo::meaning::index(&mut conn, A, id, &*state.meaning.as_ref().unwrap().model).await.unwrap();
		}
		drop(conn);
		let (status, found) = get(&app, "/voice-notes/takes?q=Brand", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{found}");
		assert_eq!(
			(&found["by"], &found["matched"], &found["total"], &found["takes"][0]["id"]),
			(&json!("meaning"), &json!(1), &json!(2), &json!("t1")),
			"the logo take, though it never says `brand`"
		);
		let mut keys: Vec<&String> = found["takes"][0].as_object().unwrap().keys().collect();
		keys.sort();
		assert_eq!(
			keys,
			[
				"about",
				"durationMs",
				"hearAgain",
				"heard",
				"id",
				"kept",
				"kind",
				"onConveyor",
				"receipt",
				"recordedAt",
				"ref",
				"setAsideAt",
				"size",
				"station",
				"stationAt",
				"stationSeq",
				"stationUnpicked",
				"status",
				"storedAt",
				"usedBy",
				"verdict",
			],
			"no vector"
		);
		let (_, listed) = get(&app, "/voice-notes/takes", Some(&phone)).await;
		assert_eq!((&listed["by"], &listed["total"]), (&json!("newest"), &json!(2)));
	}

	/// A delete from a paired phone deletes a Studio take, switched on since
	/// 2026-11-04, and answers its receipt, again on a repeat; a note kept
	/// for good is a 409 and stays whole. No session is a 401, a browser's a
	/// 403, and another subject's note a 404. What goes with each kind is
	/// `voice_repo::delete`'s tests.
	#[tokio::test]
	async fn a_paired_phone_deletes_a_take_and_home_keeps_every_other_kind() {
		const STUDIO_TAKE: &str = "/voice-notes/t1?of=studio&ref=build-journal-ep04:s3:2&at=2026-11-02T18:20:00Z";
		let wake = std::sync::Arc::new(crate::mailbox::bell::Wake::default());
		let state = TestState {
			outbox: crate::mailbox::Outbox::waking(std::sync::Arc::clone(&wake)),
			..state().await
		};
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		for path in [NOTE, STUDIO_TAKE] {
			let (status, answer) = put(&app, path, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
			assert_eq!(status, StatusCode::OK, "{answer}");
		}
		let delete = |path: &'static str, auth: Option<(HeaderName, String)>| {
			let app = app.clone();
			async move {
				let mut request = Request::builder().method(Method::DELETE).uri(path);
				if let Some((name, value)) = auth {
					request = request.header(name, value);
				}
				let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
				let status = response.status();
				let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
				(status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
			}
		};

		assert_eq!(delete("/voice-notes/t1", None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(delete("/voice-notes/t1", Some(browser)).await.0, StatusCode::FORBIDDEN, "a paired phone's only");
		assert_eq!(
			delete("/voice-notes/t1", Some(other)).await.0,
			StatusCode::NOT_FOUND,
			"another subject's note is not theirs"
		);
		assert_eq!(
			delete("/voice-notes/n1", Some(phone.clone())).await.0,
			StatusCode::CONFLICT,
			"a reflection is kept for good"
		);
		assert_eq!(wake.take(), None);
		let (status, body) = delete("/voice-notes/t1", Some(phone.clone())).await;
		assert_eq!(wake.take(), Some(crate::mailbox::bell::Cause::Local), "its words are taken back now");
		assert_eq!(status, StatusCode::OK, "Studio takes are switched on: {body}");
		assert_eq!(body["receipt"]["id"], "t1");
		assert_eq!(body["receipt"]["went"], json!(["recording"]));
		assert_eq!(delete("/voice-notes/t1", Some(phone)).await, (StatusCode::OK, body), "a repeat answers with the receipt");
		let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note_audio").fetch_one(&pool).await.unwrap();
		let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note_deletion").fetch_one(&pool).await.unwrap();
		assert_eq!((kept, receipts), (1, 1));
	}

	/// A note deleted for good is refused when the phone sends it again,
	/// and nothing is written: its receipt stands. The refusal has its own
	/// code, so the phone lets its copy go rather than reading it as another
	/// recording under the same name (the generic `conflict`).
	#[tokio::test]
	async fn a_note_deleted_for_good_is_not_kept_again() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);
		sqlx::query(
			"INSERT INTO voice_note_deletion (subject_id, note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed)
			 VALUES (?1, 'n1', 'reflection', 'then', 1, 'then', 'now', '[\"recording\"]', '[]')",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
		let (status, body) = put(&app, NOTE, Some(&phone), "audio/webm", TAKE).await;
		assert_eq!(status, StatusCode::CONFLICT, "{body}");
		assert_eq!(body["error"]["code"], "deleted_for_good", "{body}");
		let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note").fetch_one(&pool).await.unwrap();
		assert_eq!(held, 0);
	}

	/// The receipts read answers the caller's own receipts, as `DELETE`
	/// answered them, with the total; another subject's are not named. No
	/// session is a 401, a browser's a 403. Order and bound are
	/// `voice_repo::delete`'s tests.
	#[tokio::test]
	async fn a_paired_phone_reads_its_own_receipts() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		assert_eq!(
			get(&app, "/voice-notes/deleted", Some(&phone)).await,
			(StatusCode::OK, json!({ "receipts": [], "total": 0 }))
		);
		for (subject, id) in [(A, "t1"), (B, "t2")] {
			sqlx::query(
				"INSERT INTO voice_note_deletion (subject_id, note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed)
				 VALUES (?1, ?2, 'studio', '2026-11-01T10:00:00.000Z', 120, '2026-11-01T10:05:00.000Z', '2026-11-03T09:00:00.000Z',
				         '[\"recording\",\"words\"]', '[\"drive copy\"]')",
			)
			.bind(subject)
			.bind(id)
			.execute(&pool)
			.await
			.unwrap();
		}
		let (status, body) = get(&app, "/voice-notes/deleted", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(
			body,
			json!({ "receipts": [{
				"id": "t1", "of": "studio", "recordedAt": "2026-11-01T10:00:00.000Z", "size": 120,
				"storedAt": "2026-11-01T10:05:00.000Z", "deletedAt": "2026-11-03T09:00:00.000Z",
				"went": ["recording", "words"], "stayed": ["drive copy"]
			}], "total": 1 })
		);
		assert_eq!(get(&app, "/voice-notes/deleted", None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(get(&app, "/voice-notes/deleted", Some(&browser)).await.0, StatusCode::FORBIDDEN, "a paired phone's only");
		let (status, theirs) = get(&app, "/voice-notes/deleted", Some(&other)).await;
		assert_eq!((status, theirs["total"].clone()), (StatusCode::OK, json!(1)), "B's own, not A's");
	}

	/// After a rollback home may hold a note of a kind this build doesn't
	/// know: My data and Takes answer the rest and say how many they can't
	/// read, a note sent under its id and a delete of it are each refused, and
	/// its recording stays.
	#[tokio::test]
	async fn a_note_of_a_kind_this_home_cannot_read_is_said_and_kept() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		let (status, answer) = put(&app, NOTE, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
		assert_eq!(status, StatusCode::OK, "{answer}");
		for reads in [
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'newer', 'of-a-new-kind', 'x', '2026-10-25T03:10:00.000Z', 'audio/webm', 4, 's', '2026-10-25T03:11:00.000Z')",
			"INSERT INTO voice_note_audio (subject_id, note_id, body) VALUES (?1, 'newer', x'01020304')",
		] {
			sqlx::query(reads).bind(A).execute(&pool).await.unwrap();
		}

		let (status, kept) = get(&app, "/voice-notes/kept", Some(&phone)).await;
		assert_eq!((status, &kept["unread"]), (StatusCode::OK, &json!(1)), "{kept}");
		assert_eq!(kept["kinds"].as_array().map(Vec::len), Some(1), "{kept}");
		let (status, kept) = get(&app, "/voice-notes/kept?of=reflection", Some(&phone)).await;
		assert_eq!((status, &kept["unread"]), (StatusCode::OK, &json!(1)), "{kept}");
		for (read, listed) in [("/voice-notes/takes", 0), ("/voice-notes/takes?kind=all", 1)] {
			let (status, library) = get(&app, read, Some(&phone)).await;
			assert_eq!((status, &library["unread"], &library["total"]), (StatusCode::OK, &json!(1), &json!(listed)), "{library}");
		}
		for read in ["/voice-notes/kept", "/voice-notes/takes?kind=all"] {
			assert_eq!(get(&app, read, Some(&other)).await.1["unread"], 0, "A's alone");
		}

		let again = NOTE.replacen("n1", "newer", 1);
		let (status, answer) = put(&app, &again, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
		assert_eq!(status, StatusCode::CONFLICT, "{answer}");
		let (status, answer) = remove(&app, "/voice-notes/newer", &phone).await;
		assert_eq!(status, StatusCode::CONFLICT, "{answer}");
		assert!(answer.to_string().contains(super::KEPT_UNREAD), "{answer}");
		let held: Vec<u8> = sqlx::query_scalar("SELECT body FROM voice_note_audio WHERE note_id = 'newer'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(held, [1, 2, 3, 4]);
	}

	/// The kept read answers the caller's own notes, by kind and week, and a
	/// kind's newest with `of`, each with how long it ran and the first words
	/// home heard once it heard them. Counting and cutting are
	/// `voice_repo::kept`'s tests.
	#[tokio::test]
	async fn a_paired_phone_reads_what_home_keeps_of_its_own_notes() {
		let state = state().await;
		let pool = state.pool.clone();
		let phone = session(&state, A, Carrier::Bearer).await;
		let browser = session(&state, A, Carrier::Cookie).await;
		let other = session(&state, B, Carrier::Bearer).await;
		let app = app(state);
		let (status, answer) = put(&app, NOTE, Some(&phone), "audio/webm;codecs=opus", TAKE).await;
		assert_eq!(status, StatusCode::OK, "{answer}");

		let (status, body) = get(&app, "/voice-notes/kept", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(
			body["kinds"],
			json!([{ "of": "reflection", "notes": 1, "bytes": TAKE.len(), "setAside": 0, "since": "2026-10-25T03:10:00.000Z" }])
		);
		assert_eq!(body["weeks"].as_array().map(Vec::len), Some(1));
		assert_eq!(body["notes"], Value::Null);

		let (status, body) = get(&app, "/voice-notes/kept?of=reflection", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		let notes = body["notes"].as_array().cloned().unwrap_or_default();
		assert_eq!(notes.len(), 1, "{body}");
		assert!(notes[0]["storedAt"].is_string(), "{body}");
		let mut listed = notes[0].clone();
		listed.as_object_mut().unwrap().remove("storedAt");
		assert_eq!(
			listed,
			json!({
				"id": "n1", "recordedAt": "2026-10-25T03:10:00.000Z", "size": TAKE.len(), "setAsideAt": null, "deletable": false,
				"durationMs": null, "heard": null, "heardCut": false, "playsBack": true, "recordingLetGoAt": null, "usedBy": []
			})
		);
		hear(&pool, A, "n1", "ggml-small-q5_1.bin", said("a small idea", "en"), "2026-10-25T16:05:00.000Z").await;
		let (status, body) = get(&app, "/voice-notes/kept?of=reflection", Some(&phone)).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		let said_of = |key: &str| body["notes"][0][key].clone();
		assert_eq!(
			(said_of("durationMs"), said_of("heard"), said_of("heardCut")),
			(json!(1_200), json!("a small idea"), json!(false)),
			"{body}"
		);

		let (status, body) = get(&app, "/voice-notes/kept", Some(&other)).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert_eq!(body["kinds"], json!([]), "another subject's notes are not counted");
		assert_eq!(get(&app, "/voice-notes/kept?of=diary", Some(&phone)).await.0, StatusCode::UNPROCESSABLE_ENTITY);
		assert_eq!(get(&app, "/voice-notes/kept?of=lens&of=studio", Some(&phone)).await.0, StatusCode::UNPROCESSABLE_ENTITY);
		for bad in [
			"/voice-notes/kept?note=n1",
			"/voice-notes/kept?of=reflection&note=n1&note=n2",
			"/voice-notes/kept?of=reflection&note=a%20b",
		] {
			assert_eq!(get(&app, bad, Some(&phone)).await.0, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
		}
		let (status, body) = get(&app, "/voice-notes/kept?of=reflection&note=n1", Some(&phone)).await;
		assert_eq!(
			(status, body["notes"].as_array().map(Vec::len)),
			(StatusCode::OK, Some(1)),
			"a listed note is not listed twice"
		);
		assert_eq!(get(&app, "/voice-notes/kept", None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(get(&app, "/voice-notes/kept", Some(&browser)).await.0, StatusCode::FORBIDDEN, "a paired phone's only");
	}

	/// A game bite's fields reach the repo from the query, percent-encoding
	/// undone, and come back as the answer's `bite`. Replays and refusals are
	/// `voice_repo`'s tests.
	#[tokio::test]
	async fn a_game_bite_reaches_home_with_its_metadata() {
		const BITE: &str = "/voice-notes/b1?of=game&ref=401772981&at=2026-10-26T20:41:09Z&scenario=in.third-long&how=offered&seq=12\
			&strip=KC%2017%20%E2%80%93%20BUF%2014%20%C2%B7%20Q3%204%3A12&context=Mahomes%209%2F14&watching=1\
			&started=2026-10-26T20:41:07.250Z&offset=-1350&mode=standard&catalog=2&unit=coaching&unitSide=BUF";
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);

		let (status, answer) = put(&app, BITE, Some(&phone), "audio/mp4", TAKE).await;
		assert_eq!(status, StatusCode::OK, "{answer}");
		assert_eq!(
			answer["note"]["bite"],
			json!({
				"scenario": "in.third-long", "how": "offered", "seq": 12, "strip": "KC 17 – BUF 14 · Q3 4:12",
				"context": "Mahomes 9/14", "watching": true, "started": "2026-10-26T20:41:07.250Z", "offset": -1350,
				"mode": "standard", "catalog": 2, "unit": "coaching", "unitSide": "BUF"
			})
		);
	}

	/// GWB22 (paulgsc/some-ui#3721): a bite said with no game known reaches
	/// home with its day and its UTC offset; a UTC offset on a bite said with
	/// the game's id is a 422 naming `tz`, and so is a day that is no date.
	#[tokio::test]
	async fn a_day_bite_reaches_home_with_its_utc_offset() {
		const FIELDS: &str = "&at=2026-12-07T20:41:09Z&scenario=in.third-long&how=just-happened&strip=&watching=1\
			&started=2026-12-07T20:41:07.250Z&mode=standard&catalog=2";
		let state = state().await;
		let phone = session(&state, A, Carrier::Bearer).await;
		let app = app(state);

		let day = ["/voice-notes/d1?of=game&ref=day:2026-12-07&tz=-300", FIELDS].concat();
		let (status, answer) = put(&app, &day, Some(&phone), "audio/mp4", TAKE).await;
		assert_eq!(status, StatusCode::OK, "{answer}");
		assert_eq!((&answer["note"]["ref"], &answer["note"]["bite"]["tz"]), (&json!("day:2026-12-07"), &json!(-300)));
		let no_tz = ["/voice-notes/d2?of=game&ref=day:2026-12-07", FIELDS].concat();
		assert_eq!(
			put(&app, &no_tz, Some(&phone), "audio/mp4", TAKE).await.0,
			StatusCode::OK,
			"a day bite may say no UTC offset"
		);
		for (bad, field) in [
			("/voice-notes/d3?of=game&ref=401772981&tz=60", "tz"),
			("/voice-notes/d3?of=game&ref=day:2026-12-07&tz=900", "tz"),
			("/voice-notes/d3?of=game&ref=day:2026-02-30", "ref"),
			("/voice-notes/d3?of=game&ref=g", "ref"),
		] {
			let (status, answer) = put(&app, &[bad, FIELDS].concat(), Some(&phone), "audio/mp4", TAKE).await;
			assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
			assert!(answer.to_string().contains(field), "{bad}: {answer}");
		}
	}
}
