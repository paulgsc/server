//! Deleting a voice note for good, from My data only (paulgsc/some-ui#2477,
//! MD3, under epic #2473), with a receipt in `voice_note_deletion` that goes
//! only with the account.
//!
//! The owner's rule (paulgsc/some-ui#2474, 2026-11-02): the tool can go,
//! never the work. A recording whose purpose is served elsewhere may be
//! deleted; what doing something produced (an answer, a spoken attempt)
//! never is. So:
//!
//! - **Any note home could not hear can be deleted** ([`Deletable::Unheard`],
//!   the owner's call on paulgsc/some-ui#3076): one of any kind whose newest
//!   verdict is `garbled`, `failed` or `nothing_said`. A recording home could
//!   not hear holds no work home can read; what home made of it, its
//!   verdicts and the owner's acts on it stay, and so does every record that
//!   names it by id (a game bite's description, a week's paste, an episode
//!   note), as for the kinds below. A Rust Rounds or interview take deleted
//!   so withdraws its week's essay video only if the essay plays it rather
//!   than calling it a silence (`file_host`'s `rust_essays`,
//!   paulgsc/server#912). Never one of a kind this build doesn't know
//!   ([`Kept::Unread`], after a rollback), heard or not.
//! - **Otherwise two kinds of note can be deleted:** a Studio take
//!   ([`Deletable::StudioTake`]): a `studio` note whose `ref` names a take
//!   (`<project>:<shot>:<take>`) and that no idea's answer names; and an
//!   idea's spoken answer ([`Deletable::IdeaAnswer`]): a `studio` note whose
//!   `ref` is `idea:<idea>:<question>` or that `idea_answer` names. Every
//!   other kind is kept. The idea keeps a deleted answer's place, which then
//!   says the recording was deleted.
//! - **Each kind has its own switch.** [`SWITCHED_ON`] is the list the
//!   owner turns on, one kind at a time; what goes with each is recorded on
//!   paulgsc/some-ui#2265 and in that repo's `docs/discard-sites.md`.
//! - **What goes:** the note, its audio, what home heard in it (every
//!   transcript, its words and the take's vectors in the meaning index,
//!   which are made from them), its set-aside mark, its moves along the
//!   conveyor ([`crate::conveyor`]), the owner's fast-track acts on it
//!   ([`crate::fast_track`]), what they said it is about
//!   ([`crate::spoken`]) and what waits on it (`stage_want`), in one
//!   transaction.
//!   **What stays:** a copy of its words already filed for the Jobs mailbox
//!   (the mailbox keeps a name's body for good), the record that Drive
//!   holds it, the idea an answer belongs to (`idea_answer` still names the
//!   note, and the idea's read says when it was deleted), what home made of
//!   it (its verdicts) and the owner's reconciliation of it
//!   ([`crate::attention`]: a delete of a note whose newest verdict asked
//!   the owner to act records a `deleted` act), and the receipt.
//! - **The receipt** says what kind, when recorded and when it reached
//!   home, how many bytes, when deleted, and what went and what stayed, in
//!   fixed words. Never the words, the ref or the audio. It is never updated
//!   (the trigger aborts an `UPDATE`) and goes only with the account.
//! - **A repeat is answered from the receipt,** so a phone whose answer was
//!   lost learns the note is gone rather than that home never held it.
//! - **Per subject.** Every query takes the subject and filters on it.
//! - **Written only by `DELETE /voice-notes/:id`** (`file_host`'s
//!   `handlers::voice`), a paired phone's.
//! - **Read back by My data's list of what was deleted**
//!   (`GET /voice-notes/deleted`, paulgsc/server#667): [`receipts`], the
//!   newest [`RECEIPTS`] of the subject's, and how many in all.

use crate::{Of, VoiceError};
use serde::Serialize;
use sqlx::SqliteConnection;

/// A kind of note the delete machinery knows how to delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deletable {
	/// A Studio take: a `studio` note no idea's answer names. Its purpose is
	/// served once its video is published (paulgsc/some-ui#2495).
	StudioTake,
	/// An idea's spoken answer: a `studio` note an idea's answer names, or
	/// whose `ref` says it answers one.
	IdeaAnswer,
	/// A note of any kind whose newest verdict ([`crate::verdict::newest`],
	/// HEARD1) is `garbled`, `failed` or `nothing_said`: a take home could
	/// not hear, which the owner reconciles (paulgsc/server#912, HEARD3).
	/// The owner's words (paulgsc/some-ui#3076): "allow delete for any kind
	/// home couldn't hear". A note whose newest verdict is `heard`, or that
	/// has none, keeps its kind's rule.
	Unheard,
	/// A week of mock interview's middle take, whose **audio only** goes
	/// when the week closes ([`let_go_audio`], driven by
	/// `crate::interview::let_go_retakes`): neither a question's earliest
	/// note, nor its newest, nor the one the week's final names. The note,
	/// its words and every count home made of it stay. The owner's ruling
	/// (paulgsc/some-ui#3175, 2026-11-17): "keep first and latest, go with
	/// your proposal". Never what [`deletable`] answers, so the owner's own
	/// `DELETE` never takes a note by it.
	InterviewRetake,
}

/// The kinds the owner has switched on (paulgsc/some-ui#2473, and #3076 for
/// [`Deletable::Unheard`]).
pub const SWITCHED_ON: &[Deletable] = &[Deletable::StudioTake, Deletable::IdeaAnswer, Deletable::Unheard, Deletable::InterviewRetake];

/// What went with a deleted note, in fixed words.
pub const RECORDING: &str = "recording";
/// What home heard in it.
pub const WORDS: &str = "words";
/// The note's description (what it was said for, when it was recorded and
/// reached home, its size): it stays when only its recording is let go
/// ([`let_go_audio`]).
pub const NOTE: &str = "note";
/// The owner's Let go mark on it.
pub const SET_ASIDE_MARK: &str = "set-aside mark";
/// Every move the owner made of it along the conveyor ([`crate::conveyor`]).
pub const CONVEYOR_HISTORY: &str = "conveyor history";
/// What is filed of it for the Jobs mailbox: a transcript of it, its words or
/// that nothing was heard (paulgsc/server#1669), or a Studio
/// take's pickup, which carries what home heard (CONVEYOR3).
pub const MAILBOX_COPY: &str = "mailbox copy";
/// The build-journal session's word that Drive holds it.
pub const DRIVE_COPY: &str = "drive copy";
/// The idea it answered, which keeps the answer's place.
pub const IDEA: &str = "idea";
/// A game bite's description beside it (what it was said about and what
/// the screen showed): only a game note home could not hear is deleted.
pub const GAME_BITE: &str = "game bite";
/// What home made of what it heard in it ([`crate::verdict`], HEARD1).
///
/// Its problem codes and the numbers behind them, never a word. Kept for
/// good, the owner's call (paulgsc/server#911): a take's problems outlive it.
pub const VERDICT: &str = "verdict";

/// Every act of the owner's reconciling it ([`crate::attention`], HEARD3):
/// which verdict each answered, and when. Kept for good, as the verdict is.
pub const RECONCILIATION: &str = "reconciliation";

/// What a delete left behind: the receipt, as home keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
	/// The note's id.
	pub id: String,
	/// What it was said for.
	pub of: String,
	/// When the phone recorded it.
	pub recorded_at: String,
	/// How many bytes its audio was.
	pub size: i64,
	/// When it reached home.
	pub stored_at: String,
	/// When home deleted it.
	pub deleted_at: String,
	/// What went, in fixed words.
	pub went: Vec<String>,
	/// What stayed, in fixed words.
	pub stayed: Vec<String>,
}

/// Why a note home holds was not deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
	/// Its kind can be deleted, but the owner has not switched it on.
	SwitchedOff,
	/// Its kind is kept for good: it is the work, or nothing does its job.
	ForGood,
	/// Its kind is one this build doesn't know (after a rollback), so what
	/// deleting it would lose can't be judged here.
	Unread,
}

/// What a delete did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deleted {
	/// The note is gone, now or by an earlier delete, and this is its
	/// receipt.
	Gone(Receipt),
	/// Home holds the note and kept it: nothing written.
	Kept(Kept),
	/// The subject holds no such note, and deleted none: nothing written.
	NotHeld,
}

/// What a Studio idea's spoken answer's `ref` starts with
/// (`idea:<idea>:<question>`, paulgsc/some-ui MIC10); a take's is
/// `<project>:<shot>:<take>`.
const IDEA_ANSWER: &str = "idea:";

/// The kind a note is, as the machinery sees it, if it is one it can delete.
///
/// The note is said for `of_kind`, under `of_ref`; `answers` when an idea's
/// answer (`idea_answer`) names it. A `studio` note is an idea's spoken
/// answer when an answer names it or its `ref` says it answers one, and a
/// take otherwise; every other kind is kept.
#[must_use]
pub fn deletable(of_kind: &str, of_ref: &str, answers: bool) -> Option<Deletable> {
	(of_kind == Of::Studio.as_str()).then_some(if answers || of_ref.starts_with(IDEA_ANSWER) {
		Deletable::IdeaAnswer
	} else {
		Deletable::StudioTake
	})
}

/// Whether a note may be deleted while `on` is switched on.
///
/// The one rule `DELETE /voice-notes/:id` ([`delete`]) applies and My data's
/// `deletable` flag ([`crate::kept::newest`]) shows, so the two never
/// disagree (paulgsc/server#919).
///
/// `by_kind` is the note's kind as [`deletable`] sees it, and `newest` the
/// kind of its newest verdict ([`crate::verdict::newest`]), if it has one. A
/// note may go when its kind is switched on, or when [`Deletable::Unheard`] is
/// and its newest verdict asks the owner to act ([`crate::attention::asks`]).
#[must_use]
pub fn allows(on: &[Deletable], by_kind: Option<Deletable>, newest: Option<crate::verdict::Kind>) -> bool {
	by_kind.is_some_and(|kind| on.contains(&kind)) || (on.contains(&Deletable::Unheard) && newest.is_some_and(crate::attention::asks))
}

/// The receipt home keeps for `subject`'s note `note_id`, if it deleted it.
///
/// # Errors
/// Any `sqlx` failure, or a stored list that does not read back.
pub async fn receipt(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Option<Receipt>, VoiceError> {
	let Some(row) = sqlx::query!(
		"SELECT note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed
		 FROM voice_note_deletion WHERE subject_id = ?1 AND note_id = ?2",
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?
	else {
		return Ok(None);
	};
	let list = |text: &str| serde_json::from_str::<Vec<String>>(text).map_err(|_| VoiceError::Unreadable);
	Ok(Some(Receipt {
		id: row.note_id,
		of: row.of_kind,
		recorded_at: row.recorded_at,
		size: row.size,
		stored_at: row.stored_at,
		deleted_at: row.deleted_at,
		went: list(&row.went)?,
		stayed: list(&row.stayed)?,
	}))
}

/// The most receipts [`receipts`] answers: the newest, as My data lists them.
pub const RECEIPTS: i64 = 100;

/// `subject`'s receipts, newest deleted first (the note's id breaking a tie),
/// at most [`RECEIPTS`] of them, and how many it has in all.
///
/// # Errors
/// Any `sqlx` failure, or a stored list that does not read back.
pub async fn receipts(conn: &mut SqliteConnection, subject: &str) -> Result<(Vec<Receipt>, i64), VoiceError> {
	let total = sqlx::query_scalar!(r#"SELECT COUNT(*) AS "total!: i64" FROM voice_note_deletion WHERE subject_id = ?1"#, subject)
		.fetch_one(&mut *conn)
		.await?;
	let rows = sqlx::query!(
		"SELECT note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed
		 FROM voice_note_deletion WHERE subject_id = ?1
		 ORDER BY deleted_at DESC, note_id DESC
		 LIMIT ?2",
		subject,
		RECEIPTS
	)
	.fetch_all(&mut *conn)
	.await?;
	let list = |text: &str| serde_json::from_str::<Vec<String>>(text).map_err(|_| VoiceError::Unreadable);
	let receipts = rows
		.into_iter()
		.map(|row| {
			Ok(Receipt {
				went: list(&row.went)?,
				stayed: list(&row.stayed)?,
				id: row.note_id,
				of: row.of_kind,
				recorded_at: row.recorded_at,
				size: row.size,
				stored_at: row.stored_at,
				deleted_at: row.deleted_at,
			})
		})
		.collect::<Result<Vec<_>, VoiceError>>()?;
	Ok((receipts, total))
}

/// Deletes what home heard in `subject`'s note `note_id`.
async fn remove_words(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<(), sqlx::Error> {
	// The take's meaning (docs/identity.md invariant 35) is made from its
	// words, so it goes with them.
	sqlx::query!("DELETE FROM voice_note_meaning WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?;
	sqlx::query!("DELETE FROM voice_transcript_word WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?;
	sqlx::query!("DELETE FROM voice_transcript WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?;
	Ok(())
}

/// Deletes `subject`'s note `note_id` and what goes with it, and says, in
/// fixed words, what went and what stayed.
async fn remove(conn: &mut SqliteConnection, subject: &str, note_id: &str, answers: bool) -> Result<(Vec<String>, Vec<String>), VoiceError> {
	// Words went only if home heard some: a silent or failed attempt is no words.
	let heard = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM voice_transcript WHERE subject_id = ?1 AND note_id = ?2 AND outcome = 'heard') AS "heard!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	remove_words(conn, subject, note_id).await?;
	let marked = sqlx::query!("DELETE FROM voice_note_set_aside WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?
		.rows_affected();
	// What the owner said it is about goes with it too (paulgsc/some-ui#4724);
	// that the mailbox was told stays, as the copy there does.
	sqlx::query!("DELETE FROM voice_note_about WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?;
	// The owner's marks putting it first are about the take, so they go
	// with it (paulgsc/server#1090).
	sqlx::query!("DELETE FROM voice_note_fast_track WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?;
	// What waits on it (`stage_want`, paulgsc/server#1091) names it, so it
	// goes with it; the waiting essay is withdrawn by its own next pass.
	sqlx::query!("DELETE FROM stage_want WHERE subject_id = ?1 AND item_key = ?2 AND stage = 'transcriber'", subject, note_id)
		.execute(&mut *conn)
		.await?;
	// Its moves along the conveyor are about the take, so they go with it.
	let moved = sqlx::query!("DELETE FROM studio_take_move WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?
		.rows_affected();
	sqlx::query!("DELETE FROM voice_note_audio WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?;
	sqlx::query!("DELETE FROM voice_note WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?;
	let filed = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM mailbox_transcript WHERE subject_id = ?1 AND note_id = ?2)
		       OR EXISTS (
		         SELECT 1 FROM mailbox_outgoing
		         WHERE subject_id = ?1 AND folder = 'pickup'
		           AND name >= 'pickup-' || ?2 || '-' AND name < 'pickup-' || ?2 || '.'
		           AND CASE WHEN json_valid(CAST(body AS TEXT)) THEN json_extract(CAST(body AS TEXT), '$.note') END = ?2
		       ) AS "filed!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	let judged = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM voice_transcript_verdict WHERE subject_id = ?1 AND note_id = ?2) AS "judged!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	let bite = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM game_bite WHERE subject_id = ?1 AND note_id = ?2) AS "bite!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	let on_drive = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM studio_take_on_drive WHERE subject_id = ?1 AND note_id = ?2) AS "on_drive!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;

	let mut went = vec![RECORDING.to_owned()];
	if heard {
		went.push(WORDS.to_owned());
	}
	if marked > 0 {
		went.push(SET_ASIDE_MARK.to_owned());
	}
	if moved > 0 {
		went.push(CONVEYOR_HISTORY.to_owned());
	}
	let mut stayed = Vec::new();
	if filed {
		stayed.push(MAILBOX_COPY.to_owned());
	}
	if on_drive {
		stayed.push(DRIVE_COPY.to_owned());
	}
	if answers {
		stayed.push(IDEA.to_owned());
	}
	if bite {
		stayed.push(GAME_BITE.to_owned());
	}
	if judged {
		stayed.push(VERDICT.to_owned());
	}
	Ok((went, stayed))
}

/// Deletes `subject`'s note `note_id` for good at `now`, if its kind is in
/// `on` (the handler passes [`SWITCHED_ON`]), and keeps its receipt.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the note read, its
/// deletion and the receipt see one snapshot and land together.
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure, and
/// [`VoiceError::Unreadable`] for a repeat whose receipt does not read back;
/// nothing is written then.
pub async fn delete(conn: &mut SqliteConnection, subject: &str, note_id: &str, on: &[Deletable], now: &str) -> Result<Deleted, VoiceError> {
	let Some(note) = sqlx::query!(
		"SELECT of_kind, of_ref, recorded_at, size, stored_at FROM voice_note WHERE subject_id = ?1 AND note_id = ?2",
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?
	else {
		return Ok(receipt(conn, subject, note_id).await?.map_or(Deleted::NotHeld, Deleted::Gone));
	};
	// A note whose recording was let go ([`let_go_audio`]) is held still, and
	// answered from its receipt: a note has one receipt, never a second.
	if let Some(receipt) = receipt(conn, subject, note_id).await? {
		return Ok(Deleted::Gone(receipt));
	}
	if Of::named(&note.of_kind).is_none() {
		return Ok(Deleted::Kept(Kept::Unread));
	}
	let answers = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM idea_answer WHERE subject_id = ?1 AND note_id = ?2) AS "answers!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	let by_kind = deletable(&note.of_kind, &note.of_ref, answers);
	// Any kind home could not hear may go (the owner, paulgsc/some-ui#3076):
	// its newest verdict is read only when its kind alone does not decide.
	let newest = if by_kind.is_some_and(|kind| on.contains(&kind)) || !on.contains(&Deletable::Unheard) {
		None
	} else {
		match crate::verdict::newest(conn, subject, note_id).await? {
			Some(newest) => Some(newest.verdict.kind),
			// Being heard again: the verdict the request answered decides.
			None => crate::attention::asked_of(conn, subject, note_id).await?,
		}
	};
	if !allows(on, by_kind, newest) {
		return Ok(Deleted::Kept(if by_kind.is_some() { Kept::SwitchedOff } else { Kept::ForGood }));
	}

	// The owner's delete answers a verdict that asked them to act (HEARD3),
	// recorded before what the verdict is read from goes.
	crate::attention::act(conn, subject, note_id, crate::attention::Act::Deleted, now).await?;
	let (went, mut stayed) = remove(conn, subject, note_id, answers).await?;
	let reconciled = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM voice_note_attention WHERE subject_id = ?1 AND note_id = ?2) AS "reconciled!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	if reconciled {
		stayed.push(RECONCILIATION.to_owned());
	}
	let receipt = Receipt {
		id: note_id.to_owned(),
		of: note.of_kind,
		recorded_at: note.recorded_at,
		size: note.size,
		stored_at: note.stored_at,
		deleted_at: now.to_owned(),
		went,
		stayed,
	};
	keep_receipt(conn, subject, &receipt).await?;
	Ok(Deleted::Gone(receipt))
}

/// Keeps `receipt` for `subject`: never updated, and only one per note.
async fn keep_receipt(conn: &mut SqliteConnection, subject: &str, receipt: &Receipt) -> Result<(), VoiceError> {
	let went_json = serde_json::Value::from(receipt.went.clone()).to_string();
	let stayed_json = serde_json::Value::from(receipt.stayed.clone()).to_string();
	sqlx::query!(
		"INSERT INTO voice_note_deletion (subject_id, note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed)
		 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
		subject,
		receipt.id,
		receipt.of,
		receipt.recorded_at,
		receipt.size,
		receipt.stored_at,
		receipt.deleted_at,
		went_json,
		stayed_json
	)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

/// Lets go of `subject`'s note `note_id`'s **recording only**, with a receipt.
///
/// The one delete path's audio-only act at `now`, if
/// [`Deletable::InterviewRetake`] is in `on`, for a week of mock interview's
/// middle takes (`crate::interview::let_go_retakes` chooses them).
///
/// Only `voice_note_audio`'s row goes. The note's description, every
/// transcript and word of it, its meaning, its verdicts, its marks and its
/// moves stay, and so does any copy of its words filed for the mailbox; the
/// receipt says so (`went` is the recording alone). A note let go before is
/// answered from its receipt, and nothing is written again.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, as [`delete`].
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure, and
/// [`VoiceError::Unreadable`] for a receipt that does not read back.
pub async fn let_go_audio(conn: &mut SqliteConnection, subject: &str, note_id: &str, on: &[Deletable], now: &str) -> Result<Deleted, VoiceError> {
	if let Some(receipt) = receipt(conn, subject, note_id).await? {
		return Ok(Deleted::Gone(receipt));
	}
	let Some(note) = sqlx::query!(
		"SELECT of_kind, recorded_at, size, stored_at FROM voice_note WHERE subject_id = ?1 AND note_id = ?2",
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?
	else {
		return Ok(Deleted::NotHeld);
	};
	if Of::named(&note.of_kind).is_none() {
		return Ok(Deleted::Kept(Kept::Unread));
	}
	if !on.contains(&Deletable::InterviewRetake) {
		return Ok(Deleted::Kept(Kept::SwitchedOff));
	}
	sqlx::query!("DELETE FROM voice_note_audio WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.execute(&mut *conn)
		.await?;
	let stays = sqlx::query!(
		r#"SELECT EXISTS (SELECT 1 FROM voice_transcript WHERE subject_id = ?1 AND note_id = ?2 AND outcome = 'heard') AS "heard!: bool",
		          EXISTS (SELECT 1 FROM voice_transcript_verdict WHERE subject_id = ?1 AND note_id = ?2) AS "judged!: bool",
		          EXISTS (SELECT 1 FROM mailbox_transcript WHERE subject_id = ?1 AND note_id = ?2) AS "filed!: bool",
		          EXISTS (SELECT 1 FROM voice_note_attention WHERE subject_id = ?1 AND note_id = ?2) AS "reconciled!: bool",
		          EXISTS (SELECT 1 FROM voice_note_set_aside WHERE subject_id = ?1 AND note_id = ?2) AS "marked!: bool",
		          EXISTS (SELECT 1 FROM studio_take_move WHERE subject_id = ?1 AND note_id = ?2) AS "moved!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	let mut stayed = vec![NOTE.to_owned()];
	for (held, what) in [
		(stays.heard, WORDS),
		(stays.marked, SET_ASIDE_MARK),
		(stays.moved, CONVEYOR_HISTORY),
		(stays.filed, MAILBOX_COPY),
		(stays.judged, VERDICT),
		(stays.reconciled, RECONCILIATION),
	] {
		if held {
			stayed.push(what.to_owned());
		}
	}
	let receipt = Receipt {
		id: note_id.to_owned(),
		of: note.of_kind,
		recorded_at: note.recorded_at,
		size: note.size,
		stored_at: note.stored_at,
		deleted_at: now.to_owned(),
		went: vec![RECORDING.to_owned()],
		stayed,
	};
	keep_receipt(conn, subject, &receipt).await?;
	Ok(Deleted::Gone(receipt))
}

#[cfg(test)]
mod tests {
	use super::{
		delete, let_go_audio, receipt, receipts, Deletable, Deleted, Kept, CONVEYOR_HISTORY, DRIVE_COPY, GAME_BITE, IDEA, MAILBOX_COPY, NOTE, RECEIPTS, RECONCILIATION, RECORDING,
		SET_ASIDE_MARK, SWITCHED_ON, VERDICT, WORDS,
	};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const B: &str = "subject-b";
	const NOW: &str = "2026-11-03T09:00:00.000Z";
	const ON: &[Deletable] = &[Deletable::StudioTake];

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

	async fn run(pool: &SqlitePool, statement: &'static str, subject: &str, id: &str) {
		sqlx::query(statement).bind(subject).bind(id).execute(pool).await.unwrap();
	}

	async fn note(pool: &SqlitePool, subject: &str, id: &str, of: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, ?3, 'build-journal-ep04:s3:2', '2026-11-01T10:00:00.000Z', 'audio/webm', 120, 's', '2026-11-01T10:05:00.000Z')",
		)
		.bind(subject)
		.bind(id)
		.bind(of)
		.execute(pool)
		.await
		.unwrap();
		run(pool, "INSERT INTO voice_note_audio (subject_id, note_id, body) VALUES (?1, ?2, x'00')", subject, id).await;
	}

	/// What home heard in it, a word of it, its Let go mark, its meaning,
	/// its words filed for the mailbox and Drive's listing of it.
	async fn everything_beside(pool: &SqlitePool, subject: &str, id: &str) {
		for statement in [
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, ?2, 'm', 'e', 1, 'heard', 'ko', 0.9, 1, 'w', 1, 'now')",
			"INSERT INTO voice_transcript_word (subject_id, note_id, model, word_index, text, start_ms, end_ms) VALUES (?1, ?2, 'm', 0, 'w', 0, 1)",
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at) VALUES (?1, ?2, 'm', 1, 'r', 'heard', '', 1, 'now')",
			"INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, ?2, 'then', 'now')",
			"INSERT INTO voice_note_meaning (subject_id, note_id, model, vector) VALUES (?1, ?2, 'm', zeroblob(1024))",
			"INSERT INTO mailbox_transcript (subject_id, note_id, model, n, filed_at) VALUES (?1, ?2, 'm', 1, 'now')",
			"INSERT INTO studio_take_on_drive (subject_id, note_id, listed_at, list_name, kept_at) VALUES (?1, ?2, 'then', 'drive-takes-20261101T000000Z.json', 'now')",
			"INSERT INTO voice_note_about (subject_id, note_id, about, said_at, stored_at) VALUES (?1, ?2, 'app', 'then', 'now')",
			"INSERT INTO mailbox_spoken (subject_id, note_id, n, about_seq, worded, filed_at) VALUES (?1, ?2, 1, 1, 1, 'now')",
		] {
			run(pool, statement, subject, id).await;
		}
	}

	async fn rows(pool: &SqlitePool, table: &'static str, subject: &str, id: &str) -> i64 {
		// Safe: `'static`, so `table` is a name this file writes.
		sqlx::query_scalar(sqlx::AssertSqlSafe(
			String::from("SELECT COUNT(*) FROM ") + table + " WHERE subject_id = ?1 AND note_id = ?2",
		))
		.bind(subject)
		.bind(id)
		.fetch_one(pool)
		.await
		.unwrap()
	}

	async fn gone(pool: &SqlitePool, subject: &str, id: &str, on: &[Deletable]) -> Deleted {
		let mut conn = pool.acquire().await.unwrap();
		delete(&mut conn, subject, id, on, NOW).await.unwrap()
	}

	/// IW8: letting go of a note's recording takes its audio alone, with a
	/// receipt that says so; the note, its words, verdict, meaning and mailbox
	/// copy stay. A repeat, and the owner's own delete after it, answer from
	/// that receipt and write nothing; switched off, nothing goes; a note not
	/// held is not one.
	#[tokio::test]
	async fn letting_go_of_a_recording_takes_the_audio_alone() {
		let pool = pool().await;
		note(&pool, A, "retake", "interview").await;
		everything_beside(&pool, A, "retake").await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(
			let_go_audio(&mut conn, A, "retake", &[Deletable::Unheard], NOW).await.unwrap(),
			Deleted::Kept(Kept::SwitchedOff)
		);
		assert_eq!(let_go_audio(&mut conn, A, "nope", SWITCHED_ON, NOW).await.unwrap(), Deleted::NotHeld);
		let Deleted::Gone(kept) = let_go_audio(&mut conn, A, "retake", SWITCHED_ON, NOW).await.unwrap() else {
			panic!("let go");
		};
		assert_eq!(kept.went, [RECORDING]);
		assert_eq!(
			kept.stayed,
			[NOTE, WORDS, SET_ASIDE_MARK, MAILBOX_COPY, VERDICT],
			"words include its meaning, made from them"
		);
		assert_eq!((kept.of.as_str(), kept.size, kept.deleted_at.as_str()), ("interview", 120, NOW));
		drop(conn);
		assert_eq!(rows(&pool, "voice_note_audio", A, "retake").await, 0, "the recording went");
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(
			crate::audio_head(&mut conn, A, "retake", crate::Of::Interview).await.unwrap(),
			None,
			"nothing to play: GET …/audio is a 404, never a 500"
		);
		drop(conn);
		for table in [
			"voice_note",
			"voice_transcript",
			"voice_transcript_word",
			"voice_transcript_verdict",
			"voice_note_meaning",
			"mailbox_transcript",
		] {
			assert_eq!(rows(&pool, table, A, "retake").await, 1, "{table} stays");
		}
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(
			let_go_audio(&mut conn, A, "retake", SWITCHED_ON, "later").await.unwrap(),
			Deleted::Gone(kept.clone()),
			"a repeat is answered from the receipt"
		);
		assert_eq!(delete(&mut conn, A, "retake", SWITCHED_ON, "later").await.unwrap(), Deleted::Gone(kept));
		drop(conn);
		assert_eq!(rows(&pool, "voice_note_deletion", A, "retake").await, 1, "one receipt");
		assert_eq!(rows(&pool, "voice_transcript", A, "retake").await, 1, "the owner's delete took nothing more");
		// A new model would hear every note again, but there is nothing left to hear in this one.
		let keys = crate::transcript::Keys {
			plain: "a-new-model",
			verbatim: "a-new-model+verbatim",
		};
		let mut conn = pool.acquire().await.unwrap();
		assert!(
			crate::transcript::waiting(&mut conn, keys, 3, 10).await.unwrap().is_empty(),
			"the transcriber never waits on it"
		);
	}

	/// A take home could not hear, deleted from My data, is a `deleted` act
	/// on its newest verdict (HEARD3): it leaves the attention list with the
	/// note, and its verdict and every act stay, as the receipt says.
	#[tokio::test]
	async fn deleting_a_garbled_take_records_the_act_and_keeps_it() {
		let pool = pool().await;
		note(&pool, A, "take", "studio").await;
		for statement in [
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, ?2, 'm', 'e', 1, 'heard', 'en', 0.9, 1, 'w', 1, 'now')",
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at)
			 VALUES (?1, ?2, 'm', 1, 'r', 'garbled', 'sparse', 1, 'now')",
		] {
			run(&pool, statement, A, "take").await;
		}
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(
			crate::attention::needing(&mut conn, A, Some(crate::attention::tests::KEYS), "2026-11-21T00:00:00.000Z")
				.await
				.unwrap()
				.1,
			1
		);
		drop(conn);
		let Deleted::Gone(first) = gone(&pool, A, "take", ON).await else {
			panic!("the take is gone");
		};
		assert_eq!(first.stayed, [VERDICT, RECONCILIATION]);
		let acts: Vec<(String, String, i64, String)> = sqlx::query_as("SELECT act, model, attempt, rule FROM voice_note_attention WHERE subject_id = ?1 AND note_id = 'take'")
			.bind(A)
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(acts, [(String::from("deleted"), String::from("m"), 1, String::from("r"))]);
		assert_eq!(gone(&pool, A, "take", ON).await, Deleted::Gone(first), "a repeat reads the receipt, and acts no more");
		assert_eq!(rows(&pool, "voice_note_attention", A, "take").await, 1);
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(
			crate::attention::needing(&mut conn, A, Some(crate::attention::tests::KEYS), "2026-11-21T00:00:00.000Z")
				.await
				.unwrap(),
			(Vec::new(), 0),
			"gone from the list"
		);
	}

	/// Home's ending of note `id` judged `verdict` (paulgsc/server#908).
	async fn judged(pool: &SqlitePool, subject: &str, id: &str, verdict: &str) {
		let spoke = verdict == "heard" || verdict == "garbled";
		let transcript = if spoke {
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, ?2, 'm', 'e', 1, 'heard', 'en', 0.9, 1, 'w', 1, 'now')"
		} else {
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
			 VALUES (?1, ?2, 'm', 'e', 1, 'silent', 1, 1, 'now')"
		};
		run(pool, transcript, subject, id).await;
		sqlx::query(
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at)
			 VALUES (?1, ?2, 'm', 1, 'r', ?3, '', ?4, 'now')",
		)
		.bind(subject)
		.bind(id)
		.bind(verdict)
		.bind(spoke.then_some(1))
		.execute(pool)
		.await
		.unwrap();
	}

	/// After a rollback, a note of a kind this build doesn't know is never
	/// deleted, nor its recording let go, even one home could not hear with
	/// every switch on: nothing of it goes and no receipt is written.
	#[tokio::test]
	async fn a_note_of_a_kind_home_does_not_know_is_never_deleted() {
		let pool = pool().await;
		note(&pool, A, "newer", "of-a-new-kind").await;
		judged(&pool, A, "newer", "failed").await;
		assert_eq!(gone(&pool, A, "newer", SWITCHED_ON).await, Deleted::Kept(Kept::Unread));
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(let_go_audio(&mut conn, A, "newer", SWITCHED_ON, NOW).await.unwrap(), Deleted::Kept(Kept::Unread));
		let held: (i64, i64, i64) = sqlx::query_as(
			"SELECT (SELECT COUNT(*) FROM voice_note WHERE note_id = 'newer'), (SELECT COUNT(*) FROM voice_note_audio WHERE note_id = 'newer'),
			        (SELECT COUNT(*) FROM voice_note_deletion)",
		)
		.fetch_one(&mut *conn)
		.await
		.unwrap();
		assert_eq!(held, (1, 1, 0));
	}

	/// The owner's call on paulgsc/some-ui#3076: a note of any kind home
	/// could not hear may be deleted, its game bite staying beside its
	/// verdict; one it heard, or has not judged, keeps its kind's rule, and
	/// so does every note while that switch is off.
	#[tokio::test]
	async fn any_kind_home_could_not_hear_may_go_and_a_heard_one_is_kept() {
		let pool = pool().await;
		for (id, of) in [("silent", "reflection"), ("garbled", "game"), ("heard", "reflection"), ("unjudged", "reflection")] {
			note(&pool, A, id, of).await;
		}
		judged(&pool, A, "silent", "nothing_said").await;
		judged(&pool, A, "garbled", "garbled").await;
		judged(&pool, A, "heard", "heard").await;
		run(
			&pool,
			"INSERT INTO game_bite (subject_id, note_id, how, live_strip, watching, started_at, mode, catalog_version) VALUES (?1, ?2, 'said-first', '', 1, 'then', 'light', 1)",
			A,
			"garbled",
		)
		.await;

		assert_eq!(gone(&pool, A, "silent", ON).await, Deleted::Kept(Kept::ForGood), "switched off, it keeps its kind's rule");
		assert_eq!(gone(&pool, A, "heard", SWITCHED_ON).await, Deleted::Kept(Kept::ForGood), "heard: the work");
		assert_eq!(gone(&pool, A, "unjudged", SWITCHED_ON).await, Deleted::Kept(Kept::ForGood), "not judged yet");
		let Deleted::Gone(silent) = gone(&pool, A, "silent", SWITCHED_ON).await else {
			panic!("a reflection home heard nothing said in goes");
		};
		assert_eq!(silent.of, "reflection");
		assert_eq!(silent.went, [RECORDING]);
		assert_eq!(silent.stayed, [VERDICT, RECONCILIATION]);
		let Deleted::Gone(garbled) = gone(&pool, A, "garbled", SWITCHED_ON).await else {
			panic!("a garbled game note goes");
		};
		assert_eq!(garbled.went, [RECORDING, WORDS]);
		assert_eq!(garbled.stayed, [GAME_BITE, VERDICT, RECONCILIATION]);
		assert_eq!(rows(&pool, "game_bite", A, "garbled").await, 1, "the bite's description stays");
		for id in ["heard", "unjudged"] {
			assert_eq!(rows(&pool, "voice_note_audio", A, id).await, 1, "{id}");
		}
	}

	#[tokio::test]
	async fn the_receipt_table_holds_exactly_its_described_columns() {
		let pool = pool().await;
		let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('voice_note_deletion') ORDER BY cid")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(
			columns,
			["subject_id", "note_id", "of_kind", "recorded_at", "size", "stored_at", "deleted_at", "went", "stayed"]
		);
	}

	/// Switched off, a take is kept whole and nothing is written, and so is
	/// an idea's spoken answer while only takes are on; every other kind is
	/// kept for good, switched on or not.
	#[tokio::test]
	async fn nothing_is_deleted_that_is_switched_off_or_kept_for_good() {
		let pool = pool().await;
		note(&pool, A, "take", "studio").await;
		note(&pool, A, "answer", "studio").await;
		run(
			&pool,
			"INSERT INTO idea_revision (subject_id, idea_id, revision, created_at, sent_at, title, topic, format, keywords, questions, stored_at)
			 VALUES (?1, ?2, 1, 'then', 'then', 't', 'Studio', 'short', '[]', 1, 'now')",
			A,
			"idea",
		)
		.await;
		run(
			&pool,
			"INSERT INTO idea_answer (subject_id, idea_id, revision, question, note_id, typed) VALUES (?1, 'idea', 1, 'what', ?2, NULL)",
			A,
			"answer",
		)
		.await;
		note(&pool, A, "reflection", "reflection").await;
		run(
			&pool,
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'studio', 'idea:i1:why', 'then', 'audio/webm', 1, 's', 'now')",
			A,
			"spoken",
		)
		.await;
		everything_beside(&pool, A, "take").await;

		assert_eq!(gone(&pool, A, "take", &[]).await, Deleted::Kept(Kept::SwitchedOff));
		assert_eq!(gone(&pool, A, "answer", ON).await, Deleted::Kept(Kept::SwitchedOff), "an answer has its own switch");
		assert_eq!(gone(&pool, A, "reflection", SWITCHED_ON).await, Deleted::Kept(Kept::ForGood));
		assert_eq!(gone(&pool, A, "spoken", ON).await, Deleted::Kept(Kept::SwitchedOff), "so does a spoken answer");
		for id in ["take", "answer", "reflection"] {
			assert_eq!(rows(&pool, "voice_note", A, id).await, 1, "{id}");
			assert_eq!(rows(&pool, "voice_note_audio", A, id).await, 1, "{id}");
		}
		for table in [
			"voice_transcript",
			"voice_transcript_word",
			"voice_transcript_verdict",
			"voice_note_set_aside",
			"voice_note_meaning",
		] {
			assert_eq!(rows(&pool, table, A, "take").await, 1, "{table}");
		}
		let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note_deletion").fetch_one(&pool).await.unwrap();
		assert_eq!(receipts, 0);
	}

	/// Switched on, a take goes with its audio, its words, its meaning and
	/// its mark (docs/identity.md invariant 35); its
	/// mailbox copy and Drive's listing stay; the receipt says so, and a
	/// repeat answers with the same receipt. Another subject's take is
	/// neither deleted nor named.
	#[tokio::test]
	async fn a_take_switched_on_goes_and_leaves_a_receipt() {
		let pool = pool().await;
		note(&pool, A, "take", "studio").await;
		note(&pool, B, "take", "studio").await;
		everything_beside(&pool, A, "take").await;
		run(
			&pool,
			"INSERT INTO studio_take_move (subject_id, note_id, seq, from_station, to_station, moved_at, labels, comment, issue, stored_at)
			 VALUES (?1, ?2, 1, 'in-the-oven', 'cooking', 'then', NULL, NULL, NULL, 'now')",
			A,
			"take",
		)
		.await;
		run(
			&pool,
			"INSERT INTO stage_want (waiter, waiter_key, stage, subject_id, item_key) VALUES ('cards_essays', 'essay', 'transcriber', ?1, ?2)",
			A,
			"take",
		)
		.await;
		run(
			&pool,
			"INSERT INTO voice_note_fast_track (subject_id, note_id, n, act, acted_at) VALUES (?1, ?2, 1, 'fast', 'now')",
			A,
			"take",
		)
		.await;

		assert_eq!(gone(&pool, B, "nope", ON).await, Deleted::NotHeld);
		let Deleted::Gone(first) = gone(&pool, A, "take", ON).await else {
			panic!("the take is gone");
		};
		assert_eq!(first.of, "studio");
		assert_eq!((first.recorded_at.as_str(), first.size, first.deleted_at.as_str()), ("2026-11-01T10:00:00.000Z", 120, NOW));
		assert_eq!(first.went, [RECORDING, WORDS, SET_ASIDE_MARK, CONVEYOR_HISTORY]);
		assert_eq!(first.stayed, [MAILBOX_COPY, DRIVE_COPY, VERDICT]);
		for table in [
			"voice_note",
			"voice_note_audio",
			"voice_transcript",
			"voice_transcript_word",
			"voice_note_set_aside",
			"voice_note_meaning",
			"studio_take_move",
			"voice_note_fast_track",
			"voice_note_about",
		] {
			assert_eq!(rows(&pool, table, A, "take").await, 0, "{table}");
		}
		// What home made of it stays, numbers and codes only (HEARD1, the
		// owner's call on #911): it leaves with the account alone.
		for table in ["mailbox_transcript", "mailbox_spoken", "studio_take_on_drive", "voice_transcript_verdict"] {
			assert_eq!(rows(&pool, table, A, "take").await, 1, "{table}");
		}
		assert_eq!(gone(&pool, A, "take", ON).await, Deleted::Gone(first.clone()), "a repeat reads the receipt");
		assert_eq!(rows(&pool, "voice_note", B, "take").await, 1, "B's take is B's");
		let wanted: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM stage_want").fetch_one(&pool).await.unwrap();
		assert_eq!(wanted, 0, "what waited on it goes with it (#1091)");
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(receipt(&mut conn, B, "take").await.unwrap(), None);
	}

	/// A take home heard nothing in goes alone: its receipt names only the
	/// recording, a failed attempt to hear it not being words.
	#[tokio::test]
	async fn a_bare_takes_receipt_names_only_the_recording() {
		let pool = pool().await;
		note(&pool, A, "take", "studio").await;
		run(
			&pool,
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, took_ms, heard_at)
			 VALUES (?1, ?2, 'm', 'e', 1, 'failed', 1, 'now')",
			A,
			"take",
		)
		.await;
		let Deleted::Gone(receipt) = gone(&pool, A, "take", ON).await else {
			panic!("the take is gone");
		};
		assert_eq!(receipt.went, [RECORDING]);
		assert!(receipt.stayed.is_empty());
	}

	/// CONVEYOR3: a take's pickup carries what home heard, so a take filed
	/// for pickup before its transcript was says its mailbox copy stayed.
	#[tokio::test]
	async fn a_takes_pickup_is_a_mailbox_copy_that_stays() {
		let pool = pool().await;
		// `a`'s pickups' names are a prefix of `a-b`'s: only the body says
		// whose a pickup is.
		note(&pool, A, "a", "studio").await;
		note(&pool, A, "a-b", "studio").await;
		run(
			&pool,
			r#"INSERT INTO mailbox_outgoing (subject_id, folder, name, sha256, body, filed_at)
			   VALUES (?1, 'pickup', 'pickup-' || ?2 || '-1.json', 's', CAST('{"note":"' || ?2 || '","heard":"w"}' AS BLOB), 'now')"#,
			A,
			"a-b",
		)
		.await;
		let Deleted::Gone(receipt) = gone(&pool, A, "a", ON).await else {
			panic!("the take is gone");
		};
		assert!(receipt.stayed.is_empty(), "another take's pickup is not this one's");
		let Deleted::Gone(receipt) = gone(&pool, A, "a-b", ON).await else {
			panic!("the other take is gone");
		};
		assert_eq!(receipt.stayed, [MAILBOX_COPY]);
	}

	#[tokio::test]
	async fn a_receipt_is_never_rewritten_and_leaves_with_the_account() {
		let pool = pool().await;
		note(&pool, A, "take", "studio").await;
		note(&pool, B, "take", "studio").await;
		assert!(matches!(gone(&pool, A, "take", ON).await, Deleted::Gone(_)));
		assert!(matches!(gone(&pool, B, "take", ON).await, Deleted::Gone(_)));
		let refused = sqlx::query("UPDATE voice_note_deletion SET went = '[]'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"));
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		let left: Vec<String> = sqlx::query_scalar("SELECT subject_id FROM voice_note_deletion").fetch_all(&pool).await.unwrap();
		assert_eq!(left, [B]);
	}
	/// Switched on, an idea's spoken answer goes as a take does, and the
	/// idea keeps its place: `idea_answer` still names the note, and the
	/// receipt says the idea stayed. A spoken answer no idea names goes
	/// with no idea to stay.
	#[tokio::test]
	async fn an_idea_answer_switched_on_goes_and_its_idea_stays() {
		let pool = pool().await;
		note(&pool, A, "answer", "studio").await;
		everything_beside(&pool, A, "answer").await;
		run(
			&pool,
			"INSERT INTO idea_revision (subject_id, idea_id, revision, created_at, sent_at, title, topic, format, keywords, questions, stored_at)
			 VALUES (?1, ?2, 1, 'then', 'then', 't', 'Studio', 'short', '[]', 1, 'now')",
			A,
			"idea",
		)
		.await;
		run(
			&pool,
			"INSERT INTO idea_answer (subject_id, idea_id, revision, question, note_id, typed) VALUES (?1, 'idea', 1, 'what', ?2, NULL)",
			A,
			"answer",
		)
		.await;
		run(
			&pool,
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'studio', 'idea:i1:why', 'then', 'audio/webm', 1, 's', 'now')",
			A,
			"spoken",
		)
		.await;

		let Deleted::Gone(answer) = gone(&pool, A, "answer", SWITCHED_ON).await else {
			panic!("the answer is gone");
		};
		assert_eq!(answer.went, [RECORDING, WORDS, SET_ASIDE_MARK]);
		assert_eq!(answer.stayed, [MAILBOX_COPY, DRIVE_COPY, IDEA, VERDICT]);
		for table in ["voice_note", "voice_note_audio", "voice_transcript", "voice_transcript_word", "voice_note_set_aside"] {
			assert_eq!(rows(&pool, table, A, "answer").await, 0, "{table}");
		}
		assert_eq!(rows(&pool, "voice_transcript_verdict", A, "answer").await, 1, "its verdict stays");
		assert_eq!(rows(&pool, "idea_answer", A, "answer").await, 1, "the idea keeps its answer's place");
		let Deleted::Gone(spoken) = gone(&pool, A, "spoken", SWITCHED_ON).await else {
			panic!("the spoken answer is gone");
		};
		assert_eq!((spoken.went, spoken.stayed), (vec![RECORDING.to_owned()], Vec::new()));
	}

	/// The list of receipts is the subject's own, newest deleted first, at
	/// most `RECEIPTS`, with how many there are in all.
	#[tokio::test]
	async fn the_receipts_read_back_newest_first_bounded_and_the_subjects_own() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(receipts(&mut conn, A).await.unwrap(), (Vec::new(), 0));
		drop(conn);
		let many = usize::try_from(RECEIPTS).unwrap() + 2;
		// `n` as its last `width` digits, zero-padded.
		let digits = |n: usize, width: usize| -> String {
			let text = (n + 10_usize.pow(u32::try_from(width).unwrap())).to_string();
			text.chars().skip(1).collect()
		};
		let id_of = |n: usize| String::from("t") + &digits(n, 3);
		for n in 0..many {
			let id = id_of(n);
			let at = String::from("2026-11-03T09:") + &digits(n / 60, 2) + ":" + &digits(n % 60, 2) + ".000Z";
			note(&pool, A, &id, "studio").await;
			let mut conn = pool.acquire().await.unwrap();
			assert!(matches!(delete(&mut conn, A, &id, ON, &at).await.unwrap(), Deleted::Gone(_)));
		}
		note(&pool, B, "theirs", "studio").await;
		assert!(matches!(gone(&pool, B, "theirs", ON).await, Deleted::Gone(_)));

		let mut conn = pool.acquire().await.unwrap();
		let (listed, total) = receipts(&mut conn, A).await.unwrap();
		assert_eq!(total, i64::try_from(many).unwrap());
		assert_eq!(listed.len(), usize::try_from(RECEIPTS).unwrap());
		assert_eq!(listed.first().unwrap().id, id_of(many - 1), "the newest first");
		assert!(listed.iter().zip(listed.iter().skip(1)).all(|(newer, older)| newer.deleted_at >= older.deleted_at));
		assert!(listed.iter().all(|each| each.id != "theirs" && each.went == [RECORDING]));
		let (theirs, one) = receipts(&mut conn, B).await.unwrap();
		assert_eq!((theirs.len(), one), (1, 1));
	}
}
