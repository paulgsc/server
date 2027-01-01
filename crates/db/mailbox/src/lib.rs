//! Home's copy of the Jobs mailbox (paulgsc/some-ui `apps/mailbox`): the
//! files home has read from it, per subject.
//!
//! `20261023000100_create_mailbox_copy.up.sql` records the design; in short:
//!
//! - **Append-only.** [`keep_item`] stores a file under its (folder, name),
//!   or nothing when that name already holds the same bytes; other bytes
//!   under a held name are refused ([`MailboxError::Rewritten`]), never
//!   stored. No row is ever updated (a trigger aborts an `UPDATE`), nothing
//!   here deletes, and nothing here writes `INSERT OR REPLACE`.
//! - **No cursor to keep.** The next read asks the mailbox for items after
//!   [`cursor`], the highest `seq` held per folder.
//! - **Only for a subject with an account.** [`keep_item`] writes in the same
//!   statement that checks the subject's `account` row, and its caller holds
//!   `auth::DeletionLock` around it (docs/identity.md invariants 9 and 19).
//! - **Per subject, and only per subject.** Every query takes the subject and
//!   filters on it.
//! - **One writer per table.** `file_host`'s `mailbox` poller is the only
//!   caller of [`keep_item`], [`record_handed`], [`keep_archived`],
//!   [`file_transcript`] and [`file_leetype_log`], and
//!   `PUT /api/v1/jobs/files/:name`, `PUT /api/v1/routine/opened`,
//!   `PUT /api/v1/routine/reflections/:id` and
//!   `PUT /api/v1/routine/prompts/:stamp` the only
//!   callers of [`file_outgoing`] besides it (which files transcripts,
//!   `LeetType` logs and Studio takes' pickups);
//!   `git grep -n 'mailbox_item\|mailbox_outgoing\|mailbox_handed\|mailbox_archive\|mailbox_transcript\|mailbox_spoken\|mailbox_leetype_log' -- '*.rs'`
//!   shows no other.
//! - **A transcript is filed once, under a number decided once.**
//!   [`file_transcript`] records which of home's transcripts it filed, by note
//!   and model, and the number its name carries, so a better model's goes
//!   under a new name and none is filed twice, but for a note said with
//!   Speak, filed again for what the owner says of it since ([`keep_spoken`])
//!   (`20261026000100_create_mailbox_transcript.up.sql`).
//! - **A `LeetType` session is decided once per arrival.**
//!   [`file_leetype_log`] records each log it filed, its number and the
//!   highest `leetype_session_event` rowid it covered, and
//!   [`refuse_leetype_log`] each session it could not file, with why, so the
//!   mark moves past both and a session is decided again only once an event
//!   of it arrives after that mark
//!   (`20261030000400_create_mailbox_leetype_log.up.sql`).
//! - **Archived here first** (docs/identity.md invariant 21): see
//!   [`keep_archived`].
//! - **An index is read from these tables, and kept in none.** [`jobs_inputs`]
//!   and [`jobs_as_of`] read what the Jobs index counts, and
//!   [`reflections_inputs`] and [`reflections_as_of`] what the reflections
//!   index counts (with `voice_note`'s reflection and scene notes). An index
//!   is a view home recomputes from these records, not a record, so no table
//!   holds it (owner, paulgsc/server#509).
//! - **A note the owner set aside is out of what the routines read** (the
//!   owner's D3 on paulgsc/some-ui epic #2368; `voice_note_set_aside`): no
//!   transcript of it is filed ([`unfiled_transcripts`], rechecked by
//!   [`set_aside_from_routines`] where it is filed), and the reflections
//!   index counts neither it nor a transcript of it already filed; setting
//!   one aside moves that index's time ([`reflections_as_of`]), so the next
//!   pass puts one without it. A Jobs note is the exception: the notes the
//!   Jobs index waits on are the ones a decisions or scouts file names, and
//!   a mark does not unname one, so a Jobs note set aside is still heard
//!   and filed, and the Jobs index is left as it is. The note, its audio and
//!   every file already filed are kept.
//! - **Handed until taken.** A file filed for the mailbox is handed until the
//!   mailbox answers it, and every answer but a refusal is final. A refused
//!   file is handed again once its last refusal is old enough, until it has
//!   had [`REFUSED_TRIES`] answers (paulgsc/some-ui#3508): [`pending_outgoing`]
//!   is the filed files with no answer, then those refused and due again.
//! - **A pickup is filed once per ready move** (paulgsc/some-ui#2875,
//!   CONVEYOR3). A Studio take the owner moved to `ready-for-pickup`, once
//!   heard, is filed under [`pickup_name`] with that move's number. The
//!   filer checks [`outgoing_filed`] in the transaction that files, so the
//!   body is built once and a retry hands its first bytes. It carries the take's
//!   labels and what home heard, never the move's comment and never audio
//!   (the owner, call C296, 2026-11-13: "labels go, the per-move comment
//!   stays home"). The routine's answer arrives in [`PICKED`] and is kept as
//!   any file read is.

use sqlx::SqliteConnection;

/// The folder the routine's digests arrive in.
pub const BRIEF: &str = "brief";

/// What a keep did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
	/// The copy did not hold it: it is stored now.
	Added,
	/// The copy already holds these very bytes under the name: nothing written.
	Unchanged,
	/// The subject has no account (it was deleted): nothing written.
	NoAccount,
}

/// Why a keep wrote nothing.
#[derive(Debug)]
pub enum MailboxError {
	/// The name already holds other bytes, which are never replaced.
	Rewritten,
	Storage(sqlx::Error),
}

impl std::fmt::Display for MailboxError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Rewritten => f.write_str("this name already holds other bytes: home's mailbox copy is append-only"),
			Self::Storage(err) => write!(f, "database error: {err}"),
		}
	}
}

impl std::error::Error for MailboxError {}

impl From<sqlx::Error> for MailboxError {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err)
	}
}

/// One file read from the mailbox, checked by the caller against its listing.
#[derive(Debug, Clone, Copy)]
pub struct ItemIn<'a> {
	pub folder: &'a str,
	pub name: &'a str,
	pub seq: i64,
	/// Lowercase hex SHA-256 of `body`.
	pub sha256: &'a str,
	pub body: &'a [u8],
}

/// One file to archive, read from the mailbox and checked by the caller
/// against its listing.
#[derive(Debug, Clone, Copy)]
pub struct ArchiveIn<'a> {
	pub folder: &'a str,
	pub name: &'a str,
	pub seq: i64,
	/// Lowercase hex SHA-256 of `body`.
	pub sha256: &'a str,
	/// When it was first put in the mailbox.
	pub put_at: &'a str,
	pub body: &'a [u8],
}

/// One held digest: its day, and the file's bytes as the mailbox held them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digest {
	/// `YYYY-MM-DD`, from the file's name, and always a real date.
	pub day: String,
	pub body: Vec<u8>,
}

/// One held brief or prep plan: its name, and the file's bytes as the
/// mailbox held them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
	/// `job-brief-<outcomeId>(-r<n>).json` or `job-prep-…`.
	pub name: String,
	pub body: Vec<u8>,
}

/// The briefs and prep plans `subject` holds from the Jobs brief routine.
///
/// Those `brief` holds as `job-brief-*.json` or `job-prep-*.json`
/// (paulgsc/some-ui#3789, JOBMAIL-BRIEF), which the mailbox poller keeps
/// only when each reads as one under its own name, in the order they
/// arrived (the mailbox's `seq`, which only grows): those that arrived after
/// the one named `after`, or from the first without it, at most `limit`.
/// `None` when `after` names no brief or prep plan `subject` holds.
///
/// Arrival order, never name order: a correction (`-r2`) sorts before the
/// file it corrects, and every brief's name before every prep plan's, so a
/// phone reading on from the last name it holds by name would never be
/// served either. A correction comes under a new name and never replaces
/// one held: the phone reads them all.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn briefs_after(conn: &mut SqliteConnection, subject: &str, after: Option<&str>, limit: i64) -> Result<Option<Vec<Brief>>, MailboxError> {
	let from = match after {
		None => 0,
		Some(name) => {
			let held = sqlx::query_scalar!(
				r#"SELECT seq AS "seq!: i64" FROM mailbox_item
				   WHERE subject_id = ?1 AND folder = 'brief' AND name = ?2
				     AND (name GLOB 'job-brief-*.json' OR name GLOB 'job-prep-*.json')"#,
				subject,
				name
			)
			.fetch_optional(&mut *conn)
			.await?;
			let Some(seq) = held else {
				return Ok(None);
			};
			seq
		}
	};
	let briefs = sqlx::query_as!(
		Brief,
		r#"SELECT name AS "name!: String", body
		   FROM mailbox_item
		   WHERE subject_id = ?1 AND folder = 'brief'
		     AND (name GLOB 'job-brief-*.json' OR name GLOB 'job-prep-*.json')
		     AND seq > ?2
		   ORDER BY seq, name
		   LIMIT ?3"#,
		subject,
		from,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(Some(briefs))
}

/// The highest `seq` `subject`'s copy holds from `folder`, or 0 when it holds
/// nothing: the mailbox is asked for items after this.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn cursor(conn: &mut SqliteConnection, subject: &str, folder: &str) -> Result<i64, MailboxError> {
	let highest = sqlx::query_scalar!(r#"SELECT MAX(seq) AS "seq?: i64" FROM mailbox_item WHERE subject_id = ?1 AND folder = ?2"#, subject, folder)
		.fetch_one(&mut *conn)
		.await?;
	Ok(highest.unwrap_or(0))
}

/// The SHA-256 `subject`'s copy holds under (`folder`, `name`), if any.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn held_sha256(conn: &mut SqliteConnection, subject: &str, folder: &str, name: &str) -> Result<Option<String>, MailboxError> {
	let held = sqlx::query_scalar!("SELECT sha256 FROM mailbox_item WHERE subject_id = ?1 AND folder = ?2 AND name = ?3", subject, folder, name)
		.fetch_optional(&mut *conn)
		.await?;
	Ok(held)
}

/// Keeps `item` for `subject`, as of `now`.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, under the deletion hold, so the
/// read that decides and the write see one snapshot.
///
/// # Errors
/// [`MailboxError::Rewritten`] when the name already holds other bytes, and
/// [`MailboxError::Storage`] for any `sqlx` failure.
pub async fn keep_item(conn: &mut SqliteConnection, subject: &str, item: ItemIn<'_>, now: &str) -> Result<Change, MailboxError> {
	let standing = sqlx::query_scalar!(
		"SELECT sha256 FROM mailbox_item WHERE subject_id = ?1 AND folder = ?2 AND name = ?3",
		subject,
		item.folder,
		item.name
	)
	.fetch_optional(&mut *conn)
	.await?;
	if let Some(standing) = standing {
		return if standing == item.sha256 { Ok(Change::Unchanged) } else { Err(MailboxError::Rewritten) };
	}
	let size = i64::try_from(item.body.len()).unwrap_or(i64::MAX);
	let written = sqlx::query!(
		"INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at)
		 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		item.folder,
		item.name,
		item.seq,
		item.sha256,
		size,
		item.body,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(if written.rows_affected() == 0 { Change::NoAccount } else { Change::Added })
}

/// `subject`'s held digests, oldest day first, at most `limit`: the days
/// after `after`, or with no `after`, the newest `limit` days.
///
/// A digest is a `brief` file named `digest-YYYY-MM-DD.json` whose day is a
/// real date; any other name is not one, and is left out.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn digests_after(conn: &mut SqliteConnection, subject: &str, after: Option<&str>, limit: i64) -> Result<Vec<Digest>, MailboxError> {
	// `date(day) = day` holds only for a real date: SQLite answers NULL for
	// month 13 and normalises 02-30 to 03-02.
	let digests = if let Some(after) = after {
		sqlx::query_as!(
			Digest,
			r#"SELECT substr(name, 8, 10) AS "day!: String", body
			   FROM mailbox_item
			   WHERE subject_id = ?1 AND folder = 'brief'
			     AND name GLOB 'digest-[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9].json'
			     AND date(substr(name, 8, 10)) = substr(name, 8, 10)
			     AND substr(name, 8, 10) > ?2
			   ORDER BY name
			   LIMIT ?3"#,
			subject,
			after,
			limit
		)
		.fetch_all(&mut *conn)
		.await?
	} else {
		let mut newest = sqlx::query_as!(
			Digest,
			r#"SELECT substr(name, 8, 10) AS "day!: String", body
			   FROM mailbox_item
			   WHERE subject_id = ?1 AND folder = 'brief'
			     AND name GLOB 'digest-[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9].json'
			     AND date(substr(name, 8, 10)) = substr(name, 8, 10)
			   ORDER BY name DESC
			   LIMIT ?2"#,
			subject,
			limit
		)
		.fetch_all(&mut *conn)
		.await?;
		newest.reverse();
		newest
	};
	Ok(digests)
}

/// Stores `file`'s bytes for `subject`, as of `now`.
///
/// It runs before the mailbox is asked to archive the file. A name holds one
/// body: the same bytes again are [`Change::Unchanged`] (a file put back and
/// archived again).
///
/// Run it in a `BEGIN IMMEDIATE` transaction, under the deletion hold, as for
/// [`keep_item`].
///
/// # Errors
/// [`MailboxError::Rewritten`] when the name already holds other bytes, and
/// [`MailboxError::Storage`] for any `sqlx` failure.
pub async fn keep_archived(conn: &mut SqliteConnection, subject: &str, file: ArchiveIn<'_>, now: &str) -> Result<Change, MailboxError> {
	let standing = sqlx::query_scalar!(
		"SELECT sha256 FROM mailbox_archive WHERE subject_id = ?1 AND folder = ?2 AND name = ?3",
		subject,
		file.folder,
		file.name
	)
	.fetch_optional(&mut *conn)
	.await?;
	if let Some(standing) = standing {
		return if standing == file.sha256 { Ok(Change::Unchanged) } else { Err(MailboxError::Rewritten) };
	}
	let size = i64::try_from(file.body.len()).unwrap_or(i64::MAX);
	let written = sqlx::query!(
		"INSERT INTO mailbox_archive (subject_id, folder, name, seq, sha256, size, put_at, body, kept_at)
		 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		file.folder,
		file.name,
		file.seq,
		file.sha256,
		size,
		file.put_at,
		file.body,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(if written.rows_affected() == 0 { Change::NoAccount } else { Change::Added })
}

/// The bytes `subject`'s archive holds under (`folder`, `name`), if any: what
/// home puts back when the routine asks for an archived file.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn archived_body(conn: &mut SqliteConnection, subject: &str, folder: &str, name: &str) -> Result<Option<Vec<u8>>, MailboxError> {
	let body = sqlx::query_scalar!(
		"SELECT body FROM mailbox_archive WHERE subject_id = ?1 AND folder = ?2 AND name = ?3",
		subject,
		folder,
		name
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(body)
}

/// The SHA-256 `subject`'s archive holds under (`folder`, `name`), if any.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn archived_sha256(conn: &mut SqliteConnection, subject: &str, folder: &str, name: &str) -> Result<Option<String>, MailboxError> {
	let sha = sqlx::query_scalar!(
		"SELECT sha256 FROM mailbox_archive WHERE subject_id = ?1 AND folder = ?2 AND name = ?3",
		subject,
		folder,
		name
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(sha)
}

/// One file a routine left for the phone: a word set, a drama or a run record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineFile {
	/// `scene`, `drama` or `run`.
	pub folder: String,
	pub name: String,
	pub body: Vec<u8>,
}

/// `subject`'s newest word sets and dramas from the reflections routine
/// (the `scene` and `drama` folders), newest first, at most `limit`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn routine_files(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<RoutineFile>, MailboxError> {
	let files = sqlx::query_as!(
		RoutineFile,
		"SELECT folder, name, body FROM mailbox_item
		 WHERE subject_id = ?1 AND folder IN ('scene', 'drama')
		 ORDER BY seq DESC
		 LIMIT ?2",
		subject,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(files)
}

/// When home took in the oldest of the files [`routine_files`] answers for
/// `limit`, or `None` while it holds none.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn oldest_listed(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Option<String>, MailboxError> {
	let oldest = sqlx::query_scalar!(
		r#"SELECT MIN(pulled_at) AS "at?: String" FROM (
		     SELECT pulled_at FROM mailbox_item
		     WHERE subject_id = ?1 AND folder IN ('scene', 'drama')
		     ORDER BY seq DESC
		     LIMIT ?2
		   )"#,
		subject,
		limit
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(oldest)
}

/// Which of the routine's lessons home took in since `since` any of
/// `subject`'s phones has opened, as `<folder>/<name>`, sorted.
///
/// Every list of opened lessons filed since then is read, not the newest
/// alone: a phone names what it opened itself. A lesson is opened only after
/// home took it in, so the lists are a range of their names, which carry when
/// home filed each (`opened-<stamp>.json`). `since` is ISO-8601 UTC to the
/// millisecond, as `pulled_at` is.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn opened_since(conn: &mut SqliteConnection, subject: &str, since: &str) -> Result<Vec<String>, MailboxError> {
	let opened = sqlx::query_scalar!(
		r#"SELECT folder || '/' || name AS "key!: String" FROM mailbox_item
		   WHERE subject_id = ?1 AND folder IN ('scene', 'drama') AND pulled_at >= ?2
		     AND folder || '/' || name IN (
		       SELECT named.value
		       FROM mailbox_outgoing AS filed, json_each(CAST(filed.body AS TEXT), '$.opened') AS named
		       WHERE filed.subject_id = ?1 AND filed.folder = 'opened'
		         AND filed.name >= 'opened-' || replace(replace(replace(?2, '-', ''), ':', ''), '.', '')
		     )
		   ORDER BY 1"#,
		subject,
		since
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(opened)
}

/// The folder every routine leaves its run records in.
pub const RUN: &str = "run";

/// The routines whose run records home reads: a closed family.
///
/// Every run record is in the one [`RUN`] folder, told apart by the routine
/// its name says (`run-<routine>-<stamp>.json`, paulgsc/some-ui
/// `apps/mailbox`). So each reader asks for one member's ([`runs`], and by
/// the same name the reflections index's own reads), and a
/// record that names none of them is no routine's: never read as another's,
/// and counted as `file_host`'s `mailbox::pass` keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Routine {
	/// paulgsc/some-ui `packages/job-desk/ROUTINE.md`.
	Jobs,
	/// paulgsc/some-ui `packages/ui/topik/ROUTINE.md`.
	Reflections,
	/// The Jobs mail check (paulgsc/some-ui#4553, `packages/job-desk/MAIL.md`):
	/// the record a check leaves as it ends. What else it leaves beside that
	/// is a [`MailBeside`].
	Mail,
}

impl Routine {
	/// Every member. One left out has its records counted as no routine's.
	pub const ALL: [Self; 3] = [Self::Jobs, Self::Reflections, Self::Mail];

	/// As its records say it (`"routine": "<name>"`).
	#[must_use]
	pub const fn name(self) -> &'static str {
		match self {
			Self::Jobs => "jobs",
			Self::Reflections => "reflections",
			Self::Mail => "mail",
		}
	}

	/// The routine of that very name, if home knows it.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|routine| routine.name() == name)
	}

	/// Whose run record `file` is, by its name, or `None` for a routine home
	/// does not know.
	#[must_use]
	pub fn of_run(file: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|routine| file.starts_with(&routine.run_prefix()))
	}

	/// How each of its run records' names starts. The `-` after the name ends
	/// it, so no routine's prefix is the start of another's.
	fn run_prefix(self) -> String {
		run_prefix(self.name())
	}
}

/// How the names of the files put for `routine` in [`RUN`] start.
fn run_prefix(routine: &str) -> String {
	String::from("run-") + routine + "-"
}

/// What a mail check leaves in [`RUN`] beside its run record.
///
/// That record is [`Routine::Mail`]'s (paulgsc/some-ui#4553). Each is a file of its own name,
/// and no run: nothing reads one as a run record, and no routine is due it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailBeside {
	/// That a check began, put before anything else, so one that died
	/// leaves a start with no end.
	Start,
	/// Which messages a check settled, by the provider's ids, for the next
	/// check to read. Home keeps and archives it as it does every file: it is
	/// served to no one, and counted only as a ring (docs/identity.md,
	/// invariant 47).
	Seen,
}

impl MailBeside {
	pub const ALL: [Self; 2] = [Self::Start, Self::Seen];

	/// As its name and its `"routine"` say it.
	const fn name(self) -> &'static str {
		match self {
			Self::Start => "mailstart",
			Self::Seen => "mailseen",
		}
	}

	/// Which of them `file` is, by its name, or `None`.
	#[must_use]
	pub fn of(file: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|beside| file.starts_with(&run_prefix(beside.name())))
	}
}

/// `subject`'s newest records of a mail check's start ([`MailBeside::Start`]),
/// newest first, at most `limit`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn mail_starts(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<RoutineFile>, MailboxError> {
	named_runs(conn, subject, &run_prefix(MailBeside::Start.name()), limit).await
}

/// `subject`'s newest run records from `routine` (what each run found and
/// added, a stopped one included), newest first, at most `limit`.
///
/// Only that routine's, by [`Routine::of_run`]'s rule, so no routine's runs,
/// known or not, crowd out another's or pass for them.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn runs(conn: &mut SqliteConnection, subject: &str, routine: Routine, limit: i64) -> Result<Vec<RoutineFile>, MailboxError> {
	named_runs(conn, subject, &routine.run_prefix(), limit).await
}

/// `subject`'s newest files in [`RUN`] whose names start with `prefix`.
async fn named_runs(conn: &mut SqliteConnection, subject: &str, prefix: &str, limit: i64) -> Result<Vec<RoutineFile>, MailboxError> {
	let runs = sqlx::query_as!(
		RoutineFile,
		"SELECT folder, name, body FROM mailbox_item
		 WHERE subject_id = ?1 AND folder = ?2 AND substr(name, 1, length(?3)) = ?3
		 ORDER BY seq DESC
		 LIMIT ?4",
		subject,
		RUN,
		prefix,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(runs)
}

/// One file filed for the mailbox and not yet answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
	pub folder: String,
	pub name: String,
	pub body: Vec<u8>,
}

/// What the mailbox said to a file home handed it.
///
/// Every answer is final but [`Answer::Refused`]: a refused file is handed
/// again, up to [`REFUSED_TRIES`] answers in all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
	/// It took the file.
	Added,
	/// It already held these very bytes under the name.
	Unchanged,
	/// It holds other bytes under the name, which it never replaces.
	Conflict,
	/// It refused the file, in its own words (a `422`). A mailbox put right
	/// may take it, so it is handed again.
	Refused,
	/// The file can never be taken as it is: a name that cannot be put in a
	/// URL, or a body over the mailbox's ceiling (a `413`). Final, as the same
	/// file would be refused the same way (server#1172).
	Unfit,
}

impl Answer {
	/// The value `mailbox_handed.answer` stores.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Added => "added",
			Self::Unchanged => "unchanged",
			Self::Conflict => "conflict",
			Self::Refused => "refused",
			Self::Unfit => "unfit",
		}
	}
}

/// Files `body` under (`folder`, `name`) for `subject`, to be handed to the
/// mailbox, as of `now`.
///
/// Run it in the request's `BEGIN IMMEDIATE` transaction.
///
/// # Errors
/// [`MailboxError::Rewritten`] when the name already holds other bytes, and
/// [`MailboxError::Storage`] for any `sqlx` failure.
pub async fn file_outgoing(conn: &mut SqliteConnection, subject: &str, folder: &str, name: &str, sha256: &str, body: &[u8], now: &str) -> Result<Change, MailboxError> {
	let standing = sqlx::query_scalar!(
		"SELECT sha256 FROM mailbox_outgoing WHERE subject_id = ?1 AND folder = ?2 AND name = ?3",
		subject,
		folder,
		name
	)
	.fetch_optional(&mut *conn)
	.await?;
	if let Some(standing) = standing {
		return if standing == sha256 { Ok(Change::Unchanged) } else { Err(MailboxError::Rewritten) };
	}
	let written = sqlx::query!(
		"INSERT INTO mailbox_outgoing (subject_id, folder, name, sha256, body, filed_at)
		 SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		folder,
		name,
		sha256,
		body,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(if written.rows_affected() == 0 { Change::NoAccount } else { Change::Added })
}

/// How many answers a file the mailbox keeps refusing gets before home stops
/// handing it.
///
/// A refusal is usually final (the mailbox will not take the bytes), but one
/// can come from a mailbox that drifted from home (paulgsc/some-ui#3508), so
/// a refused file is handed again until it has had this many answers. Every
/// answer is kept; the last one stays `refused`.
pub const REFUSED_TRIES: i64 = 7;

/// `subject`'s filed files due to be handed to the mailbox, at most `limit`.
///
/// A file is due when the mailbox has not answered it, or when every answer
/// was a refusal, the last at or before `refused_before`, and it has had
/// fewer than [`REFUSED_TRIES`] answers. Files never answered come first,
/// then the refused ones, each oldest filed first. An empty `refused_before`
/// hands no refused file again. A file with words said in Self or Clock is not
/// due while the owner's last word isn't that they are about the app, nor is
/// one with what was said in a note the owner let go of or deleted since
/// (`voice_repo::spoken::stays_home`). Of a note's files in `spoken` only the
/// newest is ever due ([`spoken_replaced`]): an older one could reach the
/// mailbox after the one that takes its words back.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn pending_outgoing(conn: &mut SqliteConnection, subject: &str, refused_before: &str, limit: i64) -> Result<Vec<Outgoing>, MailboxError> {
	let pending = sqlx::query_as!(
		Outgoing,
		r#"SELECT folder AS "folder!", name AS "name!", body AS "body!" FROM (
		     SELECT filed.folder, filed.name, filed.body, filed.filed_at, filed.rowid AS filed_row,
		       (SELECT COUNT(*) FROM mailbox_handed AS handed
		        WHERE handed.subject_id = filed.subject_id AND handed.folder = filed.folder AND handed.name = filed.name) AS answers
		     FROM mailbox_outgoing AS filed
		     WHERE filed.subject_id = ?1
		       AND NOT EXISTS (
		         SELECT 1 FROM mailbox_handed AS handed
		         WHERE handed.subject_id = filed.subject_id AND handed.folder = filed.folder AND handed.name = filed.name
		           AND (handed.answer <> 'refused' OR handed.handed_at > ?2)
		       )
		   )
		   WHERE answers < ?3
		     -- What was said in Self, in Clock, on the start page or in Settings, filed
		     -- while the owner said it is about the app, waits once they say it isn't
		     -- (voice_repo::spoken::stays_home; the pass asks again before each put). Nor
		     -- does what was said in a note the owner let go of or deleted since.
		     AND NOT (folder = 'spoken' AND json_valid(CAST(body AS TEXT)) AND json_extract(CAST(body AS TEXT), '$.text') <> ''
		       AND (NOT EXISTS (SELECT 1 FROM voice_note AS note
		                        WHERE note.subject_id = ?1 AND note.note_id = json_extract(CAST(body AS TEXT), '$.note'))
		            OR EXISTS (SELECT 1 FROM voice_note_set_aside AS aside
		                       WHERE aside.subject_id = ?1 AND aside.note_id = json_extract(CAST(body AS TEXT), '$.note'))
		            OR (NOT (json_extract(CAST(body AS TEXT), '$.ref') IN ('practice', 'studio', 'jobs', 'cast')
		                OR json_extract(CAST(body AS TEXT), '$.ref') GLOB 'practice:*' OR json_extract(CAST(body AS TEXT), '$.ref') GLOB 'studio:*'
		                OR json_extract(CAST(body AS TEXT), '$.ref') GLOB 'jobs:*' OR json_extract(CAST(body AS TEXT), '$.ref') GLOB 'cast:*')
		       AND (SELECT said.about FROM voice_note_about AS said
		            WHERE said.subject_id = ?1 AND said.note_id = json_extract(CAST(body AS TEXT), '$.note')
		            ORDER BY said.said_at DESC, said.seq DESC LIMIT 1) IS NOT 'app')))
		     -- As spoken_replaced has it, which the pass asks again before each put.
		     AND NOT (folder = 'spoken' AND json_valid(CAST(body AS TEXT))
		       AND name <> COALESCE('spoken-' || json_extract(CAST(body AS TEXT), '$.note') || '-'
		         || (SELECT MAX(made.n) FROM mailbox_spoken AS made
		             WHERE made.subject_id = ?1 AND made.note_id = json_extract(CAST(body AS TEXT), '$.note')) || '.json', name))
		   ORDER BY answers > 0, filed_at, filed_row
		   LIMIT ?4"#,
		subject,
		refused_before,
		REFUSED_TRIES,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(pending)
}

/// Records the mailbox's `answer` to `subject`'s file (`folder`, `name`), as
/// of `now`. Its caller holds the deletion hold, as for [`keep_item`].
///
/// # Errors
/// Any `sqlx` failure.
pub async fn record_handed(conn: &mut SqliteConnection, subject: &str, folder: &str, name: &str, answer: Answer, now: &str) -> Result<Change, MailboxError> {
	let answer = answer.as_str();
	let written = sqlx::query!(
		"INSERT INTO mailbox_handed (subject_id, folder, name, answer, handed_at)
		 SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		folder,
		name,
		answer,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(if written.rows_affected() == 0 { Change::NoAccount } else { Change::Added })
}

/// The folder home's written reflections go to.
pub const REFLECTION: &str = "reflection";

/// The folder home's drama prompts go to.
pub const PROMPT: &str = "prompt";

/// The folder home's notes on the feeds' episodes go to.
pub const FEEDBACK: &str = "feedback";

/// Whether one of the files `subject`'s home filed itself in `folder` is due
/// to be archived: the [`REFLECTION`], [`PROMPT`], [`FEEDBACK`] and `pickup` folders,
/// whose files the routine cannot ask back.
///
/// That is one home filed, which the mailbox took (or already held) at
/// `cutoff` or before, and which home has not archived: the one reason a
/// pass lists the folder to archive it. One home archived whose ask heard no
/// answer is not due here: it is asked for again by name
/// ([`unanswered_archives`]), since it may no longer be listed.
///
/// Home reads only its own tables here, so a pass with nothing due makes no
/// request for the folder (paulgsc/some-ui's assurance ledger, MI6). It
/// probes the files filed, by `mailbox_outgoing`'s key, each one's answer by
/// `mailbox_handed_file` and its archive by `mailbox_archive`'s key.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn filed_due(conn: &mut SqliteConnection, subject: &str, folder: &str, cutoff: &str) -> Result<bool, MailboxError> {
	let due = sqlx::query_scalar!(
		r#"SELECT EXISTS (
		     SELECT 1 FROM mailbox_outgoing AS filed
		     JOIN mailbox_handed AS handed
		       ON handed.subject_id = filed.subject_id AND handed.folder = filed.folder AND handed.name = filed.name
		     WHERE filed.subject_id = ?1 AND filed.folder = ?2
		       AND handed.answer IN ('added', 'unchanged') AND handed.handed_at <= ?3
		       AND NOT EXISTS (
		         SELECT 1 FROM mailbox_archive AS archived
		         WHERE archived.subject_id = filed.subject_id AND archived.folder = filed.folder AND archived.name = filed.name
		       )
		   ) AS "due!: bool""#,
		subject,
		folder,
		cutoff
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(due)
}

/// Whether home put a note said with Speak in the mailbox after `since`.
///
/// Home reads only its own tables here, as [`filed_due`] does, and this
/// decides whether a pass makes any request for the folder.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn spoken_put_since(conn: &mut SqliteConnection, subject: &str, since: &str) -> Result<bool, MailboxError> {
	let put = sqlx::query_scalar!(
		r#"SELECT EXISTS (
		     SELECT 1 FROM mailbox_handed
		     WHERE subject_id = ?1 AND folder = 'spoken' AND answer IN ('added', 'unchanged') AND handed_at > ?2
		   ) AS "put!: bool""#,
		subject,
		since
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(put)
}

/// Whether an answer to a take made ready is due to be archived.
///
/// That is a `picked-<note>-<seq>.json` home read at `cutoff` or before and
/// has not archived, whose take the mailbox has let go ([`pickup_gone`]).
///
/// Home reads only its own tables here, as [`filed_due`] does.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn picked_due(conn: &mut SqliteConnection, subject: &str, cutoff: &str) -> Result<bool, MailboxError> {
	let due = sqlx::query_scalar!(
		r#"SELECT EXISTS (
		     SELECT 1 FROM mailbox_item AS answer
		     JOIN mailbox_archive_answer AS gone
		       ON gone.subject_id = answer.subject_id AND gone.folder = 'pickup'
		      AND gone.name = 'pickup-' || substr(answer.name, length('picked-') + 1)
		      AND gone.answer IN ('archived', 'unchanged', 'gone')
		     WHERE answer.subject_id = ?1 AND answer.folder = 'picked' AND answer.pulled_at <= ?2
		       AND NOT EXISTS (
		         SELECT 1 FROM mailbox_archive AS archived
		         WHERE archived.subject_id = answer.subject_id AND archived.folder = answer.folder AND archived.name = answer.name
		       )
		   ) AS "due!: bool""#,
		subject,
		cutoff
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(due)
}

/// Whether the mailbox has let go of the take that `picked` (an answer's name)
/// answers: it said so when home asked it to archive the pickup.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn pickup_gone(conn: &mut SqliteConnection, subject: &str, picked: &str) -> Result<bool, MailboxError> {
	let gone = sqlx::query_scalar!(
		r#"SELECT EXISTS (
		     SELECT 1 FROM mailbox_archive_answer
		     WHERE subject_id = ?1 AND folder = 'pickup' AND name = 'pickup-' || substr(?2, length('picked-') + 1)
		       AND answer IN ('archived', 'unchanged', 'gone')
		   ) AS "gone!: bool""#,
		subject,
		picked
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(gone)
}

/// One file `subject`'s archive holds, as the mailbox listed it when home
/// archived it: what an ask to archive it again names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archived {
	pub name: String,
	pub seq: i64,
	/// Lowercase hex SHA-256 of the bytes home holds.
	pub sha256: String,
	pub size: i64,
	pub put_at: String,
}

/// The files of `subject`'s `folder` home archived whose ask heard no answer.
///
/// None is in `mailbox_archive_answer`: each ask failed to reach the mailbox,
/// or its answer was lost, so its bytes may still be live there. Oldest kept
/// first, at most `limit`.
///
/// Home reads only its own tables here, so with nothing owed a pass makes no
/// request for them (paulgsc/some-ui's assurance ledger, MI6). It probes each
/// archived file by `mailbox_archive`'s key and its answers by
/// `mailbox_archive_answer_file`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn unanswered_archives(conn: &mut SqliteConnection, subject: &str, folder: &str, limit: i64) -> Result<Vec<Archived>, MailboxError> {
	let owed = sqlx::query_as!(
		Archived,
		"SELECT kept.name, kept.seq, kept.sha256, kept.size, kept.put_at FROM mailbox_archive AS kept
		 WHERE kept.subject_id = ?1 AND kept.folder = ?2
		   AND NOT EXISTS (
		     SELECT 1 FROM mailbox_archive_answer AS answered
		     WHERE answered.subject_id = kept.subject_id AND answered.folder = kept.folder AND answered.name = kept.name
		   )
		 ORDER BY kept.kept_at, kept.name
		 LIMIT ?3",
		subject,
		folder,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(owed)
}

/// Records the mailbox's `answer` to home's ask to archive a file.
///
/// That is `subject`'s (`folder`, `name`), and `answer` is `archived`,
/// `unchanged`, `mismatch`, `refused` or `gone`. Any answer is final; only an
/// ask that never heard one is made again ([`unanswered_archives`]).
///
/// # Errors
/// Any `sqlx` failure, an `answer` the table does not take among them.
pub async fn record_archive_answer(conn: &mut SqliteConnection, subject: &str, folder: &str, name: &str, answer: &str, now: &str) -> Result<Change, MailboxError> {
	let written = sqlx::query!(
		"INSERT INTO mailbox_archive_answer (subject_id, folder, name, answer, answered_at)
		 SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		folder,
		name,
		answer,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(if written.rows_affected() == 0 { Change::NoAccount } else { Change::Added })
}

/// The folder home's transcripts go to.
pub const TRANSCRIPT: &str = "transcript";

/// The folder a note said with Speak goes to instead, until every run it is
/// for has read it (paulgsc/some-ui#4724, C3224).
pub const SPOKEN: &str = "spoken";

/// One transcript home heard and has not filed for the mailbox: what the
/// mailbox's `some-ui.voice-transcript/1` body is built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
	pub note_id: String,
	pub model: String,
	/// What the note was said for, and which one (`voice_note`).
	pub of_kind: String,
	pub of_ref: String,
	/// When the phone recorded it.
	pub recorded_at: String,
	/// What was heard; empty for a take home could not hear
	/// ([`unfiled_transcripts`]' unheard ones).
	pub text: String,
	/// None for a take home could not hear.
	pub language: Option<String>,
	pub heard_at: String,
}

/// `subject`'s transcripts a routine reads that are not filed yet.
///
/// Oldest heard first, at most `limit`. A note home is done with and heard
/// nothing in is one too, whatever kind a routine reads it as, so no routine
/// waits for words that never come (paulgsc/server#1669; first for a Rust
/// Rounds or interview take, paulgsc/server#908, HEARD1): one
/// home found silent, or heard as nothing but blank text (paulgsc/server#913),
/// not judged otherwise than `nothing_said` (one kept before verdicts were
/// has no verdict), while no model has heard words in it, and one every
/// attempt failed on as its last attempt (judged `failed`) while no model
/// has ended the note, so neither is ever filed after, and numbered above, a
/// hearing; each with no text and no language, its verdict saying which.
/// Blank is [`BLANK`]'s, as `judge`'s is: Unicode white space. One judged
/// otherwise is never filed; a failure is filed once judged
/// (20261122004001 judged those that ran out before verdicts were). Only
/// a note said for a kind a routine reads is one (`reflection`, `jobs`,
/// `scene`, `studio`, `rust-round`, which a Rust Rounds tutor reads:
/// paulgsc/some-ui#2237, RR6, `interview`, which the interview week's
/// routine reads: paulgsc/some-ui#2932, IW1, and `quickfire`, which
/// Quickfire's reads: paulgsc/some-ui#4472), as the mailbox's `transcript` folder takes no
/// other `of`: a game bite leaves home only inside the weekly bundle
/// (paulgsc/some-ui#2074, GWB8), and a grammar-lens take or a
/// `LeetType` spoken answer never does, since no routine reads them
/// (paulgsc/some-ui#2180, HF5; docs/identity.md invariant 19), and neither
/// does a spoken hunch or a day said for Clock, which home reads itself, nor a
/// reason said for letting an employer's ask pass (`jobs-answer`), which is the
/// owner's alone (paulgsc/some-ui#4552). A note said with Speak
/// (`soundbite`, paulgsc/some-ui#4724) is one by the wing it was begun in
/// (`voice_repo::spoken::is_for_a_routine`, which the filer asks again): in
/// Self, in Clock, on the start page or in Settings only while the owner says
/// it is about the app. One said before home began to send any
/// (`spoken_sent_from`) is one only once the owner has said what it is about,
/// so none of those already kept goes unasked. What they say after it was filed files its newest
/// transcript again, where it isn't what the newest file says already, and also
/// where home heard the note again since and found nothing in it. One whose words are to stay home after all is
/// [`spoken_to_take_back`]'s. One home heard nothing in
/// is for nobody and never one, and neither is a soundbite from before Speak. Nor is a
/// note the owner set aside ([`set_aside_from_routines`]): it is out of what
/// the routines read (D3, paulgsc/some-ui epic #2368), and a transcript filed
/// before the mark stays filed. A Jobs note is the exception, filed though
/// set aside: a decisions or scouts file naming it is what puts it in front
/// of the routine, and a mark does not unname it, so the Jobs index would
/// otherwise wait on a transcript that never comes. The filer checks the
/// mark again in the transaction that files ([`set_aside_from_routines`]),
/// since one can land after this read. Nor is an attempt a request to hear
/// the note again superseded (paulgsc/some-ui#3339): home reads it as
/// skipped, and its fresh key's ending is filed under that key in its turn
/// (re-filing beyond that is paulgsc/server#1073).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn unfiled_transcripts(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<Heard>, MailboxError> {
	let heard = sqlx::query_as!(
		Heard,
		r#"SELECT heard.note_id AS "note_id!", heard.model AS "model!", note.of_kind AS "of_kind!", note.of_ref AS "of_ref!",
		          note.recorded_at AS "recorded_at!", CASE WHEN trim(COALESCE(heard.text, ''), char(9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193, 8194, 8195, 8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288)) = '' THEN '' ELSE heard.text END AS "text!: String",
		          CASE WHEN trim(COALESCE(heard.text, ''), char(9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193, 8194, 8195, 8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288)) = '' THEN NULL ELSE heard.language END AS "language?: String",
		          heard.heard_at AS "heard_at!"
		   FROM voice_transcript AS heard
		   JOIN voice_note AS note ON note.subject_id = heard.subject_id AND note.note_id = heard.note_id
		   WHERE heard.subject_id = ?1
		     AND (note.of_kind IN ('reflection', 'jobs', 'scene', 'studio', 'rust-round', 'interview', 'quickfire')
		          -- A note said with Speak, by its wing: voice_repo::spoken::is_for_a_routine's
		          -- rule, which the filer holds it to again.
		          OR (note.of_kind = 'soundbite'
		              AND (note.of_ref IN ('practice', 'studio', 'jobs', 'cast')
		                   OR note.of_ref GLOB 'practice:*' OR note.of_ref GLOB 'studio:*' OR note.of_ref GLOB 'jobs:*' OR note.of_ref GLOB 'cast:*'
		                   OR (SELECT said.about FROM voice_note_about AS said
		                       WHERE said.subject_id = note.subject_id AND said.note_id = note.note_id
		                       ORDER BY said.said_at DESC, said.seq DESC LIMIT 1) = 'app')
		              -- One said before home sent any goes once the owner says what it is about.
		              AND (julianday(note.recorded_at) >= (SELECT julianday(since) FROM spoken_sent_from)
		                   OR EXISTS (SELECT 1 FROM voice_note_about AS said WHERE said.subject_id = note.subject_id AND said.note_id = note.note_id))))
		     AND ((heard.outcome = 'heard'
		           AND trim(heard.text, char(9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193, 8194, 8195, 8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288)) <> '')
		          -- One said with Speak that home heard nothing in is for nobody.
		          OR (note.of_kind <> 'soundbite' AND (heard.outcome = 'silent' OR (heard.outcome = 'heard' AND trim(heard.text, char(9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193, 8194, 8195, 8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288)) = ''))
		              AND NOT EXISTS (
		                SELECT 1 FROM voice_transcript_verdict AS judged
		                WHERE judged.subject_id = heard.subject_id AND judged.note_id = heard.note_id
		                  AND judged.model = heard.model AND judged.attempt = heard.attempt AND judged.verdict <> 'nothing_said')
		              AND NOT EXISTS (
		                SELECT 1 FROM voice_transcript AS spoken
		                WHERE spoken.subject_id = heard.subject_id AND spoken.note_id = heard.note_id
		                  AND spoken.outcome = 'heard' AND trim(spoken.text, char(9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193, 8194, 8195, 8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288)) <> ''
		                  AND NOT EXISTS (SELECT 1 FROM voice_note_superseded sup WHERE sup.subject_id = spoken.subject_id AND sup.note_id = spoken.note_id AND sup.model = spoken.model)))
		          OR (note.of_kind <> 'soundbite' AND EXISTS (
		                SELECT 1 FROM voice_transcript_verdict AS judged
		                WHERE judged.subject_id = heard.subject_id AND judged.note_id = heard.note_id
		                  AND judged.model = heard.model AND judged.attempt = heard.attempt AND judged.verdict = 'failed')
		              AND NOT EXISTS (
		                SELECT 1 FROM voice_transcript AS ended
		                WHERE ended.subject_id = heard.subject_id AND ended.note_id = heard.note_id
		                  AND ended.outcome IN ('heard', 'silent')
		                  AND NOT EXISTS (SELECT 1 FROM voice_note_superseded sup WHERE sup.subject_id = ended.subject_id AND sup.note_id = ended.note_id AND sup.model = ended.model))))
		     AND (note.of_kind = 'jobs' OR NOT EXISTS (
		       SELECT 1 FROM voice_note_set_aside AS aside
		       WHERE aside.subject_id = heard.subject_id AND aside.note_id = heard.note_id
		     ))
		     AND ((NOT EXISTS (SELECT 1 FROM voice_note_superseded sup WHERE sup.subject_id = heard.subject_id AND sup.note_id = heard.note_id AND sup.model = heard.model)
		           AND NOT EXISTS (
		            SELECT 1 FROM mailbox_transcript AS filed
		            WHERE filed.subject_id = heard.subject_id AND filed.note_id = heard.note_id AND filed.model = heard.model
		          ))
		          -- Filed, and the owner has said since what it is about: its newest
		          -- transcript filed goes again, under the note's next number, unless
		          -- words heard since wait to be filed: those go with it instead.
		          OR (note.of_kind = 'soundbite'
		              AND heard.model = (SELECT newest.model FROM mailbox_transcript AS newest
		                             WHERE newest.subject_id = heard.subject_id AND newest.note_id = heard.note_id
		                             ORDER BY newest.n DESC LIMIT 1)
		              AND NOT EXISTS (
		                SELECT 1 FROM voice_transcript AS fresh
		                WHERE fresh.subject_id = heard.subject_id AND fresh.note_id = heard.note_id
		                  AND fresh.outcome = 'heard' AND trim(fresh.text, char(9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193, 8194, 8195, 8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288)) <> ''
		                  AND NOT EXISTS (SELECT 1 FROM voice_note_superseded sup WHERE sup.subject_id = fresh.subject_id AND sup.note_id = fresh.note_id AND sup.model = fresh.model)
		                  AND NOT EXISTS (SELECT 1 FROM mailbox_transcript AS filed
		                                  WHERE filed.subject_id = fresh.subject_id AND filed.note_id = fresh.note_id AND filed.model = fresh.model))
		              AND (SELECT last.about FROM voice_note_about AS last
		                   WHERE last.subject_id = heard.subject_id AND last.note_id = heard.note_id
		                   ORDER BY last.said_at DESC, last.seq DESC LIMIT 1)
		                  -- What its newest file says (told_about).
		                  IS NOT (SELECT said.about FROM mailbox_spoken AS told
		                          LEFT JOIN voice_note_about AS said
		                            ON said.subject_id = told.subject_id AND said.note_id = told.note_id AND said.seq = told.about_seq
		                          WHERE told.subject_id = heard.subject_id AND told.note_id = heard.note_id
		                          ORDER BY told.n DESC LIMIT 1)))
		   ORDER BY heard.heard_at, heard.note_id, heard.model
		   LIMIT ?2"#,
		subject,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(heard)
}

/// Whether the owner set `subject`'s note `note_id` aside from the routines.
///
/// That is a note set aside (`voice_note_set_aside`) and said for anything
/// but `jobs`, which [`unfiled_transcripts`] files though set aside.
///
/// Read it in the transaction that files the note's transcript, so a mark
/// committed after [`unfiled_transcripts`] read the note still keeps it from
/// being filed.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn set_aside_from_routines(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<bool, MailboxError> {
	let set_aside = sqlx::query_scalar!(
		r#"SELECT EXISTS (
		     SELECT 1 FROM voice_note_set_aside AS aside
		     JOIN voice_note AS note ON note.subject_id = aside.subject_id AND note.note_id = aside.note_id
		     WHERE aside.subject_id = ?1 AND aside.note_id = ?2 AND note.of_kind <> 'jobs'
		   ) AS "set_aside!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(set_aside)
}

/// The number `subject`'s next filed transcript of `note_id` takes, from 1.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn next_transcript_number(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<i64, MailboxError> {
	let last = sqlx::query_scalar!(
		r#"SELECT MAX(n) AS "n: i64" FROM (
		     SELECT n FROM mailbox_transcript WHERE subject_id = ?1 AND note_id = ?2
		     UNION ALL SELECT n FROM mailbox_spoken WHERE subject_id = ?1 AND note_id = ?2)"#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(last.unwrap_or(0) + 1)
}

/// The name a note's `n`th filed transcript goes under in `folder`,
/// [`TRANSCRIPT`] or [`SPOKEN`], each of whose names start with its own.
#[must_use]
pub fn transcript_name(folder: &str, note_id: &str, n: i64) -> String {
	String::from(folder) + "-" + note_id + "-" + &n.to_string() + ".json"
}

/// Files `subject`'s transcript of `note_id` by `model` as number `n` in
/// `folder`, [`TRANSCRIPT`] or [`SPOKEN`].
///
/// The number goes in `mailbox_transcript`, and `body`, as of `now`, in
/// `mailbox_outgoing` under [`transcript_name`], for the poller to hand on.
///
/// Run it in one `BEGIN IMMEDIATE` transaction with
/// [`next_transcript_number`], under the deletion hold.
///
/// # Errors
/// [`MailboxError::Rewritten`] when that name already holds other bytes, and
/// [`MailboxError::Storage`] for any `sqlx` failure, a transcript filed
/// twice or a number taken included.
pub async fn file_transcript(
	conn: &mut SqliteConnection,
	subject: &str,
	folder: &str,
	(note_id, model, n): (&str, &str, i64),
	(sha256, body): (&str, &[u8]),
	now: &str,
) -> Result<Change, MailboxError> {
	let written = sqlx::query!(
		"INSERT INTO mailbox_transcript (subject_id, note_id, model, n, filed_at)
		 SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		note_id,
		model,
		n,
		now
	)
	.execute(&mut *conn)
	.await?;
	if written.rows_affected() == 0 {
		return Ok(Change::NoAccount);
	}
	file_outgoing(conn, subject, folder, &transcript_name(folder, note_id, n), sha256, body, now).await
}

/// Whether `subject`'s transcript of `note_id` by `model` is filed.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn transcript_filed(conn: &mut SqliteConnection, subject: &str, note_id: &str, model: &str) -> Result<bool, MailboxError> {
	Ok(
		sqlx::query_scalar!(
			r#"SELECT EXISTS (SELECT 1 FROM mailbox_transcript WHERE subject_id = ?1 AND note_id = ?2 AND model = ?3) AS "filed!: bool""#,
			subject,
			note_id,
			model
		)
		.fetch_one(&mut *conn)
		.await?,
	)
}

/// What the newest file of `subject`'s note `note_id` in `spoken` says the
/// owner said it is about, if it says.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn told_about(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Option<String>, MailboxError> {
	let told = sqlx::query_scalar!(
		r#"SELECT said.about AS "about?: String" FROM mailbox_spoken AS told
		   LEFT JOIN voice_note_about AS said ON said.subject_id = told.subject_id AND said.note_id = told.note_id AND said.seq = told.about_seq
		   WHERE told.subject_id = ?1 AND told.note_id = ?2
		   ORDER BY told.n DESC LIMIT 1"#,
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(told.flatten())
}

/// What a file of the `spoken` folder is, as `mailbox_spoken` keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpokenFile<'a> {
	/// The note.
	pub note_id: &'a str,
	/// The file's number, from [`next_transcript_number`].
	pub n: i64,
	/// The owner's word it tells (`voice_repo::spoken`), if they said.
	pub about_seq: Option<i64>,
	/// Whether it holds the note's words; one that takes them back doesn't.
	pub worded: bool,
}

/// Keeps that `subject`'s file `file` was made as of `now`. Run it in the
/// transaction that files.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn keep_spoken(conn: &mut SqliteConnection, subject: &str, file: SpokenFile<'_>, now: &str) -> Result<(), MailboxError> {
	let SpokenFile { note_id, n, about_seq, worded } = file;
	sqlx::query!(
		"INSERT INTO mailbox_spoken (subject_id, note_id, n, about_seq, worded, filed_at)
		 SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		note_id,
		n,
		about_seq,
		worded,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

/// Files `subject`'s note `note_id` once more as number `n`.
///
/// It is for what the owner said of it since it was filed, or to take its
/// words back; [`keep_spoken`] keeps the number.
///
/// # Errors
/// As [`file_transcript`].
pub async fn file_spoken_again(
	conn: &mut SqliteConnection,
	subject: &str,
	(note_id, n): (&str, i64),
	(sha256, body): (&str, &[u8]),
	now: &str,
) -> Result<Change, MailboxError> {
	file_outgoing(conn, subject, SPOKEN, &transcript_name(SPOKEN, note_id, n), sha256, body, now).await
}

/// `subject`'s notes said with Speak whose words the mailbox was handed and
/// are to stay home now, by id, at most `limit`.
///
/// Each is one begun in Self, in Clock, on the start page or in Settings, its
/// newest file holding its words, and since then said not to be about the app,
/// let go of or deleted (`voice_repo::spoken::stays_home`, which the filer
/// asks again). One begun anywhere else has nothing to take back: the mailbox
/// takes no file of it without words.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn spoken_to_take_back(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<String>, MailboxError> {
	Ok(
		sqlx::query_scalar!(
			r#"SELECT newest.note_id AS "note_id!: String"
			   FROM mailbox_spoken AS newest
			   LEFT JOIN voice_note AS note ON note.subject_id = newest.subject_id AND note.note_id = newest.note_id
			   WHERE newest.subject_id = ?1 AND newest.worded = 1
			     AND NOT EXISTS (SELECT 1 FROM mailbox_spoken AS later
			                     WHERE later.subject_id = newest.subject_id AND later.note_id = newest.note_id AND later.n > newest.n)
			     AND (note.note_id IS NULL
			          OR EXISTS (SELECT 1 FROM voice_note_set_aside AS aside WHERE aside.subject_id = note.subject_id AND aside.note_id = note.note_id)
			          OR (SELECT said.about FROM voice_note_about AS said
			              WHERE said.subject_id = note.subject_id AND said.note_id = note.note_id
			              ORDER BY said.said_at DESC, said.seq DESC LIMIT 1) IS NOT 'app')
			     -- A deleted note's page is in the file alone.
			     AND (SELECT of_ref IN ('self', 'clock', 'start', 'settings')
			                 OR of_ref GLOB 'self:*' OR of_ref GLOB 'clock:*' OR of_ref GLOB 'start:*' OR of_ref GLOB 'settings:*'
			          FROM (SELECT COALESCE(note.of_ref, (SELECT json_extract(CAST(filed.body AS TEXT), '$.ref') FROM mailbox_outgoing AS filed
			                                              WHERE filed.subject_id = newest.subject_id AND filed.folder = 'spoken'
			                                                AND filed.name = 'spoken-' || newest.note_id || '-' || newest.n || '.json')) AS of_ref))
			   ORDER BY newest.note_id
			   LIMIT ?2"#,
			subject,
			limit
		)
		.fetch_all(&mut *conn)
		.await?,
	)
}

/// Whether a newer file of `subject`'s note `note_id` was made in `spoken`
/// than the one named `name`, which then never goes.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn spoken_replaced(conn: &mut SqliteConnection, subject: &str, note_id: &str, name: &str) -> Result<bool, MailboxError> {
	let newest = sqlx::query_scalar!(r#"SELECT MAX(n) AS "n?: i64" FROM mailbox_spoken WHERE subject_id = ?1 AND note_id = ?2"#, subject, note_id)
		.fetch_one(&mut *conn)
		.await?;
	Ok(newest.is_some_and(|n| transcript_name(SPOKEN, note_id, n) != name))
}

/// Whether the newest file of `subject`'s note `note_id` in `spoken` is one
/// that takes its words back: until its words are filed again, no earlier file
/// with them may reach the mailbox.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn spoken_taken_back(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<bool, MailboxError> {
	Ok(
		sqlx::query_scalar!(
			r#"SELECT worded AS "worded!: bool" FROM mailbox_spoken WHERE subject_id = ?1 AND note_id = ?2 ORDER BY n DESC LIMIT 1"#,
			subject,
			note_id
		)
		.fetch_optional(&mut *conn)
		.await?
			== Some(false),
	)
}

/// The newest file of `subject`'s note `note_id` in `spoken` that holds the
/// note's words, and whether it is the note's newest file of all.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn last_spoken_words(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Option<(Vec<u8>, bool)>, MailboxError> {
	let last = sqlx::query!(
		r#"SELECT n AS "n!: i64", n = (SELECT MAX(n) FROM mailbox_spoken WHERE subject_id = ?1 AND note_id = ?2) AS "newest!: bool"
		   FROM mailbox_spoken WHERE subject_id = ?1 AND note_id = ?2 AND worded = 1 ORDER BY n DESC LIMIT 1"#,
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?;
	let Some(last) = last else {
		return Ok(None);
	};
	let name = transcript_name(SPOKEN, note_id, last.n);
	let body = sqlx::query_scalar!(
		r#"SELECT body AS "body!: Vec<u8>" FROM mailbox_outgoing WHERE subject_id = ?1 AND folder = 'spoken' AND name = ?2"#,
		subject,
		name
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(body.map(|body| (body, last.newest)))
}

/// The folder home files a Studio take ready for pickup in.
pub const PICKUP: &str = "pickup";

/// The folder the routine answers a pickup in.
pub const PICKED: &str = "picked";

/// A Studio take whose newest move put it at `ready-for-pickup` and has
/// been heard, with no pickup filed for that move yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
	pub note_id: String,
	/// The ready-for-pickup move's number.
	pub seq: i64,
	/// The take, `<project>:<shot>:<take>`: its note's `ref`, which no write
	/// ever changes.
	pub of_ref: String,
}

/// `subject`'s Studio takes due a pickup (paulgsc/some-ui#2875, CONVEYOR3),
/// at most `limit`, the one home stored the ready move of first (home's
/// clock, never a phone's; the take's id breaking a tie).
///
/// A take is due one when its newest move (`studio_take_move`, by number:
/// docs/conveyor.md invariant 2) went to `ready-for-pickup`, it is on the
/// conveyor (invariant 3: a `studio` note that answers no idea and was not
/// let go of), its newest transcript that heard something holds text
/// besides [`BLANK`] (`voice_repo::transcript::heard`'s order), so home has
/// heard the take,
/// and no pickup is filed under [`pickup_name`] for that move. A take moved
/// on and back is due a new one, under the new move's number. The filer
/// reads the take again in the transaction that files, since it can move
/// after this read.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn unfiled_pickups(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<Ready>, MailboxError> {
	let ready = sqlx::query_as!(
		Ready,
		r#"SELECT newest.note_id AS "note_id!", newest.seq AS "seq!: i64", note.of_ref AS "of_ref!"
		   FROM studio_take_move newest
		   JOIN voice_note note ON note.subject_id = newest.subject_id AND note.note_id = newest.note_id
		   WHERE newest.subject_id = ?1 AND newest.to_station = 'ready-for-pickup'
		     AND newest.seq = (SELECT MAX(later.seq) FROM studio_take_move later WHERE later.subject_id = newest.subject_id AND later.note_id = newest.note_id)
		     -- On the conveyor: docs/conveyor.md invariant 3, as voice_repo::conveyor's
		     -- holds_take and at_station hold it; the filer checks it again there.
		     AND note.of_kind = 'studio' AND substr(note.of_ref, 1, 5) <> 'idea:'
		     AND NOT EXISTS (SELECT 1 FROM idea_answer answer WHERE answer.subject_id = note.subject_id AND answer.note_id = note.note_id)
		     AND NOT EXISTS (SELECT 1 FROM voice_note_set_aside aside WHERE aside.subject_id = note.subject_id AND aside.note_id = note.note_id)
		     AND trim((SELECT heard.text FROM voice_transcript heard
		               WHERE heard.subject_id = newest.subject_id AND heard.note_id = newest.note_id AND heard.outcome = 'heard'
		                 AND NOT EXISTS (SELECT 1 FROM voice_note_superseded sup WHERE sup.subject_id = heard.subject_id AND sup.note_id = heard.note_id AND sup.model = heard.model)
		               ORDER BY heard.heard_at DESC, heard.model DESC LIMIT 1),
		              char(9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193, 8194, 8195, 8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239, 8287, 12288)) <> ''
		     AND NOT EXISTS (
		       SELECT 1 FROM mailbox_outgoing filed
		       WHERE filed.subject_id = newest.subject_id AND filed.folder = 'pickup'
		         AND filed.name = 'pickup-' || newest.note_id || '-' || newest.seq || '.json'
		     )
		   ORDER BY newest.stored_at, newest.note_id
		   LIMIT ?2"#,
		subject,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(ready)
}

/// A take whose pickup left the mailbox with no run having answered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unpicked {
	pub note_id: String,
	/// The ready-for-pickup move's number.
	pub seq: i64,
}

/// `subject`'s takes still at the ready move whose pickup the mailbox let go
/// at `before` or earlier and no run answered, oldest first (paulgsc/server#1706).
///
/// No run can see such a pickup again. `before` leaves a run that read it
/// just before it went the time to answer. A take off the conveyor
/// (docs/conveyor.md invariant 3) is left where it is, as `put_back` would.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn unpicked(conn: &mut SqliteConnection, subject: &str, before: &str, limit: i64) -> Result<Vec<Unpicked>, MailboxError> {
	let takes = sqlx::query_as!(
		Unpicked,
		r#"SELECT newest.note_id AS "note_id!", newest.seq AS "seq!: i64"
		   FROM studio_take_move newest
		   JOIN voice_note note ON note.subject_id = newest.subject_id AND note.note_id = newest.note_id
		   WHERE newest.subject_id = ?1 AND newest.to_station = 'ready-for-pickup'
		     AND newest.seq = (SELECT MAX(later.seq) FROM studio_take_move later WHERE later.subject_id = newest.subject_id AND later.note_id = newest.note_id)
		     AND note.of_kind = 'studio' AND substr(note.of_ref, 1, 5) <> 'idea:'
		     AND NOT EXISTS (SELECT 1 FROM idea_answer answer WHERE answer.subject_id = note.subject_id AND answer.note_id = note.note_id)
		     AND NOT EXISTS (SELECT 1 FROM voice_note_set_aside aside WHERE aside.subject_id = note.subject_id AND aside.note_id = note.note_id)
		     AND EXISTS (
		       SELECT 1 FROM mailbox_archive_answer gone
		       WHERE gone.subject_id = newest.subject_id AND gone.folder = 'pickup'
		         AND gone.name = 'pickup-' || newest.note_id || '-' || newest.seq || '.json'
		         AND gone.answer IN ('archived', 'unchanged', 'gone') AND gone.answered_at <= ?2
		     )
		     AND NOT EXISTS (
		       SELECT 1 FROM mailbox_item answered
		       WHERE answered.subject_id = newest.subject_id AND answered.folder = 'picked'
		         AND answered.name = 'picked-' || newest.note_id || '-' || newest.seq || '.json'
		     )
		   ORDER BY newest.stored_at, newest.note_id
		   LIMIT ?3"#,
		subject,
		before,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(takes)
}

/// What a pickup's `heard` must hold more than.
///
/// Unicode `White_Space`, what Rust's `str::trim` and JavaScript's `trim`
/// both strip (JavaScript's also strips U+FEFF, which a transcript does not
/// hold). The filer and
/// [`unfiled_pickups`] trim exactly these, the query by code point, so a
/// take it reads as due is never one the filer passes over on every pass.
pub const BLANK: [char; 25] = [
	'\u{9}', '\u{a}', '\u{b}', '\u{c}', '\u{d}', '\u{20}', '\u{85}', '\u{a0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
	'\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}',
];

/// The name the pickup of `note_id`'s ready-for-pickup move `seq` goes under.
#[must_use]
pub fn pickup_name(note_id: &str, seq: i64) -> String {
	String::from("pickup-") + note_id + "-" + &seq.to_string() + ".json"
}

/// The name the routine's answer to that pickup comes under.
#[must_use]
pub fn picked_name(note_id: &str, seq: i64) -> String {
	String::from("picked-") + note_id + "-" + &seq.to_string() + ".json"
}

/// Whether `subject` filed anything under (`folder`, `name`) for the
/// mailbox: a pickup filed once is never built again, so its bytes are the
/// first ones for good.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn outgoing_filed(conn: &mut SqliteConnection, subject: &str, folder: &str, name: &str) -> Result<bool, MailboxError> {
	let filed = sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM mailbox_outgoing WHERE subject_id = ?1 AND folder = ?2 AND name = ?3) AS "filed!: bool""#,
		subject,
		folder,
		name
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(filed)
}

/// The folder the routine's `LeetType` session files arrive in.
pub const LEETYPE: &str = "leetype";

/// One `LeetType` session file home holds, as the list shows it.
///
/// `title` and `one_line` are the session file's own, read in SQL from a
/// held file that is `some-ui.leetype-session/1` with both as strings, and
/// `None` otherwise; `json` says whether the held bytes parse at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedSessionFile {
	/// Its name in the mailbox, `t<thread>-<NN>-<slug>.json`.
	pub name: String,
	/// Lowercase hex SHA-256 of the mailbox item, as the mailbox listed it.
	pub sha256: String,
	/// When home read it.
	pub pulled_at: String,
	pub json: bool,
	pub title: Option<String>,
	pub one_line: Option<String>,
}

/// `subject`'s newest `LeetType` session files (the `leetype` folder), newest
/// first, at most `limit`, with what the list shows of each: nothing of a
/// body is read into the caller.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn leetype_files(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<ListedSessionFile>, MailboxError> {
	let files = sqlx::query_as!(
		ListedSessionFile,
		r#"WITH held AS (
		     SELECT name, sha256, pulled_at, seq, CAST(body AS TEXT) AS text
		     FROM mailbox_item
		     WHERE subject_id = ?1 AND folder = 'leetype'
		     ORDER BY seq DESC
		     LIMIT ?2
		   )
		   SELECT name AS "name!: String", sha256 AS "sha256!: String", pulled_at AS "pulled_at!: String",
		     json_valid(text) AS "json!: bool",
		     CASE WHEN json_valid(text) THEN
		       CASE WHEN json_extract(text, '$.schema') = 'some-ui.leetype-session/1' AND json_type(text, '$.file.title') = 'text'
		       THEN json_extract(text, '$.file.title') END
		     END AS "title?: String",
		     CASE WHEN json_valid(text) THEN
		       CASE WHEN json_extract(text, '$.schema') = 'some-ui.leetype-session/1' AND json_type(text, '$.file.oneLine') = 'text'
		       THEN json_extract(text, '$.file.oneLine') END
		     END AS "one_line?: String"
		   FROM held
		   ORDER BY seq DESC"#,
		subject,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(files)
}

/// One `LeetType` session file home holds, whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFile {
	/// Lowercase hex SHA-256 of the mailbox item, as the mailbox listed it.
	pub sha256: String,
	/// The item as the mailbox held it: `some-ui.leetype-session/1`, the
	/// session file inside.
	pub body: Vec<u8>,
}

/// `subject`'s `LeetType` session file named `name`, if home holds it.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn leetype_file(conn: &mut SqliteConnection, subject: &str, name: &str) -> Result<Option<SessionFile>, MailboxError> {
	let file = sqlx::query_as!(
		SessionFile,
		"SELECT sha256, body FROM mailbox_item WHERE subject_id = ?1 AND folder = 'leetype' AND name = ?2",
		subject,
		name
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(file)
}

/// One week home holds, whole.
///
/// A week of Rust Rounds (paulgsc/some-ui#2687, RR12) is a `brief` file
/// named `rust-week-<id>.json`, as `rust_round_repo::week` names it; a week
/// of mock interview (paulgsc/some-ui#2935, IW4) is one named
/// `interview-week-<id>.json` (`rust_round_repo::interview`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldWeek {
	/// The id its name gives, `2026-w46`. Whether the body says the same is
	/// the reader's to check.
	pub id: String,
	/// Which revision of the week this is: 1 for `<prefix><id>.json`, N for
	/// `<prefix><id>-r<N>.json` (RR34, C2564). Only the newest is read.
	pub revision: i64,
	/// Lowercase hex SHA-256 of the mailbox item, as the mailbox listed it.
	pub sha256: String,
	/// When home read it.
	pub pulled_at: String,
	/// The week as the mailbox held it.
	pub body: Vec<u8>,
}

/// Every file `subject` holds under a week of Rust Rounds' name.
///
/// Newest week first and each week's newest revision first ([`weeks_named`]
/// for `rust-week-`): [`current_revisions`] gives each week's current body.
///
/// A week is a few KiB and a year holds 52, so all are read: the caller
/// keeps the ones that read as the week their name says before it counts any.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn rust_weeks(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<HeldWeek>, MailboxError> {
	weeks_named(conn, subject, WeekKind::RustRounds, WeekRange::Every, -1).await
}

/// Every file of the newest `limit` weeks of Rust Rounds `subject` holds.
///
/// [`rust_weeks`] bounded, for a pass that reads only the latest weeks
/// (`file_host`'s `mailbox::index::rust`).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn newest_rust_weeks(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<HeldWeek>, MailboxError> {
	weeks_named(conn, subject, WeekKind::RustRounds, WeekRange::Every, limit).await
}

/// Every revision `subject` holds of the week of Rust Rounds `id`.
///
/// Newest first ([`weeks_named`] for one week): [`current_revisions`] gives the
/// one the phone's read of the week, the week's record and its essay answer.
///
/// `id` is the caller's to check as an ISO week first: one that is not names
/// no week, and is answered with none.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn rust_week_revisions(conn: &mut SqliteConnection, subject: &str, id: &str) -> Result<Vec<HeldWeek>, MailboxError> {
	let mut held = weeks_named(conn, subject, WeekKind::RustRounds, WeekRange::One(id), 1).await?;
	held.retain(|week| week.id == id);
	Ok(held)
}

/// Each week's current body, with what `read` read of it.
///
/// Of each week's files, as [`weeks_named`] orders them, the revision that
/// stands: the oldest that `read` reads, then each later one that reads and
/// that `follows` takes as following the one standing before it, in the order
/// of weeks given.
///
/// So a revision home cannot read (a format newer than this build's, say), or
/// one that does not follow (a Rust Rounds week's revision that rewrites a
/// ticket, C2565), leaves the week as the revision before it, which is kept;
/// a week none of whose files reads is left out.
#[must_use]
pub fn current_revisions<T>(held: Vec<HeldWeek>, mut read: impl FnMut(&HeldWeek) -> Option<T>, mut follows: impl FnMut(&HeldWeek, &HeldWeek) -> bool) -> Vec<(HeldWeek, T)> {
	let mut current: Vec<(HeldWeek, T)> = Vec::new();
	let mut files = held.into_iter().peekable();
	while let Some(newest) = files.next() {
		// One week's files, newest first as given, read oldest first.
		let id = newest.id.clone();
		let mut week = vec![newest];
		while let Some(file) = files.next_if(|file| file.id == id) {
			week.push(file);
		}
		let mut standing: Option<(HeldWeek, T)> = None;
		for file in week.into_iter().rev() {
			let Some(read) = read(&file) else { continue };
			if standing.as_ref().is_none_or(|(before, _)| follows(before, &file)) {
				standing = Some((file, read));
			}
		}
		current.extend(standing);
	}
	current
}

/// Every file of the newest `limit` weeks of mock interview `subject` holds.
///
/// Newest first (paulgsc/some-ui#2935, IW4); every week's for a negative
/// `limit`. A week of mock interview is never revised, so each week is one
/// file: a `-r<N>` name is not read as one (`WeekKind::revised`).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn interview_weeks(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<HeldWeek>, MailboxError> {
	weeks_named(conn, subject, WeekKind::Interview, WeekRange::Every, limit).await
}

/// What a real job step's mock interview session's name starts with
/// (paulgsc/some-ui#3844): `interview-week-step-<…>.json`, a week of mock
/// interview's prefix and the session id's `step-`
/// (`rust_round_repo::interview::is_step_id`).
const STEP_PREFIX: &str = "interview-week-step-";

/// The first name past every [`STEP_PREFIX`] name: `.` is the character
/// after `-`.
const STEP_PAST: &str = "interview-week-step.";

/// The newest `limit` real job steps' mock interview sessions `subject` holds.
///
/// Each a file under `interview-week-step-<…>.json` (paulgsc/some-ui#3844),
/// in the order the mailbox received them, newest first; every one for a
/// negative `limit`.
///
/// A step's id (`step-mail-18c2f`) says nothing of when it is, so unlike a
/// week's name it does not sort by time, and the mailbox's `seq` orders them.
/// **Bound: O(step files held).** The read is the range of step names
/// (`interview-week-step-` up to `interview-week-step.`, the character after
/// `-`), sorted by `seq` in memory with each body, so it visits every step
/// file the subject holds rather than only the newest `limit`. One file is
/// written per real, scheduled job step and kept, so this grows with a job
/// search: tens, not thousands. Only the phone's list reads it, never a
/// pass (the interview index finalizes a step from its open draft,
/// `file_host`'s `mailbox::index::interview`). Past that, it would need the
/// `(subject, folder, seq)` index read filtered by name instead.
///
/// The id is the name less `interview-week-` and `.json` (it starts at the
/// `step-` four characters before `STEP_PREFIX`'s end, so the SQL's `- 4`
/// holds while that prefix ends in `step-`); whether the body
/// says the same is the reader's to check.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn interview_steps(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<HeldWeek>, MailboxError> {
	let steps = sqlx::query_as!(
		HeldWeek,
		r#"SELECT substr(name, length(?2) - 4, length(name) - length(?2)) AS "id!: String", 1 AS "revision!: i64", sha256 AS "sha256!: String", pulled_at AS "pulled_at!: String", body AS "body!: Vec<u8>"
		   FROM mailbox_item
		   WHERE subject_id = ?1 AND folder = 'brief' AND name > ?2 AND name < ?3 AND name GLOB ?2 || '?*.json'
		   ORDER BY seq DESC
		   LIMIT ?4"#,
		subject,
		STEP_PREFIX,
		STEP_PAST,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(steps)
}

/// An outcome the Jobs routine read in mail, held in `outcome` and not yet
/// in the Jobs record (paulgsc/some-ui#3789).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingOutcome {
	pub name: String,
	/// The file as the mailbox held it.
	pub body: Vec<u8>,
}

/// The schema of an application read in mail.
///
/// What one is put to the `outcome` folder as (paulgsc/some-ui
/// `packages/job-desk`). The folder holds what the mail pass read: these,
/// which never wait, the outcomes (`some-ui.job-outcome/1`), which may wait
/// on their application, and the replies waiting on the owner
/// (`some-ui.job-waiting/1`), which never wait.
pub const APPLICATION_SCHEMA: &str = "some-ui.job-application/1";

/// The schema of a reply read in mail that waits on the owner and matches
/// no application.
pub const WAITING_SCHEMA: &str = "some-ui.job-waiting/1";

/// The schema of how a next step the owner left owed settled.
///
/// As the Jobs routine's mail pass found it past the step's day
/// (paulgsc/some-ui#3789, JOBMAIL-ACT). Put to the same folder, recorded as
/// it is kept, and never waits: never an outcome.
pub const STEP_SCHEMA: &str = "some-ui.job-step/1";

/// The schema of what one message says of an appointment an ask led to.
///
/// Put to the same folder by the mail pass (paulgsc/some-ui#4550), one a
/// message, recorded as it is kept, and never waits: never an outcome.
pub const BOOKING_SCHEMA: &str = "some-ui.job-booking/1";

/// The schema of news that an application goes on, asking nothing.
///
/// Put to the same folder by the mail pass (paulgsc/some-ui#4607), recorded
/// as it is kept, and never waits: never an outcome, though it names its
/// application as one does.
pub const GOING_ON_SCHEMA: &str = "some-ui.job-going-on/1";

/// The oldest `limit` held outcomes the mailbox poller can record now, of
/// every posting, or of the one `fingerprint` names.
///
/// Those `subject` holds in `outcome`, but an application
/// ([`APPLICATION_SCHEMA`]) or news that one goes on ([`GOING_ON_SCHEMA`]),
/// that the Jobs record holds no event under the id of, and whose posting it
/// now holds an application for (a `taken` event with the same fingerprint, or
/// an `applied` one the routine read in mail). One kept before its application
/// reached home waits here until it does.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn waiting_outcomes(conn: &mut SqliteConnection, subject: &str, fingerprint: Option<&str>, limit: i64) -> Result<Vec<WaitingOutcome>, MailboxError> {
	let waiting = sqlx::query_as!(
		WaitingOutcome,
		r#"WITH held AS (
		     SELECT name, seq, body, CAST(body AS TEXT) AS text
		     FROM mailbox_item
		     WHERE subject_id = ?1 AND folder = 'outcome'
		   )
		   , read AS (
		     SELECT name, seq, body,
		       CASE WHEN json_valid(text) THEN json_extract(text, '$.schema') END AS schema,
		       CASE WHEN json_valid(text) THEN json_extract(text, '$.id') END AS id,
		       CASE WHEN json_valid(text) THEN json_extract(text, '$.fingerprint') END AS fingerprint
		     FROM held
		   )
		   SELECT name AS "name!: String", body AS "body!: Vec<u8>"
		   FROM read
		   WHERE id IS NOT NULL AND schema IS NOT ?4 AND schema IS NOT ?5
		     AND (?3 IS NULL OR fingerprint = ?3)
		     AND NOT EXISTS (SELECT 1 FROM jobs_event
		       WHERE subject_id = ?1 AND event_id = read.id)
		     AND EXISTS (SELECT 1 FROM jobs_event
		       WHERE subject_id = ?1 AND json_extract(body, '$.type') IN ('taken', 'applied')
		         AND json_extract(body, '$.fingerprint') = read.fingerprint)
		   ORDER BY seq
		   LIMIT ?2"#,
		subject,
		limit,
		fingerprint,
		APPLICATION_SCHEMA,
		GOING_ON_SCHEMA
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(waiting)
}

/// How many outcomes `subject` holds that are not recorded yet.
///
/// Those it holds in `outcome` that the Jobs record holds no event under the
/// id of, whether waiting on their application or on a pass to record them.
/// An application, a waiting reply, a step settled, a booking or news that an
/// application goes on is never one: each is recorded as it is kept, or kept
/// and never recorded.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn outcomes_unrecorded(conn: &mut SqliteConnection, subject: &str) -> Result<i64, MailboxError> {
	let count = sqlx::query_scalar!(
		r#"SELECT COUNT(*) AS "count!: i64" FROM mailbox_item
		   WHERE subject_id = ?1 AND folder = 'outcome'
		     AND (CASE WHEN json_valid(CAST(mailbox_item.body AS TEXT))
		       THEN json_extract(CAST(mailbox_item.body AS TEXT), '$.schema') END) IS NOT ?2
		     AND (CASE WHEN json_valid(CAST(mailbox_item.body AS TEXT))
		       THEN json_extract(CAST(mailbox_item.body AS TEXT), '$.schema') END) IS NOT ?3
		     AND (CASE WHEN json_valid(CAST(mailbox_item.body AS TEXT))
		       THEN json_extract(CAST(mailbox_item.body AS TEXT), '$.schema') END) IS NOT ?4
		     AND (CASE WHEN json_valid(CAST(mailbox_item.body AS TEXT))
		       THEN json_extract(CAST(mailbox_item.body AS TEXT), '$.schema') END) IS NOT ?5
		     AND (CASE WHEN json_valid(CAST(mailbox_item.body AS TEXT))
		       THEN json_extract(CAST(mailbox_item.body AS TEXT), '$.schema') END) IS NOT ?6
		     AND NOT EXISTS (SELECT 1 FROM jobs_event
		       WHERE jobs_event.subject_id = ?1
		         AND jobs_event.event_id = CASE WHEN json_valid(CAST(mailbox_item.body AS TEXT))
		           THEN json_extract(CAST(mailbox_item.body AS TEXT), '$.id') END)"#,
		subject,
		APPLICATION_SCHEMA,
		WAITING_SCHEMA,
		STEP_SCHEMA,
		BOOKING_SCHEMA,
		GOING_ON_SCHEMA
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(count)
}

/// The kinds of week whose files ride `brief` under a week's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WeekKind {
	/// `rust-week-<id>.json` (`rust_round_repo::week::MAILBOX_PREFIX`).
	RustRounds,
	/// `interview-week-<id>.json` (`rust_round_repo::interview::MAILBOX_PREFIX`,
	/// paulgsc/some-ui#2935).
	Interview,
}

impl WeekKind {
	/// What its files' names start with: lowercase ASCII words each ending
	/// in `-`, so a byte is a character and no `GLOB` character is in it.
	const fn prefix(self) -> &'static str {
		match self {
			Self::RustRounds => "rust-week-",
			Self::Interview => "interview-week-",
		}
	}

	/// Whether the routine revises a week of this kind (`-r<N>`): only Rust
	/// Rounds (RR34, C2564). paulgsc/some-ui's mailbox takes no revision of a
	/// week of mock interview, and no reader of one expects any, so such a
	/// name is never read as a week.
	const fn revised(self) -> bool {
		matches!(self, Self::RustRounds)
	}
}

/// Every file of the newest `limit` weeks `subject` holds in `brief`.
///
/// Newest week first and each week's newest revision first; every week's for
/// a negative `limit`.
///
/// A week is `<prefix>YYYY-wNN.json`, revision 1, and a revision of it
/// `<prefix>YYYY-wNN-r<N>.json`, N from 2 with no leading zero and at most
/// six digits (`rust_round_repo::revision`, RR34 C2564). Every revision is
/// kept, and the newest that reads and follows the one before it is the
/// week's current body ([`current_revisions`]). Another name in the range (an `-r1`, an `-r02`) is
/// no revision, and is left out as any misnamed file is.
///
/// `ids` bounds the read to a range of names: every week's (`prefix` up to
/// `prefix` and `:`, the character after the digits), or one week's (`id`'s
/// name stem up to it and `/`, the character after `-` and `.`). It is read
/// off the primary key's range, however many other files `brief` holds.
/// **Bound: O(week files in the range).** Each week's files sort together,
/// and the read visits each once, which a year's 52 weeks and their few
/// revisions keep small; the bodies it answers are those of the `limit`
/// weeks' files alone.
///
/// # Errors
/// Any `sqlx` failure.
async fn weeks_named(conn: &mut SqliteConnection, subject: &str, kind: WeekKind, ids: WeekRange<'_>, limit: i64) -> Result<Vec<HeldWeek>, MailboxError> {
	let prefix = kind.prefix();
	let (from, to) = match ids {
		WeekRange::Every => (String::from(prefix), String::from(prefix) + ":"),
		WeekRange::One(id) => (String::from(prefix) + id, String::from(prefix) + id + "/"),
	};
	let first = String::from(prefix) + "[0-9][0-9][0-9][0-9]-w[0-9][0-9].json";
	// Only a kind that is revised has a revision's name read at all.
	let revised = kind.revised().then(|| String::from(prefix) + "[0-9][0-9][0-9][0-9]-w[0-9][0-9]-r[1-9]*.json");
	// `at` is where the id starts, from 1, and `plain` the length of a
	// revision 1's name: the prefix, `YYYY-wNN` and `.json`.
	let weeks = sqlx::query_as!(
		HeldWeek,
		r#"WITH sizes AS (SELECT length(?4) + 1 AS at, length(?4) + 13 AS plain),
		   named AS (
		     SELECT substr(name, sizes.at, 8) AS id,
		       CASE WHEN length(name) = sizes.plain THEN 1
		         ELSE CAST(substr(name, sizes.at + 10, length(name) - sizes.plain - 2) AS INTEGER) END AS revision,
		       sha256, pulled_at, body
		     FROM mailbox_item, sizes
		     WHERE subject_id = ?1 AND folder = 'brief' AND name > ?2 AND name < ?3
		       AND (name GLOB ?5
		         OR (?6 IS NOT NULL AND name GLOB ?6
		           AND length(name) - sizes.plain - 2 BETWEEN 1 AND 6
		           AND substr(name, sizes.at + 10, length(name) - sizes.plain - 2) NOT GLOB '*[^0-9]*'
		           AND CAST(substr(name, sizes.at + 10, length(name) - sizes.plain - 2) AS INTEGER) >= 2))
		   ),
		   weeks AS (
		     SELECT DISTINCT id FROM named ORDER BY id DESC LIMIT ?7
		   )
		   SELECT id AS "id!: String", revision AS "revision!: i64", sha256 AS "sha256!: String",
		     pulled_at AS "pulled_at!: String", body AS "body!: Vec<u8>"
		   FROM named
		   WHERE id IN (SELECT id FROM weeks)
		   ORDER BY id DESC, revision DESC"#,
		subject,
		from,
		to,
		prefix,
		first,
		revised,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(weeks)
}

/// Which weeks [`weeks_named`] reads.
#[derive(Debug, Clone, Copy)]
enum WeekRange<'a> {
	/// Every week of its kind.
	Every,
	/// The week `id`, `2026-w46`, alone.
	One(&'a str),
}

/// One Rust Rounds essay file home holds, whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldEssay {
	/// Its name in `brief`: `rust-essay-<week>.json`, or a correction's
	/// `rust-essay-<week>-r<N>.json` (`rust_round_repo::essay::parse_name`
	/// reads it).
	pub name: String,
	/// When home read it.
	pub pulled_at: String,
	/// The essay as the mailbox held it.
	pub body: Vec<u8>,
}

/// Every Rust Rounds essay file `subject` holds, each revision of a week
/// included (paulgsc/some-ui#2691, RR16; C72: a correction is a new name,
/// `-r<N>`, never a replacement), by name.
///
/// An essay is tens of KiB and comes once a week, so all are read; the
/// caller picks each week's newest revision and checks it reads as its name.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn rust_essays(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<HeldEssay>, MailboxError> {
	let essays = sqlx::query_as!(
		HeldEssay,
		r#"SELECT name AS "name!: String", pulled_at AS "pulled_at!: String", body AS "body!: Vec<u8>"
		   FROM mailbox_item
		   WHERE subject_id = ?1 AND folder = 'brief' AND name GLOB 'rust-essay-[0-9][0-9][0-9][0-9]-w[0-9][0-9]*.json'
		   ORDER BY name"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(essays)
}

/// The weeks `subject` holds any revision of a Rust Rounds essay of, by name
/// alone ([`rust_essays`] reads them whole), oldest first, each once.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn rust_essay_weeks(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<String>, MailboxError> {
	let weeks = sqlx::query_scalar!(
		r#"SELECT DISTINCT substr(name, 12, 8) AS "id!: String"
		   FROM mailbox_item
		   WHERE subject_id = ?1 AND folder = 'brief'
		     AND (name GLOB 'rust-essay-[0-9][0-9][0-9][0-9]-w[0-9][0-9].json' OR name GLOB 'rust-essay-[0-9][0-9][0-9][0-9]-w[0-9][0-9]-r[1-9]*.json')
		   ORDER BY 1"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(weeks)
}

/// How many accounts hold an essay (any revision) of `week`: the drive keys
/// an essay's files by its week alone, so a week more than one holds is
/// none of theirs to reach (`file_host`'s `rust_essays`).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn rust_essay_holders(conn: &mut SqliteConnection, week: &str) -> Result<i64, MailboxError> {
	let base = String::from("rust-essay-") + week + ".json";
	let revised = String::from("rust-essay-") + week + "-r[1-9]*.json";
	let holders = sqlx::query_scalar!(
		r#"SELECT COUNT(DISTINCT subject_id) AS "n!: i64" FROM mailbox_item
		   WHERE folder = 'brief' AND (name = ?1 OR name GLOB ?2)"#,
		base,
		revised
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(holders)
}

/// Every essay file of a week of mock interview `subject` holds.
///
/// IW6, paulgsc/some-ui#2937, by [`rust_essays`]' rules: each revision of a week
/// included (RR16, paulgsc/some-ui#2691; C72: a correction is a new name,
/// `-r<N>`, never a replacement), by name.
///
/// An essay is tens of KiB and comes once a week, so all are read; the
/// caller picks each week's newest revision and checks it reads as its name.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn interview_essays(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<HeldEssay>, MailboxError> {
	let essays = sqlx::query_as!(
		HeldEssay,
		r#"SELECT name AS "name!: String", pulled_at AS "pulled_at!: String", body AS "body!: Vec<u8>"
		   FROM mailbox_item
		   WHERE subject_id = ?1 AND folder = 'brief' AND name GLOB 'interview-essay-[0-9][0-9][0-9][0-9]-w[0-9][0-9]*.json'
		   ORDER BY name"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(essays)
}

/// The weeks `subject` holds any revision of a mock interview essay of, by name
/// alone ([`interview_essays`] reads them whole), oldest first, each once.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn interview_essay_weeks(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<String>, MailboxError> {
	let weeks = sqlx::query_scalar!(
		r#"SELECT DISTINCT substr(name, 17, 8) AS "id!: String"
		   FROM mailbox_item
		   WHERE subject_id = ?1 AND folder = 'brief'
		     AND (name GLOB 'interview-essay-[0-9][0-9][0-9][0-9]-w[0-9][0-9].json' OR name GLOB 'interview-essay-[0-9][0-9][0-9][0-9]-w[0-9][0-9]-r[1-9]*.json')
		   ORDER BY 1"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(weeks)
}

/// How many accounts hold an essay (any revision) of `week`: the drive keys
/// an essay's files by its week alone, so a week more than one holds is
/// none of theirs to reach (`file_host`'s `rust_essays`).
///
/// # Errors
/// Any `sqlx` failure.
pub async fn interview_essay_holders(conn: &mut SqliteConnection, week: &str) -> Result<i64, MailboxError> {
	let base = String::from("interview-essay-") + week + ".json";
	let revised = String::from("interview-essay-") + week + "-r[1-9]*.json";
	let holders = sqlx::query_scalar!(
		r#"SELECT COUNT(DISTINCT subject_id) AS "n!: i64" FROM mailbox_item
		   WHERE folder = 'brief' AND (name = ?1 OR name GLOB ?2)"#,
		base,
		revised
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(holders)
}

/// What a Quickfire set's name starts with
/// (`rust_round_repo::quickfire::MAILBOX_PREFIX`, paulgsc/some-ui#4472).
const QUICKFIRE_PREFIX: &str = "quickfire-set-";

/// The first name past every [`QUICKFIRE_PREFIX`] name: `.` is the character
/// after `-`.
const QUICKFIRE_PAST: &str = "quickfire-set.";

/// The newest `limit` Quickfire sets `subject` holds.
///
/// Each a file under `quickfire-set-<week>-<topic>.json`, newest week first,
/// then by topic; every one for a negative `limit`. A set is never revised,
/// so each is one file. Whether the body says what its name does is the
/// reader's to check.
///
/// It walks the primary key's range of set names backwards, so it reads no
/// more sets than `limit`, however many `brief` holds.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn quickfire_sets(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<HeldWeek>, MailboxError> {
	let mut sets = sqlx::query_as!(
		HeldWeek,
		r#"SELECT substr(name, length(?2) + 1, length(name) - length(?2) - 5) AS "id!: String", 1 AS "revision!: i64", sha256 AS "sha256!: String", pulled_at AS "pulled_at!: String", body AS "body!: Vec<u8>"
		   FROM mailbox_item
		   WHERE subject_id = ?1 AND folder = 'brief' AND name > ?2 AND name < ?3
		     AND name GLOB ?2 || '[0-9][0-9][0-9][0-9]-w[0-9][0-9]-?*.json'
		   ORDER BY name DESC
		   LIMIT ?4"#,
		subject,
		QUICKFIRE_PREFIX,
		QUICKFIRE_PAST,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	// The week is the id's first eight characters, which the `GLOB` holds.
	sets.sort_by(|a, b| b.id.get(..8).cmp(&a.id.get(..8)).then_with(|| a.id.cmp(&b.id)));
	Ok(sets)
}

/// The names of the Quickfire keys due to be archived, oldest set first.
///
/// One for each set `subject` has held since `cutoff` or before whose key
/// (`quickfire-key-<id>.json`, paulgsc/some-ui#4472) is not in
/// `mailbox_archive`. Home reads only its own tables here, so with none due a
/// pass makes no request for them (MI6): the range of set names, five a week,
/// and one probe of the archive's key for each.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn quickfire_keys_due(conn: &mut SqliteConnection, subject: &str, cutoff: &str) -> Result<Vec<String>, MailboxError> {
	let due = sqlx::query_scalar!(
		r#"SELECT 'quickfire-key-' || substr(held.name, length(?2) + 1) AS "name!: String"
		   FROM mailbox_item AS held
		   WHERE held.subject_id = ?1 AND held.folder = 'brief' AND held.name > ?2 AND held.name < ?3 AND held.pulled_at <= ?4
		     AND NOT EXISTS (
		       SELECT 1 FROM mailbox_archive AS archived
		       WHERE archived.subject_id = held.subject_id AND archived.folder = 'quickfire-key'
		         AND archived.name = 'quickfire-key-' || substr(held.name, length(?2) + 1)
		     )
		   ORDER BY held.name"#,
		subject,
		QUICKFIRE_PREFIX,
		QUICKFIRE_PAST,
		cutoff
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(due)
}

/// One week home holds, whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeekFile {
	pub sha256: String,
	pub pulled_at: String,
	/// The week as the mailbox held it.
	pub body: Vec<u8>,
}

/// `subject`'s week named `name` in `brief`, if home holds it: a week of
/// Rust Rounds' or of mock interview's, or a Quickfire set, by its whole name.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn rust_week(conn: &mut SqliteConnection, subject: &str, name: &str) -> Result<Option<WeekFile>, MailboxError> {
	let week = sqlx::query_as!(
		WeekFile,
		"SELECT sha256, pulled_at, body FROM mailbox_item WHERE subject_id = ?1 AND folder = 'brief' AND name = ?2",
		subject,
		name
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(week)
}

/// The folder home's `LeetType` session logs go to.
pub const LEETYPE_LOG: &str = "leetype-log";

/// One `LeetType` session with events that arrived after the last log filed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
	/// The phone's id for the session.
	pub session: String,
	/// The highest `leetype_session_event` rowid among them: the mark its
	/// log records once filed.
	pub top: i64,
	/// When the newest of them reached home.
	pub last_written: String,
}

/// `subject`'s sessions with events above the high-water mark (the largest
/// `mailbox_leetype_log.through`, filed or refused), in the order their
/// newest event arrived, at most `limit`.
///
/// Every session home holds is finished: the phone sends a session only
/// once it is done with (docs/identity.md invariant 18). The caller files
/// them in this order and stops at the first one still arriving.
///
/// Two index probes and the new events alone: an idle pass reads no history
/// (`leetype_session_event_arrival`, `mailbox_leetype_log`'s primary key).
/// The arrival index is named in the query (`INDEXED BY`): after an
/// `ANALYZE` the planner would otherwise read the whole history through
/// `leetype_session_event_order`.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn unfiled_leetype_logs(conn: &mut SqliteConnection, subject: &str, limit: i64) -> Result<Vec<Due>, MailboxError> {
	let due = sqlx::query_as!(
		Due,
		r#"SELECT session_id AS "session!: String", MAX(rowid) AS "top!: i64", MAX(written_at) AS "last_written!: String"
		   FROM leetype_session_event INDEXED BY leetype_session_event_arrival
		   WHERE subject_id = ?1
		     AND rowid > (SELECT COALESCE(MAX(through), 0) FROM mailbox_leetype_log WHERE subject_id = ?1)
		   GROUP BY session_id
		   ORDER BY MAX(rowid)
		   LIMIT ?2"#,
		subject,
		limit
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(due)
}

/// The number `subject`'s next filed log of `session` takes, from 1.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn next_leetype_log_number(conn: &mut SqliteConnection, subject: &str, session: &str) -> Result<i64, MailboxError> {
	let last = sqlx::query_scalar!(
		r#"SELECT MAX(n) AS "n: i64" FROM mailbox_leetype_log WHERE subject_id = ?1 AND session_id = ?2 AND n IS NOT NULL"#,
		subject,
		session
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(last.unwrap_or(0) + 1)
}

/// The name a session's `n`th filed log goes under in the mailbox:
/// `log-<session>.json` for the first, `log-<session>.r<n>.json` after.
#[must_use]
pub fn leetype_log_name(session: &str, n: i64) -> String {
	if n <= 1 {
		String::from("log-") + session + ".json"
	} else {
		String::from("log-") + session + ".r" + &n.to_string() + ".json"
	}
}

/// Files `subject`'s log of `session` as number `n`, covering the events up
/// to rowid `through`.
///
/// The number and the mark go in `mailbox_leetype_log`, and `body`, as of
/// `now`, in `mailbox_outgoing` under [`leetype_log_name`], for the poller
/// to hand on.
///
/// Run it in one `BEGIN IMMEDIATE` transaction with
/// [`next_leetype_log_number`] and the read of the session's events, under
/// the deletion hold.
///
/// # Errors
/// [`MailboxError::Rewritten`] when that name already holds other bytes, and
/// [`MailboxError::Storage`] for any `sqlx` failure, a number taken
/// included.
pub async fn file_leetype_log(
	conn: &mut SqliteConnection,
	subject: &str,
	(session, n, through): (&str, i64, i64),
	(sha256, body): (&str, &[u8]),
	now: &str,
) -> Result<Change, MailboxError> {
	let written = sqlx::query!(
		"INSERT INTO mailbox_leetype_log (subject_id, session_id, through, n, decided_at)
		 SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		session,
		through,
		n,
		now
	)
	.execute(&mut *conn)
	.await?;
	if written.rows_affected() == 0 {
		return Ok(Change::NoAccount);
	}
	file_outgoing(conn, subject, LEETYPE_LOG, &leetype_log_name(session, n), sha256, body, now).await
}

/// Records that `subject`'s `session` could not be filed, and `why`
/// (`unreadable`, `no_file` or `too_big`), covering the events up to rowid
/// `through`, as of `now`.
///
/// Nothing goes to `mailbox_outgoing`, and nothing of the session's events
/// is touched: only the mailbox copy is skipped. The mark moves past it, so
/// it never holds back the sessions after it, and an event of it that
/// arrives later makes it due again.
///
/// Run it in the transaction that decided it, under the deletion hold.
///
/// # Errors
/// Any `sqlx` failure, a mark taken or a reason the table does not know
/// included.
pub async fn refuse_leetype_log(conn: &mut SqliteConnection, subject: &str, (session, through): (&str, i64), why: &str, now: &str) -> Result<Change, MailboxError> {
	let written = sqlx::query!(
		"INSERT INTO mailbox_leetype_log (subject_id, session_id, through, refused, decided_at)
		 SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM account WHERE subject_id = ?1)",
		subject,
		session,
		through,
		why,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(if written.rows_affected() == 0 { Change::NoAccount } else { Change::Added })
}

/// One file a routine's index is computed from: its name and bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldFile {
	pub name: String,
	pub body: Vec<u8>,
}

/// One transcript of a Jobs voice note the mailbox holds as home filed it:
/// its name there and the SHA-256 of its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldTranscript {
	pub name: String,
	pub sha256: String,
	/// When the mailbox first took it.
	pub taken_at: String,
}

/// Everything the Jobs index is computed from, each list by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobsInputs {
	/// Every digest home kept from `brief` (`digest-*.json`).
	pub digests: Vec<HeldFile>,
	/// Every decisions file the mailbox took from home as home filed it
	/// (`added` or `unchanged`): a refused or conflicting one is not there.
	pub decisions: Vec<HeldFile>,
	/// Every scouts file the mailbox took, likewise.
	pub scouts: Vec<HeldFile>,
	/// Every transcript of a Jobs voice note the mailbox took, likewise, of one
	/// the owner deleted since too: what was filed of it stays there.
	pub transcripts: Vec<HeldTranscript>,
	/// Every decisions file only Drive held that the routine put back in
	/// `brief` once (`decisions-*.json`; MB2's backfill, paulgsc/server#509).
	/// The mailbox takes only a name dated before 2026-11-04 there
	/// (`DRIVE_ONLY_ENDED`, paulgsc/some-ui#2393).
	pub backfill_decisions: Vec<HeldFile>,
	/// Every scouts file only Drive held, put back likewise (`scouts-*.json`).
	pub backfill_scouts: Vec<HeldFile>,
	/// Every outcome and application the mail pass read that home kept from
	/// `outcome` (`outcome-*.json`, `applied-*.json`).
	pub mail: Vec<HeldFile>,
	/// Every Jobs voice note the owner deleted, by its id: a transcript not
	/// filed before that never will be (paulgsc/server#1702).
	pub deleted: Vec<String>,
}

/// What the Jobs index for `subject` is computed from.
///
/// Read it in one transaction with [`jobs_as_of`], so both see one snapshot.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn jobs_inputs(conn: &mut SqliteConnection, subject: &str) -> Result<JobsInputs, MailboxError> {
	let digests = kept_items(conn, subject, "brief", "digest-").await?;
	let backfill_decisions = kept_items(conn, subject, "brief", "decisions-").await?;
	let backfill_scouts = kept_items(conn, subject, "brief", "scouts-").await?;
	let mut mail = kept_items(conn, subject, "outcome", "applied-").await?;
	mail.extend(kept_items(conn, subject, "outcome", "outcome-").await?);
	let decisions = taken_files(conn, subject, "decisions").await?;
	let scouts = taken_files(conn, subject, "scout").await?;
	// `CROSS JOIN` holds SQLite to reading the transcripts first, then each
	// one's file by its name. Left to choose, with no statistics kept, it reads
	// every transcript again for each file, on every pass (`jobs_as_of` too).
	let transcripts = sqlx::query_as!(
		HeldTranscript,
		r#"SELECT filed.name AS "name!: String", filed.sha256 AS "sha256!: String",
		          (SELECT MIN(took.handed_at) FROM mailbox_handed AS took
		           WHERE took.subject_id = filed.subject_id AND took.folder = filed.folder AND took.name = filed.name
		             AND took.answer IN ('added', 'unchanged')) AS "taken_at!: String"
		   FROM mailbox_transcript AS heard
		   CROSS JOIN mailbox_outgoing AS filed
		     ON filed.subject_id = heard.subject_id AND filed.folder = 'transcript'
		    AND filed.name = 'transcript-' || heard.note_id || '-' || heard.n || '.json'
		   WHERE heard.subject_id = ?1
		     AND (EXISTS (SELECT 1 FROM voice_note AS note WHERE note.subject_id = heard.subject_id AND note.note_id = heard.note_id AND note.of_kind = 'jobs')
		       OR EXISTS (SELECT 1 FROM voice_note_deletion AS gone WHERE gone.subject_id = heard.subject_id AND gone.note_id = heard.note_id AND gone.of_kind = 'jobs'))
		     AND EXISTS (
		       SELECT 1 FROM mailbox_handed AS handed
		       WHERE handed.subject_id = filed.subject_id AND handed.folder = filed.folder AND handed.name = filed.name
		         AND handed.answer IN ('added', 'unchanged')
		     )
		   ORDER BY filed.name"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	let deleted = sqlx::query_scalar!(
		"SELECT note_id FROM voice_note_deletion WHERE subject_id = ?1 AND of_kind = 'jobs' ORDER BY note_id",
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(JobsInputs {
		digests,
		decisions,
		scouts,
		transcripts,
		backfill_decisions,
		backfill_scouts,
		mail,
		deleted,
	})
}

/// `subject`'s files kept from `folder` whose names start with `prefix`, by name.
async fn kept_items(conn: &mut SqliteConnection, subject: &str, folder: &str, prefix: &str) -> Result<Vec<HeldFile>, MailboxError> {
	let files = sqlx::query_as!(
		HeldFile,
		"SELECT name, body FROM mailbox_item
		 WHERE subject_id = ?1 AND folder = ?2 AND substr(name, 1, length(?3)) = ?3 AND name GLOB '*.json'
		 ORDER BY name",
		subject,
		folder,
		prefix
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(files)
}

/// `subject`'s files filed in `folder` that the mailbox took as home filed
/// them (`added` or `unchanged`), by name.
async fn taken_files(conn: &mut SqliteConnection, subject: &str, folder: &str) -> Result<Vec<HeldFile>, MailboxError> {
	let files = sqlx::query_as!(
		HeldFile,
		"SELECT filed.name, filed.body FROM mailbox_outgoing AS filed
		 WHERE filed.subject_id = ?1 AND filed.folder = ?2
		   AND EXISTS (
		     SELECT 1 FROM mailbox_handed AS handed
		     WHERE handed.subject_id = filed.subject_id AND handed.folder = filed.folder AND handed.name = filed.name
		       AND handed.answer IN ('added', 'unchanged')
		   )
		 ORDER BY filed.name",
		subject,
		folder
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(files)
}

/// When home last took in something the Jobs index counts, or `None`.
///
/// That is a digest it read (or a decisions or scouts file the routine's
/// backfill put in `brief`; never another kind of file there, such as a
/// list of the takes Drive holds, which the index does not count), an outcome
/// or application the mail pass read, the mailbox's answer taking a decisions
/// file, a scouts file or a Jobs note's transcript home handed it, or the
/// owner deleting a Jobs note. Every
/// input [`jobs_inputs`] reads arrives with a time at least this, so an index
/// stamped with it (`asOf`) is out of date exactly when this moves.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn jobs_as_of(conn: &mut SqliteConnection, subject: &str) -> Result<Option<String>, MailboxError> {
	let at = sqlx::query_scalar!(
		r#"SELECT MAX(at) AS "at?: String" FROM (
		     SELECT pulled_at AS at FROM mailbox_item WHERE subject_id = ?1 AND folder = 'brief'
		       AND (substr(name, 1, 7) = 'digest-' OR substr(name, 1, 10) = 'decisions-' OR substr(name, 1, 7) = 'scouts-')
		     UNION ALL
		     SELECT pulled_at AS at FROM mailbox_item WHERE subject_id = ?1 AND folder = 'outcome'
		       AND (substr(name, 1, 8) = 'outcome-' OR substr(name, 1, 8) = 'applied-')
		     UNION ALL
		     SELECT handed_at AS at FROM mailbox_handed
		     WHERE subject_id = ?1 AND folder IN ('decisions', 'scout') AND answer IN ('added', 'unchanged')
		     UNION ALL
		     SELECT handed.handed_at AS at
		     FROM mailbox_transcript AS heard
		     CROSS JOIN mailbox_handed AS handed
		       ON handed.subject_id = heard.subject_id AND handed.folder = 'transcript'
		      AND handed.name = 'transcript-' || heard.note_id || '-' || heard.n || '.json'
		      AND handed.answer IN ('added', 'unchanged')
		     WHERE heard.subject_id = ?1
		       AND (EXISTS (SELECT 1 FROM voice_note AS note WHERE note.subject_id = heard.subject_id AND note.note_id = heard.note_id AND note.of_kind = 'jobs')
		         OR EXISTS (SELECT 1 FROM voice_note_deletion AS gone WHERE gone.subject_id = heard.subject_id AND gone.note_id = heard.note_id AND gone.of_kind = 'jobs'))
		     UNION ALL
		     SELECT deleted_at AS at FROM voice_note_deletion WHERE subject_id = ?1 AND of_kind = 'jobs'
		   )"#,
		subject
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(at)
}

/// One lesson home kept from the reflections routine: a word set or a drama.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldLesson {
	pub name: String,
	/// The mailbox's sequence number for it.
	pub seq: i64,
	/// When home took it in, within a pass of the routine's put.
	pub pulled_at: String,
	pub body: Vec<u8>,
}

/// One file home filed and the mailbox took, with when it took it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenFile {
	pub name: String,
	pub body: Vec<u8>,
	/// When the mailbox answered taking it: its `putAt` there, within a
	/// request's time.
	pub handed_at: String,
}

/// One voice note said for a reflection or a drama prompt that home holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldNote {
	pub note_id: String,
	/// `reflection` or `scene`.
	pub of_kind: String,
	/// A reflection's session, or what a scene note was said for.
	pub of_ref: String,
	pub recorded_at: String,
	/// When home took it.
	pub stored_at: String,
	/// Whether the newest of its transcripts the mailbox took has words.
	pub heard: bool,
	/// When the mailbox first took a transcript of it with words.
	pub words_at: Option<String>,
}

/// Everything the reflections index is computed from, each list in a fixed
/// order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReflectionsInputs {
	/// Every word set home kept from `scene`, by `seq`.
	pub scenes: Vec<HeldLesson>,
	/// Every drama home kept from `drama`, by `seq`.
	pub dramas: Vec<HeldLesson>,
	/// Every reflections run's record home kept that names what Drive answered
	/// (`answeredInDrive`), by `seq`.
	pub runs: Vec<HeldLesson>,
	/// Every written reflection the mailbox took as home filed it and home
	/// has not archived, by name.
	pub reflections: Vec<TakenFile>,
	/// Every drama prompt the mailbox took likewise, by name.
	pub prompts: Vec<TakenFile>,
	/// The newest list of opened lessons the mailbox took and home has not
	/// archived, by name (each is named for when home filed it).
	pub opened: Option<TakenFile>,
	/// Every reflection or scene voice note home holds and the owner has not
	/// set aside, by when it was recorded and its id.
	pub notes: Vec<HeldNote>,
	/// Every transcript of one of those notes the mailbox took, by name.
	pub transcripts: Vec<HeldTranscript>,
	/// Every reflection or scene note the owner set aside or deleted, by id: out of
	/// `notes` and `transcripts`, and out of what a prompt waits on.
	pub set_aside: Vec<String>,
}

/// What the reflections index for `subject` is computed from.
///
/// Read it in one transaction with [`reflections_as_of`], so both see one
/// snapshot.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn reflections_inputs(conn: &mut SqliteConnection, subject: &str) -> Result<ReflectionsInputs, MailboxError> {
	let scenes = held_lessons(conn, subject, "scene").await?;
	let dramas = held_lessons(conn, subject, "drama").await?;
	let runs = runs_naming_drive(conn, subject).await?;
	let reflections = taken_live(conn, subject, "reflection").await?;
	let prompts = taken_live(conn, subject, "prompt").await?;
	let opened = taken_live(conn, subject, "opened").await?.pop();
	// `CROSS JOIN` keeps SQLite starting from the note: with no statistics it
	// starts from every transcript ever handed over, for each note.
	let notes = sqlx::query_as!(
		HeldNote,
		r#"SELECT note_id, of_kind, of_ref, recorded_at, stored_at,
		          COALESCE((SELECT CASE WHEN json_valid(CAST(filed.body AS TEXT)) THEN json_extract(CAST(filed.body AS TEXT), '$.text') <> '' END
		           FROM mailbox_transcript AS heard
		           JOIN mailbox_outgoing AS filed
		             ON filed.subject_id = heard.subject_id AND filed.folder = 'transcript'
		            AND filed.name = 'transcript-' || heard.note_id || '-' || heard.n || '.json'
		           WHERE heard.subject_id = note.subject_id AND heard.note_id = note.note_id
		             AND EXISTS (
		               SELECT 1 FROM mailbox_handed AS handed
		               WHERE handed.subject_id = filed.subject_id AND handed.folder = filed.folder AND handed.name = filed.name
		                 AND handed.answer IN ('added', 'unchanged')
		             )
		           ORDER BY heard.n DESC LIMIT 1), 0) AS "heard!: bool",
		          (SELECT MIN(took.handed_at)
		           FROM mailbox_transcript AS spoken
		           CROSS JOIN mailbox_outgoing AS filed
		             ON filed.subject_id = spoken.subject_id AND filed.folder = 'transcript'
		            AND filed.name = 'transcript-' || spoken.note_id || '-' || spoken.n || '.json'
		           CROSS JOIN mailbox_handed AS took
		             ON took.subject_id = filed.subject_id AND took.folder = filed.folder AND took.name = filed.name
		            AND took.answer IN ('added', 'unchanged')
		           WHERE spoken.subject_id = note.subject_id AND spoken.note_id = note.note_id
		             AND CASE WHEN json_valid(CAST(filed.body AS TEXT)) THEN json_extract(CAST(filed.body AS TEXT), '$.text') <> '' END) AS "words_at?: String"
		   FROM voice_note AS note
		   WHERE subject_id = ?1 AND of_kind IN ('reflection', 'scene')
		     AND NOT EXISTS (
		       SELECT 1 FROM voice_note_set_aside AS aside
		       WHERE aside.subject_id = note.subject_id AND aside.note_id = note.note_id
		     )
		   ORDER BY recorded_at, note_id"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	let set_aside = sqlx::query_scalar!(
		r#"SELECT aside.note_id AS "note_id!: String" FROM voice_note_set_aside AS aside
		   JOIN voice_note AS note ON note.subject_id = aside.subject_id AND note.note_id = aside.note_id
		   WHERE aside.subject_id = ?1 AND note.of_kind IN ('reflection', 'scene')
		   UNION
		   SELECT gone.note_id FROM voice_note_deletion AS gone
		   WHERE gone.subject_id = ?1 AND gone.of_kind IN ('reflection', 'scene')
		     AND NOT EXISTS (SELECT 1 FROM voice_note AS note WHERE note.subject_id = gone.subject_id AND note.note_id = gone.note_id)
		   ORDER BY 1"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	let transcripts = sqlx::query_as!(
		HeldTranscript,
		r#"SELECT filed.name AS "name!: String", filed.sha256 AS "sha256!: String",
		          (SELECT MIN(took.handed_at) FROM mailbox_handed AS took
		           WHERE took.subject_id = filed.subject_id AND took.folder = filed.folder AND took.name = filed.name
		             AND took.answer IN ('added', 'unchanged')) AS "taken_at!: String"
		   FROM mailbox_transcript AS heard
		   JOIN voice_note AS note ON note.subject_id = heard.subject_id AND note.note_id = heard.note_id
		   JOIN mailbox_outgoing AS filed
		     ON filed.subject_id = heard.subject_id AND filed.folder = 'transcript'
		    AND filed.name = 'transcript-' || heard.note_id || '-' || heard.n || '.json'
		   WHERE heard.subject_id = ?1 AND note.of_kind IN ('reflection', 'scene')
		     AND NOT EXISTS (
		       SELECT 1 FROM voice_note_set_aside AS aside
		       WHERE aside.subject_id = heard.subject_id AND aside.note_id = heard.note_id
		     )
		     AND EXISTS (
		       SELECT 1 FROM mailbox_handed AS handed
		       WHERE handed.subject_id = filed.subject_id AND handed.folder = filed.folder AND handed.name = filed.name
		         AND handed.answer IN ('added', 'unchanged')
		     )
		   ORDER BY filed.name"#,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(ReflectionsInputs {
		scenes,
		dramas,
		runs,
		reflections,
		prompts,
		opened,
		notes,
		transcripts,
		set_aside,
	})
}

/// `subject`'s records of the reflections routine's runs that name what Drive
/// answered, by `seq`.
async fn runs_naming_drive(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<HeldLesson>, MailboxError> {
	let runs = sqlx::query_as!(
		HeldLesson,
		"SELECT name, seq, pulled_at, body FROM mailbox_item
		 WHERE subject_id = ?1 AND folder = 'run' AND substr(name, 1, 16) = 'run-reflections-'
		   AND instr(CAST(body AS TEXT), '\"answeredInDrive\"') > 0
		 ORDER BY seq",
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(runs)
}

/// `subject`'s lessons kept from `folder` (`scene` or `drama`), by `seq`.
async fn held_lessons(conn: &mut SqliteConnection, subject: &str, folder: &str) -> Result<Vec<HeldLesson>, MailboxError> {
	let lessons = sqlx::query_as!(
		HeldLesson,
		"SELECT name, seq, pulled_at, body FROM mailbox_item WHERE subject_id = ?1 AND folder = ?2 ORDER BY seq",
		subject,
		folder
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(lessons)
}

/// `subject`'s files filed in `folder` that the mailbox took as home filed
/// them (`added` or `unchanged`) and home has not archived, by name, each
/// with when the mailbox first took it.
///
/// `!`: both columns are NOT NULL, which sqlx 0.9 does not see past the GROUP
/// BY. (A NULL would be read as empty: only the schema rules it out.)
async fn taken_live(conn: &mut SqliteConnection, subject: &str, folder: &str) -> Result<Vec<TakenFile>, MailboxError> {
	let files = sqlx::query_as!(
		TakenFile,
		r#"SELECT filed.name AS "name!", filed.body AS "body!", MIN(handed.handed_at) AS "handed_at!: String"
		   FROM mailbox_outgoing AS filed
		   JOIN mailbox_handed AS handed
		     ON handed.subject_id = filed.subject_id AND handed.folder = filed.folder AND handed.name = filed.name
		    AND handed.answer IN ('added', 'unchanged')
		   WHERE filed.subject_id = ?1 AND filed.folder = ?2
		     AND NOT EXISTS (
		       SELECT 1 FROM mailbox_archive AS archived
		       WHERE archived.subject_id = filed.subject_id AND archived.folder = filed.folder AND archived.name = filed.name
		     )
		   GROUP BY filed.name, filed.body
		   ORDER BY filed.name"#,
		subject,
		folder
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(files)
}

/// When home last took in something the reflections index counts, or `None`.
///
/// That is a word set or a drama it read, or a run's record naming what Drive
/// answered; the mailbox's answer taking a written reflection, a drama prompt or a list of opened lessons home handed
/// it, or home archiving one of those; a reflection or scene voice note
/// reaching home, or the owner setting one aside or deleting it; or the
/// mailbox's answer taking one's transcript. Every input
/// [`reflections_inputs`] reads arrives (or, archived or set aside, leaves)
/// with a time at least this, so an index stamped with it (`asOf`) is out of
/// date exactly when this moves.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn reflections_as_of(conn: &mut SqliteConnection, subject: &str) -> Result<Option<String>, MailboxError> {
	let at = sqlx::query_scalar!(
		r#"SELECT MAX(at) AS "at?: String" FROM (
		     SELECT pulled_at AS at FROM mailbox_item WHERE subject_id = ?1 AND folder IN ('scene', 'drama')
		     UNION ALL
		     SELECT pulled_at AS at FROM mailbox_item
		     WHERE subject_id = ?1 AND folder = 'run' AND substr(name, 1, 16) = 'run-reflections-'
		       AND instr(CAST(body AS TEXT), '"answeredInDrive"') > 0
		     UNION ALL
		     SELECT handed_at AS at FROM mailbox_handed
		     WHERE subject_id = ?1 AND folder IN ('reflection', 'prompt', 'opened') AND answer IN ('added', 'unchanged')
		     UNION ALL
		     SELECT kept_at AS at FROM mailbox_archive WHERE subject_id = ?1 AND folder IN ('reflection', 'prompt', 'opened')
		     UNION ALL
		     SELECT stored_at AS at FROM voice_note WHERE subject_id = ?1 AND of_kind IN ('reflection', 'scene')
		     UNION ALL
		     SELECT handed.handed_at AS at
		     FROM mailbox_transcript AS heard
		     JOIN voice_note AS note ON note.subject_id = heard.subject_id AND note.note_id = heard.note_id
		     JOIN mailbox_handed AS handed
		       ON handed.subject_id = heard.subject_id AND handed.folder = 'transcript'
		      AND handed.name = 'transcript-' || heard.note_id || '-' || heard.n || '.json'
		      AND handed.answer IN ('added', 'unchanged')
		     WHERE heard.subject_id = ?1 AND note.of_kind IN ('reflection', 'scene')
		     UNION ALL
		     SELECT aside.stored_at AS at
		     FROM voice_note_set_aside AS aside
		     JOIN voice_note AS note ON note.subject_id = aside.subject_id AND note.note_id = aside.note_id
		     WHERE aside.subject_id = ?1 AND note.of_kind IN ('reflection', 'scene')
		     UNION ALL
		     SELECT deleted_at AS at FROM voice_note_deletion WHERE subject_id = ?1 AND of_kind IN ('reflection', 'scene')
		   )"#,
		subject
	)
	.fetch_one(&mut *conn)
	.await?;
	Ok(at)
}

#[cfg(test)]
mod tests {
	use super::{
		archived_body, briefs_after, cursor, digests_after, file_leetype_log, file_outgoing, file_transcript, keep_archived, keep_item, leetype_files, leetype_log_name,
		next_leetype_log_number, next_transcript_number, pending_outgoing, record_handed, refuse_leetype_log, set_aside_from_routines, unfiled_leetype_logs, unfiled_transcripts,
		Answer, ArchiveIn, Change, ItemIn, MailboxError, BRIEF, LEETYPE,
	};
	use super::{jobs_as_of, jobs_inputs, reflections_as_of, reflections_inputs, runs, MailBeside, Routine, RUN};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

	#[test]
	fn a_run_record_is_its_own_routines_or_no_ones() {
		for routine in Routine::ALL {
			assert_eq!(Routine::named(routine.name()), Some(routine));
			assert_eq!(Routine::of_run(&(String::from("run-") + routine.name() + "-20261228T150000Z.json")), Some(routine));
		}
		for file in [
			"run-chores-20261228T150000Z.json",
			"run-jobsmail-20261228T150000Z.json",
			"run-job-20261228T150000Z.json",
			"run-jobs.json",
			"xrun-jobs-20261228T150000Z.json",
			"run-mailstart-20261228T150000Z.json",
			"run-mailseen-20261228T150000Z.json",
			"run-20261228T150000Z.json",
			"",
		] {
			assert_eq!(Routine::of_run(file), None, "{file}");
		}
		for name in ["chores", "jobsmail", "job", "Jobs", ""] {
			assert_eq!(Routine::named(name), None, "{name}");
		}
	}

	/// What a mail check leaves beside its record is known for what it is, and
	/// never a run.
	#[test]
	fn what_a_mail_check_leaves_beside_its_record_is_no_run() {
		for (file, beside) in [
			("run-mailstart-20261228T150000Z.json", Some(MailBeside::Start)),
			("run-mailseen-20261228T150000Z.json", Some(MailBeside::Seen)),
			("run-mail-20261228T150000Z.json", None),
			("run-mailseen.json", None),
			("run-mailbox-20261228T150000Z.json", None),
			("run-jobs-20261228T150000Z.json", None),
		] {
			assert_eq!(MailBeside::of(file), beside, "{file}");
		}
	}

	/// Each routine's runs are read alone, newest first, and [`runs`] and
	/// [`Routine::of_run`] say the same of every name held.
	#[tokio::test]
	async fn a_routines_runs_are_its_own_and_no_unknown_ones() {
		let pool = pool().await;
		let mut conn = pool.acquire().await.unwrap();
		let held = [
			(A, RUN, "run-jobs-1.json"),
			(A, RUN, "run-reflections-2.json"),
			(A, RUN, "run-chores-3.json"),
			(A, RUN, "run-jobsmail-4.json"),
			(A, RUN, "run-jobs-5.json"),
			(A, RUN, "run-jobs-6.json"),
			(B, RUN, "run-jobs-7.json"),
			(A, RUN, "run-mail-9.json"),
			(A, RUN, "run-mailstart-10.json"),
			(A, RUN, "run-mailseen-11.json"),
			(A, BRIEF, "run-jobs-8.json"),
			(A, RUN, "run-chores-9.json"),
		];
		for (seq, (subject, folder, name)) in (1..).zip(held) {
			let item = ItemIn {
				folder,
				name,
				seq,
				sha256: "s",
				body: b"{}",
			};
			assert_eq!(keep_item(&mut conn, subject, item, "now").await.unwrap(), Change::Added);
		}
		let mut read = Vec::new();
		for routine in Routine::ALL {
			let names: Vec<String> = runs(&mut conn, A, routine, 9).await.unwrap().into_iter().map(|run| run.name).collect();
			assert!(names.iter().all(|name| Routine::of_run(name) == Some(routine)), "{names:?}");
			read.push(names);
		}
		assert_eq!(
			read,
			[
				vec!["run-jobs-6.json", "run-jobs-5.json", "run-jobs-1.json"],
				vec!["run-reflections-2.json"],
				vec!["run-mail-9.json"]
			]
		);
		let newest = runs(&mut conn, A, Routine::Jobs, 1).await.unwrap();
		assert_eq!((newest.len(), newest[0].name.as_str()), (1, "run-jobs-6.json"));
	}

	/// `BLANK` is Unicode `White_Space`, every code point of it and no other,
	/// so the filer's `trim_matches(BLANK)` is `str::trim`, and
	/// `unfiled_pickups` lists the same code points in its `char(...)`.
	#[test]
	fn blank_is_exactly_what_trim_strips() {
		let every: Vec<char> = (0..=0x0010_FFFF_u32).filter_map(char::from_u32).filter(|c| c.is_whitespace()).collect();
		assert_eq!(every, super::BLANK);
	}
	const PREVIOUS_MIGRATION: i64 = 20_261_020_000_100;
	const NOW: &str = "2026-10-23T15:00:00.000Z";
	const A: &str = "subject-a";
	const B: &str = "subject-b";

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

	async fn keep(pool: &SqlitePool, subject: &str, name: &str, seq: i64, body: &str) -> Result<Change, MailboxError> {
		let sha = String::from("sha-of-") + body;
		let item = ItemIn {
			folder: BRIEF,
			name,
			seq,
			sha256: &sha,
			body: body.as_bytes(),
		};
		keep_item(&mut pool.acquire().await.unwrap(), subject, item, NOW).await
	}

	async fn days(pool: &SqlitePool, subject: &str, after: Option<&str>, limit: i64) -> Vec<String> {
		digests_after(&mut pool.acquire().await.unwrap(), subject, after, limit)
			.await
			.unwrap()
			.into_iter()
			.map(|digest| digest.day)
			.collect()
	}

	fn digest(day: &str) -> String {
		String::from("digest-") + day + ".json"
	}

	/// The briefs and prep plans, in the order they arrived after the one
	/// named, only the subject's own, and no other file of `brief`: a
	/// correction and a brief arriving after a prep plan are still served.
	#[tokio::test]
	async fn briefs_after_answers_briefs_and_preps_in_arrival_order() {
		let pool = pool().await;
		for (seq, name) in [
			(1, "job-prep-mail-1.json"),
			(2, "job-brief-mail-1.json"),
			(3, "digest-2026-12-09.json"),
			(4, "job-brief-mail-1-r2.json"),
			(5, "job-brief-mail-2.json"),
			(6, "job-briefs.txt"),
		] {
			keep(&pool, A, name, seq, name).await.unwrap();
		}
		keep(&pool, B, "job-brief-mail-9.json", 1, "b").await.unwrap();
		let names = |after: Option<&'static str>, limit: i64| {
			let pool = pool.clone();
			async move {
				briefs_after(&mut pool.acquire().await.unwrap(), A, after, limit)
					.await
					.unwrap()
					.unwrap()
					.into_iter()
					.map(|brief| brief.name)
					.collect::<Vec<_>>()
			}
		};
		assert_eq!(
			names(None, 10).await,
			["job-prep-mail-1.json", "job-brief-mail-1.json", "job-brief-mail-1-r2.json", "job-brief-mail-2.json"]
		);
		assert_eq!(
			names(Some("job-brief-mail-1.json"), 10).await,
			["job-brief-mail-1-r2.json", "job-brief-mail-2.json"],
			"the correction, though its name sorts first"
		);
		assert_eq!(names(Some("job-prep-mail-1.json"), 10).await.len(), 3, "the briefs after a prep plan");
		assert_eq!(names(None, 2).await, ["job-prep-mail-1.json", "job-brief-mail-1.json"], "at most the limit");
		let held = briefs_after(&mut pool.acquire().await.unwrap(), A, Some("job-brief-mail-1-r2.json"), 10)
			.await
			.unwrap()
			.unwrap();
		assert_eq!(held[0].body, b"job-brief-mail-2.json", "the body as the mailbox held it");
		for unknown in ["job-brief-mail-9.json", "digest-2026-12-09.json"] {
			assert!(briefs_after(&mut pool.acquire().await.unwrap(), A, Some(unknown), 10).await.unwrap().is_none(), "{unknown}");
		}
		assert!(
			briefs_after(&mut pool.acquire().await.unwrap(), B, Some("job-brief-mail-1.json"), 10)
				.await
				.unwrap()
				.is_none(),
			"A's name is not B's"
		);
	}

	#[tokio::test]
	async fn the_migration_round_trips() {
		let pool = pool().await;
		let tables = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name LIKE 'mailbox_%'");
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 8);
		MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap();
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 0, "down drops them");
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 8, "up recreates them");
	}

	/// The columns the migration describes and no others: a new one is a
	/// decision about what home keeps from the mailbox.
	#[tokio::test]
	async fn the_tables_hold_exactly_their_described_columns() {
		let pool = pool().await;
		for (table, expected) in [
			("mailbox_item", &["subject_id", "folder", "name", "seq", "sha256", "size", "body", "pulled_at"][..]),
			("mailbox_outgoing", &["subject_id", "folder", "name", "sha256", "body", "filed_at"][..]),
			("mailbox_handed", &["subject_id", "folder", "name", "answer", "handed_at"][..]),
			(
				"mailbox_archive",
				&["subject_id", "folder", "name", "seq", "sha256", "size", "put_at", "body", "kept_at"][..],
			),
			("mailbox_transcript", &["subject_id", "note_id", "model", "n", "filed_at"][..]),
			("mailbox_spoken", &["subject_id", "note_id", "n", "about_seq", "worded", "filed_at"][..]),
			("mailbox_leetype_log", &["subject_id", "session_id", "through", "n", "refused", "decided_at"][..]),
			("mailbox_archive_answer", &["subject_id", "folder", "name", "answer", "answered_at"][..]),
		] {
			let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?1) ORDER BY cid")
				.bind(table)
				.fetch_all(&pool)
				.await
				.unwrap();
			assert_eq!(columns, expected, "{table}");
		}
	}

	#[tokio::test]
	async fn a_held_name_is_not_kept_twice() {
		let pool = pool().await;
		assert_eq!(keep(&pool, A, &digest("2026-10-22"), 9, "{}").await.unwrap(), Change::Added);
		assert_eq!(
			keep(&pool, A, &digest("2026-10-22"), 9, "{}").await.unwrap(),
			Change::Unchanged,
			"the same bytes write nothing"
		);
		assert!(
			matches!(keep(&pool, A, &digest("2026-10-22"), 9, "[]").await, Err(MailboxError::Rewritten)),
			"other bytes under a held name"
		);
		assert_eq!(keep(&pool, B, &digest("2026-10-22"), 9, "[]").await.unwrap(), Change::Added, "B's copy is B's");
		let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_item").fetch_one(&pool).await.unwrap();
		assert_eq!(rows, 2);
	}

	#[tokio::test]
	async fn no_row_is_ever_updated() {
		let pool = pool().await;
		keep(&pool, A, &digest("2026-10-22"), 9, "{}").await.unwrap();
		for statement in [
			"INSERT INTO mailbox_outgoing (subject_id, folder, name, sha256, body, filed_at) VALUES (?1, 'decisions', 'd', 's', x'00', 'now')",
			"INSERT INTO mailbox_handed (subject_id, folder, name, answer, handed_at) VALUES (?1, 'decisions', 'd', 'added', 'now')",
			"INSERT INTO mailbox_archive (subject_id, folder, name, seq, sha256, size, put_at, body, kept_at) VALUES (?1, 'brief', 'b', 1, 's', 1, 'then', x'00', 'now')",
			"INSERT INTO mailbox_transcript (subject_id, note_id, model, n, filed_at) VALUES (?1, 'n', 'm', 1, 'now')",
			"INSERT INTO mailbox_spoken (subject_id, note_id, n, about_seq, worded, filed_at) VALUES (?1, 'n', 1, 1, 1, 'now')",
			"INSERT INTO mailbox_leetype_log (subject_id, session_id, through, n, decided_at) VALUES (?1, 's', 1, 1, 'now')",
			"INSERT INTO mailbox_archive_answer (subject_id, folder, name, answer, answered_at) VALUES (?1, 'reflection', 'r', 'archived', 'now')",
		] {
			sqlx::query(statement).bind(A).execute(&pool).await.unwrap();
		}
		for (table, column) in [
			("mailbox_item", "name"),
			("mailbox_outgoing", "name"),
			("mailbox_handed", "name"),
			("mailbox_archive", "name"),
			("mailbox_transcript", "n"),
			("mailbox_spoken", "n"),
			("mailbox_leetype_log", "n"),
			("mailbox_archive_answer", "name"),
		] {
			// Safe: both names are from the list above.
			let update = sqlx::query(sqlx::AssertSqlSafe(String::from("UPDATE ") + table + " SET " + column + " = 2"))
				.execute(&pool)
				.await;
			assert!(update.unwrap_err().to_string().contains("append-only"), "{table}");
		}
	}

	#[tokio::test]
	async fn the_cursor_is_the_highest_seq_held() {
		let pool = pool().await;
		let at = |subject, folder| {
			let pool = pool.clone();
			async move { cursor(&mut pool.acquire().await.unwrap(), subject, folder).await.unwrap() }
		};
		assert_eq!(at(A, BRIEF).await, 0, "nothing held");
		keep(&pool, A, &digest("2026-10-23"), 10, "{}").await.unwrap();
		keep(&pool, A, &digest("2026-10-22"), 9, "{}").await.unwrap();
		assert_eq!(at(A, BRIEF).await, 10);
		assert_eq!(at(B, BRIEF).await, 0, "per subject");
		assert_eq!(at(A, "decisions").await, 0, "per folder");
	}

	#[tokio::test]
	async fn digests_after_answers_later_days_oldest_first() {
		let pool = pool().await;
		for (seq, day) in [(1, "2026-10-21"), (3, "2026-10-23"), (2, "2026-10-22"), (4, "2026-10-24")] {
			keep(&pool, A, &digest(day), seq, day).await.unwrap();
		}
		assert_eq!(days(&pool, A, Some("2026-10-21"), 7).await, ["2026-10-22", "2026-10-23", "2026-10-24"]);
		assert_eq!(
			days(&pool, A, Some("2026-10-21"), 2).await,
			["2026-10-22", "2026-10-23"],
			"the oldest first, up to the limit"
		);
		assert!(days(&pool, A, Some("2026-10-24"), 7).await.is_empty());
		assert!(days(&pool, B, Some("2026-01-01"), 7).await.is_empty(), "only the subject's own");
		let held = digests_after(&mut pool.acquire().await.unwrap(), A, Some("2026-10-23"), 7).await.unwrap();
		assert_eq!(held[0].body, b"2026-10-24", "the body as the mailbox held it");
	}

	#[tokio::test]
	async fn digests_after_with_no_cursor_answers_the_newest() {
		let pool = pool().await;
		for (seq, day) in [(1, "2026-10-21"), (2, "2026-10-22"), (3, "2026-10-23")] {
			keep(&pool, A, &digest(day), seq, day).await.unwrap();
		}
		assert_eq!(days(&pool, A, None, 2).await, ["2026-10-22", "2026-10-23"], "the newest two, oldest first");
		assert_eq!(days(&pool, A, None, 7).await, ["2026-10-21", "2026-10-22", "2026-10-23"]);
	}

	#[tokio::test]
	async fn names_that_are_not_digests_are_ignored() {
		let pool = pool().await;
		for (seq, name) in [
			(1, "digest-2026-10-22.json"),
			(2, "digest-2026-13-01.json"),
			(3, "digest-2026-02-30.json"),
			(4, "digest-2026-10-23.json.bak"),
			(5, "notes-2026-10-24.json"),
			(6, "digest-26-10-25.json"),
		] {
			keep(&pool, A, name, seq, name).await.unwrap();
		}
		assert_eq!(days(&pool, A, None, 7).await, ["2026-10-22"]);
		assert_eq!(days(&pool, A, Some("2026-01-01"), 7).await, ["2026-10-22"]);
	}

	#[tokio::test]
	async fn nothing_is_kept_for_a_subject_with_no_account() {
		let pool = pool().await;
		assert_eq!(keep(&pool, "subject-gone", &digest("2026-10-22"), 9, "{}").await.unwrap(), Change::NoAccount);
		let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_item").fetch_one(&pool).await.unwrap();
		assert_eq!(rows, 0);
	}

	#[tokio::test]
	async fn the_copy_leaves_with_the_account() {
		let pool = pool().await;
		for subject in [A, B] {
			keep(&pool, subject, &digest("2026-10-22"), 9, "{}").await.unwrap();
			sqlx::query("INSERT INTO mailbox_outgoing (subject_id, folder, name, sha256, body, filed_at) VALUES (?1, 'decisions', 'd', 's', x'00', 'now')")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
			sqlx::query("INSERT INTO mailbox_handed (subject_id, folder, name, answer, handed_at) VALUES (?1, 'decisions', 'd', 'added', 'now')")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
			archive(&pool, subject, "digest-2026-07-01.json", "{}").await.unwrap();
			sqlx::query("INSERT INTO mailbox_transcript (subject_id, note_id, model, n, filed_at) VALUES (?1, 'n', 'm', 1, 'now')")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
			sqlx::query("INSERT INTO mailbox_leetype_log (subject_id, session_id, through, n, decided_at) VALUES (?1, 's', 1, 1, 'now')")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
		}
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		for table in [
			"mailbox_item",
			"mailbox_outgoing",
			"mailbox_handed",
			"mailbox_archive",
			"mailbox_transcript",
			"mailbox_leetype_log",
		] {
			// Safe: `table` is from the list above.
			let left: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(String::from("SELECT subject_id FROM ") + table))
				.fetch_all(&pool)
				.await
				.unwrap();
			assert_eq!(left, [B], "{table}: A's rows went with A's account, B's stayed");
		}
	}

	async fn archive(pool: &SqlitePool, subject: &str, name: &str, body: &str) -> Result<Change, MailboxError> {
		let sha = String::from("sha-of-") + body;
		let file = ArchiveIn {
			folder: BRIEF,
			name,
			seq: 3,
			sha256: &sha,
			put_at: "2026-07-01T14:52:00.000Z",
			body: body.as_bytes(),
		};
		keep_archived(&mut pool.acquire().await.unwrap(), subject, file, NOW).await
	}

	async fn held_body(pool: &SqlitePool, subject: &str) -> Option<Vec<u8>> {
		archived_body(&mut pool.acquire().await.unwrap(), subject, BRIEF, "digest-2026-07-01.json").await.unwrap()
	}

	#[tokio::test]
	async fn an_archived_name_holds_one_body_and_hands_it_back() {
		let pool = pool().await;
		assert_eq!(held_body(&pool, A).await, None);
		assert_eq!(archive(&pool, A, "digest-2026-07-01.json", "{}").await.unwrap(), Change::Added);
		assert_eq!(
			archive(&pool, A, "digest-2026-07-01.json", "{}").await.unwrap(),
			Change::Unchanged,
			"archived again after being put back"
		);
		assert!(matches!(archive(&pool, A, "digest-2026-07-01.json", "[]").await, Err(MailboxError::Rewritten)));
		assert_eq!(held_body(&pool, A).await, Some(b"{}".to_vec()));
		assert_eq!(held_body(&pool, B).await, None, "B's archive is B's");
		assert_eq!(archive(&pool, "subject-gone", "digest-2026-07-01.json", "{}").await.unwrap(), Change::NoAccount);
	}

	async fn file(pool: &SqlitePool, subject: &str, name: &str, body: &str) -> Result<Change, MailboxError> {
		let sha = String::from("sha-of-") + body;
		file_outgoing(&mut pool.acquire().await.unwrap(), subject, "decisions", name, &sha, body.as_bytes(), NOW).await
	}

	async fn pending(pool: &SqlitePool, subject: &str) -> Vec<String> {
		pending_refused_before(pool, subject, "").await
	}

	async fn pending_refused_before(pool: &SqlitePool, subject: &str, refused_before: &str) -> Vec<String> {
		pending_outgoing(&mut pool.acquire().await.unwrap(), subject, refused_before, 20)
			.await
			.unwrap()
			.into_iter()
			.map(|outgoing| outgoing.name)
			.collect()
	}

	#[tokio::test]
	async fn a_filed_name_is_not_filed_twice() {
		let pool = pool().await;
		assert_eq!(file(&pool, A, "decisions-2026-10-23.json", "{}").await.unwrap(), Change::Added);
		assert_eq!(file(&pool, A, "decisions-2026-10-23.json", "{}").await.unwrap(), Change::Unchanged);
		assert!(matches!(file(&pool, A, "decisions-2026-10-23.json", "[]").await, Err(MailboxError::Rewritten)));
		assert_eq!(file(&pool, "subject-gone", "decisions-2026-10-23.json", "{}").await.unwrap(), Change::NoAccount);
	}

	#[tokio::test]
	async fn a_file_is_pending_until_the_mailbox_answers_it_and_any_answer_but_a_refusal_is_final() {
		let pool = pool().await;
		for name in ["decisions-2026-10-21.json", "decisions-2026-10-22.json", "decisions-2026-10-23.json"] {
			file(&pool, A, name, name).await.unwrap();
		}
		file(&pool, B, "decisions-2026-10-21.json", "b").await.unwrap();
		assert_eq!(
			pending(&pool, A).await,
			["decisions-2026-10-21.json", "decisions-2026-10-22.json", "decisions-2026-10-23.json"],
			"oldest filed first"
		);
		let mut conn = pool.acquire().await.unwrap();
		record_handed(&mut conn, A, "decisions", "decisions-2026-10-21.json", Answer::Added, NOW).await.unwrap();
		record_handed(&mut conn, A, "decisions", "decisions-2026-10-22.json", Answer::Conflict, NOW).await.unwrap();
		drop(conn);
		assert_eq!(pending(&pool, A).await, ["decisions-2026-10-23.json"], "a conflict is not handed again");
		assert_eq!(pending(&pool, B).await, ["decisions-2026-10-21.json"], "per subject");
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(
			record_handed(&mut conn, "subject-gone", "decisions", "x", Answer::Refused, NOW).await.unwrap(),
			Change::NoAccount
		);
	}

	#[tokio::test]
	async fn a_refused_file_is_handed_again_until_taken_or_its_tries_are_spent() {
		const REFUSED: &str = "decisions-2026-10-21.json";
		const FRESH: &str = "decisions-2026-10-22.json";
		const TAKEN: &str = "decisions-2026-10-20.json";
		let pool = pool().await;
		for name in [TAKEN, REFUSED, FRESH] {
			file(&pool, A, name, name).await.unwrap();
		}
		let mut conn = pool.acquire().await.unwrap();
		record_handed(&mut conn, A, "decisions", TAKEN, Answer::Refused, "2026-10-23T09:00:00.000Z").await.unwrap();
		record_handed(&mut conn, A, "decisions", TAKEN, Answer::Added, "2026-10-23T10:00:00.000Z").await.unwrap();
		record_handed(&mut conn, A, "decisions", REFUSED, Answer::Refused, "2026-10-23T10:00:00.000Z")
			.await
			.unwrap();
		drop(conn);
		assert_eq!(pending_refused_before(&pool, A, "2026-10-23T09:59:59.000Z").await, [FRESH], "a refusal is not due yet");
		assert_eq!(pending(&pool, A).await, [FRESH], "no time, no second try");
		assert_eq!(
			pending_refused_before(&pool, A, "2026-10-23T11:00:00.000Z").await,
			[FRESH, REFUSED],
			"never answered first, then the refused one; a file taken after a refusal is not handed again"
		);
		let later = ["10:30", "11:00", "12:00", "13:00", "14:00", "15:00"].map(|time| String::from("2026-10-23T") + time + ":00.000Z");
		for (answer, at) in (2..).zip(&later) {
			assert_eq!(pending_refused_before(&pool, A, NOW).await, [FRESH, REFUSED], "answer {answer} is due");
			record_handed(&mut pool.acquire().await.unwrap(), A, "decisions", REFUSED, Answer::Refused, at)
				.await
				.unwrap();
		}
		assert_eq!(pending_refused_before(&pool, A, "2026-10-24T00:00:00.000Z").await, [FRESH], "its tries are spent");
		let answers: Vec<String> = sqlx::query_scalar("SELECT answer FROM mailbox_handed WHERE subject_id = ?1 AND name = ?2 ORDER BY handed_at")
			.bind(A)
			.bind(REFUSED)
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(answers.len(), usize::try_from(super::REFUSED_TRIES).unwrap(), "every answer is kept");
		assert!(answers.iter().all(|answer| answer == "refused"));
	}

	/// A voice note `note` of `subject`'s, and one attempt by `model` to hear it.
	async fn heard(pool: &SqlitePool, subject: &str, (note, model, attempt): (&str, &str, i64), outcome: &str, text: Option<&str>, at: &str) {
		sqlx::query(
			"INSERT OR IGNORE INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'jobs', '2026-10-25:acme-sre', '2026-10-25T08:00:00.000Z', 'audio/webm', 1, 's', 'now')",
		)
		.bind(subject)
		.bind(note)
		.execute(pool)
		.await
		.unwrap();
		let language = text.map(|_| "ko");
		sqlx::query(
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, ?2, ?3, 'whisper.cpp', ?4, ?5, ?6, CASE WHEN ?6 IS NULL THEN NULL ELSE 0.9 END, CASE WHEN ?5 IN ('heard', 'silent') THEN 1000 END, ?7, 10, ?8)",
		)
		.bind(subject)
		.bind(note)
		.bind(model)
		.bind(attempt)
		.bind(outcome)
		.bind(language)
		.bind(text)
		.bind(at)
		.execute(pool)
		.await
		.unwrap();
	}

	async fn unfiled(pool: &SqlitePool, subject: &str) -> Vec<(String, String)> {
		unfiled_transcripts(&mut pool.acquire().await.unwrap(), subject, 10)
			.await
			.unwrap()
			.into_iter()
			.map(|heard| (heard.note_id, heard.model))
			.collect()
	}

	/// paulgsc/some-ui#3339: once the owner asks home to hear a Rust Rounds
	/// take again, its old words stand while home hears it (the owner's
	/// answer (b), 2026-11-22); once the fresh key ends it, the attempt the
	/// request superseded is never filed, and the fresh key's silence is.
	#[tokio::test]
	async fn a_take_heard_again_files_its_fresh_key_and_never_what_it_superseded() {
		let pool = pool().await;
		for statement in [
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'q', 'rust-round', '2026-w47:QM-311', '2026-11-20T08:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			"INSERT INTO voice_note_audio (subject_id, note_id, body) VALUES (?1, 'q', x'00')",
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, language, language_p, duration_ms, text, took_ms, heard_at)
			 VALUES (?1, 'q', 'm', 'e', 1, 'heard', 'de', 0.9, 1000, 'und seien dis', 10, '2026-11-20T09:00:00.000Z')",
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, speech_ms, judged_at)
			 VALUES (?1, 'q', 'm', 1, 'heard-1', 'garbled', 'off_language', 1000, '2026-11-20T09:00:00.000Z')",
		] {
			sqlx::query(statement).bind(A).execute(&pool).await.unwrap();
		}
		assert_eq!(unfiled(&pool, A).await, [(String::from("q"), String::from("m"))]);
		sqlx::query(
			"INSERT INTO voice_note_attention (subject_id, note_id, n, act, model, attempt, rule, acted_at, asked_under, hears_under)
			 VALUES (?1, 'q', 1, 'hear_again', 'm', 1, 'heard-1', '2026-11-21T00:00:00.000Z', 'm', 'm+again1')",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
		sqlx::query("INSERT INTO voice_note_hear_again_supersedes (subject_id, note_id, model, n) VALUES (?1, 'q', 'm', 1)")
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		assert_eq!(unfiled(&pool, A).await, [(String::from("q"), String::from("m"))], "being heard again: the old words stand");
		for statement in [
			"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
			 VALUES (?1, 'q', 'm+again1', 'e', 1, 'silent', 1000, 10, '2026-11-21T01:00:00.000Z')",
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at)
			 VALUES (?1, 'q', 'm+again1', 1, 'heard-1', 'nothing_said', '', '2026-11-21T01:00:00.000Z')",
		] {
			sqlx::query(statement).bind(A).execute(&pool).await.unwrap();
		}
		assert_eq!(unfiled(&pool, A).await, [(String::from("q"), String::from("m+again1"))], "the fresh silence is filed");
	}

	async fn file_next(pool: &SqlitePool, subject: &str, note: &str, model: &str) -> Result<(i64, Change), MailboxError> {
		let mut tx = pool.begin().await.unwrap();
		let n = next_transcript_number(&mut tx, subject, note).await?;
		let change = file_transcript(&mut tx, subject, super::TRANSCRIPT, (note, model, n), ("sha", b"{}"), NOW).await?;
		tx.commit().await.unwrap();
		Ok((n, change))
	}

	#[tokio::test]
	async fn transcripts_wait_to_be_filed_oldest_first() {
		let pool = pool().await;
		heard(&pool, A, ("n2", "small", 1), "heard", Some("둘"), "2026-10-25T09:02:00.000Z").await;
		heard(&pool, A, ("n1", "small", 1), "failed", None, "2026-10-25T09:00:00.000Z").await;
		heard(&pool, A, ("n1", "small", 2), "heard", Some("하나"), "2026-10-25T09:01:00.000Z").await;
		heard(&pool, A, ("n3", "small", 1), "silent", None, "2026-10-25T09:03:00.000Z").await;
		heard(&pool, A, ("n4", "small", 1), "heard", Some("   "), "2026-10-25T09:04:00.000Z").await;
		heard(&pool, B, ("n9", "small", 1), "heard", Some("b"), "2026-10-25T09:00:00.000Z").await;
		assert_eq!(
			unfiled(&pool, A).await,
			["n1", "n2", "n3", "n4"].map(|note| (String::from(note), String::from("small"))),
			"oldest heard first, a silence and blanks kept before verdicts were among them; never an attempt to be made again, nor another subject's"
		);
		let all = unfiled_transcripts(&mut pool.acquire().await.unwrap(), A, 10).await.unwrap();
		assert_eq!((all[0].text.as_str(), all[0].language.as_deref().unwrap(), all[0].of_kind.as_str()), ("하나", "ko", "jobs"));
		file_next(&pool, A, "n1", "small").await.unwrap();
		assert_eq!(
			unfiled(&pool, A).await,
			["n2", "n3", "n4"].map(|note| (String::from(note), String::from("small"))),
			"a filed one waits no more"
		);
	}

	/// A game bite leaves home only in the weekly bundle, and a soundbite, a
	/// grammar-lens take and a `LeetType` answer never do (HF5): no routine
	/// reads them, and the mailbox's `transcript` folder takes none of them.
	#[tokio::test]
	async fn a_game_bite_or_a_study_take_is_never_filed_on_its_own() {
		let pool = pool().await;
		for (id, of_kind, of_ref) in [
			("bite", "game", "401772001"),
			("said", "soundbite", "direct"),
			("read", "lens", "two-cups"),
			("told", "leetype", "f.json:s1"),
		] {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, ?3, ?4, '2026-10-25T20:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			)
			.bind(A)
			.bind(id)
			.bind(of_kind)
			.bind(of_ref)
			.execute(&pool)
			.await
			.unwrap();
			heard(&pool, A, (id, "small", 1), "heard", Some("something said"), "2026-10-25T20:01:00.000Z").await;
		}
		heard(&pool, A, ("n1", "small", 1), "heard", Some("하나"), "2026-10-25T20:02:00.000Z").await;
		assert_eq!(
			unfiled(&pool, A).await,
			[(String::from("n1"), String::from("small"))],
			"only a kind a routine reads is filed"
		);
	}

	/// paulgsc/some-ui#4552: why the owner let an ask pass stays at home. No
	/// transcript of it is ever filed for the mailbox, whether it was heard,
	/// silent or given up on, and whether it is kept or set aside. A Jobs note beside
	/// it, set aside too, is the one kind a mark does not hold back.
	#[tokio::test]
	async fn the_words_of_a_reason_for_letting_an_ask_pass_never_leave_home() {
		let pool = pool().await;
		for (id, of_kind) in [
			("kept", "jobs-answer"),
			("silent", "jobs-answer"),
			("failed", "jobs-answer"),
			("aside", "jobs-answer"),
			("pick", "jobs"),
		] {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, ?3, 'mail-1', '2026-12-29T20:00:00.000Z', 'audio/webm', 1, 's', 'now')",
			)
			.bind(A)
			.bind(id)
			.bind(of_kind)
			.execute(&pool)
			.await
			.unwrap();
		}
		for id in ["kept", "aside", "pick"] {
			heard(&pool, A, (id, "small", 1), "heard", Some("I would rather not"), "2026-12-29T20:01:00.000Z").await;
		}
		heard(&pool, A, ("silent", "small", 1), "silent", None, "2026-12-29T20:01:00.000Z").await;
		heard(&pool, A, ("failed", "small", 1), "failed", None, "2026-12-29T20:01:00.000Z").await;
		sqlx::query(
			"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at) VALUES (?1, 'failed', 'small', 1, 'r', 'failed', '[]', 'now')",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
		for id in ["aside", "pick"] {
			sqlx::query("INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, ?2, 'then', 'now')")
				.bind(A)
				.bind(id)
				.execute(&pool)
				.await
				.unwrap();
		}
		assert_eq!(unfiled(&pool, A).await, [(String::from("pick"), String::from("small"))]);
	}

	/// A Studio take's transcript (paulgsc/server#552) and a Rust Rounds
	/// note's (paulgsc/some-ui#2237, RR6: the tutor reads what was said on
	/// each card) and an interview take's (paulgsc/some-ui#2932, IW1: the
	/// interview week's routine reads each answer and read) are filed as any
	/// note's is, said for their kind and `ref`.
	#[tokio::test]
	async fn a_studio_take_or_a_rust_round_notes_transcript_is_filed_like_any_note() {
		for (id, of_kind, of_ref) in [
			("t1", "studio", "build-journal-ep04:s3:2"),
			("r1", "rust-round", "indexing-01:refine-a:n0"),
			("i1", "interview", "2026-w47:about-you"),
			("i2", "interview", "2026-w47:read:home-first"),
		] {
			let pool = pool().await;
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, ?3, ?4, '2026-10-30T18:20:00.000Z', 'audio/mp4', 1, 's', 'now')",
			)
			.bind(A)
			.bind(id)
			.bind(of_kind)
			.bind(of_ref)
			.execute(&pool)
			.await
			.unwrap();
			heard(&pool, A, (id, "small", 1), "heard", Some("something said"), "2026-10-30T18:22:00.000Z").await;
			let all = unfiled_transcripts(&mut pool.acquire().await.unwrap(), A, 10).await.unwrap();
			assert_eq!(
				all
					.iter()
					.map(|heard| (heard.note_id.as_str(), heard.of_kind.as_str(), heard.of_ref.as_str()))
					.collect::<Vec<_>>(),
				[(id, of_kind, of_ref)]
			);
		}
	}

	#[tokio::test]
	async fn each_transcript_of_a_note_takes_the_next_number_once() {
		let pool = pool().await;
		heard(&pool, A, ("n1", "small", 1), "heard", Some("하나"), "2026-10-25T09:01:00.000Z").await;
		heard(&pool, A, ("n1", "medium", 1), "heard", Some("하나요"), "2026-10-26T09:01:00.000Z").await;
		assert_eq!(file_next(&pool, A, "n1", "small").await.unwrap(), (1, Change::Added));
		assert_eq!(
			file_next(&pool, A, "n1", "medium").await.unwrap(),
			(2, Change::Added),
			"a better model's goes under a new name"
		);
		assert_eq!(file_next(&pool, B, "n1", "small").await.unwrap(), (1, Change::Added), "numbers are per subject");
		assert!(
			matches!(file_next(&pool, A, "n1", "small").await, Err(MailboxError::Storage(_))),
			"a transcript is filed once"
		);
		let names: Vec<String> = sqlx::query_scalar("SELECT name FROM mailbox_outgoing WHERE subject_id = ?1 AND folder = 'transcript' ORDER BY rowid")
			.bind(A)
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(names, ["transcript-n1-1.json", "transcript-n1-2.json"]);
		assert_eq!(file_next(&pool, "subject-gone", "n1", "small").await.unwrap(), (1, Change::NoAccount));
	}

	/// A `LeetType` session file the poller kept for `subject`.
	async fn keep_session_file(pool: &SqlitePool, subject: &str, name: &str, seq: i64) {
		let body = String::from(r#"{"schema":"some-ui.leetype-session/1","file":{"title":""#) + name + r#"","oneLine":"x"}}"#;
		let sha = String::from("sha-of-") + name;
		let item = ItemIn {
			folder: LEETYPE,
			name,
			seq,
			sha256: &sha,
			body: body.as_bytes(),
		};
		keep_item(&mut pool.acquire().await.unwrap(), subject, item, NOW).await.unwrap();
	}

	#[tokio::test]
	async fn session_files_list_at_most_the_limit() {
		let pool = pool().await;
		for (seq, name) in [(3, "t1-01-raft.json"), (5, "t1-02-paxos.json")] {
			keep_session_file(&pool, A, name, seq).await;
		}
		let listed = leetype_files(&mut pool.acquire().await.unwrap(), A, 1).await.unwrap();
		assert_eq!(
			listed.iter().map(|file| (file.name.as_str(), file.title.as_deref())).collect::<Vec<_>>(),
			[("t1-02-paxos.json", Some("t1-02-paxos.json"))]
		);
	}

	/// One event of `subject`'s session, as it reached home at `written`.
	async fn event(pool: &SqlitePool, subject: &str, (session, id): (&str, &str), written: &str) {
		sqlx::query(
			"INSERT INTO leetype_session_event (subject_id, session_id, event_id, at, type, body, written_at) VALUES (?1, ?2, ?3, '2026-10-28T09:00:00.000Z', 'parked', '{}', ?4)",
		)
		.bind(subject)
		.bind(session)
		.bind(id)
		.bind(written)
		.execute(pool)
		.await
		.unwrap();
	}

	async fn due(pool: &SqlitePool, subject: &str) -> Vec<(String, i64)> {
		unfiled_leetype_logs(&mut pool.acquire().await.unwrap(), subject, 10)
			.await
			.unwrap()
			.into_iter()
			.map(|due| (due.session, due.top))
			.collect()
	}

	async fn file_log(pool: &SqlitePool, subject: &str, session: &str, through: i64) -> (i64, Change) {
		let mut tx = pool.begin().await.unwrap();
		let n = next_leetype_log_number(&mut tx, subject, session).await.unwrap();
		let change = file_leetype_log(&mut tx, subject, (session, n, through), ("sha", b"{}"), NOW).await.unwrap();
		tx.commit().await.unwrap();
		(n, change)
	}

	/// Sessions with events above the mark, in the order their newest event
	/// arrived; a filed one waits again only for an event that arrives after
	/// it, which files it again under the next number.
	#[tokio::test]
	async fn a_session_is_due_again_only_once_an_event_of_it_arrives_after_its_log() {
		let pool = pool().await;
		event(&pool, A, ("s1", "e1"), "2026-10-28T10:00:00.000Z").await;
		event(&pool, A, ("s2", "e1"), "2026-10-28T10:00:01.000Z").await;
		event(&pool, A, ("s1", "e2"), "2026-10-28T10:00:02.000Z").await;
		event(&pool, B, ("s9", "e1"), "2026-10-28T10:00:03.000Z").await;
		assert_eq!(due(&pool, A).await, [(String::from("s2"), 2), (String::from("s1"), 3)], "by their newest arrival");
		assert_eq!(file_log(&pool, A, "s2", 2).await, (1, Change::Added));
		assert_eq!(due(&pool, A).await, [(String::from("s1"), 3)]);
		assert_eq!(file_log(&pool, A, "s1", 3).await, (1, Change::Added));
		assert!(due(&pool, A).await.is_empty(), "nothing arrived after the mark");
		assert_eq!(due(&pool, B).await, [(String::from("s9"), 4)], "per subject");
		event(&pool, A, ("s2", "e2"), "2026-10-28T11:00:00.000Z").await;
		assert_eq!(due(&pool, A).await, [(String::from("s2"), 5)]);
		assert_eq!(file_log(&pool, A, "s2", 5).await, (2, Change::Added), "under the next number");
		let names: Vec<String> = sqlx::query_scalar("SELECT name FROM mailbox_outgoing WHERE subject_id = ?1 AND folder = 'leetype-log' ORDER BY rowid")
			.bind(A)
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(names, ["log-s2.json", "log-s1.json", "log-s2.r2.json"]);
		assert_eq!(file_log(&pool, "subject-gone", "s1", 1).await, (1, Change::NoAccount));
	}

	/// A refusal moves the mark like a filed log, writes nothing to hand
	/// over and takes no number, and the session is due again once an event
	/// of it arrives.
	#[tokio::test]
	async fn a_refused_session_moves_the_mark_and_is_due_again_only_with_a_new_event() {
		let pool = pool().await;
		event(&pool, A, ("s1", "e1"), "2026-10-28T10:00:00.000Z").await;
		event(&pool, A, ("s2", "e1"), "2026-10-28T10:00:01.000Z").await;
		let refuse = |session: &'static str, through: i64| {
			let pool = pool.clone();
			async move { refuse_leetype_log(&mut pool.acquire().await.unwrap(), A, (session, through), "no_file", NOW).await.unwrap() }
		};
		assert_eq!(refuse("s1", 1).await, Change::Added);
		assert_eq!(due(&pool, A).await, [(String::from("s2"), 2)], "the mark moved past s1");
		let outgoing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_outgoing").fetch_one(&pool).await.unwrap();
		assert_eq!(outgoing, 0, "nothing to hand over");
		assert_eq!(file_log(&pool, A, "s2", 2).await, (1, Change::Added));
		event(&pool, A, ("s1", "e2"), "2026-10-28T11:00:00.000Z").await;
		assert_eq!(due(&pool, A).await, [(String::from("s1"), 3)], "due again with its new event");
		assert_eq!(file_log(&pool, A, "s1", 3).await, (1, Change::Added), "its first filed log is number 1");
		let bad = refuse_leetype_log(&mut pool.acquire().await.unwrap(), A, ("s3", 9), "not a reason", NOW).await;
		assert!(matches!(bad, Err(MailboxError::Storage(_))), "only the reasons the table knows");
	}

	/// RE4: an idle pass's one query is two index probes, with no scan of the
	/// record and no sort of it. The query mirrors `unfiled_leetype_logs`.
	#[tokio::test]
	async fn the_due_query_reads_only_what_arrived_after_the_mark() {
		let pool = pool().await;
		// With statistics, as a long-running home has them, the planner
		// prefers `leetype_session_event_order` unless the query names
		// the arrival index.
		for n in 0..50 {
			event(&pool, A, ("s1", &(String::from("e") + &n.to_string())), "2026-10-28T10:00:00.000Z").await;
		}
		sqlx::query("ANALYZE").execute(&pool).await.unwrap();
		let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
			"EXPLAIN QUERY PLAN SELECT session_id, MAX(rowid), MAX(written_at) FROM leetype_session_event INDEXED BY leetype_session_event_arrival
			 WHERE subject_id = 'a' AND rowid > (SELECT COALESCE(MAX(through), 0) FROM mailbox_leetype_log WHERE subject_id = 'a')
			 GROUP BY session_id ORDER BY MAX(rowid) LIMIT 20",
		)
		.fetch_all(&pool)
		.await
		.unwrap();
		let details: Vec<&str> = plan.iter().map(|(.., detail)| detail.as_str()).collect();
		assert!(
			details.contains(&"SEARCH leetype_session_event USING INDEX leetype_session_event_arrival (subject_id=? AND rowid>?)"),
			"{details:?}"
		);
		assert!(
			details.contains(&"SEARCH mailbox_leetype_log USING COVERING INDEX sqlite_autoindex_mailbox_leetype_log_1 (subject_id=?)"),
			"{details:?}"
		);
		assert!(!details.iter().any(|detail| detail.starts_with("SCAN")), "{details:?}");
	}

	#[test]
	fn a_later_logs_name_carries_its_number() {
		assert_eq!(leetype_log_name("4f0c-a_b", 12), "log-4f0c-a_b.r12.json");
	}

	/// HF7 (#509): the Jobs index counts every digest home kept, every file
	/// and Jobs transcript the mailbox took as home filed it, and every
	/// backfilled file kept from `brief`, and no other subject's.
	#[tokio::test]
	async fn the_jobs_index_counts_what_the_mailbox_took_and_its_time_is_the_newest_of_those() {
		let pool = pool().await;
		assert_eq!(jobs_as_of(&mut pool.acquire().await.unwrap(), A).await.unwrap(), None, "nothing yet");
		keep(&pool, A, &digest("2026-10-22"), 1, "d22").await.unwrap();
		keep(&pool, B, &digest("2026-10-23"), 2, "theirs").await.unwrap();
		// MB2's backfill: files only Drive held that the routine put back in `brief`.
		keep(&pool, A, "decisions-2026-10-20.json", 3, "back-d").await.unwrap();
		keep(&pool, A, "scouts-20261020T101500.json", 4, "back-s").await.unwrap();
		keep(&pool, B, "decisions-2026-10-19.json", 5, "theirs-d").await.unwrap();
		for (folder, name, answer, at) in [
			("decisions", "decisions-2026-10-22.json", Some(Answer::Added), "2026-10-22T16:00:00.000Z"),
			("decisions", "decisions-2026-10-23.json", Some(Answer::Conflict), "2026-10-23T16:00:00.000Z"),
			("decisions", "decisions-2026-10-24.json", None, ""),
			("scout", "scouts-20261022T101500.json", Some(Answer::Unchanged), "2026-10-22T17:00:00.000Z"),
			("scout", "scouts-20261023T101500.json", Some(Answer::Refused), "2026-10-23T17:00:00.000Z"),
			("opened", "opened-20261024T000000000Z.json", Some(Answer::Added), "2026-10-29T00:00:00.000Z"),
		] {
			file_outgoing(&mut pool.acquire().await.unwrap(), A, folder, name, "sha", name.as_bytes(), NOW)
				.await
				.unwrap();
			if let Some(answer) = answer {
				record_handed(&mut pool.acquire().await.unwrap(), A, folder, name, answer, at).await.unwrap();
			}
		}
		heard(&pool, A, ("n1", "small", 1), "heard", Some("하나"), "2026-10-25T09:01:00.000Z").await;
		heard(&pool, A, ("n1", "medium", 1), "heard", Some("하나요"), "2026-10-26T09:01:00.000Z").await;
		file_next(&pool, A, "n1", "small").await.unwrap();
		file_next(&pool, A, "n1", "medium").await.unwrap();
		record_handed(
			&mut pool.acquire().await.unwrap(),
			A,
			"transcript",
			"transcript-n1-1.json",
			Answer::Added,
			"2026-10-25T09:15:00.000Z",
		)
		.await
		.unwrap();
		// A reflection's note: not the Jobs routine's.
		heard(&pool, A, ("r1", "small", 1), "heard", Some("셋"), "2026-10-27T09:01:00.000Z").await;
		sqlx::query("DELETE FROM voice_note WHERE note_id = 'r1'").execute(&pool).await.unwrap();
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'r1', 'reflection', 's1', '2026-10-27T08:00:00.000Z', 'audio/webm', 1, 's', 'now')",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
		file_next(&pool, A, "r1", "small").await.unwrap();
		record_handed(
			&mut pool.acquire().await.unwrap(),
			A,
			"transcript",
			"transcript-r1-1.json",
			Answer::Added,
			"2026-10-28T09:15:00.000Z",
		)
		.await
		.unwrap();

		let inputs = jobs_inputs(&mut pool.acquire().await.unwrap(), A).await.unwrap();
		let names = |files: &[super::HeldFile]| files.iter().map(|file| file.name.clone()).collect::<Vec<_>>();
		assert_eq!(names(&inputs.digests), [digest("2026-10-22")], "a backfilled file is not a digest");
		assert_eq!(inputs.digests[0].body, b"d22");
		assert_eq!(names(&inputs.backfill_decisions), ["decisions-2026-10-20.json"]);
		assert_eq!(names(&inputs.backfill_scouts), ["scouts-20261020T101500.json"]);
		assert_eq!(
			names(&inputs.decisions),
			["decisions-2026-10-22.json"],
			"a conflict and an unhanded file are not the mailbox's"
		);
		assert_eq!(names(&inputs.scouts), ["scouts-20261022T101500.json"], "nor is a refusal");
		let transcripts: Vec<&str> = inputs.transcripts.iter().map(|held| held.name.as_str()).collect();
		assert_eq!(transcripts, ["transcript-n1-1.json"], "the Jobs note's, and only what the mailbox took");
		assert_eq!(
			jobs_as_of(&mut pool.acquire().await.unwrap(), A).await.unwrap().as_deref(),
			Some("2026-10-25T09:15:00.000Z"),
			"the newest of what it counts: not the conflict, the opened filing or the reflection's transcript"
		);
	}

	/// paulgsc/server#1702: a Jobs note the owner deleted is named as deleted,
	/// and deleting it moves the index's time, so the next index leaves it out;
	/// another kind's note, or another subject's, does neither.
	#[tokio::test]
	async fn a_deleted_jobs_note_is_named_and_moves_the_index_time() {
		let pool = pool().await;
		keep(&pool, A, &digest("2026-10-22"), 1, "d22").await.unwrap();
		for (subject, note, kind, at) in [
			(A, "gone", "jobs", "2026-12-20T09:00:00.000Z"),
			(A, "thought", "reflection", "2026-12-21T09:00:00.000Z"),
			(B, "theirs", "jobs", "2026-12-22T09:00:00.000Z"),
		] {
			sqlx::query(
				"INSERT INTO voice_note_deletion (subject_id, note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed)
				 VALUES (?1, ?2, ?3, 'then', 1, 'then', ?4, '[]', '[]')",
			)
			.bind(subject)
			.bind(note)
			.bind(kind)
			.bind(at)
			.execute(&pool)
			.await
			.unwrap();
		}
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(jobs_inputs(&mut conn, A).await.unwrap().deleted, ["gone"]);
		assert_eq!(jobs_as_of(&mut conn, A).await.unwrap().as_deref(), Some("2026-12-20T09:00:00.000Z"));
	}

	/// HF11 (paulgsc/some-ui#2401): a list of the takes Drive holds, kept
	/// from `brief` after the digest, leaves the Jobs index's time where it
	/// was; a backfilled file kept as late moves it.
	#[tokio::test]
	async fn a_list_of_drives_takes_leaves_the_jobs_index_time_where_it_was() {
		let pool = pool().await;
		keep(&pool, A, &digest("2026-10-22"), 1, "d22").await.unwrap();
		let later = |name: &'static str, seq: i64, at: &'static str| {
			let pool = pool.clone();
			async move {
				let item = ItemIn {
					folder: BRIEF,
					name,
					seq,
					sha256: name,
					body: b"{}",
				};
				keep_item(&mut pool.acquire().await.unwrap(), A, item, at).await.unwrap();
			}
		};
		later("drive-takes-20261101T091500Z.json", 2, "2026-11-01T09:20:00.000Z").await;
		assert_eq!(jobs_as_of(&mut pool.acquire().await.unwrap(), A).await.unwrap().as_deref(), Some(NOW));
		later("decisions-2026-10-20.json", 3, "2026-11-01T09:30:00.000Z").await;
		assert_eq!(
			jobs_as_of(&mut pool.acquire().await.unwrap(), A).await.unwrap().as_deref(),
			Some("2026-11-01T09:30:00.000Z")
		);
	}

	/// paulgsc/some-ui#4295: what the mail pass read of the owner's
	/// applications is counted, and moves the index's time; a reply that
	/// names no application and a step's settlement are not.
	#[tokio::test]
	async fn the_jobs_index_counts_the_mail_pass_outcomes_and_applications_alone() {
		let pool = pool().await;
		for (subject, name, seq, at) in [
			(A, "outcome-mail-1.json", 1, "2026-12-08T09:00:00.000Z"),
			(A, "applied-mail-2.json", 2, "2026-12-08T10:00:00.000Z"),
			(A, "waiting-mail-3.json", 3, "2026-12-08T11:00:00.000Z"),
			(A, "step-mail-3.json", 4, "2026-12-08T12:00:00.000Z"),
			(B, "outcome-mail-5.json", 5, "2026-12-08T13:00:00.000Z"),
		] {
			let item = ItemIn {
				folder: "outcome",
				name,
				seq,
				sha256: name,
				body: b"{}",
			};
			keep_item(&mut pool.acquire().await.unwrap(), subject, item, at).await.unwrap();
		}
		let mut conn = pool.acquire().await.unwrap();
		let mail: Vec<String> = jobs_inputs(&mut conn, A).await.unwrap().mail.into_iter().map(|held| held.name).collect();
		assert_eq!(mail, ["applied-mail-2.json", "outcome-mail-1.json"]);
		assert_eq!(jobs_as_of(&mut conn, A).await.unwrap().as_deref(), Some("2026-12-08T10:00:00.000Z"));
	}

	/// A note for the reflections index's fixtures: `of_kind`'s, recorded at
	/// `recorded_at`, reaching home at `stored_at`.
	async fn note(pool: &SqlitePool, subject: &str, (note, of_kind, of_ref): (&str, &str, &str), recorded_at: &str, stored_at: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, ?3, ?4, ?5, 'audio/webm', 1, 's', ?6)",
		)
		.bind(subject)
		.bind(note)
		.bind(of_kind)
		.bind(of_ref)
		.bind(recorded_at)
		.bind(stored_at)
		.execute(pool)
		.await
		.unwrap();
	}

	#[tokio::test]
	async fn the_reflections_index_counts_what_the_mailbox_took_and_its_time_is_the_newest_of_those() {
		let pool = pool().await;
		assert_eq!(reflections_as_of(&mut pool.acquire().await.unwrap(), A).await.unwrap(), None, "nothing yet");
		let lesson = |folder: &'static str, name: &'static str, seq: i64, at: &'static str| (folder, name, seq, at);
		for (folder, name, seq, at) in [
			lesson("scene", "scene-b.json", 7, "2026-10-24T10:00:00.000Z"),
			lesson("scene", "scene-a.json", 3, "2026-10-23T10:00:00.000Z"),
			lesson("drama", "drama-1.json", 4, "2026-10-23T11:00:00.000Z"),
			lesson("brief", "digest-2026-10-30.json", 9, "2026-10-30T10:00:00.000Z"),
		] {
			let sha = String::from("sha-of-") + name;
			let item = ItemIn {
				folder,
				name,
				seq,
				sha256: &sha,
				body: name.as_bytes(),
			};
			keep_item(&mut pool.acquire().await.unwrap(), A, item, at).await.unwrap();
		}
		for (folder, name, answer, at) in [
			("reflection", "reflection-r1.json", Some(Answer::Added), "2026-10-25T10:00:00.000Z"),
			("reflection", "reflection-r2.json", Some(Answer::Conflict), "2026-10-29T10:00:00.000Z"),
			("reflection", "reflection-r3.json", None, ""),
			("reflection", "reflection-r4.json", Some(Answer::Added), "2026-10-25T11:00:00.000Z"),
			("prompt", "drama-1.prompt.json", Some(Answer::Unchanged), "2026-10-25T12:00:00.000Z"),
			("opened", "opened-20261024T000000000Z.json", Some(Answer::Added), "2026-10-24T00:00:01.000Z"),
			("opened", "opened-20261025T000000000Z.json", Some(Answer::Added), "2026-10-25T00:00:01.000Z"),
			("decisions", "decisions-2026-10-31.json", Some(Answer::Added), "2026-10-31T10:00:00.000Z"),
		] {
			file_outgoing(&mut pool.acquire().await.unwrap(), A, folder, name, "sha", name.as_bytes(), NOW)
				.await
				.unwrap();
			if let Some(answer) = answer {
				record_handed(&mut pool.acquire().await.unwrap(), A, folder, name, answer, at).await.unwrap();
			}
		}
		// Home archived r4: the routine can no longer read it.
		let r4 = ArchiveIn {
			folder: "reflection",
			name: "reflection-r4.json",
			seq: 5,
			sha256: "sha",
			put_at: "2026-10-25T11:00:00.000Z",
			body: b"reflection-r4.json",
		};
		keep_archived(&mut pool.acquire().await.unwrap(), A, r4, "2026-10-26T09:00:00.000Z").await.unwrap();
		note(&pool, A, ("v2", "reflection", "s1"), "2026-10-25T09:00:00.000Z", "2026-10-25T09:30:00.000Z").await;
		note(&pool, A, ("v1", "scene", "next-scene"), "2026-10-25T08:00:00.000Z", "2026-10-25T08:30:00.000Z").await;
		note(&pool, A, ("j1", "jobs", "2026-10-25:acme"), "2026-10-25T07:00:00.000Z", "2026-11-02T00:00:00.000Z").await;
		note(&pool, B, ("b1", "reflection", "s9"), "2026-10-25T07:00:00.000Z", "2026-11-03T00:00:00.000Z").await;
		heard(&pool, A, ("v2", "small", 1), "heard", Some("하나"), "2026-10-25T09:40:00.000Z").await;
		file_next(&pool, A, "v2", "small").await.unwrap();
		record_handed(
			&mut pool.acquire().await.unwrap(),
			A,
			"transcript",
			"transcript-v2-1.json",
			Answer::Added,
			"2026-10-27T09:15:00.000Z",
		)
		.await
		.unwrap();

		let inputs = reflections_inputs(&mut pool.acquire().await.unwrap(), A).await.unwrap();
		let names = |lessons: &[super::HeldLesson]| lessons.iter().map(|lesson| (lesson.name.clone(), lesson.seq)).collect::<Vec<_>>();
		assert_eq!(names(&inputs.scenes), [(String::from("scene-a.json"), 3), (String::from("scene-b.json"), 7)], "by seq");
		assert_eq!(inputs.scenes[0].pulled_at, "2026-10-23T10:00:00.000Z");
		assert_eq!(names(&inputs.dramas), [(String::from("drama-1.json"), 4)]);
		let taken = |files: &[super::TakenFile]| files.iter().map(|file| (file.name.clone(), file.handed_at.clone())).collect::<Vec<_>>();
		assert_eq!(
			taken(&inputs.reflections),
			[(String::from("reflection-r1.json"), String::from("2026-10-25T10:00:00.000Z"))],
			"not a conflict, one never handed, or one home archived"
		);
		assert_eq!(taken(&inputs.prompts), [(String::from("drama-1.prompt.json"), String::from("2026-10-25T12:00:00.000Z"))]);
		assert_eq!(inputs.opened.map(|file| file.name).as_deref(), Some("opened-20261025T000000000Z.json"), "the newest");
		let notes: Vec<&str> = inputs.notes.iter().map(|held| held.note_id.as_str()).collect();
		assert_eq!(notes, ["v1", "v2"], "a reflection's and a scene's, by when recorded: not a Jobs note or another subject's");
		let transcripts: Vec<&str> = inputs.transcripts.iter().map(|held| held.name.as_str()).collect();
		assert_eq!(transcripts, ["transcript-v2-1.json"]);
		assert_eq!(
			reflections_as_of(&mut pool.acquire().await.unwrap(), A).await.unwrap().as_deref(),
			Some("2026-10-27T09:15:00.000Z"),
			"the newest of what it counts: not a digest, a decisions file, a Jobs note or another subject's note"
		);
	}

	/// paulgsc/some-ui#4415: a note is heard when the newest of its transcripts
	/// the mailbox took has words: not one home judged silent, nor one the
	/// mailbox has not taken. The owner deleting one moves the index's time.
	#[tokio::test]
	async fn a_note_is_heard_by_its_newest_taken_transcript_and_its_deletion_moves_the_time() {
		const STORED: &str = "2026-10-25T09:30:00.000Z";
		let pool = pool().await;
		for (id, texts, taken) in [
			("words", &["", "words"][..], 2),
			("silent", &["words", ""], 2),
			("untaken", &["words"], 0),
			("again", &["", "words", "words"], 3),
			("newer-untaken", &["words", ""], 1),
			("unread", &[], 0),
		] {
			note(&pool, A, (id, "reflection", "s1"), "2026-10-25T09:00:00.000Z", STORED).await;
			let mut conn = pool.acquire().await.unwrap();
			for (n, text) in (1..).zip(texts) {
				let body = String::from(r#"{"text":""#) + text + r#""}"#;
				let model = String::from("model-") + &n.to_string();
				file_transcript(&mut conn, A, super::TRANSCRIPT, (id, &model, n), ("sha", body.as_bytes()), NOW)
					.await
					.unwrap();
				if n <= taken {
					let name = super::transcript_name(super::TRANSCRIPT, id, n);
					record_handed(
						&mut conn,
						A,
						"transcript",
						&name,
						Answer::Added,
						&(String::from("2026-10-2") + &(n + 5).to_string() + "T09:00:00.000Z"),
					)
					.await
					.unwrap();
				}
			}
		}
		let mut conn = pool.acquire().await.unwrap();
		let notes = reflections_inputs(&mut conn, A).await.unwrap().notes;
		assert!(notes.iter().all(|held| held.stored_at == STORED));
		let heard: Vec<&str> = notes.iter().filter(|held| held.heard).map(|held| held.note_id.as_str()).collect();
		assert_eq!(heard, ["again", "newer-untaken", "words"]);
		let words: Vec<(&str, Option<&str>)> = notes.iter().map(|held| (held.note_id.as_str(), held.words_at.as_deref())).collect();
		let (first, second) = (Some("2026-10-26T09:00:00.000Z"), Some("2026-10-27T09:00:00.000Z"));
		assert_eq!(
			words,
			[
				("again", second),
				("newer-untaken", first),
				("silent", first),
				("unread", None),
				("untaken", None),
				("words", second)
			],
			"the first with words the mailbox took"
		);
		drop(conn);

		for (subject, id, kind, at) in [
			(A, "gone", "reflection", "2026-10-30T09:00:00.000Z"),
			(A, "job", "jobs", "2026-10-31T09:00:00.000Z"),
			(B, "theirs", "reflection", "2026-11-01T09:00:00.000Z"),
		] {
			sqlx::query(
				"INSERT INTO voice_note_deletion (subject_id, note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed)
				 VALUES (?1, ?2, ?3, 'then', 1, 'then', ?4, '[]', '[]')",
			)
			.bind(subject)
			.bind(id)
			.bind(kind)
			.bind(at)
			.execute(&pool)
			.await
			.unwrap();
		}
		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(reflections_as_of(&mut conn, A).await.unwrap().as_deref(), Some("2026-10-30T09:00:00.000Z"));
		assert_eq!(reflections_inputs(&mut conn, A).await.unwrap().set_aside, ["gone"], "no prompt waits on it any more");
	}

	/// paulgsc/some-ui#4415: a reflections run's record that names what Drive
	/// answered is counted, and moves the index's time; one that names nothing,
	/// a Jobs run's, and another subject's do neither.
	#[tokio::test]
	async fn only_a_run_that_names_what_drive_answered_is_counted() {
		let pool = pool().await;
		let naming: &[u8] = br#"{"answeredInDrive":{}}"#;
		for (subject, name, seq, body, at) in [
			(A, "run-reflections-20261225T170225Z.json", 1, naming, "2026-12-25T17:30:00.000Z"),
			(A, "run-reflections-20261226T170225Z.json", 2, &b"{}"[..], "2026-12-26T17:30:00.000Z"),
			(A, "run-jobs-20261227T140225Z.json", 3, naming, "2026-12-27T14:30:00.000Z"),
			(B, "run-reflections-20261228T170225Z.json", 4, naming, "2026-12-28T17:30:00.000Z"),
		] {
			let item = ItemIn {
				folder: "run",
				name,
				seq,
				sha256: name,
				body,
			};
			keep_item(&mut pool.acquire().await.unwrap(), subject, item, at).await.unwrap();
		}
		let mut conn = pool.acquire().await.unwrap();
		let runs: Vec<String> = reflections_inputs(&mut conn, A).await.unwrap().runs.into_iter().map(|run| run.name).collect();
		assert_eq!(runs, ["run-reflections-20261225T170225Z.json"]);
		assert_eq!(reflections_as_of(&mut conn, A).await.unwrap().as_deref(), Some("2026-12-25T17:30:00.000Z"));
	}

	/// One mark: `subject` set its note `note` aside, home recording it at
	/// `stored_at`.
	async fn set_aside(pool: &SqlitePool, subject: &str, note: &str, stored_at: &str) {
		sqlx::query("INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, ?2, '2026-10-27T07:59:00.000Z', ?3)")
			.bind(subject)
			.bind(note)
			.bind(stored_at)
			.execute(pool)
			.await
			.unwrap();
	}

	/// D3 (paulgsc/some-ui epic #2368): a note the owner set aside leaves
	/// what the routines read. No transcript of it is filed, the reflections
	/// index counts neither it nor a transcript of it already filed, and the
	/// mark moves that index's time. A Jobs note is the exception: one set
	/// aside before it was heard is still filed, and the Jobs index, whose
	/// notes are the ones a file names, is as it was. Another subject's mark
	/// moves nothing of A's, and the notes and what was filed stay.
	#[tokio::test]
	async fn a_note_set_aside_leaves_what_the_routines_read() {
		let pool = pool().await;
		note(&pool, A, ("v1", "reflection", "s1"), "2026-10-25T09:00:00.000Z", "2026-10-25T09:30:00.000Z").await;
		note(&pool, A, ("v2", "scene", "next-scene"), "2026-10-25T10:00:00.000Z", "2026-10-25T10:30:00.000Z").await;
		note(&pool, A, ("v3", "reflection", "s1"), "2026-10-25T12:00:00.000Z", "2026-10-25T12:30:00.000Z").await;
		note(&pool, A, ("j2", "jobs", "2026-10-25:acme"), "2026-10-25T11:00:00.000Z", "2026-10-25T11:30:00.000Z").await;
		note(&pool, B, ("v3", "reflection", "s9"), "2026-10-25T12:00:00.000Z", "2026-10-25T12:30:00.000Z").await;
		for (id, at) in [
			("v1", "2026-10-25T09:40:00.000Z"),
			("v2", "2026-10-25T10:40:00.000Z"),
			("j1", "2026-10-25T11:40:00.000Z"),
			("v3", "2026-10-25T12:40:00.000Z"),
		] {
			heard(&pool, A, (id, "small", 1), "heard", Some("하나"), at).await;
		}
		for (id, at) in [("v1", "2026-10-26T09:00:00.000Z"), ("j1", "2026-10-26T10:00:00.000Z")] {
			file_next(&pool, A, id, "small").await.unwrap();
			let name = String::from("transcript-") + id + "-1.json";
			record_handed(&mut pool.acquire().await.unwrap(), A, "transcript", &name, Answer::Added, at).await.unwrap();
		}
		let read = |pool: SqlitePool| async move {
			let mut conn = pool.acquire().await.unwrap();
			let unfiled: Vec<String> = unfiled_transcripts(&mut conn, A, 10).await.unwrap().into_iter().map(|heard| heard.note_id).collect();
			let reflections = reflections_inputs(&mut conn, A).await.unwrap();
			let notes: Vec<String> = reflections.notes.into_iter().map(|held| held.note_id).collect();
			let heard: Vec<String> = reflections.transcripts.into_iter().map(|held| held.name).collect();
			let jobs: Vec<String> = jobs_inputs(&mut conn, A).await.unwrap().transcripts.into_iter().map(|held| held.name).collect();
			let at = (reflections_as_of(&mut conn, A).await.unwrap(), jobs_as_of(&mut conn, A).await.unwrap());
			(unfiled, notes, heard, jobs, reflections.set_aside, at)
		};
		let (unfiled, notes, heard_before, jobs, marked, at) = read(pool.clone()).await;
		assert_eq!(unfiled, ["v2", "v3"]);
		assert_eq!(notes, ["v1", "v2", "v3"]);
		assert_eq!(heard_before, ["transcript-v1-1.json"]);
		assert_eq!(jobs, ["transcript-j1-1.json"]);
		assert!(marked.is_empty());
		assert_eq!(at.0.as_deref(), Some("2026-10-26T09:00:00.000Z"));
		assert_eq!(at.1.as_deref(), Some("2026-10-26T10:00:00.000Z"));

		// B sets aside its own v3, an id A holds too and has not set aside.
		set_aside(&pool, B, "v3", "2026-12-01T00:00:00.000Z").await;
		let (unfiled, notes, _, _, set_aside_ids, at) = read(pool.clone()).await;
		assert_eq!(
			(unfiled, notes),
			(
				vec![String::from("v2"), String::from("v3")],
				vec![String::from("v1"), String::from("v2"), String::from("v3")]
			)
		);
		assert!(set_aside_ids.is_empty(), "B's mark is not A's");
		assert_eq!(at.0.as_deref(), Some("2026-10-26T09:00:00.000Z"), "B's mark moves no index of A's");

		for (id, stored_at) in [("v1", "2026-10-27T08:00:00.000Z"), ("v2", "2026-10-27T08:01:00.000Z"), ("j2", "2026-10-27T08:02:00.000Z")] {
			set_aside(&pool, A, id, stored_at).await;
		}
		// A Jobs note set aside before it was heard: heard now, by hand.
		heard(&pool, A, ("j2", "small", 1), "heard", Some("둘"), "2026-10-27T09:00:00.000Z").await;
		let (unfiled, notes, heard, jobs, set_aside_ids, at) = read(pool.clone()).await;
		assert_eq!(unfiled, ["v3", "j2"], "no transcript of a note set aside is filed, but a Jobs note's is");
		assert_eq!(notes, ["v3"], "the reflections index counts no note set aside");
		assert!(heard.is_empty(), "nor a transcript of one already filed: {heard:?}");
		assert_eq!(jobs, ["transcript-j1-1.json"], "the Jobs index still names what a file names");
		assert_eq!(set_aside_ids, ["v1", "v2"], "a Jobs note is not the reflections index's");
		assert_eq!(at.0.as_deref(), Some("2026-10-27T08:01:00.000Z"), "the reflections index moves with its own notes' marks");
		assert_eq!(at.1.as_deref(), Some("2026-10-26T10:00:00.000Z"), "the Jobs index does not move");

		let mut conn = pool.acquire().await.unwrap();
		let rechecked = [
			set_aside_from_routines(&mut conn, A, "v1").await.unwrap(),
			set_aside_from_routines(&mut conn, A, "j2").await.unwrap(),
			set_aside_from_routines(&mut conn, A, "v3").await.unwrap(),
			set_aside_from_routines(&mut conn, B, "v3").await.unwrap(),
		];
		drop(conn);
		assert_eq!(rechecked, [true, false, false, true], "the filer's recheck: set aside, and not a Jobs note");
		assert_eq!(file_next(&pool, A, "j2", "small").await.unwrap(), (1, Change::Added), "the Jobs note is filed");
		let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_note WHERE subject_id = ?1")
			.bind(A)
			.fetch_one(&pool)
			.await
			.unwrap();
		let filed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mailbox_transcript WHERE subject_id = ?1")
			.bind(A)
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!((kept, filed), (5, 3), "the notes and what was filed stay");
	}
}
