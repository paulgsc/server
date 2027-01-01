//! A note said with Speak, from the phone's menu on any screen
//! (paulgsc/some-ui#4724): whose routine reads it, and what the owner said it
//! is about. `voice_note_about`.
//!
//! A note said with Speak is an [`crate::Of::Soundbite`] whose `ref` starts
//! with the wing it was begun in (`jobs:company:<ask>`), or with Self or
//! Clock where the owner talked on over one of them
//! (`self:over:jobs:company:<ask>`; C3206 in paulgsc/some-ui). One from the page
//! Speak replaced says how it came to be recorded instead (`direct`), and is
//! for no routine.
//!
//! - **By wing** ([`goes`]; the call is C3205 in paulgsc/some-ui). Said in
//!   Practice, Studio, Jobs or Cast, its words are filed for the routines.
//!   Said in Self, in Clock, on the start page or in Settings, they stay home
//!   until the owner says the note is about the app. The mailbox's Worker
//!   holds the same table (`SPOKEN_WINGS`) and refuses what it forbids.
//! - **The owner's word, by one tap.** [`say_about`] keeps it, one row each
//!   time, and the one said last stands ([`said_about`]): a phone away from
//!   home may send an earlier word after a later one.
//! - **Only a note the subject holds,** and only one said with Speak.
//! - **Per subject.** Every query takes the subject and filters on it.
//! - **Written only by `PUT /voice-notes/:id/about`** (`file_host`'s
//!   `handlers::voice`).

use crate::{Of, VoiceError};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::SqliteConnection;

/// What a note said with Speak is about, as the owner said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SaidAbout {
	/// What was on the screen.
	This,
	/// The app itself.
	App,
}

impl SaidAbout {
	/// The wire and stored name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::This => "this",
			Self::App => "app",
		}
	}

	/// The one `name` names, if any.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		[Self::This, Self::App].into_iter().find(|about| about.as_str() == name)
	}
}

/// Who reads a note's words, by the wing it was said in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goes {
	/// The routine of that wing, whatever the owner said since.
	ToARoutine,
	/// None, until the owner says the note is about the app.
	OnlyAboutTheApp,
}

/// Who reads a note said with Speak whose `ref` is `of_ref`; `None` for a
/// `ref` that names no wing, as a soundbite's from before Speak doesn't.
#[must_use]
pub fn goes(of_ref: &str) -> Option<Goes> {
	match of_ref.split(':').next().unwrap_or_default() {
		"practice" | "studio" | "jobs" | "cast" => Some(Goes::ToARoutine),
		"self" | "clock" | "start" | "settings" => Some(Goes::OnlyAboutTheApp),
		_ => None,
	}
}

/// Whether the words of a note said with Speak may be filed for the routines,
/// `said` being the owner's last word on it.
#[must_use]
pub fn is_for_a_routine(of_ref: &str, said: Option<SaidAbout>) -> bool {
	match goes(of_ref) {
		Some(Goes::ToARoutine) => true,
		Some(Goes::OnlyAboutTheApp) => said == Some(SaidAbout::App),
		None => false,
	}
}

/// Whether the words of `subject`'s note `note_id`, said about `of_ref`, stay
/// home now, whatever was filed before.
///
/// They do where no routine is to read them ([`is_for_a_routine`]), and where
/// the owner has let the note go or deleted it.
///
/// # Errors
/// As [`said_about`].
pub async fn stays_home(conn: &mut SqliteConnection, subject: &str, note_id: &str, of_ref: &str) -> Result<bool, VoiceError> {
	if !crate::holds(conn, subject, note_id).await? || crate::set_aside::set_aside_at(conn, subject, note_id).await?.is_some() {
		return Ok(true);
	}
	let said = said_about(conn, subject, note_id).await?;
	Ok(!is_for_a_routine(of_ref, said.map(|(_, about)| about)))
}

/// How far ahead of home's clock a phone's may run and its word still be
/// taken. Within it, a word from a phone running fast may stand over one said
/// a little later on another.
const AHEAD: chrono::TimeDelta = chrono::TimeDelta::minutes(1);

/// Whether a word said at `at` is too far ahead of `now`.
///
/// `at` is as [`crate::set_aside::when`] gives it. The phone keeps such a
/// word, and sends it again once home's clock has come that far. One in no
/// year this can read is too far ahead too.
#[must_use]
pub fn is_ahead(at: &str, now: DateTime<Utc>) -> bool {
	DateTime::parse_from_rfc3339(at).map_or(true, |at| at.with_timezone(&Utc) > now + AHEAD)
}

/// What became of the owner's word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
	/// Kept, or already kept as said then.
	Said,
	/// The subject holds no such note said with Speak: nothing written.
	NotHeld,
}

/// Keeps that `subject` said at `at` (as [`crate::set_aside::when`] gives it)
/// that its note `note_id` is about `about`, recorded by home at `now`.
///
/// A repeat changes nothing. A word said further ahead of `now` than
/// [`AHEAD`] is for its caller to refuse ([`is_ahead`]): kept, no later word
/// could take it back. Run it in a `BEGIN IMMEDIATE` transaction, so the read of the note
/// and the write see one snapshot.
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure; nothing is written then.
pub async fn say_about(conn: &mut SqliteConnection, subject: &str, note_id: &str, about: SaidAbout, at: &str, now: &str) -> Result<Kept, VoiceError> {
	let of_ref = crate::ref_of(conn, subject, note_id, Of::Soundbite).await?.flatten();
	if of_ref.as_deref().and_then(goes).is_none() {
		return Ok(Kept::NotHeld);
	}
	let about = about.as_str();
	sqlx::query!(
		"INSERT INTO voice_note_about (subject_id, note_id, about, said_at, stored_at)
		 VALUES (?1, ?2, ?3, ?4, ?5)
		 ON CONFLICT (subject_id, note_id, said_at, about) DO NOTHING",
		subject,
		note_id,
		about,
		at,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(Kept::Said)
}

/// The owner's last word on `subject`'s note `note_id` and its number, if
/// they said.
///
/// # Errors
/// [`VoiceError::Unreadable`] for a stored word this crate never writes, and
/// [`VoiceError::Storage`] for any `sqlx` failure.
pub async fn said_about(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Option<(i64, SaidAbout)>, VoiceError> {
	let last = sqlx::query!(
		r#"SELECT seq AS "seq!: i64", about AS "about!: String" FROM voice_note_about
		   WHERE subject_id = ?1 AND note_id = ?2 ORDER BY said_at DESC, seq DESC LIMIT 1"#,
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?;
	last
		.map(|row| SaidAbout::named(&row.about).map(|about| (row.seq, about)).ok_or_else(|| VoiceError::Unreadable))
		.transpose()
}

#[cfg(test)]
mod tests {
	use super::{goes, is_ahead, said_about, say_about, Goes, Kept, SaidAbout};
	use crate::set_aside::when;
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use SaidAbout::{App, This};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const B: &str = "subject-b";
	const TEN: &str = "2027-01-04T10:00:00.000Z";
	const ELEVEN: &str = "2027-01-04T11:00:00.000Z";
	const NOW: &str = "2027-01-04T12:00:00.000Z";

	/// Two subjects, each holding a note `n` about the Jobs page.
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
			note(&pool, subject, "n", "soundbite", "jobs").await;
		}
		pool
	}

	async fn note(pool: &SqlitePool, subject: &str, id: &str, of_kind: &str, of_ref: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, ?3, ?4, '2027-01-04T09:00:00.000Z', 'audio/webm', 120, 's', '2027-01-04T09:01:00.000Z')",
		)
		.bind(subject)
		.bind(id)
		.bind(of_kind)
		.bind(of_ref)
		.execute(pool)
		.await
		.unwrap();
	}

	async fn say(pool: &SqlitePool, subject: &str, id: &str, about: SaidAbout, at: &str) -> Kept {
		say_about(&mut pool.acquire().await.unwrap(), subject, id, about, at, NOW).await.unwrap()
	}

	async fn stands(pool: &SqlitePool, subject: &str, id: &str) -> Option<SaidAbout> {
		said_about(&mut pool.acquire().await.unwrap(), subject, id).await.unwrap().map(|(_, about)| about)
	}

	async fn rows(pool: &SqlitePool) -> i64 {
		sqlx::query_scalar("SELECT count(*) FROM voice_note_about").fetch_one(pool).await.unwrap()
	}

	/// Every wing the phone begins a note in (some-ui `lib/speak/subjects.ts`),
	/// and none for what isn't Speak's.
	#[tokio::test]
	async fn each_wing_says_who_reads_its_notes_and_only_a_note_of_speaks_takes_a_word() {
		let pool = pool().await;
		for (of_ref, whose) in [
			("practice", Some(Goes::ToARoutine)),
			("studio:episodes", Some(Goes::ToARoutine)),
			("jobs:company:mail-1", Some(Goes::ToARoutine)),
			("cast", Some(Goes::ToARoutine)),
			("self:history", Some(Goes::OnlyAboutTheApp)),
			("self:over:jobs:company:mail-1", Some(Goes::OnlyAboutTheApp)),
			("clock", Some(Goes::OnlyAboutTheApp)),
			("start", Some(Goes::OnlyAboutTheApp)),
			("settings", Some(Goes::OnlyAboutTheApp)),
			("direct", None),
			("jobsite", None),
			("", None),
		] {
			assert_eq!(goes(of_ref), whose, "{of_ref}");
			note(&pool, A, of_ref, "soundbite", of_ref).await;
			let kept = say(&pool, A, of_ref, App, TEN).await;
			assert_eq!(kept, if whose.is_some() { Kept::Said } else { Kept::NotHeld }, "{of_ref}");
		}
		assert_eq!(rows(&pool).await, 9, "one for each of Speak's");
		note(&pool, A, "a-jobs-answer", "jobs", "jobs").await;
		assert_eq!(say(&pool, A, "a-jobs-answer", App, TEN).await, Kept::NotHeld, "no soundbite");
		assert_eq!(say(&pool, A, "none", App, TEN).await, Kept::NotHeld, "no note");
		assert_eq!(rows(&pool).await, 9);
	}

	#[tokio::test]
	async fn the_word_said_last_stands_in_either_order_and_every_one_is_kept_once() {
		let pool = pool().await;
		assert_eq!(stands(&pool, A, "n").await, None);
		say(&pool, A, "n", App, ELEVEN).await;
		say(&pool, A, "n", This, TEN).await;
		assert_eq!(stands(&pool, A, "n").await, Some(App), "the earlier came last");
		assert_eq!(say(&pool, A, "n", App, ELEVEN).await, Kept::Said, "sent again");
		assert_eq!(rows(&pool).await, 2);
		// Two in one moment: the one home heard last.
		say(&pool, A, "n", This, ELEVEN).await;
		assert_eq!(stands(&pool, A, "n").await, Some(This));
		assert_eq!(rows(&pool).await, 3);
		assert_eq!(stands(&pool, B, "n").await, None, "another's note of the same name");
	}

	#[tokio::test]
	async fn a_note_set_aside_still_takes_a_word() {
		let pool = pool().await;
		crate::set_aside::set_aside(&mut pool.acquire().await.unwrap(), A, "n", TEN, NOW).await.unwrap();
		assert_eq!(say(&pool, A, "n", App, ELEVEN).await, Kept::Said);
		assert_eq!(stands(&pool, A, "n").await, Some(App));
	}

	#[test]
	fn a_word_is_taken_up_to_a_minute_ahead_and_in_no_year_past_reading() {
		let now = NOW.parse().unwrap();
		for (at, ahead) in [
			(TEN, false),
			("2027-01-04T12:01:00.000Z", false),
			("2027-01-04T12:01:00.001Z", true),
			("9999-12-31T23:59:59-01:00", true),
		] {
			assert_eq!(is_ahead(&when(at).unwrap(), now), ahead, "{at}");
		}
	}
}
