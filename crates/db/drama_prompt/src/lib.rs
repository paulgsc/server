//! The owner's drama prompts (paulgsc/some-ui#2179, HF4): each next scene's
//! prompt the phone asks for ("Ask for the next scene"), sent home by its
//! drain; and, under a `rust-` stamp in the same table, the owner's Rust
//! Rounds asks (paulgsc/server#1584, RR36): the on-call routine asked to try
//! a paste, fold in a focus take or answer a reflection said on a reading
//! (RR40, paulgsc/some-ui#4156), when it is due. What it answered a
//! reflection is read back beside its ask ([`replies`]).
//!
//! `20261101000700_create_drama_prompt.up.sql` and
//! `20261220000300_add_rust_ask_to_drama_prompt.up.sql` record the design
//! (the second from before `reading` joined `try` and `focus`); in short:
//!
//! - **Append-only.** [`put_prompt`] stores a prompt or ask under its
//!   stamp, or nothing when that stamp already holds the same one; anything
//!   else under a held stamp is refused ([`PromptError::Rewritten`]), never
//!   stored. No row is ever updated (a trigger aborts an `UPDATE`), and
//!   nothing here deletes. Account deletion is the one delete: its generic
//!   sweep of `SUBJECT_SCOPED_TABLES`, and the migration's trigger on
//!   `account`.
//! - **The type holds the table's rule** (call C2571): a `drama-` row has
//!   its text and no ask, due or ref; a `rust-` row has all three and an
//!   empty text ([`Asked`]). No CHECK holds it, so a change to it costs no
//!   rebuild; [`put_prompt`] is the one writer.
//! - **Text only.** A prompt is its markdown. Its scene notes went home as
//!   voice notes (`voice_note`, docs/identity.md invariant 23), and it names
//!   them by id: a prompt that carries audio or names a Drive file, by the
//!   Jobs mailbox's own tests ([`carries`]), is refused here, so home never
//!   keeps one it could not hand to the routine. An ask names its paste or
//!   take by id, checked for shape only ([`is_ask_ref`]).
//! - **The phone's rules, held here too.** A write passes [`parse`].
//! - **Per subject, but for the ring.** Every query takes the subject and
//!   filters on it, but [`ring`]: the ring marker's read, across subjects,
//!   which answers stamps and instants only.
//! - **No background writer.** The one caller is `file_host`'s
//!   `handlers::routine` (`PUT /api/v1/routine/prompts/:stamp`). A
//!   `git grep -n drama_prompt -- '*.rs'` shows no other writer.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use voice_repo::RustRef;

/// A refused field and why, as `file_host` answers it in a `422`.
pub type Problem = (&'static str, &'static str);

/// The most bytes of one prompt's text.
///
/// Today's prompt is about 40 KB, most of it the tree prompt; this leaves
/// room for it to grow, and keeps the file home hands the mailbox, escapes
/// and all, well under the mailbox's 1 MiB (paulgsc/some-ui `apps/mailbox`,
/// `MAX_BODY_BYTES`).
pub const MAX_TEXT_BYTES: usize = 256 * 1024;

/// The largest body a write takes: the text, every character escaped, and
/// its stamp.
pub const BODY_CEILING: usize = 2 * MAX_TEXT_BYTES + 1024;

/// What a put did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
	/// Home did not hold it: it is stored now.
	Added,
	/// Home already holds this very prompt: nothing written.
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
pub enum PromptError {
	/// The write breaks a rule; every problem, by field.
	Invalid(Vec<Problem>),
	/// The stamp already holds a different prompt, which is never replaced.
	Rewritten,
	Storage(sqlx::Error),
}

impl std::fmt::Display for PromptError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Invalid(problems) => {
				f.write_str("not a drama prompt home takes:")?;
				for (field, why) in problems {
					write!(f, " {field} {why};")?;
				}
				Ok(())
			}
			Self::Rewritten => f.write_str(REWRITTEN),
			Self::Storage(err) => write!(f, "database error: {err}"),
		}
	}
}

impl std::error::Error for PromptError {}

impl From<sqlx::Error> for PromptError {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err)
	}
}

/// What [`PromptError::Rewritten`] says.
pub const REWRITTEN: &str = "this stamp already holds a different prompt: the record is append-only";

/// A drama prompt, in the phone's own shape: its stamp and its markdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
	/// `drama-` and the moment it was asked for, in UTC to the millisecond
	/// (`drama-20261031T071503120Z`, topik's `sceneStamp`).
	pub stamp: String,
	/// The prompt's markdown, as the phone wrote it.
	pub text: String,
}

/// What a Rust Rounds ask asks the on-call routine to do (RR36, RR34, RR40).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AskKind {
	/// Try a paste the owner sent: `ref` names it, `<week>:PASTE:<at>`.
	Try,
	/// Fold a focus take into the week: `ref` names it, `<week>:FOCUS:<at>`.
	Focus,
	/// Answer a reflection said on a reading (RR40, paulgsc/some-ui#4156):
	/// `ref` names it, `<week>:<ticket>:reading:<n>:<at>`. The answer is read
	/// back by [`replies`].
	Reading,
}

impl AskKind {
	/// The wire name, which is also the column's.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Try => "try",
			Self::Focus => "focus",
			Self::Reading => "reading",
		}
	}

	/// The kind `name` is, if any.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		[Self::Try, Self::Focus, Self::Reading].into_iter().find(|kind| kind.as_str() == name)
	}
}

/// A Rust Rounds ask, in the phone's own shape (paulgsc/server#1584).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RustAsk {
	/// `rust-` and the moment it was asked, in UTC to the millisecond
	/// (`rust-20261220T200330120Z`).
	pub stamp: String,
	/// What the routine is asked to do.
	pub ask: AskKind,
	/// When, an instant in UTC to the millisecond
	/// (`2026-12-20T21:00:00.000Z`): not before the stamp's moment, at most
	/// [`MAX_DUE_DAYS`] after it.
	pub due: String,
	/// What it is about, by id: a paste for [`AskKind::Try`], a focus take
	/// for [`AskKind::Focus`], a reflection for [`AskKind::Reading`]. Checked
	/// for shape only: each reaches home on its own lane, so either may
	/// arrive before the ask.
	#[serde(rename = "ref")]
	pub of_ref: String,
}

/// One row of `drama_prompt`, as its type holds it.
///
/// The table's rule lives here, not in a CHECK (call C2571, 2026-12-20): a
/// `drama-` row has its text and no ask, due or ref; a `rust-` row has all
/// three and an empty text. [`parse`] makes only these, [`put_prompt`]
/// writes only these, and a row that is neither reads as none
/// ([`Asked::from_row`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Asked {
	/// The next scene's prompt (HF4).
	Drama(Prompt),
	/// A Rust Rounds ask for the on-call routine (RR36).
	Rust(RustAsk),
}

impl Asked {
	/// Its stamp.
	#[must_use]
	pub fn stamp(&self) -> &str {
		match self {
			Self::Drama(prompt) => &prompt.stamp,
			Self::Rust(ask) => &ask.stamp,
		}
	}

	/// The row `(stamp, text, ask, due, ref)` as its type reads it, or `None`
	/// for one that breaks the table's rule.
	#[must_use]
	pub fn from_row(stamp: String, text: String, ask: Option<String>, due: Option<String>, of_ref: Option<String>) -> Option<Self> {
		match (Prefix::of(&stamp)?, ask, due, of_ref) {
			(Prefix::Drama, None, None, None) if !text.is_empty() => Some(Self::Drama(Prompt { stamp, text })),
			(Prefix::Rust, Some(ask), Some(due), Some(of_ref)) if text.is_empty() => Some(Self::Rust(RustAsk {
				stamp,
				ask: AskKind::named(&ask)?,
				due,
				of_ref,
			})),
			_ => None,
		}
	}
}

/// The two kinds of stamp the table holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prefix {
	Drama,
	Rust,
}

impl Prefix {
	const fn as_str(self) -> &'static str {
		match self {
			Self::Drama => "drama-",
			Self::Rust => "rust-",
		}
	}

	fn of(stamp: &str) -> Option<Self> {
		[Self::Drama, Self::Rust].into_iter().find(|prefix| stamp.starts_with(prefix.as_str()))
	}
}

/// How far ahead of home's clock a `rust-` stamp may be.
///
/// `due` is bounded from the stamp's moment, so a stamp far ahead of its put
/// would let an ask fall due long after the mailbox archives its file, which
/// it counts from the put.
pub const MAX_STAMP_AHEAD_MINUTES: i64 = 5;

/// How long after its stamp's moment an ask may be due (the mailbox's own
/// bound on `due`, paulgsc/some-ui `apps/mailbox`).
pub const MAX_DUE_DAYS: i64 = 28;

/// The moment `stamp` names, and its kind, if it is a stamp:
/// `drama-` or `rust-`, then `YYYYMMDDTHHMMSSmmmZ`, at a moment the calendar
/// has.
fn moment(stamp: &str) -> Option<(Prefix, DateTime<Utc>)> {
	let prefix = Prefix::of(stamp)?;
	let digits = stamp.strip_prefix(prefix.as_str())?.strip_suffix('Z')?;
	let bytes = digits.as_bytes();
	if bytes.len() != 18 || bytes[8] != b'T' || !bytes.iter().enumerate().all(|(at, byte)| at == 8 || byte.is_ascii_digit()) {
		return None;
	}
	let part = |from: usize, to: usize| digits.get(from..to).unwrap_or_default();
	let instant = [
		part(0, 4),
		"-",
		part(4, 6),
		"-",
		part(6, 8),
		"T",
		part(9, 11),
		":",
		part(11, 13),
		":",
		part(13, 15),
		".",
		part(15, 18),
		"Z",
	]
	.concat();
	// A text that is no moment is no stamp: an answer, not a failure.
	let Ok(at) = DateTime::parse_from_rfc3339(&instant) else {
		return None;
	};
	// A leap second (`:60`), which chrono reads and the mailbox does not.
	(at.timestamp_subsec_nanos() < 1_000_000_000).then(|| (prefix, at.with_timezone(&Utc)))
}

/// Whether `stamp` is a stamp the table holds: `drama-` or `rust-`, then
/// `YYYYMMDDTHHMMSSmmmZ`, at a moment the calendar has.
#[must_use]
pub fn is_stamp(stamp: &str) -> bool {
	moment(stamp).is_some()
}

/// `at` as an instant in UTC to the millisecond, the one form a `due` or a
/// `ref`'s moment is written in, so its text sorts as time does.
fn canonical(at: &DateTime<Utc>) -> String {
	at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The instant `at` names, when it is written in the [`canonical`] form.
fn instant(at: &str) -> Option<DateTime<Utc>> {
	// A text that is no instant is refused by the caller, by its field.
	let Ok(parsed) = DateTime::parse_from_rfc3339(at) else {
		return None;
	};
	let parsed = parsed.with_timezone(&Utc);
	// A leap second (`:60`), which chrono reads and the mailbox does not.
	(canonical(&parsed) == at && parsed.timestamp_subsec_nanos() < 1_000_000_000).then_some(parsed)
}

/// Whether `of_ref` is the shape `kind` names.
///
/// That is `<week>:PASTE:<at>`, `<week>:FOCUS:<at>` or
/// `<week>:<ticket>:reading:<n>:<at>`, a week `YYYY-wNN` and an instant in
/// the [`canonical`] form. Shape only: nothing here reads the take or paste.
#[must_use]
pub fn is_ask_ref(kind: AskKind, of_ref: &str) -> bool {
	let at = match (kind, RustRef::parse(of_ref)) {
		(AskKind::Try, Some(RustRef::Paste { at, .. })) | (AskKind::Focus, Some(RustRef::Focus { at, .. })) | (AskKind::Reading, Some(RustRef::Reflection { at, .. })) => at,
		(AskKind::Try | AskKind::Focus | AskKind::Reading, _) => return false,
	};
	// Read again for the leap second the mailbox does not take.
	instant(at).is_some()
}

/// Why the Jobs mailbox would refuse a prompt whose text this is.
///
/// As paulgsc/some-ui `apps/mailbox`'s `carriesRefusal` reads it: a `data:`
/// URI or a run of 256 or more base64 characters once line breaks are gone,
/// which is audio, or a Drive link. `None` when it carries neither.
#[must_use]
pub fn carries(text: &str) -> Option<&'static str> {
	// The text as the mailbox reads it: inside the JSON home puts.
	let sent = serde_json::Value::String(text.to_owned()).to_string();
	let flat = sent.replace("\\n", "").replace("\\r", "").replace(['\n', '\r'], "").replace("\\/", "/");
	let lower = sent.to_ascii_lowercase();
	if has_data_uri(&lower) || longest_encoded_run(&flat) >= 256 {
		return Some("must carry no audio: a scene note goes home as a voice note, named here by its id");
	}
	if lower.contains("drive.google.com")
		|| ["docs.google.com/uc", "docs.google.com/open", "docs.google.com/file"]
			.iter()
			.any(|link| lower.contains(link))
	{
		return Some("must name no Drive file");
	}
	None
}

/// `data:<type>/<subtype>;` or `,`, as the mailbox's `DATA_URI` reads it.
fn has_data_uri(lower: &str) -> bool {
	let is_part = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'+' | b'-');
	lower.match_indices("data:").any(|(at, _)| {
		let starts_word = lower
			.as_bytes()
			.get(at.wrapping_sub(1))
			.is_none_or(|before| !(before.is_ascii_alphanumeric() || *before == b'_'));
		let rest = &lower.as_bytes()[at + 5..];
		let kind = rest.iter().take_while(|byte| is_part(**byte)).count();
		let Some(b'/') = rest.get(kind) else {
			return false;
		};
		let subtype = rest[kind + 1..].iter().take_while(|byte| is_part(**byte)).count();
		starts_word && kind > 0 && subtype > 0 && matches!(rest.get(kind + 1 + subtype), Some(b';' | b','))
	})
}

/// The longest run in base64's alphabet (`ENCODED_RUN`'s `[A-Za-z0-9+/=_-]`).
fn longest_encoded_run(text: &str) -> usize {
	text
		.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-')))
		.map(str::len)
		.max()
		.unwrap_or(0)
}

/// A Rust Rounds ask as the phone sends it, before it is checked: every
/// field a string, so a bad value is named by its field, not as the body.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SentAsk {
	stamp: String,
	ask: String,
	due: String,
	#[serde(rename = "ref")]
	of_ref: String,
}

/// The drama prompt or Rust Rounds ask in `body`, checked: the one `stamp`
/// names, as of `now`.
///
/// The path's stamp decides the shape: `rust-` takes an ask,
/// `{ stamp, ask, due, ref }`; anything else a drama prompt,
/// `{ stamp, text }`.
///
/// # Errors
/// Every problem found, as `(field, why)`.
pub fn parse(stamp: &str, body: &[u8], now: DateTime<Utc>) -> Result<Asked, Vec<Problem>> {
	if body.len() > BODY_CEILING {
		return Err(vec![("body", "is over the size ceiling")]);
	}
	if stamp.starts_with(Prefix::Rust.as_str()) {
		return parse_ask(stamp, body, now).map(Asked::Rust);
	}
	// Straight from the bytes, so a key written twice is refused rather than
	// read as its last copy.
	let prompt: Prompt = serde_json::from_slice(body).map_err(|_| vec![("body", "is not the shape a prompt has: { stamp, text }")])?;
	let mut problems = Vec::new();
	if !matches!(moment(stamp), Some((Prefix::Drama, _))) {
		problems.push(("stamp", "must be the prompt's stamp: drama- and a UTC moment, YYYYMMDDTHHMMSSmmmZ"));
	} else if prompt.stamp != stamp {
		problems.push(("stamp", "must be the stamp the path names"));
	}
	if prompt.text.trim().is_empty() || prompt.text.len() > MAX_TEXT_BYTES {
		problems.push(("text", "must be the prompt: not blank, at most 256 KiB"));
	} else if let Some(why) = carries(&prompt.text) {
		problems.push(("text", why));
	}
	if problems.is_empty() {
		Ok(Asked::Drama(prompt))
	} else {
		Err(problems)
	}
}

/// The Rust Rounds ask in `body`, checked, as [`parse`] takes one.
fn parse_ask(stamp: &str, body: &[u8], now: DateTime<Utc>) -> Result<RustAsk, Vec<Problem>> {
	// The refusal is the answer: the parser's words would name the owner's
	// own text, which a 422 never echoes.
	let sent: SentAsk = match serde_json::from_slice(body) {
		Ok(sent) => sent,
		Err(_) => return Err(vec![("body", "is not the shape an ask has: { stamp, ask, due, ref }")]),
	};
	let mut problems = Vec::new();
	let asked_at = match moment(stamp) {
		Some((Prefix::Rust, at)) if sent.stamp == stamp => Some(at),
		Some((Prefix::Rust, _)) => {
			problems.push(("stamp", "must be the stamp the path names"));
			None
		}
		_ => {
			problems.push(("stamp", "must be the ask's stamp: rust- and a UTC moment, YYYYMMDDTHHMMSSmmmZ"));
			None
		}
	};
	if asked_at.is_some_and(|at| at > now + Duration::minutes(MAX_STAMP_AHEAD_MINUTES)) {
		problems.push(("stamp", "must not be more than 5 minutes ahead of home's clock"));
	}
	let kind = AskKind::named(&sent.ask);
	if kind.is_none() {
		problems.push(("ask", "must be try, focus or reading"));
	}
	match (instant(&sent.due), asked_at) {
		(None, _) => problems.push(("due", "must be an instant in UTC to the millisecond, as 2026-12-20T21:00:00.000Z")),
		(Some(due), Some(at)) if due < at || due > at + Duration::days(MAX_DUE_DAYS) => {
			problems.push(("due", "must be at or after the stamp's moment, and at most 28 days after it"));
		}
		_ => {}
	}
	if let Some(kind) = kind {
		if !is_ask_ref(kind, &sent.of_ref) {
			problems.push((
				"ref",
				match kind {
					AskKind::Try => "must name a paste: <week>:PASTE:<at>",
					AskKind::Focus => "must name a focus take: <week>:FOCUS:<at>",
					AskKind::Reading => "must name a reflection: <week>:<ticket>:reading:<n>:<at>",
				},
			));
		}
	}
	match (kind, problems.is_empty()) {
		(Some(ask), true) => Ok(RustAsk {
			stamp: sent.stamp,
			ask,
			due: sent.due,
			of_ref: sent.of_ref,
		}),
		_ => Err(problems),
	}
}

/// Stores `body` as prompt or ask `stamp` for `subject`, as of `now`, and
/// answers what it did with it as it now stands.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the read that decides and
/// the write see one snapshot.
///
/// # Errors
/// [`PromptError::Invalid`] naming every problem [`parse`] finds,
/// [`PromptError::Rewritten`] when `stamp` already holds anything else, and
/// [`PromptError::Storage`] for any `sqlx` failure. A refusal is decided
/// before anything is written.
pub async fn put_prompt(conn: &mut SqliteConnection, subject: &str, stamp: &str, body: &[u8], now: DateTime<Utc>) -> Result<(Change, Asked), PromptError> {
	let asked = parse(stamp, body, now).map_err(PromptError::Invalid)?;
	let held = sqlx::query!(
		r#"SELECT stamp AS "stamp!", text, ask, due, ref AS of_ref FROM drama_prompt WHERE subject_id = ?1 AND stamp = ?2"#,
		subject,
		stamp
	)
	.fetch_optional(&mut *conn)
	.await?;
	if let Some(held) = held {
		// A held row its type cannot read is held all the same: never replaced.
		return if Asked::from_row(held.stamp, held.text, held.ask, held.due, held.of_ref).as_ref() == Some(&asked) {
			Ok((Change::Unchanged, asked))
		} else {
			Err(PromptError::Rewritten)
		};
	}
	// The one writer, and the type's rule in its columns.
	let (text, ask, due, of_ref) = match &asked {
		Asked::Drama(prompt) => (prompt.text.as_str(), None, None, None),
		Asked::Rust(ask) => ("", Some(ask.ask.as_str()), Some(ask.due.as_str()), Some(ask.of_ref.as_str())),
	};
	let written_at = canonical(&now);
	sqlx::query!(
		"INSERT INTO drama_prompt (subject_id, stamp, text, ask, due, ref, written_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
		subject,
		stamp,
		text,
		ask,
		due,
		of_ref,
		written_at
	)
	.execute(&mut *conn)
	.await?;
	Ok((Change::Added, asked))
}

/// The stamp of `subject`'s newest ask for a next scene, or `None`.
///
/// Its stamp only, never its text (docs/identity.md invariant 31); a
/// `rust-` ask is no scene's. One read of the key's end.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn newest_scene_ask(conn: &mut SqliteConnection, subject: &str) -> Result<Option<String>, sqlx::Error> {
	sqlx::query_scalar!(
		"SELECT stamp FROM drama_prompt WHERE subject_id = ?1 AND stamp >= 'drama-' AND stamp < 'drama.' ORDER BY stamp DESC LIMIT 1",
		subject
	)
	.fetch_optional(&mut *conn)
	.await
}

/// The week and the instant a paste's ref names, `<week>:PASTE:<at>`.
fn paste_named(of_ref: &str) -> Option<(&str, DateTime<Utc>)> {
	let Some(RustRef::Paste { week, at }) = RustRef::parse(of_ref) else {
		return None;
	};
	Some((week, instant(at)?))
}

/// The text of the paste `ask` names, if `subject` holds it.
///
/// The week's pastes (a handful) read, and the one made at the ref's instant, whatever
/// offset it was stored with. `None` for any ask but a `try`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn paste_for(conn: &mut SqliteConnection, subject: &str, ask: &RustAsk) -> Result<Option<String>, sqlx::Error> {
	let Some((week, at)) = paste_named(&ask.of_ref).filter(|_| ask.ask == AskKind::Try) else {
		return Ok(None);
	};
	let pastes = rust_round_repo::sent::pastes(conn, subject, week).await?;
	Ok(pastes.into_iter().find(|paste| same_instant(&paste.at, &at)).map(|paste| paste.text))
}

/// Whether `stored`, any RFC 3339 instant, is `at`, to the millisecond.
fn same_instant(stored: &str, at: &DateTime<Utc>) -> bool {
	let Ok(stored) = DateTime::parse_from_rfc3339(stored) else {
		return false;
	};
	// To the millisecond, as a ref names it and `asks_naming_paste` reads it.
	canonical(&stored.with_timezone(&Utc)) == canonical(at)
}

/// The `try` asks `subject` holds whose ref names the paste made at `at` in
/// `week`, by stamp, so a paste that arrives after its ask is filed for it.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn asks_naming_paste(conn: &mut SqliteConnection, subject: &str, week: &str, at: &str) -> Result<Vec<RustAsk>, sqlx::Error> {
	let Ok(at) = DateTime::parse_from_rfc3339(at) else {
		return Ok(Vec::new());
	};
	let of_ref = String::from(week) + ":PASTE:" + &canonical(&at.with_timezone(&Utc));
	let rows = sqlx::query!(
		r#"SELECT stamp AS "stamp!", text, ask, due, ref AS of_ref FROM drama_prompt
		   WHERE subject_id = ?1 AND ref = ?2 AND ask = 'try' ORDER BY stamp"#,
		subject,
		of_ref
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(
		rows
			.into_iter()
			.filter_map(|row| match Asked::from_row(row.stamp, row.text, row.ask, row.due, row.of_ref) {
				Some(Asked::Rust(ask)) => Some(ask),
				_ => None,
			})
			.collect(),
	)
}

/// What the routine's answer to an ask is, in `brief`
/// (paulgsc/some-ui `apps/mailbox`, "What a put must satisfy").
const ANSWER_SCHEMA: &str = "some-ui.rust-answer/1";

/// What an answer's name starts with; the digits of its ask's stamp and
/// `.json` follow.
pub const ANSWER_PREFIX: &str = "rust-answer-";

/// What came of an ask, by its answer's `outcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Came {
	/// `replied`: what the routine said of a reflection, by paragraph (RR40,
	/// paulgsc/some-ui#4156).
	Replied(Vec<String>),
	/// `refused`: the routine would not take the ask.
	Refused,
	/// `folded`, `listed`, or an outcome this build does not know.
	Other,
}

/// The routine's answer to a Rust Rounds ask, as home reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
	/// When the routine answered.
	pub at: String,
	/// What came of the ask.
	pub came: Came,
}

/// An answer's file, less what home has no use for (`note`).
#[derive(Deserialize)]
struct AnswerFile {
	schema: String,
	prompt: String,
	at: String,
	outcome: String,
	reply: Option<Vec<String>>,
}

/// `body` as the answer its `name` says, `rust-answer-<digits>.json`, or
/// `None` for one that is not.
///
/// It names its ask's stamp, says when, and carries a `reply` of at least
/// one paragraph, none blank, exactly when its outcome is `replied`. An
/// outcome this build does not know is still an answer. How long a reply
/// may be is the mailbox's rule, held before home sees one, and not said
/// again here.
#[must_use]
pub fn read_answer(name: &str, body: &[u8]) -> Option<Answer> {
	let digits = name.strip_prefix(ANSWER_PREFIX)?.strip_suffix(".json")?;
	// A body that is no answer is the caller's to count.
	let Ok(file) = serde_json::from_slice::<AnswerFile>(body) else {
		return None;
	};
	let names_it = file.prompt.strip_prefix(Prefix::Rust.as_str()) == Some(digits) && is_stamp(&file.prompt);
	let at_reads = DateTime::parse_from_rfc3339(&file.at).is_ok();
	if file.schema != ANSWER_SCHEMA || !names_it || !at_reads {
		return None;
	}
	let came = match (file.outcome.as_str(), file.reply) {
		("replied", Some(said)) if !said.is_empty() && said.iter().all(|each| !each.trim().is_empty()) => Came::Replied(said),
		("replied", _) | (_, Some(_)) => return None,
		("refused", None) => Came::Refused,
		(_, None) => Came::Other,
	};
	Some(Answer { at: file.at, came })
}

/// What came of one reflection the routine was asked about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reply {
	/// The reflection's `ref`, `<week>:<ticket>:reading:<n>:<at>`.
	#[serde(rename = "ref")]
	pub of_ref: String,
	/// When the routine answered.
	pub at: String,
	#[serde(flatten)]
	pub outcome: ReplyOutcome,
}

/// `outcome` on the wire, with `reply` exactly when it is `replied`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
pub enum ReplyOutcome {
	/// The routine replied: what it said, by paragraph.
	Replied { reply: Vec<String> },
	/// The routine would not take the ask, so no reply will come.
	Refused,
}

/// What came of each reflection `subject` said on a reading of `week` and
/// asked about, in the order asked (RR40, paulgsc/some-ui#4156).
///
/// Each `reading` ask whose ref is of the week, joined to its answer in the
/// subject's copy of the mailbox by the answer's name, as [`ring`] reads
/// it: replied to, or refused, so the phone can say no reply will come. An ask
/// not answered yet, one whose outcome is neither (the routine writes none
/// for a `reading` ask) and an answer that does not read ([`read_answer`],
/// counted when it was kept) are not there. One range of the table's key, the subject's `rust-`
/// stamps, each `reading` ask of the week a key read of `mailbox_item`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn replies(conn: &mut SqliteConnection, subject: &str, week: &str) -> Result<Vec<Reply>, sqlx::Error> {
	// Every ref of the week, and no other: `:` sorts just before `;`.
	let (from, to) = (String::from(week) + ":", String::from(week) + ";");
	// Every `rust-` stamp, and no other: `-` sorts just before `.`.
	let rows = sqlx::query!(
		r#"SELECT ask.ref AS "of_ref!", answer.name AS "name!", answer.body AS "body!: Vec<u8>"
		   FROM drama_prompt AS ask
		   JOIN mailbox_item AS answer
		     ON answer.subject_id = ask.subject_id AND answer.folder = 'brief'
		       AND answer.name = 'rust-answer-' || substr(ask.stamp, 6) || '.json'
		   WHERE ask.subject_id = ?1 AND ask.stamp >= 'rust-' AND ask.stamp < 'rust.'
		     AND ask.ask = 'reading' AND ask.ref >= ?2 AND ask.ref < ?3
		   ORDER BY ask.stamp"#,
		subject,
		from,
		to
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(
		rows
			.into_iter()
			.filter_map(|row| {
				let answer = read_answer(&row.name, &row.body)?;
				let outcome = match answer.came {
					Came::Replied(reply) => ReplyOutcome::Replied { reply },
					Came::Refused => ReplyOutcome::Refused,
					Came::Other => return None,
				};
				Some(Reply {
					of_ref: row.of_ref,
					at: answer.at,
					outcome,
				})
			})
			.collect(),
	)
}

/// The most asks the ring marker holds (agreed with the ringer).
///
/// paulgsc/server#1584: a bound on the read and the file. The read takes
/// the 100 asks due latest from the end of the index and then drops the
/// answered ones, so it never reads more than 100 asks, answered or not; an
/// unanswered ask older than those 100 is let go, long after the ringer
/// stopped refiring it.
pub const RING_MAX: i64 = 100;

/// One ask in the ring marker: its stamp and when it is due.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Due {
	pub stamp: String,
	pub due: String,
}

/// The unanswered Rust Rounds asks among the [`RING_MAX`], of any subject,
/// due latest, past or future, returned soonest first, then by stamp, each stamp
/// and due once.
///
/// An ask is answered once its subject's copy of the mailbox holds the
/// routine's answer, `rust-answer-<digits>.json` in `brief`
/// (`some-ui.rust-answer/1`): a key read of `mailbox_item`, no table of its
/// own.
///
/// The one read across subjects (paulgsc/server#1584): it answers what the
/// ringer may read, a stamp and an instant, never a subject, a ref or a
/// text. It reads `drama_prompt_by_due` from its end, at most [`RING_MAX`]
/// entries.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn ring(conn: &mut SqliteConnection) -> Result<Vec<Due>, sqlx::Error> {
	let mut due = sqlx::query_as!(
		Due,
		r#"SELECT DISTINCT ask.stamp AS "stamp!", ask.due AS "due!" FROM (
		     SELECT subject_id, stamp, due FROM drama_prompt
		     WHERE due IS NOT NULL ORDER BY due DESC, stamp DESC LIMIT ?1
		   ) AS ask
		   WHERE NOT EXISTS (
		     SELECT 1 FROM mailbox_item AS answer
		     WHERE answer.subject_id = ask.subject_id AND answer.folder = 'brief'
		       AND answer.name = 'rust-answer-' || substr(ask.stamp, 6) || '.json'
		   )
		   ORDER BY ask.due DESC, ask.stamp DESC"#,
		RING_MAX
	)
	.fetch_all(&mut *conn)
	.await?;
	due.reverse();
	Ok(due)
}

/// Since when `subject`'s oldest unanswered Rust Rounds ask could have been
/// answered, or `None` when none waits.
///
/// That is the latest of when it was due, when the mailbox took it and, for one
/// about a take (`focus`, `reading`), when the mailbox took what home heard in
/// that take. One is answered as [`ring`] says. Left out, since no run can
/// answer it and so none could end its wait: one the mailbox has not taken, one
/// home has archived, and one about a take the owner deleted, home has not
/// heard, or whose words the mailbox has not taken (paulgsc/server#1713; a
/// file refused for good is #1712's).
///
/// `CROSS JOIN` keeps each ask's reads in this order: its take by
/// `voice_note_by_ref`, then that take's transcripts. Left to choose, with no
/// statistics kept, it reads every transcript for each ask.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn unanswered_since(conn: &mut SqliteConnection, subject: &str) -> Result<Option<String>, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT MIN(MAX(ask.due, ask.taken_at, CASE WHEN ask.ask = 'try' THEN ask.due ELSE ask.heard_at END)) AS "since?: String" FROM (
		     SELECT asked.subject_id, asked.stamp, asked.due, asked.ask,
		       (SELECT MIN(handed.handed_at) FROM mailbox_handed AS handed
		        WHERE handed.subject_id = asked.subject_id AND handed.folder = 'prompt' AND handed.name = asked.stamp || '.prompt.json'
		          AND handed.answer IN ('added', 'unchanged')) AS taken_at,
		       (SELECT MIN(handed.handed_at)
		        FROM voice_note AS take
		        CROSS JOIN mailbox_transcript AS heard ON heard.subject_id = take.subject_id AND heard.note_id = take.note_id
		        CROSS JOIN mailbox_handed AS handed
		          ON handed.subject_id = heard.subject_id AND handed.folder = 'transcript'
		         AND handed.name = 'transcript-' || heard.note_id || '-' || heard.n || '.json'
		         AND handed.answer IN ('added', 'unchanged')
		        WHERE take.of_kind = 'rust-round' AND take.of_ref = asked.ref AND take.subject_id = asked.subject_id) AS heard_at
		     FROM drama_prompt AS asked
		     WHERE asked.subject_id = ?1 AND asked.stamp >= 'rust-' AND asked.stamp < 'rust.' AND asked.due IS NOT NULL
		   ) AS ask
		   WHERE ask.taken_at IS NOT NULL AND (ask.ask = 'try' OR ask.heard_at IS NOT NULL)
		     AND NOT EXISTS (
		       SELECT 1 FROM mailbox_item AS answer
		       WHERE answer.subject_id = ask.subject_id AND answer.folder = 'brief'
		         AND answer.name = 'rust-answer-' || substr(ask.stamp, 6) || '.json'
		     )
		     AND NOT EXISTS (
		       SELECT 1 FROM mailbox_archive AS gone
		       WHERE gone.subject_id = ask.subject_id AND gone.folder = 'prompt' AND gone.name = ask.stamp || '.prompt.json'
		     )"#,
		subject
	)
	.fetch_one(&mut *conn)
	.await
}

#[cfg(test)]
mod tests {
	use super::{
		asks_naming_paste, carries, is_ask_ref, is_stamp, parse, paste_for, put_prompt, read_answer, replies, ring, Answer, AskKind, Asked, Came, Change, Due, PromptError, Reply,
		ReplyOutcome, MAX_TEXT_BYTES, RING_MAX,
	};
	use chrono::{DateTime, Utc};
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	/// The migration before this crate's. Undoing to it undoes this one.
	const PREVIOUS_MIGRATION: i64 = 20_261_101_000_100;
	const NOW: &str = "2026-11-01T09:00:00.000Z";

	fn now() -> DateTime<Utc> {
		NOW.parse().unwrap()
	}
	const A: &str = "subject-a";
	const B: &str = "subject-b";
	const STAMP: &str = "drama-20261031T071503120Z";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	fn asked(stamp: &str, text: &str) -> Value {
		json!({ "stamp": stamp, "text": text })
	}

	async fn put(pool: &SqlitePool, subject: &str, value: &Value) -> Result<Change, PromptError> {
		let stamp = value["stamp"].as_str().unwrap();
		put_prompt(&mut pool.acquire().await.unwrap(), subject, stamp, value.to_string().as_bytes(), now())
			.await
			.map(|(change, _)| change)
	}

	async fn rows(pool: &SqlitePool) -> i64 {
		sqlx::query_scalar("SELECT COUNT(*) FROM drama_prompt").fetch_one(pool).await.unwrap()
	}

	fn fields(stamp: &str, value: &Value) -> Vec<&'static str> {
		let mut fields: Vec<&'static str> = parse(stamp, value.to_string().as_bytes(), now()).unwrap_err().iter().map(|(field, _)| *field).collect();
		fields.sort_unstable();
		fields
	}

	const RUST: &str = "rust-20261101T085900000Z";
	const PASTE: &str = "2026-w44:PASTE:2026-11-01T08:58:00.000Z";
	const FOCUS: &str = "2026-w44:FOCUS:2026-11-01T08:58:00.000Z";
	const READING: &str = "2026-w44:RR-101:reading:2:2026-11-01T08:58:00.000Z";

	fn ask(stamp: &str, kind: &str, due: &str, of_ref: &str) -> Value {
		json!({ "stamp": stamp, "ask": kind, "due": due, "ref": of_ref })
	}

	/// The migration that adds the ask's columns: undoing to it undoes them.
	const BEFORE_ASKS: i64 = 20_261_213_000_100;

	/// paulgsc/server#1584: an ask is kept once, as the phone sent it, and
	/// never replaced; the same bytes again change nothing.
	#[tokio::test]
	async fn a_rust_ask_is_stored_once_and_never_replaced() {
		let pool = pool().await;
		let sent = ask(RUST, "try", "2026-11-01T10:00:00.000Z", PASTE);
		let (change, held) = put_prompt(&mut pool.acquire().await.unwrap(), A, RUST, sent.to_string().as_bytes(), now()).await.unwrap();
		assert_eq!(change, Change::Added);
		assert_eq!(serde_json::to_value(&held).unwrap(), sent, "answered in the phone's shape");
		assert_eq!(put(&pool, A, &sent).await.unwrap(), Change::Unchanged);
		for other in [
			ask(RUST, "try", "2026-11-01T10:00:01.000Z", PASTE),
			ask(RUST, "focus", "2026-11-01T10:00:00.000Z", FOCUS),
			ask(RUST, "try", "2026-11-01T10:00:00.000Z", "2026-w44:PASTE:2026-11-01T08:58:00.001Z"),
		] {
			assert!(matches!(put(&pool, A, &other).await, Err(PromptError::Rewritten)), "{other}");
		}
		let row: (String, Option<String>, Option<String>, Option<String>) = sqlx::query_as("SELECT text, ask, due, ref FROM drama_prompt WHERE stamp = ?1")
			.bind(RUST)
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(
			row,
			(String::new(), Some("try".into()), Some("2026-11-01T10:00:00.000Z".into()), Some(PASTE.into())),
			"a rust- row: all three and an empty text"
		);
		put(&pool, A, &asked(STAMP, "Write the next scene.")).await.unwrap();
		let drama: (Option<String>, Option<String>, Option<String>) = sqlx::query_as("SELECT ask, due, ref FROM drama_prompt WHERE stamp = ?1")
			.bind(STAMP)
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(drama, (None, None, None), "a drama- row: none of the three");
	}

	/// Call C2571: the rule is the type's. A row that breaks it reads as
	/// none, and its stamp is held all the same.
	#[tokio::test]
	async fn the_type_holds_the_drama_and_rust_rule() {
		let row = |stamp: &str, text: &str, ask: Option<&str>, due: Option<&str>, of_ref: Option<&str>| {
			Asked::from_row(stamp.into(), text.into(), ask.map(Into::into), due.map(Into::into), of_ref.map(Into::into))
		};
		let due = Some("2026-11-01T10:00:00.000Z");
		assert!(matches!(row(STAMP, "t", None, None, None), Some(Asked::Drama(_))));
		assert!(matches!(row(RUST, "", Some("focus"), due, Some(FOCUS)), Some(Asked::Rust(_))));
		for (stamp, text, kind, due, of_ref) in [
			(STAMP, "", None, None, None),
			(STAMP, "t", Some("try"), due, Some(PASTE)),
			(STAMP, "t", None, due, None),
			(RUST, "t", Some("try"), due, Some(PASTE)),
			(RUST, "", Some("try"), None, Some(PASTE)),
			(RUST, "", Some("later"), due, Some(PASTE)),
			(RUST, "", None, None, None),
			("other-20261101T085900000Z", "", Some("try"), due, Some(PASTE)),
		] {
			assert_eq!(row(stamp, text, kind, due, of_ref), None, "{stamp} {text:?} {kind:?} {due:?} {of_ref:?}");
		}
		let pool = pool().await;
		sqlx::query("INSERT INTO drama_prompt (subject_id, stamp, text, ask, due, ref, written_at) VALUES (?1, ?2, 't', 'try', '2026-11-01T10:00:00.000Z', ?3, 'now')")
			.bind(A)
			.bind(RUST)
			.bind(PASTE)
			.execute(&pool)
			.await
			.unwrap();
		assert!(
			matches!(put(&pool, A, &ask(RUST, "try", "2026-11-01T10:00:00.000Z", PASTE)).await, Err(PromptError::Rewritten)),
			"a held row its type cannot read is never replaced"
		);
	}

	#[test]
	fn an_asks_refusals_name_each_field() {
		let due = "2026-11-01T10:00:00.000Z";
		assert!(parse(RUST, ask(RUST, "focus", due, FOCUS).to_string().as_bytes(), now()).is_ok());
		assert_eq!(fields(RUST, &ask(RUST, "later", due, PASTE)), ["ask"]);
		assert_eq!(fields(RUST, &ask(RUST, "try", due, FOCUS)), ["ref"], "a try names a paste");
		assert_eq!(fields(RUST, &ask(RUST, "focus", due, PASTE)), ["ref"], "a focus names a focus take");
		for bad in [
			"2026-w44:PASTE:2026-11-01T08:58:00Z",
			"2026-w44:PASTE:2026-11-01T23:59:60.000Z",
			"2026-w44:PASTE:2026-11-01T09:58:00.000+01:00",
			"2026-w54:PASTE:2026-11-01T08:58:00.000Z",
			"2026-w44:PASTE",
			"2026-w44:paste:2026-11-01T08:58:00.000Z",
			"2026-w44:QM-311",
		] {
			assert_eq!(fields(RUST, &ask(RUST, "try", due, bad)), ["ref"], "{bad}");
		}
		for bad in [
			"2026-11-01T23:59:60.000Z",
			"2026-11-01T10:00:00Z",
			"2026-11-01T11:00:00.000+01:00",
			"tomorrow",
			"2026-11-01T08:58:59.999Z",
			"2026-11-29T08:59:00.001Z",
		] {
			assert_eq!(fields(RUST, &ask(RUST, "try", bad, PASTE)), ["due"], "{bad}");
		}
		assert!(
			parse(RUST, ask(RUST, "try", "2026-11-29T08:59:00.000Z", PASTE).to_string().as_bytes(), now()).is_ok(),
			"28 days to the millisecond"
		);
		assert!(
			parse(RUST, ask(RUST, "try", "2026-11-01T08:59:00.000Z", PASTE).to_string().as_bytes(), now()).is_ok(),
			"due now"
		);
		assert_eq!(fields("rust-20261101T085900001Z", &ask(RUST, "try", due, PASTE)), ["stamp"], "the stamp the path names");
		assert_eq!(fields("rust-x", &ask("rust-x", "try", due, PASTE)), ["stamp"]);
		let ahead = "rust-20261101T090500001Z";
		assert_eq!(fields(ahead, &ask(ahead, "try", "2026-11-01T10:00:00.000Z", PASTE)), ["stamp"], "over 5 minutes ahead");
		let edge = "rust-20261101T090500000Z";
		assert!(
			parse(edge, ask(edge, "try", "2026-11-01T10:00:00.000Z", PASTE).to_string().as_bytes(), now()).is_ok(),
			"5 minutes ahead"
		);
		assert_eq!(
			fields(RUST, &json!({ "stamp": RUST, "ask": "try", "due": due, "ref": PASTE, "text": "x" })),
			["body"],
			"a key the shape lacks"
		);
		assert_eq!(fields(RUST, &asked(RUST, "x")), ["body"], "a rust- stamp takes an ask, not a text");
		assert_eq!(fields(STAMP, &ask(STAMP, "try", due, PASTE)), ["body"], "a drama- stamp takes a text, not an ask");
		assert_eq!(fields("rust-x", &asked("rust-x", "x")), ["body"]);
		assert!(is_ask_ref(AskKind::Try, PASTE) && is_ask_ref(AskKind::Focus, FOCUS));
	}

	/// RR40 (paulgsc/some-ui#4156): a `reading` ask names a reflection, in
	/// full, and nothing else does.
	#[test]
	fn a_reading_ask_names_a_reflection() {
		let due = "2026-11-02T14:00:00.000Z";
		assert!(parse(RUST, ask(RUST, "reading", due, READING).to_string().as_bytes(), now()).is_ok());
		for bad in [
			PASTE,
			FOCUS,
			"2026-w44:RR-101:reading:2",
			"2026-w44:RR-101:reading:0:2026-11-01T08:58:00.000Z",
			"2026-w44:RR-101:reading:2:2026-11-01T08:58:00Z",
			"2026-w44:RR-101:reading:2:2026-11-01T08:58:60.000Z",
			"2026-w54:RR-101:reading:2:2026-11-01T08:58:00.000Z",
			"2026-w44:RR-101:2",
			"2026-w44:RR-101:read:friction",
		] {
			assert_eq!(fields(RUST, &ask(RUST, "reading", due, bad)), ["ref"], "{bad}");
		}
		for kind in ["try", "focus"] {
			assert_eq!(fields(RUST, &ask(RUST, kind, due, READING)), ["ref"], "{kind} names no reflection");
		}
	}

	/// The answer to [`RUST`], with `outcome` and `reply`.
	fn answer(outcome: &str, reply: &Value) -> Value {
		let mut answer = json!({ "schema": "some-ui.rust-answer/1", "prompt": RUST, "at": "2026-11-02T14:05:00.000Z", "outcome": outcome });
		if !reply.is_null() {
			answer["reply"] = reply.clone();
		}
		answer
	}

	/// An answer reads as its name says, with a reply exactly when its
	/// outcome is `replied`.
	#[test]
	fn an_answer_reads_as_its_name_says() {
		const NAME: &str = "rust-answer-20261101T085900000Z.json";
		let read = |name: &str, body: &Value| read_answer(name, body.to_string().as_bytes());
		let at = String::from("2026-11-02T14:05:00.000Z");
		let said = json!(["You had it right.", "Drop runs in reverse order."]);
		assert_eq!(
			read(NAME, &answer("replied", &said)),
			Some(Answer {
				at: at.clone(),
				came: Came::Replied(vec!["You had it right.".into(), "Drop runs in reverse order.".into()])
			})
		);
		for (outcome, came) in [("folded", Came::Other), ("listed", Came::Other), ("refused", Came::Refused), ("a-later-one", Came::Other)] {
			assert_eq!(read(NAME, &answer(outcome, &Value::Null)), Some(Answer { at: at.clone(), came }), "{outcome}");
			assert_eq!(read(NAME, &answer(outcome, &said)), None, "{outcome} carries no reply");
		}
		for reply in [Value::Null, json!([]), json!(["Right.", " "]), json!("Right."), json!([1])] {
			assert_eq!(read(NAME, &answer("replied", &reply)), None, "{reply}");
		}
		let good = answer("replied", &said);
		assert_eq!(read("rust-answer-20261101T085900001Z.json", &good), None, "another ask's name");
		for (key, value) in [("schema", json!("some-ui.rust-ask/1")), ("prompt", json!(STAMP)), ("at", json!("later"))] {
			let mut bad = good.clone();
			bad[key] = value;
			assert_eq!(read(NAME, &bad), None, "{key}");
		}
	}

	/// RR40: a week's replies are what the subject's `reading` asks of it
	/// were answered, in the order asked, a refused one named as such; none
	/// of an ask unanswered or whose answer doesn't read, of another kind,
	/// week or subject, and no drama prompt.
	#[tokio::test]
	async fn a_weeks_replies_are_its_reading_asks_answered() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		let said = |ticket: &str, week: &str| String::from(week) + ":" + ticket + ":reading:1:2026-11-01T08:58:00.000Z";
		let replied = |stamp: &str, words: &str| {
			let mut file = answer("replied", &json!([words]));
			file["prompt"] = json!(stamp);
			file
		};
		put_prompt(&mut conn, A, STAMP, asked(STAMP, "Write the next scene.").to_string().as_bytes(), now())
			.await
			.unwrap();
		let mut seq = 0;
		for (subject, second, kind, of_ref, outcome) in [
			(A, "02", "reading", said("RR-102", "2026-w44"), Some("second")),
			(A, "01", "reading", said("RR-101", "2026-w44"), Some("first")),
			(A, "03", "reading", said("RR-103", "2026-w44"), None),
			(A, "04", "reading", said("RR-104", "2026-w44"), Some("refused")),
			(A, "05", "reading", said("RR-105", "2026-w44"), Some("")),
			(A, "06", "focus", FOCUS.to_owned(), Some("a focus")),
			(A, "08", "try", PASTE.to_owned(), Some("a try")),
			(A, "07", "reading", said("RR-101", "2026-w45"), Some("next week")),
			(B, "01", "reading", said("RR-101", "2026-w44"), Some("theirs")),
		] {
			let digits = String::from("20261101T0859") + second + "000Z";
			let stamp = String::from("rust-") + &digits;
			let sent = ask(&stamp, kind, "2026-11-02T14:00:00.000Z", &of_ref);
			put_prompt(&mut conn, subject, &stamp, sent.to_string().as_bytes(), now()).await.unwrap();
			let Some(outcome) = outcome else { continue };
			let mut file = replied(&stamp, outcome);
			if outcome == "refused" {
				file["outcome"] = json!("refused");
				file.as_object_mut().unwrap().remove("reply");
			}
			seq += 1;
			sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'brief', ?2, ?3, 's', 0, ?4, 'now')")
				.bind(subject)
				.bind(String::from("rust-answer-") + &digits + ".json")
				.bind(seq)
				.bind(file.to_string().into_bytes())
				.execute(&mut *conn)
				.await
				.unwrap();
		}
		let reply = |ticket: &str, words: &str| Reply {
			of_ref: said(ticket, "2026-w44"),
			at: "2026-11-02T14:05:00.000Z".into(),
			outcome: ReplyOutcome::Replied { reply: vec![words.into()] },
		};
		let refused = Reply {
			outcome: ReplyOutcome::Refused,
			..reply("RR-104", "")
		};
		assert_eq!(
			serde_json::to_value(&refused).unwrap(),
			json!({ "ref": said("RR-104", "2026-w44"), "at": "2026-11-02T14:05:00.000Z", "outcome": "refused" }),
			"a refused one carries no reply"
		);
		assert_eq!(
			replies(&mut conn, A, "2026-w44").await.unwrap(),
			[reply("RR-101", "first"), reply("RR-102", "second"), refused]
		);
		assert_eq!(replies(&mut conn, B, "2026-w44").await.unwrap(), [reply("RR-101", "theirs")]);
		assert!(replies(&mut conn, B, "2026-w45").await.unwrap().is_empty());
	}

	/// `ring`'s query, word for word: `query_as!` takes only a literal, so
	/// the plan test reads this copy, and `the_ring_reads_every_subjects_latest_asks`
	/// fails when the two differ.
	const RING_QUERY: &str = r#"SELECT DISTINCT ask.stamp AS "stamp!", ask.due AS "due!" FROM (
		     SELECT subject_id, stamp, due FROM drama_prompt
		     WHERE due IS NOT NULL ORDER BY due DESC, stamp DESC LIMIT ?1
		   ) AS ask
		   WHERE NOT EXISTS (
		     SELECT 1 FROM mailbox_item AS answer
		     WHERE answer.subject_id = ask.subject_id AND answer.folder = 'brief'
		       AND answer.name = 'rust-answer-' || substr(ask.stamp, 6) || '.json'
		   )
		   ORDER BY ask.due DESC, ask.stamp DESC"#;

	/// The ringer's read: every subject's asks, soonest first, each stamp
	/// and due once, no drama prompt; past the cap, the latest due.
	#[tokio::test]
	async fn the_ring_reads_every_subjects_latest_asks() {
		let pool = pool().await;
		let later = "rust-20261101T085000000Z";
		put(&pool, A, &asked(STAMP, "Write the next scene.")).await.unwrap();
		put(&pool, A, &ask(RUST, "try", "2026-11-02T10:00:00.000Z", PASTE)).await.unwrap();
		put(&pool, A, &ask(later, "focus", "2026-11-01T10:00:00.000Z", FOCUS)).await.unwrap();
		put(&pool, B, &ask(RUST, "try", "2026-11-02T10:00:00.000Z", PASTE)).await.unwrap();
		let at = |stamp: &str, due: &str| Due {
			stamp: stamp.into(),
			due: due.into(),
		};
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(
			ring(&mut conn).await.unwrap(),
			[at(later, "2026-11-01T10:00:00.000Z"), at(RUST, "2026-11-02T10:00:00.000Z")]
		);
		for n in 0..RING_MAX {
			let two = |n: i64| if n < 10 { String::from("0") + &n.to_string() } else { n.to_string() };
			let (hour, minute) = (two(n / 60), two(n % 60));
			sqlx::query("INSERT INTO drama_prompt (subject_id, stamp, text, ask, due, ref, written_at) VALUES (?1, ?2, '', 'try', ?3, ?4, 'now')")
				.bind(A)
				.bind(String::from("rust-20261103T") + &hour + &minute + "00000Z")
				.bind(String::from("2026-11-03T") + &hour + ":" + &minute + ":00.000Z")
				.bind(PASTE)
				.execute(&mut *conn)
				.await
				.unwrap();
		}
		let held = ring(&mut conn).await.unwrap();
		assert_eq!(held.len(), 100, "at most RING_MAX");
		assert_eq!(held[0], at("rust-20261103T000000000Z", "2026-11-03T00:00:00.000Z"), "the latest due kept");
		assert!(!held.iter().any(|kept| kept.stamp == RUST || kept.stamp == later), "the earliest let go");
		assert_eq!(held[99].due, "2026-11-03T01:39:00.000Z", "soonest first, the latest last");
		let delimited = String::from("r#\"") + RING_QUERY + "\"#";
		assert_eq!(
			include_str!("lib.rs").matches(&delimited).count(),
			2,
			"ring()'s query and this copy are the same words, end to end"
		);
		// Safe: a constant.
		let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(String::from("EXPLAIN QUERY PLAN ") + RING_QUERY))
			.bind(RING_MAX)
			.fetch_all(&mut *conn)
			.await
			.unwrap();
		assert!(
			plan.iter().any(|(_, _, _, detail)| detail.contains("drama_prompt_by_due")),
			"the read uses the index: {plan:?}"
		);
	}

	/// An ask is answered once its subject's copy of the mailbox holds the
	/// routine's answer in `brief`; until then it rings.
	#[tokio::test]
	async fn an_answered_ask_leaves_the_ring() {
		let pool = pool().await;
		put(&pool, A, &ask(RUST, "try", "2026-11-01T10:00:00.000Z", PASTE)).await.unwrap();
		put(&pool, B, &ask(RUST, "try", "2026-11-01T10:00:00.001Z", PASTE)).await.unwrap();
		let hold = |subject: &str, folder: &str, name: &str, seq: i64| {
			sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, ?2, ?3, ?4, 's', 0, x'7b7d', 'now')")
				.bind(subject.to_owned())
				.bind(folder.to_owned())
				.bind(name.to_owned())
				.bind(seq)
		};
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(ring(&mut conn).await.unwrap().len(), 2, "both ring, A's and B's, each due its own time");
		hold(A, "brief", "rust-answer-20261101T085900000Z.json", 1).execute(&mut *conn).await.unwrap();
		let ringing = ring(&mut conn).await.unwrap();
		assert_eq!(ringing.len(), 1, "A's answered, B's under the same stamp not");
		assert_eq!(ringing[0].due, "2026-11-01T10:00:00.001Z", "the one left is B's");
		hold(B, "drama", "rust-answer-20261101T085900000Z.json", 1).execute(&mut *conn).await.unwrap();
		hold(B, "brief", "rust-answer-20261101T085900001Z.json", 2).execute(&mut *conn).await.unwrap();
		assert_eq!(ring(&mut conn).await.unwrap().len(), 1, "only its own name, in brief");
		hold(B, "brief", "rust-answer-20261101T085900000Z.json", 3).execute(&mut *conn).await.unwrap();
		assert!(ring(&mut conn).await.unwrap().is_empty());
	}

	/// A `try` ask's paste, found whichever arrives second, by the instant
	/// it was made, whatever offset it was stored with.
	#[tokio::test]
	async fn a_try_asks_paste_is_found_by_its_instant() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		sqlx::query("INSERT INTO rust_week_paste (subject_id, week_id, at, text, note_id, received_at) VALUES (?1, '2026-w44', '2026-11-01T09:58:00.000+01:00', 'error[E0382]', NULL, 'now')")
			.bind(A)
			.execute(&mut *conn)
			.await
			.unwrap();
		let sent = ask(RUST, "try", "2026-11-01T10:00:00.000Z", PASTE);
		let (_, held) = put_prompt(&mut conn, A, RUST, sent.to_string().as_bytes(), now()).await.unwrap();
		let Asked::Rust(held) = held else { panic!("an ask") };
		assert_eq!(paste_for(&mut conn, A, &held).await.unwrap().as_deref(), Some("error[E0382]"));
		assert_eq!(paste_for(&mut conn, B, &held).await.unwrap(), None, "only the subject's own");
		sqlx::query(
			"INSERT INTO rust_week_paste (subject_id, week_id, at, text, note_id, received_at) VALUES (?1, '2026-w44', '2026-11-01T08:58:00.000400Z', 'error[E0499]', NULL, 'now')",
		)
		.bind(B)
		.execute(&mut *conn)
		.await
		.unwrap();
		assert_eq!(
			paste_for(&mut conn, B, &held).await.unwrap().as_deref(),
			Some("error[E0499]"),
			"to the millisecond, as the ref names it"
		);
		assert_eq!(
			asks_naming_paste(&mut conn, A, "2026-w44", "2026-11-01T08:58:00.000400Z").await.unwrap().len(),
			1,
			"both ways"
		);
		let named = asks_naming_paste(&mut conn, A, "2026-w44", "2026-11-01T09:58:00.000+01:00").await.unwrap();
		assert_eq!(named, std::slice::from_ref(&held));
		assert!(asks_naming_paste(&mut conn, A, "2026-w45", "2026-11-01T08:58:00.000Z").await.unwrap().is_empty());
		assert!(asks_naming_paste(&mut conn, B, "2026-w44", "2026-11-01T08:58:00.000Z").await.unwrap().is_empty());
		let focus = "rust-20261101T085800000Z";
		// A focus row naming the paste's ref, which `parse` would refuse:
		// only the `ask = 'try'` filter keeps it out.
		sqlx::query("INSERT INTO drama_prompt (subject_id, stamp, text, ask, due, ref, written_at) VALUES (?1, ?2, '', 'focus', '2026-11-01T10:00:00.000Z', ?3, 'now')")
			.bind(A)
			.bind(focus)
			.bind(PASTE)
			.execute(&mut *conn)
			.await
			.unwrap();
		assert_eq!(
			asks_naming_paste(&mut conn, A, "2026-w44", "2026-11-01T08:58:00.000Z").await.unwrap(),
			[held],
			"a focus ask names no paste"
		);
	}

	/// Down refuses while the table holds an ask, and drops the columns once
	/// it holds none.
	#[tokio::test]
	async fn the_ask_migration_round_trips_and_refuses_to_drop_an_ask() {
		let pool = pool().await;
		put(&pool, A, &asked(STAMP, "Write the next scene.")).await.unwrap();
		MIGRATOR.undo(&pool, BEFORE_ASKS).await.unwrap();
		let columns = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM pragma_table_info('drama_prompt')");
		assert_eq!(columns().fetch_one(&pool).await.unwrap(), 4, "down drops the three columns, the prompt kept");
		assert_eq!(rows(&pool).await, 1);
		MIGRATOR.run(&pool).await.unwrap();
		put(&pool, A, &ask(RUST, "try", "2026-11-01T10:00:00.000Z", PASTE)).await.unwrap();
		assert!(MIGRATOR.undo(&pool, BEFORE_ASKS).await.is_err(), "down refuses a table holding an ask");
		assert_eq!(columns().fetch_one(&pool).await.unwrap(), 7, "and leaves it as it was");
	}

	/// Down refuses while the table holds a row, and drops it once empty.
	#[tokio::test]
	async fn the_migration_round_trips_and_refuses_to_drop_a_record() {
		let pool = pool().await;
		let tables = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'drama_prompt'");
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 1);
		MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap();
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 0, "down drops an empty table");
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 1, "up recreates it");
		put(&pool, A, &asked(STAMP, "Write the next scene.")).await.unwrap();
		assert!(MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.is_err(), "down refuses a table holding a prompt");
		assert_eq!(rows(&pool).await, 1, "and leaves it as it was");
	}

	/// The columns the migration describes and no others: a new one is a
	/// decision about what home learns from a prompt.
	#[tokio::test]
	async fn the_table_holds_exactly_its_described_columns() {
		let pool = pool().await;
		let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('drama_prompt') ORDER BY cid")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(columns, ["subject_id", "stamp", "text", "written_at", "ask", "due", "ref"]);
	}

	#[tokio::test]
	async fn a_prompt_is_stored_once_and_never_replaced() {
		let pool = pool().await;
		let first = asked(STAMP, "Write the next scene: the fiancée meets his mother.");
		assert_eq!(put(&pool, A, &first).await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &first).await.unwrap(), Change::Unchanged, "the same prompt writes nothing");
		assert!(
			matches!(put(&pool, A, &asked(STAMP, "Something else.")).await, Err(PromptError::Rewritten)),
			"a different prompt under a held stamp"
		);
		assert_eq!(rows(&pool).await, 1);
		assert_eq!(put(&pool, B, &asked(STAMP, "Something else.")).await.unwrap(), Change::Added, "B's stamps are B's");

		let update = sqlx::query("UPDATE drama_prompt SET text = 'x'").execute(&pool).await;
		assert!(update.unwrap_err().to_string().contains("append-only"), "no row is ever updated");
	}

	#[tokio::test]
	async fn the_answer_is_the_prompt_as_the_phone_wrote_it() {
		let pool = pool().await;
		let sent = asked(
			STAMP,
			"> **For an agent:** follow the prompt below.\n\n<!-- notes: {\"drama-20261031T071503120Z.voice-1.webm\":\"n1\"} -->\n  두 번째 장면  ",
		);
		let (_, held) = put_prompt(&mut pool.acquire().await.unwrap(), A, STAMP, sent.to_string().as_bytes(), now()).await.unwrap();
		assert_eq!(serde_json::to_value(&held).unwrap(), sent, "byte for byte, spaces and all");
	}

	#[test]
	fn a_stamp_is_a_real_moment() {
		assert!(is_stamp(STAMP));
		for bad in [
			"drama-20261331T071503120Z",
			"drama-20261031T251503120Z",
			"drama-20261031T07150312Z",
			"drama-20261031071503120Z",
			"20261031T071503120Z",
			"drama-20261031T071503120",
			"drama-2026103xT071503120Z",
			"drama-20260230T000000000Z",
			"drama-20261231T235960000Z",
			"rust-20261231T235960000Z",
		] {
			assert!(!is_stamp(bad), "{bad}");
		}
	}

	#[test]
	fn refusals_name_each_field() {
		assert_eq!(fields(STAMP, &asked(STAMP, " ")), ["text"]);
		assert_eq!(fields("drama-20261031T071503121Z", &asked(STAMP, "x")), ["stamp"], "the stamp the path names");
		assert_eq!(fields("drama-x", &asked("drama-x", "x")), ["stamp"]);
		assert_eq!(fields(STAMP, &json!({ "stamp": STAMP, "text": "x", "notes": ["n1"] })), ["body"], "a key the shape lacks");
		assert_eq!(fields(STAMP, &json!({ "stamp": STAMP })), ["body"]);
		assert_eq!(fields(STAMP, &asked(STAMP, &"가".repeat(MAX_TEXT_BYTES / 3 + 1))), ["text"], "the ceiling counts bytes");
		assert!(parse(STAMP, asked(STAMP, &"가".repeat(MAX_TEXT_BYTES / 3)).to_string().as_bytes(), now()).is_ok());
		let twice = br#"{"stamp":"drama-20261031T071503120Z","stamp":"drama-20261031T071503120Z","text":"x"}"#;
		assert!(parse(STAMP, twice, now()).is_err(), "a key written twice");
	}

	/// The mailbox's own tests, so home keeps no prompt the routine could
	/// never be handed.
	#[test]
	fn a_prompt_carrying_audio_or_a_drive_link_is_refused() {
		for text in [
			"here data:audio/webm;base64,GkXfo59ChoEB".to_owned(),
			"GkXfo59C".repeat(40),
			["GkXfo59C".repeat(20), "GkXfo59C".repeat(20)].join("\n"),
			"see https://drive.google.com/file/d/1AbC/view".to_owned(),
			"or https://docs.google.com/open?id=1AbC".to_owned(),
		] {
			assert!(carries(&text).is_some(), "{text}");
			assert_eq!(fields(STAMP, &asked(STAMP, &text)), ["text"]);
		}
		for text in [
			"Scene, spoken: drama-20261031T071503120Z.voice-1.webm, drama-20261031T071503120Z.voice-2.m4a",
			"metadata: none, data:text here",
			"| --- | --- |\n| 기쁨 | joy |",
		] {
			assert_eq!(carries(text), None, "{text}");
		}
		assert_eq!(carries(&["a".repeat(255), "b".repeat(255)].join(" ")), None, "a space ends a run");
	}

	#[tokio::test]
	async fn a_refused_prompt_writes_nothing() {
		let pool = pool().await;
		assert!(matches!(put(&pool, A, &asked(STAMP, "")).await, Err(PromptError::Invalid(_))));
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
			put(&pool, subject, &asked(STAMP, "Write the next scene.")).await.unwrap();
		}
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		let left: Vec<String> = sqlx::query_scalar("SELECT subject_id FROM drama_prompt").fetch_all(&pool).await.unwrap();
		assert_eq!(left, [B], "A's prompts went with A's account, B's stayed");
	}
}
