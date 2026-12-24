//! One pass of the transcriber: the notes the model has not heard, those
//! tried fewest times first and then oldest first, one at a time, each kept
//! as an attempt in `voice_transcript`.
//!
//! - **A note that keeps failing never holds the queue** (TR1, C895;
//!   `voice_repo::transcript::waiting` states it).
//! - **Bounded.** A pass takes at most [`BATCH`] notes, each heard on a
//!   blocking thread by its deadline, and gives each one attempt, so a note
//!   that fails is retried a pass later, not at once, and at most
//!   [`ATTEMPTS`] times by one model (`voice_repo::transcript::waiting`),
//!   until the owner asks home to hear it again, which opens a fresh set of
//!   [`ATTEMPTS`] under a fresh key, `<key>+again<k>` (paulgsc/some-ui#3339).
//! - **An interview take is heard verbatim** ([`super::verbatim`], IW2):
//!   decoded with the prompt that keeps fillers, and kept under the model's
//!   verbatim key, which is the only key it waits on. Every other note is
//!   decoded and kept as before, under the model's file name.
//! - **Nothing outlives its account.** The attempt is written under
//!   `auth::DeletionLock`, and only for a note the subject still holds,
//!   checked in the transaction that writes (docs/identity.md invariant 9).
//!   The lock is never held while a note is heard.
//! - **A shutdown keeps nothing.** An attempt cancelled midway says nothing
//!   about the note, so it is not written, and the note waits for the next
//!   start.
//! - **The meaning index is written with the words** (docs/take-library.md,
//!   docs/identity.md invariant 35), when there is a model: a take heard is
//!   embedded in the transaction that keeps its hearing, so it is searchable
//!   by meaning as soon as it is heard, and a pass first gives a vector to
//!   at most [`BATCH`] takes heard before the index existed
//!   (`voice_repo::meaning::unindexed`), each in its own transaction under
//!   the deletion hold. Embedding is a lookup per token, so neither holds a
//!   transaction longer than its write.
//! - **A heard hunch is looked up where it is heard** (paulgsc/server#1261,
//!   KP4): a `hunch` note's words are looked up against the phrase shelf
//!   (`crate::phrases`) in the transaction that keeps its hearing, and a
//!   miss is kept once under its `ref` (`korean_repo::hunch`), so a hunch
//!   whose phone left before the words came back is still kept. The phone's
//!   own lookup of the same hunch then changes nothing. Without the shelf's
//!   index a heard hunch is kept as unmatched: it is heard once, and the
//!   record comes before precision. A lookup is an
//!   embedding and a scan of the shelf's few dozen intents, so it lengthens
//!   no transaction past its write, and it adds no clock, lane or bound.
//! - **A busy box is nobody's fault** (L1, paulgsc/server#706). Each hearing
//!   is bracketed by a [`crate::contention::Window`]: a `deadline` reached while
//!   the box's CPU was contended is kept as nothing, so it never uses up one
//!   of the note's [`ATTEMPTS`]; the pass stops, and the next hears the note
//!   again. One note is excused at most [`crate::contention::NOBODYS`] times in a
//!   row, then kept as it ended, and the pass stops there too. While a note
//!   is being excused it is heard first (`transcript::waiting_first`), so no
//!   other note's streak replaces its own; once kept, its streak is over and
//!   the next pass starts from the queue as it stands (C896).

use super::engine::{Cancelled, Decode, Hear, Heard, Work};
use super::turn::Turn;
use super::verbatim;
use crate::auth::DeletionLock;
use crate::contention::{Excuse, Guard, Window};
use crate::phrases::Phrases;
use sqlx::SqlitePool;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use voice_repo::meaning::{self, Embed, Indexed};
use voice_repo::transcript::{self, Attempt, Kept, Keys, Outcome, Urgency};
use voice_repo::verdict::{Judged, Verdict};
use voice_repo::VoiceError;

/// The most attempts one model makes on one note.
pub(crate) const ATTEMPTS: i64 = 3;

/// The most notes one pass hears.
pub(crate) const BATCH: i64 = 20;

/// What a pass did: the kind of each attempt it kept, in order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Pass {
	pub kept: Vec<&'static str>,
	/// How many takes it gave a vector in the meaning index, heard in this
	/// pass or before the index existed.
	pub indexed: usize,
	/// The server began shutting down during the pass.
	pub cancelled: bool,
	/// Deadlines the box's contention excused: kept as nothing, and the pass
	/// stopped there.
	pub excused: usize,
	/// Deadlines contention would have excused, kept anyway: their note was
	/// excused [`crate::contention::NOBODYS`] times in a row already.
	pub judged_anyway: usize,
	/// Hearings whose window could not read the box's counters: kept as
	/// before the guard.
	pub unreadable: usize,
	/// The pass stopped to give the lane a turn ([`super::turn`], TR4).
	pub gave_way: bool,
}

/// Hears up to [`BATCH`] waiting notes with `hear`, each by `per_note`,
/// and with a `meaning` model, first gives up to [`BATCH`] takes heard
/// before the index existed their vectors.
///
/// # Errors
/// A storage failure, which ends the pass; the attempts and vectors kept
/// before it stay kept, and the next pass carries on from them.
#[cfg(test)]
#[allow(clippy::too_many_arguments)] // run_once_telling's, less whom to tell
pub(crate) async fn run_once<H: Hear>(
	db: &SqlitePool,
	hear: &Arc<H>,
	meaning: Option<&dyn Embed>,
	deletion: &DeletionLock,
	per_note: Duration,
	guard: &mut Guard<(String, String)>,
	cancel: &CancellationToken,
	now: &(dyn Fn() -> String + Sync),
) -> Result<Pass, VoiceError> {
	run_once_telling(db, hear, (meaning, None), deletion, per_note, (guard, &mut Turn::unbounded()), cancel, now, &|| {}).await
}

/// Whether `note` is a fast-tracked take's one try (marked, never tried by
/// the queue's model), which the give does not hold (the owner's ruling on
/// #1090, 2026-11-21).
///
/// An excused try keeps no attempt, so the take the guard is excusing gives
/// way as any note does: otherwise contention, when renders run, would let it
/// skip the give again on each excuse. With the excused note first, a give
/// started on it holds the fast-tracked take behind it too, for at most GIVE.
fn first_try(guard: &Guard<(String, String)>, note: &transcript::Waiting) -> bool {
	let excused = guard
		.streak
		.current()
		.is_some_and(|(subject, note_id)| *subject == note.subject && *note_id == note.note_id);
	note.urgency == Urgency::FastTrack && !excused
}

/// `run_once`, calling `heard` as soon as each note home is done with is kept
/// (heard, or judged with nothing heard: #1669), and
/// with the phrase shelf's index beside the model, looking each heard hunch
/// up (the module doc).
///
/// A transcript is then committed and on its way to the
/// mailbox, so its pass need not wait for the rest of the batch, or for a
/// later note's storage failure to end the pass (MBP2).
///
/// # Errors
/// As `run_once`.
#[allow(clippy::too_many_arguments)] // run_once's, and whom to tell of each note heard
pub(crate) async fn run_once_telling<H: Hear>(
	db: &SqlitePool,
	hear: &Arc<H>,
	(meaning, phrases): (Option<&dyn Embed>, Option<&Phrases>),
	deletion: &DeletionLock,
	per_note: Duration,
	(guard, turn): (&mut Guard<(String, String)>, &mut Turn),
	cancel: &CancellationToken,
	now: &(dyn Fn() -> String + Sync),
	heard: &(dyn Fn() + Sync),
) -> Result<Pass, VoiceError> {
	let mut pass = Pass::default();
	let verbatim_key = verbatim::key(hear.model());
	let keys = Keys {
		plain: hear.model(),
		verbatim: &verbatim_key,
	};
	// The stage's headline signal first, so nothing the pass does after it
	// can leave it standing from an earlier pass (#3333).
	tell_backlog(db, keys).await?;
	if let Some(embed) = meaning {
		pass.indexed += catch_up(db, embed, deletion).await?;
	}
	let waiting = {
		let mut conn = db.acquire().await?;
		let first = guard.streak.current().map(|(subject, note_id)| (subject.as_str(), note_id.as_str()));
		transcript::waiting_first(&mut conn, keys, ATTEMPTS, BATCH, first).await?
	};
	if waiting.is_empty() {
		turn.rested();
	}
	for note in waiting {
		if cancel.is_cancelled() {
			pass.cancelled = true;
			break;
		}
		if !first_try(guard, &note) && gives_way(turn, &mut pass) {
			break;
		}
		let audio = {
			let mut conn = db.acquire().await?;
			transcript::audio(&mut conn, &note.subject, &note.note_id).await?
		};
		// Gone since the list was read: it went with its account.
		let Some(audio) = audio else { continue };
		// Under the note's own key: its model's, or a fresh one the owner asked for.
		let (decode, model) = (if note.verbatim { Decode::Verbatim } else { Decode::Plain }, note.key.as_str());
		let started = Instant::now();
		let window = Window::open(guard.gauge.as_ref());
		let attempt = {
			let (hear, cancel) = (Arc::clone(hear), cancel.clone());
			let deadline = started + per_note;
			let language = note.expected_language;
			tokio::task::spawn_blocking(move || hear.hear(&audio, decode, language, deadline, &cancel)).await
		};
		let attempted = match attempt {
			Ok(Ok(done)) => done,
			Ok(Err(Cancelled)) => {
				pass.cancelled = true;
				break;
			}
			// The engine panicked: a failure of this note, kept as one. Only a
			// build that unwinds gets here: release aborts on a panic, so on
			// home the process ends and hears the note again (#1186).
			Err(_) => Heard {
				outcome: super::engine::engine_failed("the engine panicked"),
				duration_ms: None,
				measures: None,
				work: Work::none(),
			},
		};
		let took = started.elapsed();
		let seen = window.close(guard.gauge.as_ref());
		pass.unreadable += usize::from(seen.unreadable());
		let Some(judged_anyway) = excuse(guard, &mut pass, &note, &attempted, seen.cpu_contended(), took) else {
			break;
		};
		let kind = attempted.outcome.kind();
		// Judged as it is kept, from what the engine said of it: the last
		// failure the worker will make on this note is final (HEARD1).
		let measures = attempted.measures;
		let expected = note.expected_language;
		let attempt = Attempt {
			model,
			engine: hear.engine(),
			outcome: attempted.outcome,
			duration_ms: attempted.duration_ms,
			took_ms: i64::try_from(took.as_millis()).unwrap_or(i64::MAX),
		};
		let judge = |n: i64| super::verdict::judge(&attempt.outcome, measures.as_ref(), expected, n >= ATTEMPTS);
		let (kept, indexed, verdict) = keep(db, deletion, (meaning, phrases), &note.subject, &note.note_id, &attempt, &judge, &now()).await?;
		if let Kept::Added(_) = kept {
			crate::metrics::transcribe::record_attempt(&attempt.outcome, took);
			super::log_attempt(kind, note.verbatim, took, attempt.duration_ms, attempted.work);
			// A note that left the queue may have been its oldest.
			tell_backlog(db, keys).await?;
			if let Some(verdict) = &verdict {
				crate::metrics::transcribe::record_verdict(verdict.kind);
			}
			pass.kept.push(kind);
			// Heard, or judged with nothing heard: either is the mailbox's to
			// file now (#1669). A failure to be tried again has no verdict.
			if kind == "heard" || verdict.is_some() {
				heard();
			}
		}
		if indexed == Indexed::Kept {
			pass.indexed += 1;
		}
		if judged_anyway {
			break;
		}
	}
	Ok(pass)
}

/// What the guard makes of `attempted`, heard in `took` on a box
/// `contended` or not: `None` when its deadline is excused, kept as nothing,
/// and the pass stops there; otherwise whether it was a deadline judged
/// anyway, after which the pass stops too.
fn excuse(guard: &mut Guard<(String, String)>, pass: &mut Pass, note: &transcript::Waiting, attempted: &Heard, contended: bool, took: Duration) -> Option<bool> {
	let key = (note.subject.clone(), note.note_id.clone());
	let judged_anyway = if matches!(attempted.outcome, Outcome::Deadline) && contended {
		match guard.streak.excuse(key.clone()) {
			Excuse::Nobodys => {
				pass.excused += 1;
				super::log_attempt("excused", note.verbatim, took, attempted.duration_ms, attempted.work);
				return None;
			}
			Excuse::JudgedAnyway => {
				pass.judged_anyway += 1;
				true
			}
		}
	} else {
		false
	};
	guard.streak.end(&key);
	Some(judged_anyway)
}

/// Whether the pass stops before its next note to give the lane a turn
/// (TR4): checked before each note, never midway through one, and said on
/// `pass` once, as the turn given begins.
fn gives_way(turn: &mut Turn, pass: &mut Pass) -> bool {
	let was_giving = turn.giving();
	if turn.may_hear(Instant::now()) {
		return false;
	}
	pass.gave_way = !was_giving;
	true
}

/// Every note still waiting on `keys`, told as the transcriber's headline
/// signal as a shared stage (`crate::stage`): read at a pass's start and
/// after each attempt kept, so a pass hours long never shows the age of a
/// note it has already heard.
async fn tell_backlog(db: &SqlitePool, keys: Keys<'_>) -> Result<(), VoiceError> {
	let mut conn = db.acquire().await?;
	crate::metrics::transcribe::record_backlog(&transcript::backlog(&mut conn, keys, ATTEMPTS).await?);
	Ok(())
}

/// One write, under the deletion hold (docs/identity.md invariant 9):
/// `keep_attempt` checks the note is still held in the transaction that
/// writes, and the hold keeps a deletion from landing between the two. A
/// take heard gets its vector in the same transaction, when there is a
/// `meaning` model, a hunch heard its lookup when there are `phrases` too,
/// and a final attempt its verdict (HEARD1).
#[allow(clippy::too_many_arguments)] // the attempt, whose it is, and what goes with it
async fn keep(
	db: &SqlitePool,
	deletion: &DeletionLock,
	(meaning, phrases): (Option<&dyn Embed>, Option<&Phrases>),
	subject: &str,
	note_id: &str,
	attempt: &Attempt<'_>,
	judge: &(dyn Fn(i64) -> Option<Verdict> + Sync),
	now: &str,
) -> Result<(Kept, Indexed, Option<Verdict>), VoiceError> {
	let _hold = deletion.hold().await;
	let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
	let kept = transcript::keep_attempt(&mut tx, subject, note_id, attempt, now).await?;
	let verdict = match kept {
		Kept::Added(n) => judge(n),
		Kept::Ended | Kept::NoNote => None,
	};
	if let (Kept::Added(n), Some(verdict)) = (kept, &verdict) {
		let judged = Judged {
			subject,
			note_id,
			model: attempt.model,
			attempt: n,
		};
		voice_repo::verdict::keep(&mut tx, judged, verdict, now).await?;
	}
	let indexed = match (&kept, &attempt.outcome, meaning) {
		(Kept::Added(_), Outcome::Heard { .. } | Outcome::Silent, Some(embed)) => meaning::index(&mut tx, subject, note_id, embed).await?,
		_ => Indexed::NoWords,
	};
	if let (Kept::Added(_), Outcome::Heard { text, .. }) = (&kept, &attempt.outcome) {
		keep_unmatched(&mut tx, (meaning, phrases), subject, note_id, text).await?;
	}
	tx.commit().await?;
	Ok((kept, indexed, verdict))
}

/// When `subject`'s note `note_id` is a spoken hunch, looks up the words
/// heard in it, `text`, as `POST /phrases/lookup` would, and on a miss keeps
/// the hunch under its `ref`, once (`korean_repo::hunch::keep`), asked when
/// the phone recorded it; a hit, or words that are nothing once trimmed, keep
/// nothing.
///
/// Without the shelf's index (the meaning index off, or a shelf that did not
/// index), the hunch is kept as unmatched: a note is heard once, so nothing
/// would look it up later, and the record comes before precision. A hunch
/// that would have matched costs the routine that reads them a look.
///
/// # Errors
/// Any `sqlx` failure, which rolls the hearing back with it: the next pass
/// hears the note again, so neither is lost.
async fn keep_unmatched(
	conn: &mut sqlx::SqliteConnection,
	(meaning, phrases): (Option<&dyn Embed>, Option<&Phrases>),
	subject: &str,
	note_id: &str,
	text: &str,
) -> Result<(), VoiceError> {
	// Asked when the owner said it, however long the hearing waited.
	let Some((hunch, recorded_at)) = voice_repo::hunch_of(&mut *conn, subject, note_id).await? else {
		return Ok(());
	};
	let Some(words) = crate::phrases::heard_words(text) else {
		return Ok(());
	};
	let hit = match (meaning, phrases) {
		(Some(embed), Some(phrases)) => !phrases.look_up(&embed.embed(&words)).is_empty(),
		_ => false,
	};
	if !hit {
		korean_repo::hunch::keep(conn, subject, &hunch, &words, &recorded_at).await?;
	}
	Ok(())
}

/// Gives up to [`BATCH`] takes heard before `embed`'s index existed their
/// vectors, each in its own transaction under the deletion hold, and says
/// how many it gave one.
async fn catch_up(db: &SqlitePool, embed: &dyn Embed, deletion: &DeletionLock) -> Result<usize, VoiceError> {
	let unindexed = {
		let mut conn = db.acquire().await?;
		meaning::unindexed(&mut conn, embed.model(), BATCH).await?
	};
	let mut indexed = 0;
	for take in unindexed {
		let _hold = deletion.hold().await;
		let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
		// A take gone since the list was read writes nothing.
		if meaning::index(&mut tx, &take.subject, &take.note_id, embed).await? == Indexed::Kept {
			indexed += 1;
		}
		tx.commit().await?;
	}
	Ok(indexed)
}

#[cfg(test)]
mod tests {
	use super::{run_once, Pass, ATTEMPTS, BATCH};
	use crate::auth::DeletionLock;
	use crate::contention::{fake, fake::State, Guard, NOBODYS};
	use crate::transcribe::engine::{Cancelled, Decode, Hear, Heard, Work};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use std::sync::{Arc, Mutex};
	use std::time::{Duration, Instant};
	use tokio_util::sync::CancellationToken;
	use voice_repo::meaning::Embed as _;
	use voice_repo::transcript::Outcome;
	use voice_repo::{describe, put_note, Said, SaidBite};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";
	const B: &str = "subject-b";
	/// What the fake hears in every note that is not `silence` or `noise`.
	const SAID: &str = "the particle 은 again, said out loud";

	/// Hears the audio's own bytes: `silence` is silent, `noise` does not
	/// decode, `slow` runs to its deadline, `broken engine` panics, `stop` shuts
	/// the server down midway, and anything else is heard as [`SAID`].
	struct Fake {
		heard: Mutex<Vec<Vec<u8>>>,
		/// How each note heard was decoded, in the order heard.
		decodes: Mutex<Vec<Decode>>,
		cancel: CancellationToken,
	}

	impl Fake {
		fn new(cancel: &CancellationToken) -> Arc<Self> {
			Arc::new(Self {
				heard: Mutex::new(Vec::new()),
				decodes: Mutex::new(Vec::new()),
				cancel: cancel.clone(),
			})
		}

		fn heard(&self) -> Vec<String> {
			self.heard.lock().unwrap().iter().map(|audio| String::from_utf8_lossy(audio).into_owned()).collect()
		}
	}

	impl Hear for Fake {
		fn model(&self) -> &'static str {
			"ggml-small-q5_1.bin"
		}

		fn engine(&self) -> &'static str {
			"whisper.cpp test"
		}

		fn hear(&self, audio: &[u8], decode: Decode, _: Option<&str>, deadline: Instant, cancel: &CancellationToken) -> Result<Heard, Cancelled> {
			self.heard.lock().unwrap().push(audio.to_vec());
			self.decodes.lock().unwrap().push(decode);
			let outcome = match audio {
				b"silence" => Outcome::Silent,
				b"noise" => Outcome::Unreadable,
				b"broken engine" => panic!("the engine broke"),
				b"slow" => {
					while Instant::now() < deadline {
						std::thread::sleep(Duration::from_millis(5));
					}
					Outcome::Deadline
				}
				b"stop" => {
					self.cancel.cancel();
					assert!(cancel.is_cancelled(), "the pass's own token reaches the engine");
					return Err(Cancelled);
				}
				_ => Outcome::Heard {
					language: String::from("en"),
					language_p: 0.97,
					// `say:<words>` is heard as the words; anything else as SAID.
					text: audio
						.strip_prefix(b"say:")
						.map_or_else(|| String::from(SAID), |said| String::from_utf8_lossy(said).into_owned()),
					words: Vec::new(),
				},
			};
			Ok(Heard {
				outcome,
				duration_ms: Some(28_400),
				measures: None,
				work: Work::none(),
			})
		}
	}

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	async fn note(pool: &SqlitePool, subject: &str, id: &str, stored_at: &str, audio: &[u8]) {
		said_for(pool, subject, id, "reflection", stored_at, audio).await;
	}

	async fn said_for(pool: &SqlitePool, subject: &str, id: &str, of: &str, stored_at: &str, audio: &[u8]) {
		let said = Said {
			of: Some(of),
			of_ref: Some("session-7f2a"),
			at: Some("2026-10-25T03:10:00Z"),
			content_type: Some("audio/webm"),
			bite: SaidBite::default(),
		};
		let mut tx = pool.begin().await.unwrap();
		put_note(&mut tx, subject, &describe(id, said, audio).unwrap(), audio, stored_at).await.unwrap();
		tx.commit().await.unwrap();
	}

	fn calm() -> Guard<(String, String)> {
		fake::guard(State::Calm).0
	}

	/// A note that runs to its deadline on a contended box is nobody's: no
	/// attempt is kept, so none of its `ATTEMPTS` is used, the pass stops
	/// there, and the next hears it again. One note is excused at most
	/// `NOBODYS` times in a row; on a calm box its deadline is its own.
	#[tokio::test]
	async fn a_deadline_on_a_contended_box_uses_up_no_attempt() {
		let pool = pool().await;
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"slow").await;
		note(&pool, A, "n2", "2026-10-25T02:00:00.000Z", b"words").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let (mut guard, gauge) = fake::guard(State::Busy);
		let done = guarded(&pool, &fake, &mut guard, &cancel).await;
		assert_eq!((done.excused, done.kept.len()), (1, 0), "nothing kept, and the pass stops at it");
		assert!(rows(&pool).await.is_empty());
		gauge.set(State::Calm);
		let done = guarded(&pool, &fake, &mut guard, &cancel).await;
		assert_eq!((done.excused, done.kept), (0, vec!["deadline", "heard"]), "on a calm box the deadline is the note's");
		assert_eq!(fake.heard(), ["slow", "slow", "words"]);
	}

	/// A box that never calms down cannot hold the queue: one note is
	/// excused `NOBODYS` times in a row, then its deadline is kept.
	#[tokio::test]
	async fn a_note_is_excused_at_most_nobodys_times_in_a_row() {
		let pool = pool().await;
		note(&pool, B, "n9", "2026-10-25T01:00:00.000Z", b"slow").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let (mut guard, _) = fake::guard(State::Busy);
		for _ in 0..NOBODYS {
			let done = guarded(&pool, &fake, &mut guard, &cancel).await;
			assert_eq!((done.excused, done.kept.len()), (1, 0));
		}
		let done = guarded(&pool, &fake, &mut guard, &cancel).await;
		assert_eq!((done.excused, done.judged_anyway, done.kept), (0, 1, vec!["deadline"]), "judged anyway");
	}

	/// Two notes that keep reaching their deadlines on a box that stays
	/// busy. A pass that judges one anyway stops there, so every pass hears
	/// one note: the one tried fewest times, the older between two tried as
	/// often (TR1, C895), and the note being excused before either. No run of
	/// excuses between two kept attempts is longer than `NOBODYS`, and every
	/// hearing in it is of the note it ends with, so neither note's streak is
	/// replaced by the other's (paulgsc/server#822).
	#[tokio::test]
	async fn a_pass_stops_after_a_deadline_judged_anyway() {
		let pool = pool().await;
		note(&pool, A, "older", "2026-10-25T01:00:00.000Z", b"slow").await;
		note(&pool, A, "later", "2026-10-25T02:00:00.000Z", b"slow").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let (mut guard, _) = fake::guard(State::Busy);
		let mut excused_in_a_row = 0;
		let mut kept = 0;
		let tried = |rows: &[(String, String, i64, String, Option<String>)], id: &str| rows.iter().filter(|row| row.1 == id).count();
		while kept < 2 * ATTEMPTS {
			let before = rows(&pool).await;
			let done = guarded(&pool, &fake, &mut guard, &cancel).await;
			let after = rows(&pool).await;
			if done.judged_anyway == 1 {
				assert_eq!(done.kept, ["deadline"]);
				// The note judged is the one excused all along, and it was the
				// one tried fewest times when its streak began.
				let judged = &after.iter().find(|row| !before.contains(row)).unwrap().1;
				let other = if judged == "older" { "later" } else { "older" };
				assert!(tried(&before, judged) <= tried(&before, other), "{judged} went before a note tried fewer times");
				excused_in_a_row = 0;
				kept += 1;
			} else {
				assert_eq!((done.excused, done.kept.len()), (1, 0));
				excused_in_a_row += 1;
			}
			assert!(excused_in_a_row <= NOBODYS, "{excused_in_a_row} excuses in a row");
			assert!(
				tried(&after, "older").abs_diff(tried(&after, "later")) <= 1,
				"neither note's failures hold the other's turn: {after:?}"
			);
		}
		let heard = fake.heard();
		assert_eq!(
			heard.len(),
			2 * usize::try_from(ATTEMPTS).unwrap() * (usize::try_from(NOBODYS).unwrap() + 1),
			"every pass hears one note"
		);
		assert!(guarded(&pool, &fake, &mut guard, &cancel).await.kept.is_empty(), "both used up their attempts");
	}

	/// TR1 (C895): a run of deadlines never stands between a fresh take and
	/// its first hearing, and never holds the queue past a bound. Generated
	/// over how many older notes keep reaching their deadline (0 to 4) and
	/// how many attempts each has used (0 to `ATTEMPTS` − 1): the fresh take
	/// is heard in the first pass that reaches it, before any note already
	/// tried.
	#[tokio::test]
	async fn a_run_of_deadlines_never_keeps_a_fresh_take_waiting() {
		for stuck in 0..=4 {
			for used in 0..ATTEMPTS {
				let pool = pool().await;
				let cancel = CancellationToken::new();
				let fake = Fake::new(&cancel);
				for n in 0..stuck {
					note(
						&pool,
						A,
						&["stuck-", &n.to_string()].concat(),
						&["2026-10-25T01:0", &n.to_string(), ":00.000Z"].concat(),
						b"slow",
					)
					.await;
				}
				for _ in 0..used {
					pass(&pool, &fake, Duration::from_millis(5), &cancel).await;
				}
				said_for(&pool, B, "take", "studio", "2026-11-20T14:00:00.000Z", b"words").await;
				let before = fake.heard().len();
				let done = pass(&pool, &fake, Duration::from_millis(5), &cancel).await;
				let heard: Vec<String> = fake.heard().split_off(before);
				let expected_first = if used == 0 && stuck > 0 { "slow" } else { "words" };
				assert_eq!(
					heard.first().map(String::as_str),
					Some(expected_first),
					"{stuck} stuck notes, {used} attempts used: {done:?}"
				);
				assert!(done.kept.contains(&"heard"), "{stuck} stuck notes, {used} attempts used: the take is heard in this pass");
			}
		}
	}

	/// TR1 with the guard (#822): a fresh take stored while an older note is
	/// being excused does not go before it, so the older note's streak is
	/// never replaced; the take is heard once that streak ends.
	#[tokio::test]
	async fn the_note_being_excused_is_heard_before_a_fresh_take() {
		let pool = pool().await;
		note(&pool, A, "older", "2026-10-25T01:00:00.000Z", b"slow").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let (mut guard, gauge) = fake::guard(State::Calm);
		assert_eq!(guarded(&pool, &fake, &mut guard, &cancel).await.kept, ["deadline"], "tried once, on a calm box");
		gauge.set(State::Busy);
		assert_eq!(guarded(&pool, &fake, &mut guard, &cancel).await.excused, 1);
		said_for(&pool, B, "take", "studio", "2026-11-20T14:00:00.000Z", b"words").await;
		for _ in 1..NOBODYS {
			assert_eq!(guarded(&pool, &fake, &mut guard, &cancel).await.excused, 1, "the excused note again, not the take");
		}
		let done = guarded(&pool, &fake, &mut guard, &cancel).await;
		assert_eq!((done.judged_anyway, done.kept), (1, vec!["deadline"]), "the streak ends with the older note's");
		assert_eq!(guarded(&pool, &fake, &mut guard, &cancel).await.kept, ["heard"], "then the take, tried fewer times");
		// Calm once, excused NOBODYS times, judged anyway; then the take, and
		// the older note again after it in the same pass, excused anew.
		let mut expected = vec!["slow"; usize::try_from(NOBODYS).unwrap() + 2];
		expected.extend(["words", "slow"]);
		assert_eq!(fake.heard(), expected);
	}

	/// C896: a streak ends when its note ends as on a calm box, so a
	/// note excused once and then kept is not put first again: a fresh take
	/// stored after it is heard before its next attempt.
	#[tokio::test]
	async fn a_streak_ends_once_its_note_is_kept() {
		let pool = pool().await;
		note(&pool, A, "older", "2026-10-25T01:00:00.000Z", b"slow").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let (mut guard, gauge) = fake::guard(State::Busy);
		assert_eq!(guarded(&pool, &fake, &mut guard, &cancel).await.excused, 1, "excused once");
		gauge.set(State::Calm);
		assert_eq!(guarded(&pool, &fake, &mut guard, &cancel).await.kept, ["deadline"], "then kept, on a calm box");
		assert_eq!(guard.streak.current(), None, "its streak is over");
		said_for(&pool, B, "take", "studio", "2026-11-20T14:00:00.000Z", b"words").await;
		assert_eq!(guarded(&pool, &fake, &mut guard, &cancel).await.kept, ["heard", "deadline"]);
		assert_eq!(fake.heard(), ["slow", "slow", "words", "slow"], "the take before the older note's next attempt");
	}

	/// TR4 (C899): once a run of hearing has lasted its turn while a render
	/// waits, the pass stops before its next note, hears nothing for the turn
	/// given, says so once, and hears on once no render waits; the note it
	/// stopped before is heard then, and nothing is kept for it meanwhile.
	#[tokio::test]
	async fn a_pass_gives_a_waiting_render_its_turn_before_the_next_note() {
		let pool = pool().await;
		for n in 0..3 {
			note(
				&pool,
				A,
				&["n", &n.to_string()].concat(),
				&["2026-10-25T01:0", &n.to_string(), ":00.000Z"].concat(),
				b"words",
			)
			.await;
		}
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let interactive = crate::call_weeks::lane::Interactive::default();
		interactive.set_batch_waits(true);
		// A turn of no time: the run is over at its first check.
		let mut turn = super::Turn::with(Duration::ZERO, Duration::from_secs(3600), Some(interactive.clone()));
		let lock = DeletionLock::default();
		let now = || String::from("2026-10-25T16:00:00.000Z");
		let per_note = Duration::from_secs(60);
		let first = super::run_once_telling(&pool, &fake, (None, None), &lock, per_note, (&mut calm(), &mut turn), &cancel, &now, &|| {})
			.await
			.unwrap();
		assert_eq!((first.kept.len(), first.gave_way), (0, true), "the turn is given before the next note: {first:?}");
		let giving = super::run_once_telling(&pool, &fake, (None, None), &lock, per_note, (&mut calm(), &mut turn), &cancel, &now, &|| {})
			.await
			.unwrap();
		assert_eq!((giving.kept.len(), giving.gave_way), (0, false), "still giving, said once: {giving:?}");
		assert!(fake.heard().is_empty(), "nothing heard while the turn is given");
		interactive.set_batch_waits(false);
		let after = super::run_once_telling(&pool, &fake, (None, None), &lock, per_note, (&mut calm(), &mut turn), &cancel, &now, &|| {})
			.await
			.unwrap();
		assert_eq!(after.kept, ["heard"; 3], "no render waits: every note heard");
	}

	/// A take the owner put first is not held by the give (the owner,
	/// 2026-11-21, on #1090): heard while the turn is given, and the give goes
	/// on for the rest.
	#[tokio::test]
	async fn a_fast_tracked_take_is_heard_while_the_turn_is_given() {
		let pool = pool().await;
		note(&pool, A, "older", "2026-10-25T01:00:00.000Z", b"older").await;
		note(&pool, A, "chosen", "2026-10-25T02:00:00.000Z", b"chosen").await;
		{
			let (plain, verbatim) = crate::transcribe::keys();
			let mut conn = pool.acquire().await.unwrap();
			voice_repo::fast_track::act(
				&mut conn,
				A,
				"chosen",
				voice_repo::fast_track::Act::Fast,
				home_keys(&plain, &verbatim),
				super::ATTEMPTS,
				"now",
			)
			.await
			.unwrap();
		}
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let interactive = crate::call_weeks::lane::Interactive::default();
		interactive.set_batch_waits(true);
		let mut turn = super::Turn::with(Duration::ZERO, Duration::from_secs(3600), Some(interactive.clone()));
		let lock = DeletionLock::default();
		let now = || String::from("2026-10-25T16:00:00.000Z");
		let done = super::run_once_telling(&pool, &fake, (None, None), &lock, Duration::from_secs(60), (&mut calm(), &mut turn), &cancel, &now, &|| {})
			.await
			.unwrap();
		assert_eq!((done.kept.len(), done.gave_way), (1, true), "the chosen take heard, then the turn given: {done:?}");
		assert_eq!(fake.heard(), ["chosen"], "the chosen take, and no other");
	}

	/// The keys home hears with, as `crate::transcribe::keys` names them.
	const fn home_keys<'a>(plain: &'a str, verbatim: &'a str) -> voice_repo::transcript::Keys<'a> {
		voice_repo::transcript::Keys { plain, verbatim }
	}

	/// A failed attempt at `id` by `model`, kept as the pass would keep one.
	async fn failed_by(pool: &SqlitePool, id: &str, model: &str) {
		sqlx::query(
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
			 VALUES (?1, ?2, ?3, 'e', 1, 'deadline', 1, 1, 'then')",
		)
		.bind(A)
		.bind(id)
		.bind(model)
		.execute(pool)
		.await
		.unwrap();
	}

	/// The owner marks `chosen`, then a pass runs while batch work waits and
	/// the turn is already spent: what it heard.
	async fn heard_while_given(pool: &SqlitePool) -> Vec<String> {
		{
			let (plain, verbatim) = crate::transcribe::keys();
			let mut conn = pool.acquire().await.unwrap();
			let acted = voice_repo::fast_track::act(
				&mut conn,
				A,
				"chosen",
				voice_repo::fast_track::Act::Fast,
				home_keys(&plain, &verbatim),
				super::ATTEMPTS,
				"now",
			)
			.await
			.unwrap();
			assert_eq!(acted, voice_repo::fast_track::Acted::Recorded);
		}
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let interactive = crate::call_weeks::lane::Interactive::default();
		interactive.set_batch_waits(true);
		let mut turn = super::Turn::with(Duration::ZERO, Duration::from_secs(3600), Some(interactive.clone()));
		let lock = DeletionLock::default();
		let now = || String::from("2026-10-25T16:00:00.000Z");
		let done = super::run_once_telling(pool, &fake, (None, None), &lock, Duration::from_secs(60), (&mut calm(), &mut turn), &cancel, &now, &|| {})
			.await
			.unwrap();
		assert!(done.gave_way, "{done:?}");
		fake.heard()
	}

	/// C1017, TR1 literal: a note the queue's model has tried, marked again,
	/// is `Wanted`, so the give holds it like any other.
	#[tokio::test]
	async fn a_tried_note_marked_again_is_held_by_the_give() {
		let pool = pool().await;
		note(&pool, A, "chosen", "2026-10-25T02:00:00.000Z", b"chosen").await;
		failed_by(&pool, "chosen", "ggml-small-q5_1.bin").await;
		// The older note tried as often, so the marked one is first in line
		// and the give is checked on it.
		note(&pool, A, "older", "2026-10-25T01:00:00.000Z", b"older").await;
		failed_by(&pool, "older", "ggml-small-q5_1.bin").await;
		assert!(heard_while_given(&pool).await.is_empty(), "held by the give");
	}

	/// A marked note only an older model failed on is untried by the queue's
	/// model, so it is `FastTrack` again after a model bump: one try per
	/// marked note per model.
	#[tokio::test]
	async fn a_note_an_old_model_failed_on_is_fast_tracked_again_after_a_bump() {
		let pool = pool().await;
		note(&pool, A, "chosen", "2026-10-25T02:00:00.000Z", b"chosen").await;
		failed_by(&pool, "chosen", "ggml-base.bin").await;
		note(&pool, A, "older", "2026-10-25T01:00:00.000Z", b"older").await;
		assert_eq!(heard_while_given(&pool).await, ["chosen"], "its one try under the new model");
	}

	async fn guarded(pool: &SqlitePool, fake: &Arc<Fake>, guard: &mut Guard<(String, String)>, cancel: &CancellationToken) -> Pass {
		run_once(pool, fake, None, &DeletionLock::default(), Duration::from_millis(30), guard, cancel, &|| {
			String::from("2026-10-25T16:00:00.000Z")
		})
		.await
		.unwrap()
	}

	async fn pass(pool: &SqlitePool, fake: &Arc<Fake>, per_note: Duration, cancel: &CancellationToken) -> Pass {
		run_once(pool, fake, None, &DeletionLock::default(), per_note, &mut calm(), cancel, &|| {
			String::from("2026-10-25T16:00:00.000Z")
		})
		.await
		.unwrap()
	}

	async fn rows(pool: &SqlitePool) -> Vec<(String, String, i64, String, Option<String>)> {
		sqlx::query_as("SELECT subject_id, note_id, attempt, outcome, text FROM voice_transcript ORDER BY subject_id, note_id, attempt")
			.fetch_all(pool)
			.await
			.unwrap()
	}

	/// An interview take of `subject`'s, `id`, stored at `stored_at`, its
	/// audio `audio`: an answer, as the phone sends one (paulgsc/some-ui#2932,
	/// IW1).
	async fn interview(pool: &SqlitePool, subject: &str, id: &str, stored_at: &str, audio: &[u8]) {
		let said = Said {
			of: Some(voice_repo::transcript::VERBATIM),
			of_ref: Some("2026-w47:about-you"),
			at: Some("2026-11-13T19:00:00Z"),
			content_type: Some("audio/webm"),
			bite: SaidBite::default(),
		};
		let mut tx = pool.begin().await.unwrap();
		put_note(&mut tx, subject, &describe(id, said, audio).unwrap(), audio, stored_at).await.unwrap();
		tx.commit().await.unwrap();
	}

	/// An interview take, and only an interview take, is decoded with the
	/// verbatim prompt, and kept under the model's verbatim key; every other
	/// kind is decoded and kept as before (paulgsc/some-ui#2933, IW2).
	#[tokio::test]
	async fn only_an_interview_take_is_heard_verbatim_and_kept_under_its_own_key() {
		let pool = pool().await;
		note(&pool, A, "reflection", "2026-11-13T19:00:00.000Z", b"reflection").await;
		interview(&pool, A, "take", "2026-11-13T19:01:00.000Z", b"take").await;
		said_for(&pool, A, "studio", "studio", "2026-11-13T19:03:00.000Z", b"studio").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let done = pass(&pool, &fake, Duration::from_secs(60), &cancel).await;
		assert_eq!(done.kept, ["heard"; 3]);
		assert_eq!(fake.heard(), ["reflection", "take", "studio"]);
		assert_eq!(*fake.decodes.lock().unwrap(), [Decode::Plain, Decode::Verbatim, Decode::Plain]);
		let keys: Vec<(String, String)> = sqlx::query_as("SELECT note_id, model FROM voice_transcript ORDER BY note_id")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(
			keys,
			[
				("reflection".to_owned(), "ggml-small-q5_1.bin".to_owned()),
				("studio".to_owned(), "ggml-small-q5_1.bin".to_owned()),
				("take".to_owned(), "ggml-small-q5_1.bin+verbatim-1".to_owned()),
			]
		);
		assert_eq!(
			pass(&pool, &fake, Duration::from_secs(60), &cancel).await,
			Pass::default(),
			"each heard once, under its own key"
		);
	}

	/// Each note home is done with is told as soon as it is kept, once: one
	/// heard, one silent, and one whose last try failed, but not a failure to
	/// be tried again. The mailbox's pass wakes per transcript, not when the
	/// batch ends (MBP2), so a routine that runs soon after is answered (#1669).
	#[tokio::test]
	async fn each_note_heard_is_told_as_it_is_kept() {
		let pool = pool().await;
		note(&pool, A, "spoken", "2026-10-25T03:00:00.000Z", b"words").await;
		note(&pool, B, "quiet", "2026-10-25T02:00:00.000Z", b"silence").await;
		note(&pool, A, "broken", "2026-10-25T01:00:00.000Z", b"noise").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let told = std::sync::Mutex::new(Vec::new());
		let done = super::run_once_telling(
			&pool,
			&fake,
			(None, None),
			&DeletionLock::default(),
			Duration::from_secs(60),
			(&mut calm(), &mut super::Turn::unbounded()),
			&cancel,
			&|| String::from("2026-10-25T16:00:00.000Z"),
			// What was kept when it was told: the transcript is already there.
			&|| told.lock().unwrap().push(fake.heard().len()),
		)
		.await
		.unwrap();
		assert_eq!(done.kept, ["unreadable", "silent", "heard"]);
		assert_eq!(*told.lock().unwrap(), [2, 3], "told of the silence, then of the words, each as it was kept");
		for _ in 1..ATTEMPTS {
			super::run_once_telling(
				&pool,
				&fake,
				(None, None),
				&DeletionLock::default(),
				Duration::from_secs(60),
				(&mut calm(), &mut super::Turn::unbounded()),
				&cancel,
				&|| String::from("2026-10-25T16:00:00.000Z"),
				&|| told.lock().unwrap().push(fake.heard().len()),
			)
			.await
			.unwrap();
		}
		assert_eq!(*told.lock().unwrap(), [2, 3, 5], "and of the noise once, at its last try");
	}

	/// #1184: an engine that panics is one failure counted, kept as one failed
	/// attempt; a note that does not decode counts nothing.
	#[tokio::test]
	async fn an_engine_that_panics_is_counted_once_and_kept_as_failed() {
		let pool = pool().await;
		let recorder = metrics_util::debugging::DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recording = metrics::set_default_local_recorder(&recorder);
		note(&pool, A, "breaks", "2026-10-25T01:00:00.000Z", b"broken engine").await;
		note(&pool, A, "noise", "2026-10-25T02:00:00.000Z", b"noise").await;
		let cancel = CancellationToken::new();
		let done = pass(&pool, &Fake::new(&cancel), Duration::from_secs(60), &cancel).await;
		assert_eq!(done.kept, ["failed", "unreadable"]);
		let step = crate::failure::Step::TranscribeEngine;
		assert_eq!(crate::failure::counted::failures(&snapshotter, step), Some(1));
	}

	/// Every stored note gets a transcript or a failure, oldest first; a
	/// second pass adds nothing for what was heard, and a failure is tried
	/// again a pass later, at most `ATTEMPTS` times.
	#[tokio::test]
	async fn every_note_gets_a_row_and_a_failure_is_retried_a_few_times() {
		let pool = pool().await;
		note(&pool, A, "spoken", "2026-10-25T03:00:00.000Z", b"words").await;
		note(&pool, B, "quiet", "2026-10-25T02:00:00.000Z", b"silence").await;
		note(&pool, A, "broken", "2026-10-25T01:00:00.000Z", b"noise").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);

		let first = pass(&pool, &fake, Duration::from_secs(60), &cancel).await;
		assert_eq!(first.kept, ["unreadable", "silent", "heard"], "oldest first");
		assert_eq!(fake.heard(), ["noise", "silence", "words"]);

		for _ in 1..ATTEMPTS + 2 {
			pass(&pool, &fake, Duration::from_secs(60), &cancel).await;
		}
		assert_eq!(fake.heard().iter().filter(|audio| *audio == "noise").count(), 3, "three tries and no more");
		assert_eq!(fake.heard().len(), 5, "heard and silent notes are never heard again");

		let written = rows(&pool).await;
		let expected = [
			(A, "broken", 1, "unreadable", None),
			(A, "broken", 2, "unreadable", None),
			(A, "broken", 3, "unreadable", None),
			(A, "spoken", 1, "heard", Some(SAID)),
			(B, "quiet", 1, "silent", None),
		];
		let expected: Vec<_> = expected
			.into_iter()
			.map(|(subject, id, n, kind, text)| (subject.to_owned(), id.to_owned(), n, kind.to_owned(), text.map(str::to_owned)))
			.collect();
		assert_eq!(written, expected);

		// HEARD1: each final attempt is judged in the transaction that keeps
		// it, and a failure only once the worker gives up on the note.
		let judged: Vec<(String, String, i64, String, String)> =
			sqlx::query_as("SELECT subject_id, note_id, attempt, verdict, reasons FROM voice_transcript_verdict ORDER BY subject_id, note_id, attempt")
				.fetch_all(&pool)
				.await
				.unwrap();
		let judged: Vec<_> = judged.iter().map(|(s, n, a, v, r)| (s.as_str(), n.as_str(), *a, v.as_str(), r.as_str())).collect();
		assert_eq!(
			judged,
			[(A, "broken", 3, "failed", "unreadable"), (A, "spoken", 1, "heard", ""), (B, "quiet", 1, "nothing_said", "")]
		);
	}

	/// The engine is handed the per-note deadline, and running past it is
	/// kept as `deadline`.
	#[tokio::test]
	async fn a_slow_note_is_kept_as_past_its_deadline() {
		let pool = pool().await;
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"slow").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let started = Instant::now();
		assert_eq!(pass(&pool, &fake, Duration::from_millis(50), &cancel).await.kept, ["deadline"]);
		assert!(started.elapsed() < Duration::from_secs(5));
	}

	/// A shutdown midway keeps nothing about the note it interrupted and hears
	/// nothing after it.
	#[tokio::test]
	async fn a_shutdown_keeps_nothing_for_the_note_it_interrupts() {
		let pool = pool().await;
		note(&pool, A, "first", "2026-10-25T01:00:00.000Z", b"words").await;
		note(&pool, A, "second", "2026-10-25T02:00:00.000Z", b"stop").await;
		note(&pool, A, "third", "2026-10-25T03:00:00.000Z", b"words").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let done = pass(&pool, &fake, Duration::from_secs(60), &cancel).await;
		assert_eq!(
			done,
			Pass {
				kept: vec!["heard"],
				indexed: 0,
				cancelled: true,
				..Pass::default()
			}
		);
		assert_eq!(fake.heard(), ["words", "stop"]);
		assert_eq!(rows(&pool).await.len(), 1);
	}

	/// A pass takes at most `BATCH` notes; the rest wait for the next.
	#[tokio::test]
	async fn a_pass_hears_at_most_a_batch() {
		let pool = pool().await;
		for n in 0..=BATCH {
			let id = String::from("n") + &n.to_string();
			let at = String::from("2026-10-25T01:00:") + &format_args!("{n:02}").to_string() + ".000Z";
			note(&pool, A, &id, &at, b"words").await;
		}
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		assert_eq!(i64::try_from(pass(&pool, &fake, Duration::from_secs(60), &cancel).await.kept.len()).unwrap(), BATCH);
		assert_eq!(pass(&pool, &fake, Duration::from_secs(60), &cancel).await.kept.len(), 1);
	}

	/// Deletes every account while it hears, as a deletion landing mid-note
	/// would.
	struct Deleting(SqlitePool);
	impl Hear for Deleting {
		fn model(&self) -> &'static str {
			"m"
		}
		fn engine(&self) -> &'static str {
			"e"
		}
		fn hear(&self, _: &[u8], _: Decode, _: Option<&str>, _: Instant, _: &CancellationToken) -> Result<Heard, Cancelled> {
			let pool = self.0.clone();
			tokio::runtime::Handle::current().block_on(async move {
				sqlx::query("DELETE FROM account").execute(&pool).await.unwrap();
			});
			Ok(Heard {
				outcome: Outcome::Silent,
				duration_ms: Some(1),
				measures: None,
				work: Work::none(),
			})
		}
	}

	/// A note whose account was deleted while it was heard keeps nothing.
	#[tokio::test]
	async fn nothing_is_kept_for_a_note_that_left_with_its_account() {
		let pool = pool().await;
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, x'00')")
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"words").await;

		let done = run_once(
			&pool,
			&Arc::new(Deleting(pool.clone())),
			None,
			&DeletionLock::default(),
			Duration::from_secs(60),
			&mut calm(),
			&CancellationToken::new(),
			&|| String::from("now"),
		)
		.await
		.unwrap();
		assert!(done.kept.is_empty());
		assert!(rows(&pool).await.is_empty());
	}

	async fn vectors(pool: &SqlitePool) -> Vec<(String, String, String, Vec<u8>)> {
		sqlx::query_as("SELECT subject_id, note_id, model, vector FROM voice_note_meaning ORDER BY subject_id, note_id")
			.fetch_all(pool)
			.await
			.unwrap()
	}

	/// A spoken hunch `id`, said for `hunch`, whose audio is `audio`.
	async fn hunch_note(pool: &SqlitePool, subject: &str, id: &str, hunch: &str, audio: &[u8]) {
		let said = Said {
			of: Some("hunch"),
			of_ref: Some(hunch),
			at: Some("2026-11-27T03:10:00Z"),
			content_type: Some("audio/webm"),
			bite: SaidBite::default(),
		};
		let mut tx = pool.begin().await.unwrap();
		put_note(&mut tx, subject, &describe(id, said, audio).unwrap(), audio, "2026-11-27T03:10:01.000Z")
			.await
			.unwrap();
		tx.commit().await.unwrap();
	}

	/// A pass with the meaning model and the phrase shelf's index.
	async fn looking(pool: &SqlitePool, fake: &Arc<Fake>, cancel: &CancellationToken) -> Pass {
		use crate::phrases::tests::{Words, SHELF, VOCABULARY};
		let model = Words(VOCABULARY);
		let phrases = crate::phrases::Phrases::from_text(SHELF, &model).unwrap();
		super::run_once_telling(
			pool,
			fake,
			(Some(&model), Some(&phrases)),
			&DeletionLock::default(),
			Duration::from_secs(60),
			(&mut calm(), &mut super::Turn::unbounded()),
			cancel,
			&|| String::from("2026-11-27T03:12:00.000Z"),
			&|| {},
		)
		.await
		.unwrap()
	}

	async fn hunches(pool: &SqlitePool) -> Vec<(String, String, String, String)> {
		sqlx::query_as("SELECT subject_id, hunch, words, asked_at FROM phrase_hunch ORDER BY subject_id, hunch")
			.fetch_all(pool)
			.await
			.unwrap()
	}

	/// KP4 (paulgsc/server#1261): a hunch home hears is looked up where it is
	/// heard, so one whose phone left before the words came back is still
	/// kept: a miss once under its `ref`, a hit not at all, and a note of
	/// any other kind never, whatever it says.
	#[tokio::test]
	async fn a_heard_hunch_that_no_phrase_does_is_kept_by_home_itself() {
		let pool = pool().await;
		hunch_note(&pool, A, "h1", "run-1", b"say:  my phone ").await;
		hunch_note(&pool, A, "h2", "run-2", b"say:  how do I say I'm sleepy ").await;
		said_for(&pool, A, "r1", "reflection", "2026-11-27T03:11:00.000Z", b"say:how do I say I'm sleepy").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let done = looking(&pool, &fake, &cancel).await;
		assert_eq!(done.kept, ["heard"; 3]);
		assert_eq!(
			hunches(&pool).await,
			[(A.into(), "run-2".into(), "how do I say I'm sleepy".into(), "2026-11-27T03:10:00.000Z".into())],
			"the miss alone, trimmed, under its ref, asked when it was recorded, not heard"
		);
	}

	/// The phone's lookup and home's of the same hunch keep it once, as the
	/// first of the two kept it, in either order.
	#[tokio::test]
	async fn the_phones_lookup_and_homes_keep_a_hunch_once_in_either_order() {
		let pool = pool().await;
		let phone = |hunch: &'static str| {
			let pool = pool.clone();
			async move {
				korean_repo::hunch::keep(&mut pool.acquire().await.unwrap(), A, hunch, "how do I say sleepy", "2026-11-27T03:11:00.000Z")
					.await
					.unwrap()
			}
		};
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);

		// The phone first, then home's hearing.
		hunch_note(&pool, A, "h1", "run-1", b"say:how do I say I'm sleepy").await;
		assert_eq!(phone("run-1").await, korean_repo::hunch::Kept::Added);
		looking(&pool, &fake, &cancel).await;
		// Home's hearing first, then the phone.
		hunch_note(&pool, A, "h2", "run-2", b"say:how do I say I'm sleepy").await;
		looking(&pool, &fake, &cancel).await;
		assert_eq!(phone("run-2").await, korean_repo::hunch::Kept::Already);

		assert_eq!(
			hunches(&pool).await,
			[
				(A.into(), "run-1".into(), "how do I say sleepy".into(), "2026-11-27T03:11:00.000Z".into()),
				(A.into(), "run-2".into(), "how do I say I'm sleepy".into(), "2026-11-27T03:10:00.000Z".into()),
			],
			"one each, the first's"
		);
	}

	/// Without the shelf's index a heard hunch is kept as unmatched, words that
	/// would have matched included: it is heard once, so nothing would look it
	/// up later. Nothing heard keeps nothing.
	#[tokio::test]
	async fn without_the_shelfs_index_a_heard_hunch_is_kept_as_unmatched() {
		let pool = pool().await;
		hunch_note(&pool, A, "h1", "run-1", b"say:my phone").await;
		hunch_note(&pool, A, "h2", "run-2", b"say:   ").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let done = pass(&pool, &fake, Duration::from_secs(60), &cancel).await;
		assert_eq!(done.kept, ["heard"; 2], "blank words are heard, not silent: the guard is the words'");
		assert_eq!(hunches(&pool).await, [(A.into(), "run-1".into(), "my phone".into(), "2026-11-27T03:10:00.000Z".into())]);
	}

	/// ST32 (docs/take-library.md): with a meaning model, a take heard gets
	/// its vector in the transaction that keeps its hearing, from what was
	/// heard; any other kind of note, and a take found silent, get none.
	#[tokio::test]
	async fn a_take_heard_is_given_its_vector_with_its_hearing() {
		let pool = pool().await;
		said_for(&pool, A, "take", "studio", "2026-10-25T01:00:00.000Z", b"words").await;
		said_for(&pool, A, "quiet", "studio", "2026-10-25T02:00:00.000Z", b"silence").await;
		note(&pool, A, "reflection", "2026-10-25T03:00:00.000Z", b"words").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let model = crate::meaning::tests::fixture();

		let done = run_once(&pool, &fake, Some(&model), &DeletionLock::default(), Duration::from_secs(60), &mut calm(), &cancel, &|| {
			String::from("now")
		})
		.await
		.unwrap();
		assert_eq!((done.kept.len(), done.indexed), (3, 1));
		let kept = vectors(&pool).await;
		assert_eq!(kept.len(), 1, "the take heard, only");
		assert_eq!((kept[0].1.as_str(), kept[0].2.as_str()), ("take", "fixture"));
		let expected: Vec<u8> = model.embed(SAID).iter().flat_map(|x| x.to_le_bytes()).collect();
		assert_eq!(kept[0].3, expected);
	}

	/// A take heard before the index existed gets its vector from a later
	/// pass, at most a batch a pass, and a pass with nothing to hear still
	/// catches up.
	#[tokio::test]
	async fn the_takes_heard_before_the_index_get_their_vectors_a_batch_a_pass() {
		let pool = pool().await;
		for n in 0..=BATCH {
			let id = String::from("t") + &n.to_string();
			let at = String::from("2026-10-25T01:00:") + &format_args!("{n:02}").to_string() + ".000Z";
			said_for(&pool, A, &id, "studio", &at, b"words").await;
		}
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		pass(&pool, &fake, Duration::from_secs(60), &cancel).await;
		pass(&pool, &fake, Duration::from_secs(60), &cancel).await;
		assert!(vectors(&pool).await.is_empty(), "no model, no index");

		let model = crate::meaning::tests::fixture();
		let now = || String::from("now");
		let lock = DeletionLock::default();
		let mut indexed = Vec::new();
		for _ in 0..3 {
			let done = run_once(&pool, &fake, Some(&model), &lock, Duration::from_secs(60), &mut calm(), &cancel, &now)
				.await
				.unwrap();
			assert!(done.kept.is_empty(), "nothing left to hear");
			indexed.push(done.indexed);
		}
		assert_eq!(indexed, [usize::try_from(BATCH).unwrap(), 1, 0], "a batch, then the rest a pass later");
		assert_eq!(vectors(&pool).await.len(), usize::try_from(BATCH).unwrap() + 1);
	}

	/// docs/identity.md invariant 23: what was heard, and the audio, reach no
	/// log line; a pass and its summary log kinds and counts only.
	#[tokio::test]
	async fn no_transcript_or_audio_reaches_a_log_line() {
		let (captured, _guard) = crate::privacy::capture();
		let pool = pool().await;
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"words").await;
		note(&pool, A, "n2", "2026-10-25T02:00:00.000Z", b"noise").await;
		said_for(&pool, A, "take", "studio", "2026-10-25T03:00:00.000Z", b"words").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		let model = crate::meaning::tests::fixture();
		let done = run_once(&pool, &fake, Some(&model), &DeletionLock::default(), Duration::from_secs(60), &mut calm(), &cancel, &|| {
			String::from("now")
		})
		.await
		.unwrap();
		assert_eq!(done.indexed, 1, "sanity check: a vector was made");
		crate::transcribe::log_pass(&Ok(done));
		let lines = captured.lines();
		assert!(lines.iter().any(|line| line.contains("heard")), "sanity check: the summary was captured: {lines:?}");
		// TR3 (C898): each attempt has its own line as it ends, before the
		// pass's.
		let attempts = lines.iter().filter(|line| line.contains("voice-note transcription attempt")).count();
		assert_eq!(attempts, 3, "a line per attempt: {lines:?}");
		for line in &lines {
			for heard in [SAID, "words", "noise", "은", A, "n1", "n2"] {
				assert!(!line.contains(heard), "what a note said, its audio, id or subject reached a log line");
			}
		}
	}

	/// paulgsc/some-ui#3339: once the owner asks home to hear a failed note
	/// again, the transcriber hears it under a fresh key with its own set of
	/// `ATTEMPTS`, numbered from 1 beside its old ones, and judges the last of
	/// that set final; nothing it kept before is rewritten.
	#[tokio::test]
	async fn a_note_the_owner_asks_to_hear_again_gets_a_fresh_set_of_attempts() {
		let pool = pool().await;
		note(&pool, A, "broken", "2026-10-25T01:00:00.000Z", b"noise").await;
		let cancel = CancellationToken::new();
		let fake = Fake::new(&cancel);
		for _ in 0..=ATTEMPTS {
			pass(&pool, &fake, Duration::from_secs(60), &cancel).await;
		}
		assert_eq!(fake.heard().len(), 3, "its first set spent");

		let mut conn = pool.acquire().await.unwrap();
		let verbatim = crate::transcribe::verbatim::key("ggml-small-q5_1.bin");
		let keys = voice_repo::transcript::Keys {
			plain: "ggml-small-q5_1.bin",
			verbatim: &verbatim,
		};
		let acted = voice_repo::attention::hear_again(&mut conn, A, "broken", Some(keys), "2026-10-26T00:00:00.000Z")
			.await
			.unwrap();
		assert!(matches!(acted, voice_repo::attention::Acted::Recorded(_)), "{acted:?}");
		drop(conn);
		for _ in 0..=ATTEMPTS {
			pass(&pool, &fake, Duration::from_secs(60), &cancel).await;
		}
		assert_eq!(fake.heard().len(), 6, "three more tries and no more");
		let attempts: Vec<(String, i64)> = sqlx::query_as("SELECT model, attempt FROM voice_transcript ORDER BY model, attempt")
			.fetch_all(&pool)
			.await
			.unwrap();
		let model = String::from("ggml-small-q5_1.bin");
		let fresh = model.clone() + "+again1";
		let expected: Vec<(String, i64)> = (1..=ATTEMPTS).map(|n| (model.clone(), n)).chain((1..=ATTEMPTS).map(|n| (fresh.clone(), n))).collect();
		assert_eq!(attempts, expected, "a fresh key beside the old, none rewritten");
		let judged: Vec<(String, i64, String)> = sqlx::query_as("SELECT model, attempt, verdict FROM voice_transcript_verdict ORDER BY model")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(
			judged,
			[(model, ATTEMPTS, String::from("failed")), (fresh, ATTEMPTS, String::from("failed"))],
			"each key's last is final"
		);
	}
}
