//! What the phone notes around a study session (paulgsc/some-ui#4281), kept
//! on home, which until now the phone alone held and trimmed.
//!
//! `20261223000200_create_session_note.up.sql` records the design; in short:
//!
//! - **Append-only.** [`put`] adds a revision, or nothing when its bytes
//!   equal the standing ones. No row is ever updated (a trigger aborts an
//!   `UPDATE`), nothing here deletes, and there is no removal: the one delete
//!   is account deletion's, by its sweep of `SUBJECT_SCOPED_TABLES` and by the
//!   migration's trigger on `account`.
//! - **Bounded** (paulgsc/server#1668). A body is at most [`BODY_CEILING`]
//!   bytes and a note at most [`MAX_REVISIONS`] revisions. Past that a write is
//!   refused and what stands stays, so the phone keeps what home did not take.
//! - **Read only as far as whose session it is.** Home checks that a body is
//!   a JSON object, that its `sessionId` is the key's session, and that a
//!   `sessionCreatedAt` it carries is a time. What a stop or an answer *is*
//!   stays the phone's to check, and a body is stored byte for byte.
//! - **A closed list of kinds** ([`Kind`]).
//! - **Per subject, and only per subject.** Every query filters on it.
//! - **To home only.** Nothing here is filed with the Jobs mailbox or read by
//!   a routine (docs/identity.md, invariant 43). The one caller is
//!   `file_host`'s `handlers::session_notes`.

use chrono::DateTime;
use curriculum_repo::{content_hash, is_plain_key};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sqlx::SqliteConnection;

/// The most bytes one note's body may hold. Each is a few hundred today.
pub const BODY_CEILING: usize = 64 * 1024;

/// The most revisions one note may have. The phone sends a note once it has
/// settled and again when it changes, so one or two is usual.
pub const MAX_REVISIONS: i64 = 200;

/// The most notes one read answers. [`after`]'s `LIMIT` is one more, which
/// says whether there is another page.
pub const PAGE: usize = 200;

/// What JSON counts as whitespace between tokens (RFC 8259, section 2).
const JSON_WHITESPACE: [char; 4] = [' ', '\t', '\n', '\r'];

/// What a note is of. Closed: another kind is a reviewed diff here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
	/// One stop of a session: when, how, the reason picked, and how it ended.
	Stop,
	/// How a finished session was opened, glanced at and picked up again.
	Paths,
	/// The owner's answers at a session's end, each one of a fixed few.
	Answers,
}

impl Kind {
	pub const ALL: [Self; 3] = [Self::Stop, Self::Paths, Self::Answers];

	/// The wire and stored name, and the `:kind` path segment.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Stop => "stop",
			Self::Paths => "paths",
			Self::Answers => "answers",
		}
	}

	/// The kind `name` names, if any.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|kind| kind.as_str() == name)
	}

	/// The session `key` names as a note of this kind, or `None` for a key
	/// this kind does not have.
	fn session_of(self, key: &str) -> Option<&str> {
		let session = match self {
			Self::Stop => {
				let (session, at) = key.rsplit_once('.')?;
				let is_a_time = (1..=16).contains(&at.len()) && at.bytes().all(|b| b.is_ascii_digit());
				is_a_time.then_some(session)?
			}
			Self::Paths | Self::Answers => key,
		};
		is_plain_key(key).then_some(session).filter(|session| !session.is_empty())
	}
}

/// Why a kind was refused, as a write reports it.
pub const KIND_PROBLEM: &str = "is stop, paths or answers";

/// Why a key was refused, as a write reports it.
pub const KEY_PROBLEM: &str = "must be the session's id, and for a stop `.` and when it stopped in Unix milliseconds";

/// `(field, why)`: one reason a write was refused.
pub type Problem = (&'static str, &'static str);

/// One revision of a note.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
	pub key: String,
	pub revision: i64,
	/// The bytes the phone sent, verbatim.
	pub body: Box<RawValue>,
	/// ISO-8601 UTC, when this revision was written.
	pub written_at: String,
}

/// What a write did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
	/// The first revision: the record did not hold it.
	Added,
	/// A new revision over a different standing one, which is kept.
	Replaced,
	/// The standing revision already says it: nothing written.
	Unchanged,
}

impl Change {
	/// The wire name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Added => "added",
			Self::Replaced => "replaced",
			Self::Unchanged => "unchanged",
		}
	}
}

/// Why a write or read answered nothing.
#[derive(Debug)]
pub enum SessionNoteError {
	/// The kind, key or body is not one the record takes; each problem, by
	/// field.
	Invalid(Vec<Problem>),
	/// The note has [`MAX_REVISIONS`] already.
	Full,
	/// A stored body this crate wrote does not read back as JSON.
	Unreadable(serde_json::Error),
	Storage(sqlx::Error),
}

impl std::fmt::Display for SessionNoteError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Invalid(problems) => {
				f.write_str("not a session note:")?;
				for (field, why) in problems {
					write!(f, " {field} {why};")?;
				}
				Ok(())
			}
			Self::Full => write!(f, "the note has {MAX_REVISIONS} revisions already"),
			// Its place in the text, never the text.
			Self::Unreadable(err) => write!(f, "a stored session note does not read back, at line {} column {}", err.line(), err.column()),
			Self::Storage(err) => write!(f, "database error: {err}"),
		}
	}
}

impl std::error::Error for SessionNoteError {}

impl From<sqlx::Error> for SessionNoteError {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err)
	}
}

/// All home reads of a body: whose session it is.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Named {
	session_id: String,
	#[serde(default)]
	session_created_at: Option<String>,
}

/// The note `body` holds, as text without the whitespace around it, and what
/// home reads of it; or why it is none.
fn note_in(body: &[u8]) -> Result<(&str, Named), &'static str> {
	if body.len() > BODY_CEILING {
		return Err("is over the 65536-byte ceiling");
	}
	let Ok(text) = std::str::from_utf8(body) else {
		return Err("is not UTF-8");
	};
	let text = text.trim_matches(JSON_WHITESPACE);
	// serde reads a struct from an array too, field by field.
	if !text.starts_with('{') {
		return Err("must be a JSON object");
	}
	let Ok(named) = serde_json::from_str::<Named>(text) else {
		return Err("must be a JSON object with a text `sessionId` and, if any, a text `sessionCreatedAt`");
	};
	if named.session_created_at.as_deref().is_some_and(|at| DateTime::parse_from_rfc3339(at).is_err()) {
		return Err("has a `sessionCreatedAt` that is not an ISO time");
	}
	Ok((text, named))
}

/// Checks a write whole and gives its kind and the text to keep. Every
/// problem is reported, by field, so the phone can say what home refused.
fn read<'a>(kind: &str, key: &str, body: &'a [u8]) -> Result<(Kind, &'a str), Vec<Problem>> {
	let named = Kind::named(kind);
	let session = named.and_then(|kind| kind.session_of(key));
	let note = note_in(body);
	let mut problems = Vec::new();
	if named.is_none() {
		problems.push(("kind", KIND_PROBLEM));
	} else if session.is_none() {
		problems.push(("key", KEY_PROBLEM));
	}
	match (&note, session) {
		(Err(why), _) => problems.push(("body", why)),
		(Ok((_, note)), Some(session)) if note.session_id != session => problems.push(("body", "has a `sessionId` that is not the key's")),
		_ => {}
	}
	match (named, note) {
		(Some(kind), Ok((text, _))) if problems.is_empty() => Ok((kind, text)),
		_ => Err(problems),
	}
}

fn raw(body: String) -> Result<Box<RawValue>, SessionNoteError> {
	RawValue::from_string(body).map_err(SessionNoteError::Unreadable)
}

/// Writes `body` as `key`'s next revision of `kind` for `subject`, as of
/// `now`, and answers what it did with the note as it now stands.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the read that decides and
/// the write see one snapshot.
///
/// # Errors
/// [`SessionNoteError::Invalid`] naming every problem, and
/// [`SessionNoteError::Full`] for a changed body of a note at
/// [`MAX_REVISIONS`], both before anything is written;
/// [`SessionNoteError::Storage`] for any `sqlx` failure.
pub async fn put(conn: &mut SqliteConnection, subject: &str, kind: &str, key: &str, body: &[u8], now: &str) -> Result<(Change, Entry), SessionNoteError> {
	let (kind, text) = read(kind, key, body).map_err(SessionNoteError::Invalid)?;
	let kind = kind.as_str();
	let sha256 = content_hash(text.as_bytes());
	let standing = sqlx::query!(
		"SELECT revision, body, sha256, written_at FROM session_note WHERE subject_id = ?1 AND kind = ?2 AND note_key = ?3 ORDER BY revision DESC LIMIT 1",
		subject,
		kind,
		key
	)
	.fetch_optional(&mut *conn)
	.await?;
	let (change, revision) = match standing {
		Some(row) if row.sha256 == sha256 => {
			return Ok((
				Change::Unchanged,
				Entry {
					key: key.to_owned(),
					revision: row.revision,
					body: raw(row.body)?,
					written_at: row.written_at,
				},
			));
		}
		Some(row) if row.revision >= MAX_REVISIONS => return Err(SessionNoteError::Full),
		Some(row) => (Change::Replaced, row.revision + 1),
		None => (Change::Added, 1),
	};
	sqlx::query!(
		"INSERT INTO session_note (subject_id, kind, note_key, revision, body, sha256, written_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
		subject,
		kind,
		key,
		revision,
		text,
		sha256,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok((
		change,
		Entry {
			key: key.to_owned(),
			revision,
			body: raw(text.to_owned())?,
			written_at: now.to_owned(),
		},
	))
}

/// One read of a kind.
#[derive(Debug, Clone, Serialize)]
pub struct Page {
	/// The latest revision of each note, the one written longest ago first.
	pub entries: Vec<Entry>,
	/// Where to go on from: the `after` of the next read, whether or not there
	/// is more now.
	pub next: i64,
	/// Another page is there now.
	pub more: bool,
}

/// Up to [`PAGE`] of `subject`'s notes of `kind` whose latest revision was
/// written after `after` (0 for the first read), in the order they were
/// written.
///
/// A note replaced since comes again, at its new revision, and an older
/// revision never does.
///
/// # Errors
/// [`SessionNoteError::Unreadable`] for a stored body that does not read back,
/// and [`SessionNoteError::Storage`] for any `sqlx` failure.
pub async fn after(conn: &mut SqliteConnection, subject: &str, kind: Kind, after: i64) -> Result<Page, SessionNoteError> {
	let kind = kind.as_str();
	let mut rows = sqlx::query!(
		r#"
		SELECT n.seq AS "seq!", n.note_key, n.revision, n.body, n.written_at
		FROM session_note n
		WHERE n.subject_id = ?1 AND n.kind = ?2 AND n.seq > ?3
		  AND NOT EXISTS (SELECT 1 FROM session_note l
		                  WHERE l.subject_id = n.subject_id AND l.kind = n.kind AND l.note_key = n.note_key AND l.revision > n.revision)
		ORDER BY n.seq
		LIMIT 201
		"#,
		subject,
		kind,
		after
	)
	.fetch_all(&mut *conn)
	.await?;
	let more = rows.len() > PAGE;
	rows.truncate(PAGE);
	let next = rows.last().map_or(after, |row| row.seq);
	let entries = rows
		.into_iter()
		.map(|row| {
			Ok(Entry {
				key: row.note_key,
				revision: row.revision,
				body: raw(row.body)?,
				written_at: row.written_at,
			})
		})
		.collect::<Result<_, SessionNoteError>>()?;
	Ok(Page { entries, next, more })
}

#[cfg(test)]
mod tests;
