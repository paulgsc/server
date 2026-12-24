//! What home heard in each voice note (paulgsc/server#462): `voice_transcript`.
//!
//! `20261025000200_create_voice_transcript.up.sql` records the design; in
//! short:
//!
//! - **One row per attempt.** An attempt to hear one note with one model ends
//!   [`Outcome::Heard`] (with text), [`Outcome::Silent`] (no speech found), or
//!   as a failure naming its kind. [`keep_attempt`] writes it; nothing else
//!   writes this table.
//! - **Append-only.** No row is updated (the trigger aborts an `UPDATE`) or
//!   deleted but with the account, or with its note when the owner deletes
//!   that note for good from My data ([`crate::delete`]). A model that has heard a note, or found
//!   it silent, never hears it again (a partial unique index holds that), and
//!   a better model adds rows of its own beside the old ones.
//! - **Bounded retries.** [`waiting`] names only the notes a model has not
//!   ended and has failed on fewer than `attempts` times, so one note whose
//!   audio cannot be heard is never retried forever.
//! - **An interview take is its own transcription** (paulgsc/some-ui#2933,
//!   IW2). A [`VERBATIM`] note is heard with a prompt that keeps fillers, so
//!   its rows are kept under the model's verbatim key, not its file name
//!   ([`Keys`]): [`waiting`] puts each note on its kind's key alone, and a
//!   reader tells which it has from `model`.
//! - **A note set aside waits on no model** ([`crate::set_aside`]): [`waiting`]
//!   skips it, and whatever was heard in it before stays. A Jobs note is the
//!   exception: a file naming it still waits on its transcript.
//! - **Per subject.** A row is written only for a note the subject holds, in
//!   the statement that writes it, so nothing outlives its note or account.
//! - **Each heard word keeps its time** (paulgsc/some-ui#2085, GWB11;
//!   `20261030000300_create_voice_transcript_word.up.sql`). A heard attempt's
//!   [`Word`]s go to `voice_transcript_word` in the transaction that writes
//!   its row, append-only too, and [`words`] reads back those of the newest
//!   transcript that heard something, for the captions burned into a short.
//! - **The phone reads the text back** (paulgsc/some-ui#2428, MIC10).
//!   [`heard`] takes the same transcript [`words`] does, for the subject's
//!   own note, and is `file_host`'s `GET /voice-notes/:id/heard`'s only read.

use crate::VoiceError;
use sqlx::SqliteConnection;

/// One word heard, when it was said, and how sure the model was of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
	/// The word as heard, with any punctuation that clings to it. Never
	/// logged.
	pub text: String,
	/// When it began, in milliseconds from the note's start.
	pub start_ms: i64,
	/// When it ended, the same way; never before it began.
	pub end_ms: i64,
	/// How sure the model was of the word, 0 to 1: the lowest of its tokens'
	/// probabilities, so one unsure piece makes the word unsure
	/// (paulgsc/server#577, ST22). None for a word heard before it was kept
	/// (`20261031000200`), or one the model gave no number for.
	pub p: Option<f64>,
	/// Whisper's code for the language it was heard in (`en`, `ko`): home
	/// hears each piece of speech in its own (paulgsc/server#578, ST23). None
	/// for a word heard before it was kept (`20261031000300`).
	pub language: Option<String>,
}

/// How an attempt to hear a note ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
	/// Speech was found and heard.
	Heard {
		/// Whisper's code for the language detected (`en`, `ko`).
		language: String,
		/// That detection's probability, 0 to 1.
		language_p: f64,
		/// What was heard. Never logged.
		text: String,
		/// The words of `text` in the order said, each with its time. Never
		/// logged.
		words: Vec<Word>,
	},
	/// No speech was found: nothing was said.
	Silent,
	/// The audio did not decode.
	Unreadable,
	/// The audio is longer than the worker hears.
	TooLong,
	/// The attempt ran past its deadline.
	Deadline,
	/// The engine failed, or the box did before it heard the note.
	Failed,
}

impl Outcome {
	/// The stored name, which is also the only thing about an attempt a log
	/// line or a metric may carry.
	#[must_use]
	pub const fn kind(&self) -> &'static str {
		match self {
			Self::Heard { .. } => "heard",
			Self::Silent => "silent",
			Self::Unreadable => "unreadable",
			Self::TooLong => "too_long",
			Self::Deadline => "deadline",
			Self::Failed => "failed",
		}
	}

	/// Every kind, in [`Self::kind`]'s order.
	pub const KINDS: [&'static str; 6] = ["heard", "silent", "unreadable", "too_long", "deadline", "failed"];
}

/// One attempt to hear a note, as [`keep_attempt`] stores it.
#[derive(Debug, Clone, PartialEq)]
pub struct Attempt<'a> {
	/// The model file it was heard with (`ggml-small-q5_1.bin`), and how it
	/// was decoded when that is not as every note is ([`Keys::verbatim`]).
	pub model: &'a str,
	/// What ran it (`whisper.cpp 1.8.3`).
	pub engine: &'a str,
	pub outcome: Outcome,
	/// The audio's length, when it decoded.
	pub duration_ms: Option<i64>,
	/// How long the attempt took.
	pub took_ms: i64,
}

/// The kind of note heard verbatim, fillers and all (paulgsc/some-ui#2933,
/// IW2): an interview take, whose "um"s and "uh"s are what the interview
/// essay counts. Every other kind is heard as it always was.
pub const VERBATIM: &str = crate::Of::Interview.as_str();

/// What a model's transcriptions are kept under: one key for the notes
/// heard as they always were, and another for the [`VERBATIM`] kind's,
/// heard with a prompt that keeps fillers.
///
/// They are different transcriptions, so each is its own `model` in
/// `voice_transcript`: one never ends the other's note, a changed prompt
/// (a new key) hears its notes again beside the old rows, and a reader
/// tells which it has from the key alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keys<'a> {
	/// The model file, for every kind but [`VERBATIM`] (`ggml-small-q5_1.bin`).
	pub plain: &'a str,
	/// The model file and the prompt, for [`VERBATIM`]
	/// (`ggml-small-q5_1.bin+verbatim-1`).
	pub verbatim: &'a str,
}

/// What a key is suffixed with, and then a number, once the owner asks home
/// to hear a note again: `<key>+again<k>`.
pub const AGAIN: &str = "+again";

/// The key a note heard under `base` is heard under once asked again.
///
/// After the owner has asked home to hear it again `asked` times under
/// `base`; `base` itself for none.
/// `crate::attention::hear_again` names it; [`waiting_first`] reads it back.
#[must_use]
pub fn again(base: &str, asked: i64) -> String {
	if asked == 0 {
		base.to_owned()
	} else {
		String::from(base) + AGAIN + &asked.to_string()
	}
}

/// The key a note waits on, as SQL over a note `b` and its base key `b.base`.
///
/// [`waiting_first`], [`backlog`] and `crate::fast_track::act` each hold it
/// word for word (a test holds them to it): the note's newest request to hear it again asked under
/// `b.base`, the key it is heard under now, names it; with none, `b.base`
/// itself.
pub const STANDING_KEY: &str = "COALESCE((SELECT r.hears_under FROM voice_note_attention r WHERE r.subject_id = b.subject_id AND r.note_id = b.note_id AND r.act = 'hear_again' AND r.asked_under = b.base ORDER BY r.n DESC LIMIT 1), b.base) AS key";

/// A note waiting to be heard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
	pub subject: String,
	pub note_id: String,
	/// It is the [`VERBATIM`] kind: heard with the prompt, kept under
	/// [`Keys::verbatim`].
	pub verbatim: bool,
	/// The language its kind is said in, when it has one
	/// ([`crate::verdict::expected_language`], HEARD1).
	pub expected_language: Option<&'static str>,
	/// What puts it ahead of other notes ([`Urgency`]).
	pub urgency: Urgency,
	/// The key it is heard and kept under: [`Keys::plain`] or
	/// [`Keys::verbatim`], or the key the owner's standing request to hear it
	/// again named ([`crate::attention::hear_again`]), that key with [`AGAIN`]
	/// and a number (`ggml-small-q5_1.bin+again1`): each request a fresh
	/// transcription beside the old rows, as a changed prompt is.
	pub key: String,
}

/// Why a note is heard ahead of others: a closed set, in ascending order.
///
/// paulgsc/server#1091, docs/shared-stages.md, "Who waits drives order".
/// It is the queue's one urgency term: [`waiting_first`] computes it in SQL
/// as [`Urgency::rank`] (one `CASE`, held to this order by a test) and sorts
/// by it after `tried`, so TR1 holds literally. The transcriber reads it
/// before each note: a [`Urgency::FastTrack`] note is not held by the lane's
/// give (the owner's ruling on #1090, 2026-11-21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
	/// Nothing waits on it.
	None,
	/// A waiter names it in `stage_want` (a cards essay held back for it), or
	/// the owner fast-tracked it and the queue's model has tried it already.
	Wanted,
	/// The owner put it first by hand (`crate::fast_track`), and the queue's
	/// model has never tried it: its one try at the head of the line. Being
	/// untried, it is first among the least tried, the front of the line.
	FastTrack,
}

impl Urgency {
	/// Every case, in ascending order.
	pub const ALL: [Self; 3] = [Self::None, Self::Wanted, Self::FastTrack];

	/// Its rank as [`waiting_first`]'s `CASE` computes it.
	#[must_use]
	pub const fn rank(self) -> i64 {
		match self {
			Self::None => 0,
			Self::Wanted => 1,
			Self::FastTrack => 2,
		}
	}

	/// The case of a rank the query computed; none above `FastTrack`'s.
	#[must_use]
	pub const fn of_rank(rank: i64) -> Self {
		match rank {
			2.. => Self::FastTrack,
			1 => Self::Wanted,
			_ => Self::None,
		}
	}
}

/// The notes their key in `keys` has not ended (heard, or found silent).
///
/// Those it has failed on fewer than `attempts` times, at most `limit`: those
/// tried fewest times first, and among those tried as often, the most
/// urgent ([`Urgency`]), then the most waited on, then oldest first.
///
/// **A note the owner puts first gets one try at the head of the line**
/// (paulgsc/server#1090, C1017, `crate::fast_track`): marked and never tried
/// by the queue's model, it is [`Urgency::FastTrack`], first among the notes
/// tried fewest times, which is the front of the line, behind only the
/// excused note. If that try fails it is [`Urgency::Wanted`]: among notes
/// tried as often, still ahead of those no one waits on, behind every note
/// tried fewer times. A mark set again on a tried note is Wanted too, so no
/// mark ever lets a tried note past a fresher one (TR1, below). Once any
/// model has heard the note, its mark is spent for good, so a new model
/// hearing every note again never brings it back.
///
/// **What waits on a note puts it first** (paulgsc/server#1091,
/// docs/shared-stages.md): a note a waiter names in `stage_want` (a cards
/// essay held back for its take) goes before every note no one waits on,
/// and the most waited-on before the rest, among notes tried as often, so
/// the essay's takes are heard first and TR1 below still holds whole. One
/// indexed lookup per candidate, by `stage_want`'s key.
///
/// **A note that keeps failing never holds the queue** (TR1, C895): a note
/// already tried waits behind every note tried fewer times, so a take that
/// runs to its deadline is tried again only once every fresher take has had
/// its turn, and no run of one note's failures stands between a take and its
/// first hearing. Each note is still tried at most `attempts` times, so the
/// order only decides who goes first, never how much work there is.
///
/// **A request to hear a note again is a fresh transcription**
/// (paulgsc/some-ui#3339): a note waits on the key its newest request asked
/// under the key it is heard under now names, `hears_under` ([`Waiting::key`],
/// [`again`], [`STANDING_KEY`]), with a fresh set of `attempts`, whatever the
/// old key made of it; a request asked under another model's key (made
/// before a change of model) is moot, and the note waits on its base key as
/// every note does. [`backlog`] reads the same key by the same fragment. A
/// model ends a note once under a key (`voice_transcript_one_ending`), so the
/// old ending, words and verdict stay as they are beside the new, and once
/// the fresh key ends the note a reader skips what the request superseded
/// (`voice_note_superseded`, [`superseded`]). No row is rewritten and no
/// clock is read.
///
/// A fresh key is a new key to a mark too, as a new model's is: a marked note
/// no model has heard is [`Urgency::FastTrack`] again under it, its one try at
/// the head of the line under that key, since it has never been tried under
/// it (TR1 holds: it is among the notes tried fewest times). The owner asking
/// again is capped by the snooze, so this is at most one try per request.
///
/// A [`VERBATIM`] note waits on [`Keys::verbatim`] alone, and any other note
/// on [`Keys::plain`] alone; [`Waiting::verbatim`] says which.
///
/// A note the owner set aside ([`crate::set_aside`]) is not one: hearing it
/// is work nothing wants, since its transcript is filed for no routine and
/// the phone has let it go. One it had already heard keeps its transcripts.
/// A Jobs note is the exception, heard though set aside: a decisions or
/// scouts file naming it is what puts it in front of the routine, and a mark
/// does not unname it (`mailbox_repo::unfiled_transcripts` files it too).
///
/// Nor is a note whose recording was let go
/// ([`crate::delete::let_go_audio`]): there is nothing left to hear, and a
/// note that stayed listed would take a place in every batch for good, say
/// after a new model makes every note wait again.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn waiting(conn: &mut SqliteConnection, keys: Keys<'_>, attempts: i64, limit: i64) -> Result<Vec<Waiting>, VoiceError> {
	waiting_first(conn, keys, attempts, limit, None).await
}

/// [`waiting`], with the note `first` names ahead of every other.
///
/// `first` is `(subject, note_id)`, the note the transcriber's contention
/// guard is excusing (TR1 with the guard, C896). An excuse keeps no attempt, so
/// nothing else keeps that note first, and a fresher note heard before it
/// would start a streak that replaces its own (#822). It is ordered first in
/// the query itself, so it is in the batch however many fresher notes wait.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn waiting_first(conn: &mut SqliteConnection, keys: Keys<'_>, attempts: i64, limit: i64, first: Option<(&str, &str)>) -> Result<Vec<Waiting>, VoiceError> {
	let (first_subject, first_note) = first.unzip();
	// The key is decided per note before either lookup, a value the
	// `(subject_id, note_id, model)` index reads as it reads a bound one.
	let rows = sqlx::query!(
		r#"WITH candidate AS MATERIALIZED (
		   SELECT k.subject_id, k.note_id, k.verbatim, k.of_kind, k.of_ref, k.stored_at, k.key,
		          (SELECT COUNT(*) FROM voice_transcript t
		           WHERE t.subject_id = k.subject_id AND t.note_id = k.note_id AND t.model = k.key) AS tried,
		          (SELECT COUNT(*) FROM stage_want w
		           WHERE w.stage = 'transcriber' AND w.subject_id = k.subject_id AND w.item_key = k.note_id) AS wanted,
		          COALESCE((SELECT f.act = 'fast' FROM voice_note_fast_track f
		                    WHERE f.subject_id = k.subject_id AND f.note_id = k.note_id ORDER BY f.n DESC LIMIT 1), 0)
		            AND NOT EXISTS (SELECT 1 FROM voice_transcript t
		                            WHERE t.subject_id = k.subject_id AND t.note_id = k.note_id AND t.outcome IN ('heard', 'silent')) AS marked
		   FROM (SELECT b.subject_id, b.note_id, b.of_kind, b.of_ref, b.stored_at, b.verbatim,
		                COALESCE((SELECT r.hears_under FROM voice_note_attention r WHERE r.subject_id = b.subject_id AND r.note_id = b.note_id AND r.act = 'hear_again' AND r.asked_under = b.base ORDER BY r.n DESC LIMIT 1), b.base) AS key
		         FROM (SELECT n.subject_id, n.note_id, n.of_kind, n.of_ref, n.stored_at, n.of_kind = ?5 AS verbatim,
		                      CASE WHEN n.of_kind = ?5 THEN ?4 ELSE ?1 END AS base
		               FROM voice_note n) b) k
		   WHERE NOT EXISTS (SELECT 1 FROM voice_transcript t
		                     WHERE t.subject_id = k.subject_id AND t.note_id = k.note_id
		                       AND t.model = k.key
		                       AND t.outcome IN ('heard', 'silent'))
		     AND (k.of_kind = 'jobs' OR NOT EXISTS (SELECT 1 FROM voice_note_set_aside s
		                                            WHERE s.subject_id = k.subject_id AND s.note_id = k.note_id))
		     AND EXISTS (SELECT 1 FROM voice_note_audio a WHERE a.subject_id = k.subject_id AND a.note_id = k.note_id))
		 SELECT subject_id AS "subject_id!", note_id AS "note_id!", verbatim AS "verbatim!: bool", of_kind AS "of_kind!",
		        of_ref AS "of_ref!", key AS "key!: String", urgency AS "urgency!: i64" FROM (
		   SELECT *, CASE WHEN marked AND tried = 0 THEN 2 WHEN marked OR wanted > 0 THEN 1 ELSE 0 END AS urgency FROM candidate)
		 WHERE tried < ?2
		 ORDER BY COALESCE(subject_id = ?6 AND note_id = ?7, 0) DESC, tried, urgency DESC, wanted DESC, stored_at, subject_id, note_id
		 LIMIT ?3"#,
		keys.plain,
		attempts,
		limit,
		keys.verbatim,
		VERBATIM,
		first_subject,
		first_note
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(
		rows
			.into_iter()
			.map(|row| Waiting {
				subject: row.subject_id,
				note_id: row.note_id,
				verbatim: row.verbatim,
				expected_language: crate::verdict::expected_language(&row.of_kind, &row.of_ref),
				urgency: Urgency::of_rank(row.urgency),
				key: row.key,
			})
			.collect(),
	)
}

/// Every note still waiting on `keys`, as [`waiting`] reads it, with no batch.
///
/// When the oldest of them reached home, and how many there are. The
/// transcriber's headline signal as a shared stage (`file_host::stage`,
/// paulgsc/some-ui#3333), true whatever order a pass hears them in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backlog {
	/// The oldest's `stored_at` (ISO-8601 UTC); `None` when nothing waits.
	pub oldest: Option<String>,
	pub count: i64,
}

/// [`Backlog`] of the notes [`waiting`] would list, given every place.
///
/// Its WHERE is [`waiting_first`]'s, its candidate filter and `tried <
/// attempts` written out flat: the same notes, whatever order a pass takes
/// them in. A change to one is a change to both
/// (`the_backlog_is_every_note_waiting_and_its_oldest` holds them
/// together). Read at a pass's start and after each attempt kept, it does
/// [`waiting_first`]'s own work: each note's lookups by the
/// `(subject_id, note_id, model)` index, over every candidate, as that
/// query's materialized CTE reads them before it sorts.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn backlog(conn: &mut SqliteConnection, keys: Keys<'_>, attempts: i64) -> Result<Backlog, VoiceError> {
	let row = sqlx::query!(
		r#"SELECT MIN(k.stored_at) AS "oldest?: String", COUNT(*) AS "count!: i64"
		 FROM (SELECT b.subject_id, b.note_id, b.of_kind, b.stored_at,
		              COALESCE((SELECT r.hears_under FROM voice_note_attention r WHERE r.subject_id = b.subject_id AND r.note_id = b.note_id AND r.act = 'hear_again' AND r.asked_under = b.base ORDER BY r.n DESC LIMIT 1), b.base) AS key
		       FROM (SELECT n.subject_id, n.note_id, n.of_kind, n.stored_at,
		                    CASE WHEN n.of_kind = ?4 THEN ?3 ELSE ?1 END AS base
		             FROM voice_note n) b) k
		 WHERE NOT EXISTS (SELECT 1 FROM voice_transcript t
		                   WHERE t.subject_id = k.subject_id AND t.note_id = k.note_id AND t.model = k.key
		                     AND t.outcome IN ('heard', 'silent'))
		   AND (SELECT COUNT(*) FROM voice_transcript t
		        WHERE t.subject_id = k.subject_id AND t.note_id = k.note_id AND t.model = k.key) < ?2
		   AND (k.of_kind = 'jobs' OR NOT EXISTS (SELECT 1 FROM voice_note_set_aside s
		                                          WHERE s.subject_id = k.subject_id AND s.note_id = k.note_id))
		   AND EXISTS (SELECT 1 FROM voice_note_audio a WHERE a.subject_id = k.subject_id AND a.note_id = k.note_id)"#,
		keys.plain,
		attempts,
		keys.verbatim,
		VERBATIM
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(Backlog {
		oldest: row.oldest,
		count: row.count,
	})
}

/// Whether what `model` made of `subject`'s note `note_id` is superseded.
///
/// It is once a request to hear the note again that listed `model` among the
/// keys it may supersede has had its fresh key end the note
/// (`voice_note_superseded`), so no reader chooses it. A filer that read the
/// row before then asks this again in the transaction that files it.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn superseded(conn: &mut SqliteConnection, subject: &str, note_id: &str, model: &str) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM voice_note_superseded sup WHERE sup.subject_id = ?1 AND sup.note_id = ?2 AND sup.model = ?3) AS "superseded!: bool""#,
		subject,
		note_id,
		model
	)
	.fetch_one(&mut *conn)
	.await
}

/// The audio `subject` holds under `note_id`, if any.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn audio(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Option<Vec<u8>>, VoiceError> {
	Ok(
		sqlx::query_scalar!("SELECT body FROM voice_note_audio WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
			.fetch_optional(&mut *conn)
			.await?,
	)
}

/// What a kept attempt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
	/// Stored as this model's attempt number `n` on the note.
	Added(i64),
	/// The model had already heard the note, or found it silent: nothing
	/// written.
	Ended,
	/// The subject holds no such note (it went with its account): nothing
	/// written.
	NoNote,
}

/// Stores `attempt` on `subject`'s note `note_id` as of `now`.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the reads that decide and
/// the write see one snapshot.
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure; nothing is written then.
pub async fn keep_attempt(conn: &mut SqliteConnection, subject: &str, note_id: &str, attempt: &Attempt<'_>, now: &str) -> Result<Kept, VoiceError> {
	let held = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM voice_note WHERE subject_id = ?1 AND note_id = ?2) AS "held!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	if !held {
		return Ok(Kept::NoNote);
	}
	let standing = sqlx::query!(
		r#"SELECT COUNT(*) AS "tried!: i64",
		          COALESCE(SUM(outcome IN ('heard', 'silent')), 0) AS "ended!: i64"
		   FROM voice_transcript WHERE subject_id = ?1 AND note_id = ?2 AND model = ?3"#,
		subject,
		note_id,
		attempt.model
	)
	.fetch_one(&mut *conn)
	.await?;
	if standing.ended > 0 {
		return Ok(Kept::Ended);
	}
	let n = standing.tried + 1;
	let kind = attempt.outcome.kind();
	let (language, language_p, text) = match &attempt.outcome {
		Outcome::Heard { language, language_p, text, .. } => (Some(language.as_str()), Some(*language_p), Some(text.as_str())),
		_ => (None, None, None),
	};
	sqlx::query!(
		"INSERT INTO voice_transcript
		   (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
		 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
		subject,
		note_id,
		attempt.model,
		attempt.engine,
		n,
		kind,
		language,
		language_p,
		attempt.duration_ms,
		text,
		attempt.took_ms,
		now
	)
	.execute(&mut *conn)
	.await?;
	if let Outcome::Heard { words, .. } = &attempt.outcome {
		keep_words(conn, subject, note_id, attempt.model, words).await?;
	}
	Ok(Kept::Added(n))
}

/// Stores `words`, what `model` heard in `subject`'s note `note_id`, in the
/// transaction [`keep_attempt`] writes the transcript in.
///
/// A time the schema would refuse is held to it here (never negative, never
/// ending before it began) rather than refused, and so is how sure the model
/// was (not a number: none; past 0 or 1: held to it): a refused write fails
/// the whole attempt, and the note would wait to be heard again, failing the
/// same way, every pass.
async fn keep_words(conn: &mut SqliteConnection, subject: &str, note_id: &str, model: &str, words: &[Word]) -> Result<(), VoiceError> {
	for (index, word) in (0_i64..).zip(words) {
		let start_ms = word.start_ms.max(0);
		let end_ms = word.end_ms.max(start_ms);
		let p = word.p.filter(|p| p.is_finite()).map(|p| p.clamp(0.0, 1.0));
		// A language the schema would refuse is held to none, as the times are.
		let language = word
			.language
			.as_deref()
			.filter(|code| (2..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase()));
		sqlx::query!(
			"INSERT INTO voice_transcript_word (subject_id, note_id, model, word_index, text, start_ms, end_ms, p, language)
			 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
			subject,
			note_id,
			model,
			index,
			word.text,
			start_ms,
			end_ms,
			p,
			language
		)
		.execute(&mut *conn)
		.await?;
	}
	Ok(())
}

/// The words of `subject`'s note `note_id`, each with its time, in the order
/// said.
///
/// They are those of the newest transcript that heard something, as a reader
/// of the text takes it, so the words always match that text. Empty when no
/// transcript heard the note, or when the newest was heard before words were
/// kept (`20261030000300`).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn words(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Vec<Word>, VoiceError> {
	Ok(
		sqlx::query_as!(
			Word,
			r#"SELECT w.text, w.start_ms, w.end_ms, w.p, w.language FROM voice_transcript_word w
			 WHERE w.subject_id = ?1 AND w.note_id = ?2
			   AND w.model = (SELECT t.model FROM voice_transcript t
			                  WHERE t.subject_id = ?1 AND t.note_id = ?2 AND t.outcome = 'heard'
			                    AND NOT EXISTS (SELECT 1 FROM voice_note_superseded sup WHERE sup.subject_id = t.subject_id AND sup.note_id = t.note_id AND sup.model = t.model)
			                  ORDER BY t.heard_at DESC, t.model DESC LIMIT 1)
			 ORDER BY w.word_index"#,
			subject,
			note_id
		)
		.fetch_all(&mut *conn)
		.await?,
	)
}

/// What home heard in a note, as the phone reads it back
/// (`GET /voice-notes/:id/heard`, paulgsc/some-ui#2428, MIC10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hearing {
	/// The subject holds no note under that id.
	NotHeld,
	/// The note is held, and no model has heard it or found it silent yet. A
	/// note every model failed on stays here: a failure is an attempt, not an
	/// ending.
	Waiting,
	/// The note's transcript, as [`heard`] takes it.
	Heard(Transcript),
}

/// One ended transcript of a note. Serialized as `GET /voice-notes/:id/heard`
/// and `GET /ideas` answer it, keys in `camelCase`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
	/// What was heard; empty when the model found the note silent. Never
	/// logged.
	pub text: String,
	/// Whisper's code for the language detected; none for a silent note.
	pub language: Option<String>,
	/// The model file it was heard with.
	pub model: String,
	/// When that attempt ended, as stored: ISO-8601 UTC.
	pub heard_at: String,
}

/// What home heard in `subject`'s note `note_id`.
///
/// The newest transcript that heard something, as [`words`] takes it (by
/// `heard_at`, then model, newest first), so the text and the words always
/// match. Only when no model heard any speech is the note's newest silent
/// ending read, as empty text: home heard it, and nothing was said. One
/// statement, by the two tables' primary keys. The order is total: a model
/// ends a note once (`voice_transcript_one_ending`), so no two endings share
/// a model (HE1, paulgsc/server#923), and every other reader of a note's
/// ending chooses it by this same order.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn heard(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Hearing, VoiceError> {
	let row = sqlx::query!(
		r#"SELECT t.outcome AS "outcome?: String", t.text AS "text?: String", t.language AS "language?: String",
		          t.model AS "model?: String", t.heard_at AS "heard_at?: String"
		   FROM voice_note n
		   LEFT JOIN voice_transcript t
		     ON t.subject_id = n.subject_id AND t.note_id = n.note_id AND t.outcome IN ('heard', 'silent')
		       AND NOT EXISTS (SELECT 1 FROM voice_note_superseded sup WHERE sup.subject_id = t.subject_id AND sup.note_id = t.note_id AND sup.model = t.model)
		   WHERE n.subject_id = ?1 AND n.note_id = ?2
		   ORDER BY t.outcome = 'heard' DESC, t.heard_at DESC, t.model DESC
		   LIMIT 1"#,
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?;
	let Some(row) = row else {
		return Ok(Hearing::NotHeld);
	};
	let (Some(outcome), Some(model), Some(heard_at)) = (row.outcome, row.model, row.heard_at) else {
		return Ok(Hearing::Waiting);
	};
	let text = if outcome == "heard" { row.text.ok_or(VoiceError::Unreadable)? } else { String::new() };
	Ok(Hearing::Heard(Transcript {
		text,
		language: row.language,
		model,
		heard_at,
	}))
}

/// The words `model` heard in `subject`'s note `note_id`, in the order said.
///
/// Each with its time and how sure the model was: what a transcript filed
/// under that model carries (paulgsc/server#577). Empty for a transcript
/// heard before words were kept.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn words_heard_by(conn: &mut SqliteConnection, subject: &str, note_id: &str, model: &str) -> Result<Vec<Word>, sqlx::Error> {
	sqlx::query_as!(
		Word,
		r#"SELECT text, start_ms, end_ms, p, language FROM voice_transcript_word
		 WHERE subject_id = ?1 AND note_id = ?2 AND model = ?3
		 ORDER BY word_index"#,
		subject,
		note_id,
		model
	)
	.fetch_all(&mut *conn)
	.await
}

#[cfg(test)]
mod tests {
	use super::{audio, backlog, keep_attempt, waiting, waiting_first, words, words_heard_by, Attempt, Backlog, Kept, Keys, Outcome, Urgency, Waiting, Word, VERBATIM};
	use crate::{describe, put_note, Said, SaidBite};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const PREVIOUS_MIGRATION: i64 = 20_261_025_000_100;
	const A: &str = "subject-a";
	const B: &str = "subject-b";
	const SMALL: &str = "ggml-small-q5_1.bin";
	/// [`SMALL`]'s keys, as a pass hears with them.
	const SMALL_KEYS: Keys<'static> = Keys {
		plain: SMALL,
		verbatim: "ggml-small-q5_1.bin+verbatim-1",
	};
	const MEDIUM: &str = "ggml-medium-q5_0.bin";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	/// `subject`'s note `id`, stored at `stored_at`, its audio `body`.
	async fn note(pool: &SqlitePool, subject: &str, id: &str, stored_at: &str, body: &[u8]) {
		let said = Said {
			of: Some("reflection"),
			of_ref: Some("session-7f2a"),
			at: Some("2026-10-25T03:10:00Z"),
			content_type: Some("audio/webm"),
			bite: SaidBite::default(),
		};
		let mut tx = pool.begin().await.unwrap();
		put_note(&mut tx, subject, &describe(id, said, body).unwrap(), body, stored_at).await.unwrap();
		tx.commit().await.unwrap();
	}

	/// `text` heard, each word half a second long, one after another.
	fn heard(text: &str) -> Outcome {
		Outcome::Heard {
			language: String::from("en"),
			language_p: 0.99,
			text: text.to_owned(),
			words: said(text),
		}
	}

	fn said(text: &str) -> Vec<Word> {
		(0_i64..)
			.zip(text.split_whitespace())
			.map(|(n, word)| Word {
				text: word.to_owned(),
				start_ms: 500 * n,
				end_ms: 500 * n + 400,
				p: Some(0.9),
				language: Some(String::from("en")),
			})
			.collect()
	}

	async fn words_of(pool: &SqlitePool, subject: &str, id: &str) -> Vec<Word> {
		let mut conn = pool.acquire().await.unwrap();
		words(&mut conn, subject, id).await.unwrap()
	}

	fn attempt(model: &str, outcome: Outcome) -> Attempt<'_> {
		let duration_ms = if matches!(outcome, Outcome::Unreadable) { None } else { Some(28_400) };
		Attempt {
			model,
			engine: "whisper.cpp 1.8.3",
			outcome,
			duration_ms,
			took_ms: 21_000,
		}
	}

	async fn keep(pool: &SqlitePool, subject: &str, id: &str, attempt: &Attempt<'_>) -> Kept {
		let mut tx = pool.begin().await.unwrap();
		let kept = keep_attempt(&mut tx, subject, id, attempt, "2026-10-25T16:00:00.000Z").await.unwrap();
		tx.commit().await.unwrap();
		kept
	}

	/// `model`'s keys: itself, and itself with the verbatim prompt.
	fn keys(model: &str) -> (String, String) {
		(model.to_owned(), [model, "+verbatim-1"].concat())
	}

	async fn waiting_for(pool: &SqlitePool, model: &str) -> Vec<(String, String)> {
		waiting_on(pool, model).await.into_iter().map(|(subject, note_id, _)| (subject, note_id)).collect()
	}

	/// What waits on `model`'s keys, and whether each is heard verbatim.
	async fn waiting_on(pool: &SqlitePool, model: &str) -> Vec<(String, String, bool)> {
		let (plain, verbatim) = keys(model);
		let mut conn = pool.acquire().await.unwrap();
		waiting(
			&mut conn,
			Keys {
				plain: &plain,
				verbatim: &verbatim,
			},
			3,
			20,
		)
		.await
		.unwrap()
		.into_iter()
		.map(|Waiting { subject, note_id, verbatim, .. }| (subject, note_id, verbatim))
		.collect()
	}

	/// An interview take of `subject`'s, `id`, stored at `stored_at`: an
	/// answer, as the phone sends one (paulgsc/some-ui#2932, IW1).
	async fn interview(pool: &SqlitePool, subject: &str, id: &str, stored_at: &str) {
		let said = Said {
			of: Some(VERBATIM),
			of_ref: Some("2026-w47:about-you"),
			at: Some("2026-11-13T19:00:00Z"),
			content_type: Some("audio/webm"),
			bite: SaidBite::default(),
		};
		let mut tx = pool.begin().await.unwrap();
		put_note(&mut tx, subject, &describe(id, said, b"take").unwrap(), b"take", stored_at).await.unwrap();
		tx.commit().await.unwrap();
	}

	fn named(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
		pairs.iter().map(|(subject, id)| ((*subject).to_owned(), (*id).to_owned())).collect()
	}

	#[tokio::test]
	async fn the_migration_round_trips() {
		let pool = pool().await;
		let table = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE name = 'voice_transcript'");
		assert_eq!(table().fetch_one(&pool).await.unwrap(), 1);
		MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap();
		assert_eq!(table().fetch_one(&pool).await.unwrap(), 0, "down drops it");
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES ('s', x'00')")
			.execute(&pool)
			.await
			.unwrap();
		sqlx::query("DELETE FROM account").execute(&pool).await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(table().fetch_one(&pool).await.unwrap(), 1, "up recreates it");
	}

	/// The columns the migration describes and no others: a new one is a
	/// decision about what the server keeps from a note.
	#[tokio::test]
	async fn the_table_holds_exactly_its_described_columns() {
		let pool = pool().await;
		let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('voice_transcript') ORDER BY cid")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(
			columns,
			[
				"subject_id",
				"note_id",
				"model",
				"engine",
				"attempt",
				"outcome",
				"language",
				"language_p",
				"duration_ms",
				"text",
				"took_ms",
				"heard_at"
			]
		);
	}

	/// Oldest first, each model on its own, and a note a model has heard is
	/// never handed to it again.
	#[tokio::test]
	async fn notes_wait_oldest_first_until_heard() {
		let pool = pool().await;
		note(&pool, A, "late", "2026-10-25T03:00:00.000Z", b"two").await;
		note(&pool, B, "early", "2026-10-25T02:00:00.000Z", b"one").await;
		note(&pool, A, "first", "2026-10-25T01:00:00.000Z", b"zero").await;
		assert_eq!(waiting_for(&pool, SMALL).await, named(&[(A, "first"), (B, "early"), (A, "late")]));

		assert_eq!(keep(&pool, A, "first", &attempt(SMALL, heard("hello"))).await, Kept::Added(1));
		assert_eq!(keep(&pool, B, "early", &attempt(SMALL, Outcome::Silent)).await, Kept::Added(1));
		assert_eq!(waiting_for(&pool, SMALL).await, named(&[(A, "late")]), "heard and silent both end a note");
		assert_eq!(
			waiting_for(&pool, MEDIUM).await,
			named(&[(A, "first"), (B, "early"), (A, "late")]),
			"a better model hears every note again"
		);

		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(audio(&mut conn, A, "late").await.unwrap().as_deref(), Some(&b"two"[..]));
		assert_eq!(audio(&mut conn, B, "late").await.unwrap(), None, "B's ids are B's");
	}

	/// The backlog is every note [`waiting`] would list, past any batch:
	/// the oldest's arrival and how many, and nothing once all are heard.
	#[tokio::test]
	async fn the_backlog_is_every_note_waiting_and_its_oldest() {
		let pool = pool().await;
		let (plain, verbatim) = keys(SMALL);
		let keys = Keys {
			plain: &plain,
			verbatim: &verbatim,
		};
		let read = || async {
			let mut conn = pool.acquire().await.unwrap();
			backlog(&mut conn, keys, 3).await.unwrap()
		};
		assert_eq!(read().await, Backlog { oldest: None, count: 0 }, "nothing waits");
		note(&pool, A, "late", "2026-10-25T03:00:00.000Z", b"two").await;
		note(&pool, B, "early", "2026-10-25T02:00:00.000Z", b"one").await;
		note(&pool, A, "first", "2026-10-25T01:00:00.000Z", b"zero").await;
		interview(&pool, B, "take", "2026-10-25T00:30:00.000Z").await;
		let all = read().await;
		assert_eq!((all.oldest.as_deref(), all.count), (Some("2026-10-25T00:30:00.000Z"), 4), "a verbatim take waits too");
		{
			let mut conn = pool.acquire().await.unwrap();
			assert_eq!(waiting(&mut conn, keys, 3, 1).await.unwrap().len(), 1, "a batch of one");
		}
		assert_eq!(read().await.count, 4, "the backlog is not the batch");

		assert_eq!(keep(&pool, B, "take", &attempt(&verbatim, Outcome::Silent)).await, Kept::Added(1));
		for _ in 0..3 {
			keep(&pool, A, "first", &attempt(SMALL, Outcome::Deadline)).await;
		}
		let later = read().await;
		assert_eq!(
			(later.oldest.as_deref(), later.count),
			(Some("2026-10-25T02:00:00.000Z"), 2),
			"ended, or out of attempts: no longer waiting"
		);
		assert_eq!(keep(&pool, B, "early", &attempt(SMALL, heard("hi"))).await, Kept::Added(1));
		assert_eq!(keep(&pool, A, "late", &attempt(SMALL, heard("ho"))).await, Kept::Added(1));
		assert_eq!(read().await, Backlog { oldest: None, count: 0 }, "all heard");
	}

	/// An interview take waits on the verbatim key alone, and every other
	/// note on the plain key alone: one key's hearing never ends the other's
	/// note, and each says which it is (paulgsc/some-ui#2933, IW2).
	#[tokio::test]
	async fn an_interview_take_waits_on_the_verbatim_key_and_no_other_note_does() {
		let pool = pool().await;
		note(&pool, A, "reflection", "2026-11-13T19:00:00.000Z", b"one").await;
		interview(&pool, A, "take", "2026-11-13T19:01:00.000Z").await;
		let (plain, verbatim) = keys(SMALL);
		assert_eq!(
			waiting_on(&pool, SMALL).await,
			[(A.to_owned(), "reflection".to_owned(), false), (A.to_owned(), "take".to_owned(), true)]
		);
		// The plain key's hearing of the take is not the take's ending, nor
		// the verbatim key's of the reflection the reflection's.
		assert_eq!(keep(&pool, A, "take", &attempt(&plain, heard("so I was"))).await, Kept::Added(1));
		assert_eq!(keep(&pool, A, "reflection", &attempt(&verbatim, heard("um so"))).await, Kept::Added(1));
		assert_eq!(waiting_for(&pool, SMALL).await, named(&[(A, "reflection"), (A, "take")]));

		assert_eq!(keep(&pool, A, "take", &attempt(&verbatim, heard("um so uh I was"))).await, Kept::Added(1));
		assert_eq!(keep(&pool, A, "reflection", &attempt(&plain, heard("so"))).await, Kept::Added(1));
		assert_eq!(waiting_for(&pool, SMALL).await, named(&[]), "each heard under its own key");
		assert_eq!(
			waiting_on(&pool, MEDIUM).await,
			[(A.to_owned(), "reflection".to_owned(), false), (A.to_owned(), "take".to_owned(), true)],
			"a better model hears both again, each its own way"
		);
	}

	/// The key is decided per note, and both lookups still search the
	/// `(subject_id, note_id, model)` index rather than scan transcripts, as
	/// the request lookup searches the attention table's key.
	/// The plan is of `waiting`'s own SQL, read from this file.
	#[tokio::test]
	async fn the_queue_searches_transcripts_by_their_index() {
		let source = include_str!("transcript.rs");
		let from = source.find("r#\"WITH candidate").unwrap() + "r#\"".len();
		let to = from + source[from..].find("\"#,").unwrap();
		let sql = &source[from..to];
		assert!(sql.contains("CASE WHEN n.of_kind = ?5 THEN ?4 ELSE ?1 END") && sql.ends_with("LIMIT ?3"), "{sql}");
		let pool = pool().await;
		// Safe: `sql` is cut from this file.
		let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(["EXPLAIN QUERY PLAN ", sql].concat()))
			.bind("p")
			.bind(3_i64)
			.bind(20_i64)
			.bind("v")
			.bind(VERBATIM)
			.bind(Option::<&str>::None)
			.bind(Option::<&str>::None)
			.fetch_all(&pool)
			.await
			.unwrap();
		let details: Vec<&str> = plan.iter().map(|(_, _, _, detail)| detail.as_str()).collect();
		// The ending and the attempts by the note's key, then the fast-track
		// mark's (paulgsc/server#1090): any model's ending, by the note's index.
		let searched = details.iter().filter(|detail| detail.starts_with("SEARCH t USING")).count();
		assert_eq!(searched, 3, "{details:?}");
		assert!(!details.iter().any(|detail| detail.starts_with("SCAN t")), "{details:?}");
		// The owner's newest request to hear a note again is read by the
		// attention table's own key, never a scan (paulgsc/some-ui#3339).
		assert!(details.iter().any(|detail| detail.starts_with("SEARCH r USING")), "{details:?}");
		assert!(!details.iter().any(|detail| detail.starts_with("SCAN r")), "{details:?}");
	}

	/// A Studio take is heard as any note is: it waits until heard, by each
	/// model on its own.
	#[tokio::test]
	async fn a_studio_take_waits_to_be_heard_like_any_note() {
		let pool = pool().await;
		let said = Said {
			of: Some("studio"),
			of_ref: Some("build-journal-ep04:s3:2"),
			at: Some("2026-10-30T18:20:00Z"),
			content_type: Some("audio/mp4"),
			bite: SaidBite::default(),
		};
		let mut tx = pool.begin().await.unwrap();
		put_note(&mut tx, A, &describe("t1", said, b"take").unwrap(), b"take", "2026-10-30T18:21:00.000Z")
			.await
			.unwrap();
		tx.commit().await.unwrap();
		assert_eq!(waiting_for(&pool, SMALL).await, named(&[(A, "t1")]));
		assert_eq!(keep(&pool, A, "t1", &attempt(SMALL, heard("shot three, take two"))).await, Kept::Added(1));
		assert_eq!(waiting_for(&pool, SMALL).await, named(&[]), "heard once");
		assert_eq!(waiting_for(&pool, MEDIUM).await, named(&[(A, "t1")]), "a better model hears it again");
	}

	/// A failure is kept and retried, at most `attempts` times; a note's
	/// ending is kept once, and nothing is written after it.
	#[tokio::test]
	async fn a_failing_note_stops_waiting_and_an_ended_one_takes_nothing_more() {
		let pool = pool().await;
		note(&pool, A, "bad", "2026-10-25T01:00:00.000Z", b"not audio").await;
		note(&pool, A, "good", "2026-10-25T02:00:00.000Z", b"audio").await;
		for (n, outcome) in [(1, Outcome::Unreadable), (2, Outcome::Deadline), (3, Outcome::Failed)] {
			assert!(waiting_for(&pool, SMALL).await.contains(&named(&[(A, "bad")])[0]), "attempt {n}");
			assert_eq!(keep(&pool, A, "bad", &attempt(SMALL, outcome)).await, Kept::Added(n));
		}
		assert_eq!(waiting_for(&pool, SMALL).await, named(&[(A, "good")]), "three failures and it stops waiting");

		assert_eq!(keep(&pool, A, "good", &attempt(SMALL, Outcome::TooLong)).await, Kept::Added(1));
		assert_eq!(keep(&pool, A, "good", &attempt(SMALL, heard("hello"))).await, Kept::Added(2));
		assert_eq!(keep(&pool, A, "good", &attempt(SMALL, heard("hello again"))).await, Kept::Ended, "a replay adds nothing");
		assert_eq!(keep(&pool, A, "good", &attempt(SMALL, Outcome::Silent)).await, Kept::Ended);
		assert_eq!(keep(&pool, A, "gone", &attempt(SMALL, heard("x"))).await, Kept::NoNote);

		let rows: Vec<(String, i64, String, Option<String>)> = sqlx::query_as("SELECT note_id, attempt, outcome, text FROM voice_transcript ORDER BY note_id, attempt")
			.fetch_all(&pool)
			.await
			.unwrap();
		let expected = [
			("bad", 1, "unreadable", None),
			("bad", 2, "deadline", None),
			("bad", 3, "failed", None),
			("good", 1, "too_long", None),
			("good", 2, "heard", Some("hello")),
		];
		let expected: Vec<(String, i64, String, Option<String>)> = expected
			.into_iter()
			.map(|(id, n, kind, text)| (id.to_owned(), n, kind.to_owned(), text.map(str::to_owned)))
			.collect();
		assert_eq!(rows, expected);
	}

	/// TR1 (C895): a note that keeps failing never holds the queue. Every
	/// note tried fewer times goes before it, whatever its age, so a take
	/// stored after a run of one note's deadlines is heard first; among notes
	/// tried as often, the oldest goes first. Generated over every number of
	/// failures the older note has had, 0 to `attempts` − 1, and every place
	/// the fresh note's age takes against it.
	#[tokio::test]
	async fn a_note_tried_fewer_times_goes_first_whatever_its_age() {
		for failed in 0..3 {
			for fresh_at in ["2026-10-25T00:00:00.000Z", "2026-10-25T09:00:00.000Z"] {
				let pool = pool().await;
				note(&pool, A, "stuck", "2026-10-25T01:00:00.000Z", b"stuck").await;
				for _ in 0..failed {
					keep(&pool, A, "stuck", &attempt(SMALL, Outcome::Deadline)).await;
				}
				note(&pool, B, "fresh", fresh_at, b"fresh").await;
				let order = waiting_for(&pool, SMALL).await;
				let expected = if failed == 0 && fresh_at.ends_with("09:00:00.000Z") {
					named(&[(A, "stuck"), (B, "fresh")])
				} else {
					named(&[(B, "fresh"), (A, "stuck")])
				};
				assert_eq!(order, expected, "{failed} failures, the fresh note stored at {fresh_at}");
			}
		}
	}

	/// paulgsc/server#1091: among notes tried as often, one a waiter wants
	/// (a cards essay held back for it, `stage_want`) goes before older notes
	/// no one waits on, the most wanted first; a wanted note tried more often
	/// still waits behind a fresher one (TR1).
	#[tokio::test]
	async fn a_note_something_waits_on_goes_first_among_notes_tried_as_often() {
		let pool = pool().await;
		note(&pool, A, "old", "2026-10-25T01:00:00.000Z", b"old").await;
		note(&pool, A, "wanted", "2026-10-25T03:00:00.000Z", b"wanted").await;
		note(&pool, A, "most-wanted", "2026-10-25T04:00:00.000Z", b"most").await;
		note(&pool, A, "retried", "2026-10-25T00:30:00.000Z", b"retried").await;
		keep(&pool, A, "retried", &attempt(SMALL, Outcome::Deadline)).await;
		// B waiting on a note of the same id is B's, not A's.
		sqlx::query("INSERT INTO stage_want (waiter, waiter_key, stage, subject_id, item_key) VALUES ('cards_essays', 'e9', 'transcriber', ?1, 'old')")
			.bind(B)
			.execute(&pool)
			.await
			.unwrap();
		for (essay, take) in [("e1", "wanted"), ("e1", "most-wanted"), ("e2", "most-wanted"), ("e3", "retried")] {
			sqlx::query("INSERT INTO stage_want (waiter, waiter_key, stage, subject_id, item_key) VALUES ('cards_essays', ?1, 'transcriber', ?2, ?3)")
				.bind(essay)
				.bind(A)
				.bind(take)
				.execute(&pool)
				.await
				.unwrap();
		}
		let order = waiting_for(&pool, SMALL).await;
		assert_eq!(order, named(&[(A, "most-wanted"), (A, "wanted"), (A, "old"), (A, "retried")]));
	}

	/// The queue's `CASE` ranks each case as [`Urgency::rank`] does, and the
	/// ranks keep the enum's order: the one urgency term reads the enum.
	#[test]
	fn the_queue_ranks_urgency_as_the_enum_orders_it() {
		const SOURCE: &str = include_str!("transcript.rs");
		let case = [
			"CASE WHEN marked AND tried = 0 THEN ",
			&Urgency::FastTrack.rank().to_string(),
			" WHEN marked OR wanted > 0 THEN ",
			&Urgency::Wanted.rank().to_string(),
			" ELSE ",
			&Urgency::None.rank().to_string(),
			" END AS urgency",
		]
		.concat();
		assert!(SOURCE.contains(&case), "{case}");
		for pair in Urgency::ALL.windows(2) {
			assert!(pair[0] < pair[1] && pair[0].rank() < pair[1].rank(), "{pair:?}");
		}
		for urgency in Urgency::ALL {
			assert_eq!(Urgency::of_rank(urgency.rank()), urgency);
		}
	}

	/// paulgsc/server#1090, C1017: a take the owner fast-tracked gets one try
	/// at the head of the line, ahead of wanted notes; failed once, or marked
	/// again after a try, it is Wanted among notes tried as often (TR1); taken
	/// back, it falls into its own place.
	#[tokio::test]
	async fn a_take_the_owner_puts_first_goes_first_and_says_so() {
		let pool = pool().await;
		note(&pool, A, "fresh", "2026-10-25T01:00:00.000Z", b"fresh").await;
		note(&pool, A, "wanted", "2026-10-25T02:00:00.000Z", b"wanted").await;
		note(&pool, A, "chosen", "2026-10-25T03:00:00.000Z", b"chosen").await;
		note(&pool, A, "retried", "2026-10-25T00:30:00.000Z", b"retried").await;
		keep(&pool, A, "retried", &attempt(SMALL, Outcome::Deadline)).await;
		for take in ["wanted", "retried"] {
			sqlx::query("INSERT INTO stage_want (waiter, waiter_key, stage, subject_id, item_key) VALUES ('cards_essays', 'e1', 'transcriber', ?1, ?2)")
				.bind(A)
				.bind(take)
				.execute(&pool)
				.await
				.unwrap();
		}
		let mut conn = pool.acquire().await.unwrap();
		crate::fast_track::act(&mut conn, A, "chosen", crate::fast_track::Act::Fast, SMALL_KEYS, 3, "now")
			.await
			.unwrap();
		drop(conn);
		let order = |rows: Vec<Waiting>| rows.into_iter().map(|row| (row.note_id, row.urgency)).collect::<Vec<_>>();
		let read = || async {
			let (plain, verbatim) = keys(SMALL);
			let mut conn = pool.acquire().await.unwrap();
			let keys = Keys {
				plain: &plain,
				verbatim: &verbatim,
			};
			order(waiting(&mut conn, keys, 3, 20).await.unwrap())
		};
		let owned = |rows: &[(&str, Urgency)]| rows.iter().map(|(id, urgency)| ((*id).to_owned(), *urgency)).collect::<Vec<_>>();
		assert_eq!(
			read().await,
			owned(&[
				("chosen", Urgency::FastTrack),
				("wanted", Urgency::Wanted),
				("fresh", Urgency::None),
				("retried", Urgency::Wanted)
			]),
			"its one try at the head of the line"
		);
		keep(&pool, A, "chosen", &attempt(SMALL, Outcome::Deadline)).await;
		assert_eq!(
			read().await,
			owned(&[
				("wanted", Urgency::Wanted),
				("fresh", Urgency::None),
				("retried", Urgency::Wanted),
				("chosen", Urgency::Wanted)
			]),
			"failed once: Wanted, behind every note tried fewer times (TR1)"
		);
		let mut conn = pool.acquire().await.unwrap();
		crate::fast_track::act(&mut conn, A, "chosen", crate::fast_track::Act::Cancel, SMALL_KEYS, 3, "now")
			.await
			.unwrap();
		drop(conn);
		assert_eq!(
			read().await,
			owned(&[
				("wanted", Urgency::Wanted),
				("fresh", Urgency::None),
				("retried", Urgency::Wanted),
				("chosen", Urgency::None)
			]),
			"taken back: in its own place"
		);
		// Marked again after a try: Wanted, never FastTrack, so no mark lets a
		// tried note past a fresher one.
		let mut conn = pool.acquire().await.unwrap();
		crate::fast_track::act(&mut conn, A, "chosen", crate::fast_track::Act::Fast, SMALL_KEYS, 3, "now")
			.await
			.unwrap();
		drop(conn);
		assert_eq!(
			read().await,
			owned(&[
				("wanted", Urgency::Wanted),
				("fresh", Urgency::None),
				("retried", Urgency::Wanted),
				("chosen", Urgency::Wanted)
			]),
			"marked again on a tried note: Wanted, TR1 literal"
		);
		// Then heard by another model: spent for good, so a model hearing
		// every note again never brings it back to the head.
		assert_eq!(keep(&pool, A, "chosen", &attempt(MEDIUM, heard("hello"))).await, Kept::Added(1));
		let after = read().await;
		assert_eq!(after.last(), Some(&(String::from("chosen"), Urgency::None)), "{after:?}");
	}

	/// C896: the note named first goes ahead of every other while it waits,
	/// however many fresher notes tried fewer times would fill the batch, and
	/// naming a note that no longer waits changes nothing.
	#[tokio::test]
	async fn the_note_named_first_is_in_the_batch_whatever_waits_beside_it() {
		let pool = pool().await;
		note(&pool, A, "excused", "2026-10-25T01:00:00.000Z", b"excused").await;
		keep(&pool, A, "excused", &attempt(SMALL, Outcome::Deadline)).await;
		for n in 0..5 {
			note(&pool, B, &["fresh-", &n.to_string()].concat(), "2026-10-25T02:00:00.000Z", b"fresh").await;
		}
		let (plain, verbatim) = keys(SMALL);
		let keys = Keys {
			plain: &plain,
			verbatim: &verbatim,
		};
		let mut conn = pool.acquire().await.unwrap();
		let ids = |rows: Vec<Waiting>| rows.into_iter().map(|row| row.note_id).collect::<Vec<_>>();
		let plain_order = ids(waiting(&mut conn, keys, 3, 3).await.unwrap());
		assert!(!plain_order.contains(&String::from("excused")), "tried once, behind the fresh notes: {plain_order:?}");
		let named = ids(waiting_first(&mut conn, keys, 3, 3, Some((A, "excused"))).await.unwrap());
		assert_eq!(named.first().map(String::as_str), Some("excused"), "{named:?}");
		assert_eq!(named.len(), 3);
		let gone = ids(waiting_first(&mut conn, keys, 3, 3, Some((A, "no-such-note"))).await.unwrap());
		assert_eq!(gone, plain_order, "a note that does not wait changes nothing");
	}

	/// The schema holds the rules on its own, whatever writes to it.
	#[tokio::test]
	async fn the_schema_refuses_a_rewrite_a_second_ending_or_a_heard_row_without_text() {
		let pool = pool().await;
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"audio").await;
		keep(&pool, A, "n1", &attempt(SMALL, heard("hello"))).await;
		let refused = sqlx::query("UPDATE voice_transcript SET text = 'other'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "no row is ever updated");
		for insert in [
			// A second ending for the same note and model.
			"INSERT INTO voice_transcript VALUES ('subject-a', 'n1', 'ggml-small-q5_1.bin', 'e', 2, 'silent', NULL, NULL, 1, NULL, 1, 'now')",
			// Heard with no text.
			"INSERT INTO voice_transcript VALUES ('subject-a', 'n1', 'm', 'e', 1, 'heard', 'en', 0.9, 1, NULL, 1, 'now')",
			// Text on a failure.
			"INSERT INTO voice_transcript VALUES ('subject-a', 'n1', 'm', 'e', 1, 'failed', NULL, NULL, NULL, 'x', 1, 'now')",
			// An outcome the table does not know.
			"INSERT INTO voice_transcript VALUES ('subject-a', 'n1', 'm', 'e', 1, 'guessed', NULL, NULL, NULL, NULL, 1, 'now')",
		] {
			assert!(sqlx::query(insert).execute(&pool).await.is_err(), "{insert}");
		}
	}

	#[tokio::test]
	async fn the_transcripts_leave_with_the_account() {
		let pool = pool().await;
		for subject in [A, B] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
				.bind(subject)
				.bind(subject.as_bytes())
				.execute(&pool)
				.await
				.unwrap();
			note(&pool, subject, "n1", "2026-10-25T01:00:00.000Z", b"audio").await;
			keep(&pool, subject, "n1", &attempt(SMALL, heard("hello"))).await;
		}
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		let left: Vec<String> = sqlx::query_scalar("SELECT subject_id FROM voice_transcript").fetch_all(&pool).await.unwrap();
		assert_eq!(left, [B], "A's transcripts went with A's account, B's stayed");
	}

	#[tokio::test]
	async fn the_word_migration_round_trips() {
		const BEFORE_WORDS: i64 = 20_261_030_000_200;
		let pool = pool().await;
		let table = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'voice_transcript_word%'");
		assert_eq!(table().fetch_one(&pool).await.unwrap(), 3, "the table and its two triggers");
		MIGRATOR.undo(&pool, BEFORE_WORDS).await.unwrap();
		assert_eq!(table().fetch_one(&pool).await.unwrap(), 0, "down drops them");
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES ('s', x'00')")
			.execute(&pool)
			.await
			.unwrap();
		sqlx::query("DELETE FROM account").execute(&pool).await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(table().fetch_one(&pool).await.unwrap(), 3, "up recreates them");
	}

	/// The columns the migration describes and no others: a new one is a
	/// decision about what the server keeps from a note.
	#[tokio::test]
	async fn the_word_table_holds_exactly_its_described_columns() {
		let pool = pool().await;
		let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('voice_transcript_word') ORDER BY cid")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(columns, ["subject_id", "note_id", "model", "word_index", "text", "start_ms", "end_ms", "p", "language"]);
	}

	/// A heard attempt keeps its words with it; a failure, silence or a replay
	/// keeps none; and a reader gets the words of the newest transcript that
	/// heard something, matching the text it takes.
	#[tokio::test]
	async fn a_heard_transcript_keeps_its_words_and_a_reader_takes_the_newest() {
		let pool = pool().await;
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"audio").await;
		note(&pool, A, "quiet", "2026-10-25T02:00:00.000Z", b"hush").await;
		note(&pool, B, "n1", "2026-10-25T03:00:00.000Z", b"other").await;
		assert_eq!(words_of(&pool, A, "n1").await, [], "nothing heard yet");

		keep(&pool, A, "n1", &attempt(SMALL, Outcome::Failed)).await;
		assert_eq!(keep(&pool, A, "n1", &attempt(SMALL, heard("the particle 은 again"))).await, Kept::Added(2));
		assert_eq!(keep(&pool, A, "n1", &attempt(SMALL, heard("a replay"))).await, Kept::Ended);
		keep(&pool, A, "quiet", &attempt(SMALL, Outcome::Silent)).await;
		keep(&pool, B, "n1", &attempt(SMALL, heard("someone else"))).await;
		assert_eq!(words_of(&pool, A, "n1").await, said("the particle 은 again"));
		assert_eq!(words_of(&pool, A, "quiet").await, [], "silence has no words");
		assert_eq!(words_of(&pool, B, "n1").await, said("someone else"), "B's words are B's");

		// A better model, later, hears it again: its words are the ones read.
		let mut tx = pool.begin().await.unwrap();
		keep_attempt(&mut tx, A, "n1", &attempt(MEDIUM, heard("the particle 은, again")), "2026-10-26T09:00:00.000Z")
			.await
			.unwrap();
		tx.commit().await.unwrap();
		assert_eq!(words_of(&pool, A, "n1").await, said("the particle 은, again"));

		let kept: Vec<(String, i64, String)> = sqlx::query_as("SELECT model, word_index, text FROM voice_transcript_word WHERE subject_id = ?1 ORDER BY model DESC, word_index")
			.bind(A)
			.fetch_all(&pool)
			.await
			.unwrap();
		let kept: Vec<(&str, i64, &str)> = kept.iter().map(|(model, n, text)| (model.as_str(), *n, text.as_str())).collect();
		assert_eq!(
			kept,
			[
				(SMALL, 0, "the"),
				(SMALL, 1, "particle"),
				(SMALL, 2, "은"),
				(SMALL, 3, "again"),
				(MEDIUM, 0, "the"),
				(MEDIUM, 1, "particle"),
				(MEDIUM, 2, "은,"),
				(MEDIUM, 3, "again"),
			],
			"the older model's words are kept beside the newer's"
		);
	}

	/// A transcript heard before words were kept reads as having none, never
	/// as an older model's words, which would not match its text.
	#[tokio::test]
	async fn a_transcript_heard_without_words_reads_as_none() {
		let pool = pool().await;
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"audio").await;
		keep(&pool, A, "n1", &attempt(SMALL, heard("hello there"))).await;
		let mut tx = pool.begin().await.unwrap();
		let wordless = Outcome::Heard {
			language: String::from("en"),
			language_p: 0.99,
			text: String::from("hello, there"),
			words: Vec::new(),
		};
		keep_attempt(&mut tx, A, "n1", &attempt(MEDIUM, wordless), "2026-10-26T09:00:00.000Z").await.unwrap();
		tx.commit().await.unwrap();
		assert_eq!(words_of(&pool, A, "n1").await, []);
	}

	/// A time the schema would refuse is held to it rather than failing the
	/// attempt, which would leave the note failing the same way every pass.
	#[tokio::test]
	async fn a_word_time_out_of_order_is_held_not_refused() {
		let pool = pool().await;
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"audio").await;
		let odd = Outcome::Heard {
			language: String::from("en"),
			language_p: 0.99,
			text: String::from("early late"),
			words: vec![
				Word {
					text: String::from("early"),
					start_ms: -20,
					end_ms: 300,
					p: Some(1.5),
					language: Some(String::from("Korean")),
				},
				Word {
					text: String::from("late"),
					start_ms: 900,
					end_ms: 800,
					p: Some(f64::NAN),
					language: Some(String::from("ko")),
				},
			],
		};
		assert_eq!(keep(&pool, A, "n1", &attempt(SMALL, odd)).await, Kept::Added(1));
		let held: Vec<(i64, i64, Option<f64>, Option<String>)> = words_of(&pool, A, "n1")
			.await
			.into_iter()
			.map(|word| (word.start_ms, word.end_ms, word.p, word.language))
			.collect();
		assert_eq!(
			held,
			[(0, 300, Some(1.0), None), (900, 900, None, Some(String::from("ko")))],
			"a probability out of range is held to it, one that is not a number is none, and a language that is not a code is none"
		);
	}

	/// A transcript filed under a model carries that model's words with how
	/// sure it was of each (paulgsc/server#577), none where it gave no number.
	#[tokio::test]
	async fn a_models_words_read_back_with_how_sure_it_was() {
		let pool = pool().await;
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"audio").await;
		keep(&pool, A, "n1", &attempt(SMALL, heard("hello there"))).await;
		let unsure = Outcome::Heard {
			language: String::from("en"),
			language_p: 0.99,
			text: String::from("hello there"),
			words: vec![
				Word {
					text: String::from("hello"),
					start_ms: 0,
					end_ms: 400,
					p: Some(0.3),
					language: Some(String::from("en")),
				},
				Word {
					text: String::from("there"),
					start_ms: 500,
					end_ms: 900,
					p: None,
					language: None,
				},
			],
		};
		keep(&pool, A, "n1", &attempt(MEDIUM, unsure.clone())).await;
		let mut conn = pool.acquire().await.unwrap();
		let Outcome::Heard { words, .. } = unsure else { unreachable!() };
		assert_eq!(words_heard_by(&mut conn, A, "n1", MEDIUM).await.unwrap(), words);
	}

	/// The schema holds the rules on its own, whatever writes to it.
	#[tokio::test]
	async fn the_schema_refuses_a_rewritten_word_or_a_time_out_of_order() {
		let pool = pool().await;
		note(&pool, A, "n1", "2026-10-25T01:00:00.000Z", b"audio").await;
		keep(&pool, A, "n1", &attempt(SMALL, heard("hello there"))).await;
		let refused = sqlx::query("UPDATE voice_transcript_word SET text = 'other'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "no word is ever updated");
		for insert in [
			// A second word under a held index.
			"INSERT INTO voice_transcript_word VALUES ('subject-a', 'n1', 'ggml-small-q5_1.bin', 1, 'again', 2000, 2400, 0.9, 'en')",
			// Ending before it began.
			"INSERT INTO voice_transcript_word VALUES ('subject-a', 'n1', 'm', 0, 'x', 500, 400, 0.9, 'en')",
			// Before the note began.
			"INSERT INTO voice_transcript_word VALUES ('subject-a', 'n1', 'm', 0, 'x', -1, 400, 0.9, 'en')",
			// A place before the first.
			"INSERT INTO voice_transcript_word VALUES ('subject-a', 'n1', 'm', -1, 'x', 0, 400, 0.9, 'en')",
			// Surer than sure, or less than not at all.
			"INSERT INTO voice_transcript_word VALUES ('subject-a', 'n1', 'm', 0, 'x', 0, 400, 1.5, 'en')",
			"INSERT INTO voice_transcript_word VALUES ('subject-a', 'n1', 'm', 0, 'x', 0, 400, -0.1, 'en')",
			// A language that is not Whisper's code.
			"INSERT INTO voice_transcript_word VALUES ('subject-a', 'n1', 'm', 0, 'x', 0, 400, 0.9, 'Korean')",
			"INSERT INTO voice_transcript_word VALUES ('subject-a', 'n1', 'm', 0, 'x', 0, 400, 0.9, 'k')",
		] {
			assert!(sqlx::query(insert).execute(&pool).await.is_err(), "{insert}");
		}
	}

	#[tokio::test]
	async fn the_words_leave_with_the_account() {
		let pool = pool().await;
		for subject in [A, B] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
				.bind(subject)
				.bind(subject.as_bytes())
				.execute(&pool)
				.await
				.unwrap();
			note(&pool, subject, "n1", "2026-10-25T01:00:00.000Z", b"audio").await;
			keep(&pool, subject, "n1", &attempt(SMALL, heard("hello there"))).await;
		}
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		let left: Vec<String> = sqlx::query_scalar("SELECT DISTINCT subject_id FROM voice_transcript_word").fetch_all(&pool).await.unwrap();
		assert_eq!(left, [B], "A's words went with A's account, B's stayed");
	}

	/// The queue, its backlog and the fast-track's check read the key a note
	/// waits on by one fragment (W21 and W12 on #1091's seam): each holds
	/// [`super::STANDING_KEY`] word for word, so they never disagree on which
	/// key a take heard again waits on.
	#[test]
	fn the_queue_and_its_backlog_read_one_standing_key() {
		const SOURCE: &str = include_str!("transcript.rs");
		for (source, signature) in [
			(SOURCE, "pub async fn waiting_first("),
			(SOURCE, "pub async fn backlog("),
			(include_str!("fast_track.rs"), "pub async fn act("),
		] {
			let from = source.find(signature).unwrap();
			let to = from + source[from..].find("\n}\n").unwrap();
			assert!(source[from..to].contains(super::STANDING_KEY), "{signature}");
		}
	}

	/// paulgsc/some-ui#3339: every read that chooses a take's ending or its
	/// final verdict skips what a standing request to hear the take again
	/// superseded (`voice_note_superseded`), by one predicate written the
	/// same way in each. Asserted per function, by its name, so a chooser
	/// that leaves it out fails here though another in its file has it, and
	/// a new chooser must be listed.
	#[test]
	fn every_reader_skips_what_a_request_to_hear_again_superseded() {
		const PREDICATE: &str = "FROM voice_note_superseded sup WHERE sup.subject_id = ";
		/// The body of the function `signature` opens in `source`.
		fn body<'a>(source: &'a str, signature: &str) -> &'a str {
			let from = source.find(signature).unwrap_or_else(|| panic!("no {signature}"));
			let to = from + source[from..].find("\n}\n").unwrap_or(source.len() - from);
			&source[from..to]
		}
		let transcript = include_str!("transcript.rs");
		let verdict = include_str!("verdict.rs");
		let mailbox = include_str!("../../mailbox/src/lib.rs");
		let readers = [
			(transcript, "pub async fn words(", 1),
			(transcript, "pub async fn heard(", 1),
			(transcript, "pub async fn superseded(", 1),
			(verdict, "pub async fn newest(", 2),
			(verdict, "pub async fn of_ending(", 1),
			(include_str!("kept.rs"), "pub async fn newest(", 4),
			(include_str!("takes.rs"), "async fn chosen(", 1),
			(include_str!("meaning.rs"), "pub async fn index(", 1),
			(include_str!("meaning.rs"), "pub async fn unindexed(", 1),
			(include_str!("interview.rs"), "async fn held(", 1),
			(include_str!("attention.rs"), "pub async fn needing(", 4),
			(mailbox, "pub async fn unfiled_transcripts(", 3),
			(mailbox, "pub async fn unfiled_pickups(", 1),
		];
		for (source, signature, readers) in readers {
			assert_eq!(body(source, signature).matches(PREDICATE).count(), readers, "{signature}");
		}
	}

	/// HE1 (paulgsc/server#923): every reader chooses a note's ending by
	/// outcome, `heard_at` and model alone ([`super::heard`]'s order), and that
	/// order is total because a model ends a note once: a second ending from
	/// the same model, even at the same moment, is refused by the schema
	/// (`voice_transcript_one_ending`), not only by [`keep_attempt`].
	#[tokio::test]
	async fn a_model_ends_a_note_once_so_every_ending_choice_is_total() {
		let pool = pool().await;
		note(&pool, A, "n", "2026-10-25T01:00:00.000Z", b"audio").await;
		assert_eq!(keep(&pool, A, "n", &attempt(SMALL, Outcome::Failed)).await, Kept::Added(1));
		assert_eq!(keep(&pool, A, "n", &attempt(SMALL, heard("first words"))).await, Kept::Added(2));
		for (attempt, outcome, text) in [(3, "heard", Some("second words")), (3, "silent", None)] {
			let second = sqlx::query(
				"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
				 SELECT subject_id, note_id, model, engine, ?1, ?2, CASE WHEN ?3 IS NULL THEN NULL ELSE 'en' END,
				        CASE WHEN ?3 IS NULL THEN NULL ELSE 0.9 END, duration_ms, ?3, took_ms, heard_at
				 FROM voice_transcript WHERE note_id = 'n' AND attempt = 2",
			)
			.bind(attempt)
			.bind(outcome)
			.bind(text)
			.execute(&pool)
			.await;
			let refused = second.unwrap_err().to_string();
			assert!(
				refused.contains("UNIQUE constraint failed: voice_transcript.subject_id, voice_transcript.note_id, voice_transcript.model"),
				"a second {outcome} ending from one model, at the same heard_at, by voice_transcript_one_ending: {refused}"
			);
		}
		assert_eq!(keep(&pool, A, "n", &attempt(MEDIUM, heard("other words"))).await, Kept::Added(1), "another model may");
	}
}
