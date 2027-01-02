//! How the Jobs mail check's runs went, from the records they leave
//! (paulgsc/some-ui#4553).
//!
//! A check puts a start (`run-mailstart-<stamp>.json`) before anything else
//! and its record (`run-mail-<stamp>.json`) as it ends, both named for when
//! it started. So a check that died leaves a start with no end, and
//! [`stamp`] says so instead of showing the one before it as the last. After
//! each mailbox pass, and every `mailbox::WATCH` between, it reads both and
//! sets the gauges of `metrics::mail_run`, whole each time:
//!
//! - **What became of the newest check** ([`State`]): done, partly done,
//!   stopped, switched off, running, died, a record home can't read, missed,
//!   when the last one due never started, or late, when none has started for a
//!   day. An `off` one looked at nothing, so it is no finished check.
//! - **Whether one due in the last day never came** ([`missed`]), by the times
//!   in `ROUTINE_SCHEDULE`, which still says so once a later one came
//!   (paulgsc/some-ui#4778, its promise MC3). Home goes by what it holds: while
//!   it can't read the mailbox, one that ran reads as missed until its start
//!   arrives.
//! - **What the newest check that read the mail left undone** ([`Left`]), one
//!   stopped or `off` passed over: yes, no or not known, of each thing it can
//!   leave. The trash includes what earlier checks left to retry. What it held
//!   back from the trash is not among them: the owner starred those.
//! - **When the last check that finished began**, since what day a message has
//!   gone unread, and whether the trash has failed for two days: what
//!   `MailUnchecked` (`infra/prometheus/rules/home.yml`) tells on. When it
//!   ended is not said: how long a check takes grows with what it read.
//!
//! A record that breaks its own rules ([`Record::read`]) is one home can't
//! read: nothing it says is shown, since some of it is wrong and home can't
//! say which. What is not known is `NaN`, never 0 or a yes or a no.
//!
//! **No count leaves the records**, alone or as a sum. A check may reach a
//! handful of messages, and when each is a rejection, any count of messages
//! reached, needing nothing done or trashed is their number (docs/identity.md,
//! invariant 47; the owner's C1896). The records are served to no one:
//! `GET /jobs/runs` and `GET /routine/files` ask for their own routines'
//! alone. What each check settled (`run-mailseen-…`) is not read here at all.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use mailbox_repo::{Routine, RoutineFile};
use serde::{Deserialize, Deserializer};
use sqlx::SqlitePool;

use crate::mailbox::index::JOBS_ZONE;
use crate::routine_watch::{dues, Schedule};

/// How long after it starts a check with no end is taken to have died.
/// A check sets itself no limit, and its first, over a full inbox, may be
/// long; checks come three times a day, so two hours still ends well before
/// the next. One that outlasts it shows as what it was once its end arrives.
const RUN_AT_MOST: chrono::Duration = chrono::Duration::hours(2);

/// How long after the newest check started the next is late, three a day
/// being due: what the newest one said is then old news, and not shown.
const LATE_AFTER: chrono::Duration = chrono::Duration::days(1);

/// How long after a check was due it is missed, when none started for it: as
/// long as `RoutineRunOverdue` waits for the other routines. A start is put
/// before anything else, and reaches home within the 15-minute backstop.
const MISSED_AFTER: chrono::Duration = chrono::Duration::minutes(30);

/// How long before its time a check may start and still be the one due then,
/// as `RoutineRunOverdue` has it.
const EARLY_AT_MOST: chrono::Duration = chrono::Duration::hours(1);

/// How long checks have been unable to trash something before it is said.
const TRASH_FAILS_FOR: chrono::Duration = chrono::Duration::days(2);

/// How many of the newest records are read for the last check that finished:
/// some ten days of three a day. With none in them, none finished lately.
const RECORDS_READ: i64 = 30;

/// What became of the newest check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
	Done,
	Partly,
	Stopped,
	/// The check is switched off: it looked at nothing.
	Off,
	/// Started, with no end yet.
	Running,
	/// Started over [`RUN_AT_MOST`] ago, with no end.
	Died,
	/// Its record is one home can't read.
	Unreadable,
	/// Home holds no start of the last one due, [`MISSED_AFTER`] on.
	Missed,
	/// None has started for [`LATE_AFTER`], whatever the newest was.
	Late,
}

impl State {
	pub(crate) const ALL: [Self; 9] = [
		Self::Done,
		Self::Partly,
		Self::Stopped,
		Self::Off,
		Self::Running,
		Self::Died,
		Self::Unreadable,
		Self::Missed,
		Self::Late,
	];

	pub(crate) const fn name(self) -> &'static str {
		match self {
			Self::Done => "done",
			Self::Partly => "partly",
			Self::Stopped => "stopped",
			Self::Off => "off",
			Self::Running => "running",
			Self::Died => "died",
			Self::Unreadable => "unreadable",
			Self::Missed => "missed",
			Self::Late => "late",
		}
	}
}

/// A thing a check that read the mail can leave behind: whether, never how
/// many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Left {
	/// It found messages it never reached.
	Unreached,
	/// It reached some it couldn't tell, read or keep.
	Unsettled,
	/// Gmail refused some it tried to trash.
	TrashRefused,
	/// It tried some and doesn't know if they went.
	TrashUnknown,
}

impl Left {
	pub(crate) const ALL: [Self; 4] = [Self::Unreached, Self::Unsettled, Self::TrashRefused, Self::TrashUnknown];

	pub(crate) const fn name(self) -> &'static str {
		match self {
			Self::Unreached => "unreached",
			Self::Unsettled => "unsettled",
			Self::TrashRefused => "trash-refused",
			Self::TrashUnknown => "trash-unknown",
		}
	}
}

/// What the records say, together. Each `None` is not known.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Said {
	pub(crate) state: Option<State>,
	/// When the last check that finished began, in Unix seconds; 0 when none
	/// did and one was due.
	pub(crate) finished: Option<i64>,
	/// Since the start of what day, the owner's, a message has gone unread,
	/// in Unix seconds; 0 when none has.
	pub(crate) unread_since: Option<i64>,
	/// What the newest check that read the mail left, each in [`Left::ALL`]'s
	/// order.
	pub(crate) left: Option<Vec<Left>>,
	/// Whether each check that tried the trash, over two days, left some;
	/// not known when none tried it.
	pub(crate) trash_fails: Option<bool>,
	/// Whether home holds no start of a check due in the last day; not known where
	/// none is expected, or home holds no record of one.
	pub(crate) missed: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Outcome {
	Done,
	Partly,
	Stopped,
}

/// Why a check did not do all of it, from a closed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Why {
	Off,
	NoMail,
	NoIndex,
	WaitingFiles,
	OutOfTime,
}

/// The two classes a message a check settled is in. A rejection, a board's
/// promotion and a receipt are all `nothing-to-do`: told apart nowhere.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Classes {
	waits: i64,
	nothing_to_do: i64,
}

/// What it did about the trash, in messages, earlier checks' retries
/// included.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trash {
	/// Meant for the trash: held back or tried.
	planned: i64,
	/// Left on purpose, being starred.
	held: i64,
	/// Tried: seen there after, refused, or not known.
	tried: i64,
	seen: i64,
	refused: i64,
	unknown: i64,
}

/// `run-mail-<stamp>.json`, as `@some-ui/job-desk` writes one.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
	schema: String,
	routine: String,
	#[serde(deserialize_with = "instant")]
	started_at: DateTime<Utc>,
	#[serde(deserialize_with = "instant")]
	finished_at: DateTime<Utc>,
	outcome: Outcome,
	#[serde(deserialize_with = "nullable")]
	why: Option<Why>,
	#[serde(deserialize_with = "nullable")]
	found: Option<i64>,
	reached: i64,
	classes: Classes,
	unsettled: i64,
	#[serde(deserialize_with = "day")]
	unread_since: Option<NaiveDate>,
	trash: Trash,
}

/// A key that must be there, `null` or not: without this, one left out reads
/// as `null`.
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
	Option::deserialize(deserializer)
}

/// An RFC 3339 instant.
fn instant<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DateTime<Utc>, D::Error> {
	let text = String::deserialize(deserializer)?;
	DateTime::parse_from_rfc3339(&text).map(|at| at.with_timezone(&Utc)).map_err(serde::de::Error::custom)
}

/// A calendar day, `YYYY-MM-DD`, or `null`.
fn day<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<NaiveDate>, D::Error> {
	let text = Option::<String>::deserialize(deserializer)?;
	text.map(|text| NaiveDate::parse_from_str(&text, "%Y-%m-%d")).transpose().map_err(serde::de::Error::custom)
}

const RUN_SCHEMA: &str = "some-ui.routine-run/1";

impl Record {
	/// `body` as the record of the check that started at `started`, if it
	/// keeps the rules `@some-ui/job-desk` writes one by: its parts add up; a
	/// `done` one reached all it found, with nothing unread and no `why`; a
	/// `partly` one says since when a message has gone unread, a day no later
	/// than its own; and a `stopped` one, `off` among them, says what stopped
	/// it and did nothing.
	fn read(started: DateTime<Utc>, body: &[u8]) -> Option<Self> {
		let Ok(record) = serde_json::from_slice::<Self>(body) else {
			return None;
		};
		let Classes { waits, nothing_to_do } = record.classes;
		let Trash {
			planned,
			held,
			tried,
			seen,
			refused,
			unknown,
		} = record.trash;
		let counts = [record.reached, waits, nothing_to_do, record.unsettled, planned, held, tried, seen, refused, unknown];
		let adds_up = counts.iter().chain(record.found.iter()).all(|count| (0..=i64::from(u32::MAX)).contains(count))
			&& record.reached == waits + nothing_to_do + record.unsettled
			&& planned == held + tried
			&& tried == seen + refused + unknown;
		let today = started.with_timezone(&JOBS_ZONE).date_naive();
		let fits = match (record.outcome, record.why) {
			(Outcome::Done, None) => record.found == Some(record.reached) && record.unread_since.is_none(),
			(Outcome::Partly, None | Some(Why::OutOfTime)) => record.found.is_some_and(|found| record.reached <= found) && record.unread_since.is_some_and(|day| day <= today),
			(Outcome::Stopped, Some(Why::Off | Why::NoMail | Why::NoIndex | Why::WaitingFiles)) => {
				record.found.is_none() && record.unread_since.is_none() && counts.iter().all(|count| *count == 0)
			}
			(Outcome::Done | Outcome::Partly, Some(_)) | (Outcome::Stopped, None | Some(Why::OutOfTime)) => false,
		};
		let whole = record.schema == RUN_SCHEMA && record.routine == Routine::Mail.name() && record.started_at == started && record.finished_at >= started && adds_up && fits;
		whole.then_some(record)
	}

	/// Since when a message has gone unread by this check, 0 for none, or
	/// `None` when it doesn't say: only a `done` one knows that none has.
	fn unread(&self) -> Option<i64> {
		match (self.unread_since, self.outcome) {
			(Some(day), _) => start_of(day),
			(None, Outcome::Done) => Some(0),
			(None, Outcome::Partly | Outcome::Stopped) => None,
		}
	}

	fn left(&self) -> Vec<Left> {
		let is = |left: &Left| match left {
			Left::Unreached => self.found.is_some_and(|found| self.reached < found),
			Left::Unsettled => self.unsettled > 0,
			Left::TrashRefused => self.trash.refused > 0,
			Left::TrashUnknown => self.trash.unknown > 0,
		};
		Left::ALL.into_iter().filter(is).collect()
	}

	const fn state(&self) -> State {
		match (self.why, self.outcome) {
			(Some(Why::Off), _) => State::Off,
			(_, Outcome::Done) => State::Done,
			(_, Outcome::Partly) => State::Partly,
			(_, Outcome::Stopped) => State::Stopped,
		}
	}
}

/// When a record's name says its check started (`…-<YYYYMMDDTHHMMSSZ>.json`),
/// which its start and its end share.
fn stamp_of(name: &str) -> Option<DateTime<Utc>> {
	let (_, stamp) = name.strip_suffix(".json")?.rsplit_once('-')?;
	let Ok(at) = chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%dT%H%M%SZ") else {
		return None;
	};
	Some(at.and_utc())
}

/// What `ends`, the newest records of checks that ended, and `starts`, the
/// newest starts, say at `now`; `due` when home expects checks at all.
fn read(ends: &[RoutineFile], starts: &[RoutineFile], due: bool, now: DateTime<Utc>) -> Said {
	// One stamped later than now (a clock, a typo) would be the newest for
	// good, so it is passed over.
	let mut ended: Vec<(DateTime<Utc>, Option<Record>)> = ends
		.iter()
		.filter_map(|file| stamp_of(&file.name).map(|at| (at, Record::read(at, &file.body))))
		.filter(|(at, _)| *at <= now)
		.collect();
	ended.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
	let began = starts.iter().filter_map(|file| stamp_of(&file.name)).filter(|at| *at <= now).max();
	let newest = ended.first();
	let unended = began.filter(|began| newest.is_none_or(|(ended, _)| ended < began));
	let started = unended.or_else(|| newest.map(|(at, _)| *at));
	let late = started.is_some_and(|started| now - started > LATE_AFTER);
	let state = if late {
		Some(State::Late)
	} else if let Some(began) = unended {
		Some(if now - began > RUN_AT_MOST { State::Died } else { State::Running })
	} else {
		newest.map(|(_, record)| record.as_ref().map_or(State::Unreadable, Record::state))
	};
	let finished = ended
		.iter()
		.filter_map(|(_, record)| record.as_ref())
		.filter(|record| record.state() == State::Done && record.finished_at <= now)
		.map(|record| record.started_at.timestamp())
		.max();
	// Those that looked at the mail, newest first, one home can't read among
	// them, since it may have.
	let looked: Vec<Option<&Record>> = ended
		.iter()
		.map(|(_, record)| record.as_ref())
		.filter(|record| record.is_none_or(|record| record.state() != State::Off))
		.collect();
	// The newest that read the mail, no older than a day, one home can't read
	// standing in its way.
	let read = ended.iter().find(|(_, record)| record.as_ref().is_none_or(|record| record.found.is_some()));
	Said {
		state,
		finished: finished.or_else(|| (due || started.is_some()).then_some(0)),
		unread_since: unread(&looked).filter(|since| *since > 0 || !late),
		left: read.filter(|(at, _)| now - *at <= LATE_AFTER).and_then(|(_, record)| record.as_ref()).map(Record::left),
		trash_fails: trash_fails(ended.iter().filter_map(|(_, record)| record.as_ref())),
		missed: None,
	}
}

/// What [`read`] says, with the checks `schedule` expects that never started.
/// One that is missed leaves no record, so without it the one before reads as
/// the newest, in good health, until the next starts.
fn watched(ends: &[RoutineFile], starts: &[RoutineFile], schedule: Option<&Schedule>, now: DateTime<Utc>) -> Said {
	let mut said = read(ends, starts, schedule.is_some(), now);
	let began: Vec<DateTime<Utc>> = ends.iter().chain(starts).filter_map(|file| stamp_of(&file.name)).filter(|at| *at <= now).collect();
	let missed = schedule.and_then(|schedule| missed(&began, schedule, now));
	said.missed = missed.as_ref().map(|missed| !missed.is_empty());
	// A later one that came is the newest: what it did is said, not the one before it that never was.
	let is_last = missed.as_ref().and_then(|missed| missed.last()).is_some_and(|due| began.iter().all(|at| at < due));
	if is_last && said.state != Some(State::Late) {
		said.state = Some(State::Missed);
	}
	said
}

/// The times of the day up to [`MISSED_AFTER`] before `now`, oldest first,
/// that a check was due and home holds no start of one for: none of `began`
/// from [`EARLY_AT_MOST`] before it until as long before the next. So one that
/// starts later than that is the next's, as `RoutineRunOverdue` has it.
///
/// None due before the oldest home knows of is among them, since checks may
/// not have been expected yet; `None` when it knows of none. Home keeps no
/// record of when it was told to expect a time, so one added to
/// `ROUTINE_SCHEDULE` after a check had run reads as missed for the day before
/// it was added.
fn missed(began: &[DateTime<Utc>], schedule: &Schedule, now: DateTime<Utc>) -> Option<Vec<DateTime<Utc>>> {
	let first = began.iter().min()?;
	let since = now - MISSED_AFTER;
	// On to the next day's, so the last one due has the next to end it.
	let dues = dues(schedule, since - LATE_AFTER, now + LATE_AFTER + LATE_AFTER);
	let came = |due: DateTime<Utc>, next: DateTime<Utc>| began.iter().any(|at| *at >= due - EARLY_AT_MOST && *at < next - EARLY_AT_MOST);
	let asked = dues.iter().zip(dues.iter().skip(1)).filter(|(due, _)| **due <= since && *due >= first);
	Some(asked.filter(|(due, next)| !came(**due, **next)).map(|(due, _)| *due).collect())
}

/// Whether each check of `records`, newest first, that tried the trash left
/// some of it, back to one [`TRASH_FAILS_FOR`] before the newest that tried.
/// One that tried none says nothing either way, so what the last that did
/// say stands until another tries, or the first to fail is no longer among
/// the records read. One that trashed only some counts as failing: what it
/// left may never go.
fn trash_fails<'a>(records: impl Iterator<Item = &'a Record>) -> Option<bool> {
	let mut tried = records.filter(|record| record.trash.tried > 0).peekable();
	let newest = tried.peek()?.started_at;
	let failed = tried.take_while(|record| record.trash.seen < record.trash.tried).last();
	Some(failed.is_some_and(|first| newest - first.started_at >= TRASH_FAILS_FOR))
}

/// Since when a message has gone unread, by the newest of `looked` that
/// says. One before it that says none has is out of date once a later check
/// doesn't say; one that names a day still stands, since no check since has
/// said that message was read.
fn unread(looked: &[Option<&Record>]) -> Option<i64> {
	let (passed, since) = looked
		.iter()
		.enumerate()
		.find_map(|(passed, record)| record.and_then(Record::unread).map(|since| (passed, since)))?;
	(since > 0 || passed == 0).then_some(since)
}

/// When `day` starts where the owner is, in Unix seconds.
fn start_of(day: NaiveDate) -> Option<i64> {
	JOBS_ZONE.from_local_datetime(&day.and_time(chrono::NaiveTime::MIN)).earliest().map(|at| at.timestamp())
}

/// Sets every gauge from what home holds of `subject`'s; `schedule` is the
/// mail check's in `ROUTINE_SCHEDULE`, if it names one. A read that fails leaves them as
/// they were and says so in the log.
pub(crate) async fn stamp(db: &SqlitePool, subject: &str, schedule: Option<&Schedule>, now: DateTime<Utc>) {
	match held(db, subject).await {
		Ok((ends, starts)) => crate::metrics::mail_run::record(&watched(&ends, &starts, schedule, now)),
		Err(err) => tracing::error!(error = %err, "could not read the mail check's records"),
	}
}

async fn held(db: &SqlitePool, subject: &str) -> Result<(Vec<RoutineFile>, Vec<RoutineFile>), mailbox_repo::MailboxError> {
	let mut conn = db.acquire().await.map_err(mailbox_repo::MailboxError::Storage)?;
	let ends = mailbox_repo::runs(&mut conn, subject, Routine::Mail, RECORDS_READ).await?;
	let starts = mailbox_repo::mail_starts(&mut conn, subject, RECORDS_READ).await?;
	Ok((ends, starts))
}

/// Nothing is known: there is no account, or none home can tell is the
/// owner's.
pub(crate) fn nothing_known() {
	crate::metrics::mail_run::record(&Said::default());
}

#[cfg(test)]
mod tests {
	use super::{read, stamp_of, watched, Left, Said, State};
	use crate::routine_watch::{parse_schedules, Schedule};
	use chrono::{DateTime, Utc};
	use mailbox_repo::RoutineFile;
	use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
	use serde_json::{json, Value};
	use sqlx::sqlite::SqlitePoolOptions;
	use sqlx::SqlitePool;

	fn at(text: &str) -> DateTime<Utc> {
		DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
	}

	fn file(name: &str, body: &Value) -> RoutineFile {
		RoutineFile {
			folder: String::from("run"),
			name: name.to_owned(),
			body: body.to_string().into_bytes(),
		}
	}

	fn start(stamp: &str) -> RoutineFile {
		file(&(String::from("run-mailstart-") + stamp + ".json"), &json!({}))
	}

	/// A check that did all of it, at `stamp` for four minutes, over made-up
	/// counts, with `extra` over it.
	fn end(stamp: &str, extra: &Value) -> RoutineFile {
		let started = stamp_of(&(String::from("x-") + stamp + ".json")).unwrap();
		let mut body = json!({
			"schema": "some-ui.routine-run/1", "routine": "mail", "startedAt": started.to_rfc3339(),
			"finishedAt": (started + chrono::Duration::minutes(4)).to_rfc3339(), "outcome": "done", "why": null,
			"found": 20, "reached": 20, "classes": { "waits": 2, "nothing-to-do": 18 }, "unsettled": 0, "unreadSince": null,
			"trash": { "planned": 6, "held": 0, "tried": 6, "seen": 6, "refused": 0, "unknown": 0 }
		});
		for (key, value) in extra.as_object().unwrap() {
			body[key] = value.clone();
		}
		file(&(String::from("run-mail-") + stamp + ".json"), &body)
	}

	/// What a check that ran out of time leaves, over `extra`.
	fn partly(stamp: &str, extra: &Value) -> RoutineFile {
		let mut part = json!({
			"outcome": "partly", "why": "out-of-time", "reached": 5, "classes": { "waits": 1, "nothing-to-do": 3 }, "unsettled": 1, "unreadSince": "2026-12-28"
		});
		for (key, value) in extra.as_object().unwrap() {
			part[key] = value.clone();
		}
		end(stamp, &part)
	}

	/// What a check that never looked leaves, for `why`.
	fn stopped(stamp: &str, why: &str) -> RoutineFile {
		end(
			stamp,
			&json!({
				"outcome": "stopped", "why": why, "found": null, "reached": 0, "classes": { "waits": 0, "nothing-to-do": 0 }, "unsettled": 0,
				"trash": { "planned": 0, "held": 0, "tried": 0, "seen": 0, "refused": 0, "unknown": 0 }
			}),
		)
	}

	const MORNING: &str = "20261229T153000Z";
	const NOON: &str = "20261229T210000Z";
	const EVENING: &str = "20261230T030000Z";
	const MORNING_BEGAN: &str = "2026-12-29T15:30:00Z";
	/// When 2026-12-28 starts in Los Angeles.
	const MONDAY: &str = "2026-12-28T08:00:00Z";
	const AFTER_NOON: &str = "2026-12-29T22:00:00Z";

	fn seconds(text: &str) -> i64 {
		at(text).timestamp()
	}

	#[test]
	fn a_finished_check_shows_as_done_with_nothing_left() {
		let said = read(&[end(MORNING, &json!({}))], &[start(MORNING)], true, at("2026-12-29T16:00:00Z"));
		assert_eq!(
			said,
			Said {
				state: Some(State::Done),
				finished: Some(seconds(MORNING_BEGAN)),
				unread_since: Some(0),
				trash_fails: Some(false),
				missed: None,
				left: Some(vec![]),
			}
		);
	}

	/// A partial and a stopped check each show as what they were, and neither
	/// moves when a check last finished; one that read nothing takes back
	/// nothing the last that did left.
	#[test]
	fn a_partial_and_a_stopped_check_show_as_what_they_were() {
		let morning = end(MORNING, &json!({}));
		let said = read(&[morning.clone(), partly(NOON, &json!({}))], &[start(MORNING), start(NOON)], true, at(AFTER_NOON));
		assert_eq!((said.state, said.finished), (Some(State::Partly), Some(seconds(MORNING_BEGAN))));
		assert_eq!(said.unread_since, Some(seconds(MONDAY)), "the start of the owner's day");
		assert_eq!(said.left, Some(vec![Left::Unreached, Left::Unsettled]));
		for why in ["no-mail", "no-index", "waiting-files"] {
			let said = read(&[stopped(NOON, why), morning.clone()], &[start(NOON)], true, at(AFTER_NOON));
			assert_eq!((said.state, said.finished), (Some(State::Stopped), Some(seconds(MORNING_BEGAN))), "{why}");
			let after = read(&[stopped(NOON, why), partly(MORNING, &json!({}))], &[], true, at(AFTER_NOON));
			assert!(after.left.unwrap().contains(&Left::Unreached), "{why}");
			assert_eq!(read(&[stopped(NOON, why)], &[], true, at(AFTER_NOON)).left, None, "{why}");
		}
	}

	/// Days are the owner's: one started at seven in the evening on the 29th
	/// can't say a message came on the 30th, though it is that day in UTC.
	#[test]
	fn a_message_unread_since_tomorrow_is_no_record() {
		let now = at("2026-12-30T04:00:00Z");
		for (day, state) in [("2026-12-29", State::Partly), ("2026-12-30", State::Unreadable)] {
			let said = read(&[partly(EVENING, &json!({ "unreadSince": day }))], &[], true, now);
			assert_eq!(said.state, Some(state), "{day}");
		}
	}

	/// What a check may honestly say at the edge of the rules is read: a
	/// partial one that gives no reason, one that reached all it found and
	/// couldn't open some, one whose oldest unread came that day, and one
	/// over more messages than most, in no time at all.
	#[test]
	fn a_record_at_the_edge_of_the_rules_is_read() {
		for extra in [json!({ "why": null }), json!({ "why": null, "found": 5 }), json!({ "unreadSince": "2026-12-29" })] {
			let said = read(&[partly(NOON, &extra)], &[], true, at(AFTER_NOON));
			assert_eq!(said.state, Some(State::Partly), "{extra}");
			assert!(said.unread_since.is_some_and(|since| since > 0), "{extra}");
		}
		let many = json!({ "finishedAt": "2026-12-29T21:00:00Z", "found": 150, "reached": 150, "classes": { "waits": 0, "nothing-to-do": 150 } });
		assert_eq!(read(&[end(NOON, &many)], &[], true, at(AFTER_NOON)).state, Some(State::Done));
	}

	/// The trash fails once each check that tried it over two days left some,
	/// refused or not known to have gone. One that tried none changes
	/// nothing, a check that trashed all it tried ends it, and one refusal
	/// long ago is no two days of them.
	#[test]
	fn a_trash_that_fails_for_two_days_is_said_through_checks_that_try_none() {
		let trash = |tried: i64, refused: i64, unknown: i64| json!({ "trash": { "planned": tried, "held": 0, "tried": tried, "seen": tried - refused - unknown, "refused": refused, "unknown": unknown } });
		let (sunday, monday, tuesday, wednesday) = ("20261227T153000Z", "20261228T153000Z", MORNING, "20261230T153000Z");
		let now = at("2026-12-30T16:00:00Z");
		let fails = |checks: &[(&str, Value)]| {
			let ends: Vec<RoutineFile> = checks.iter().map(|(stamp, trash)| end(stamp, trash)).collect();
			read(&ends, &[], true, now).trash_fails
		};
		let (refused, unknown, clean, none) = (trash(3, 1, 0), trash(3, 0, 3), trash(3, 0, 0), trash(0, 0, 0));
		let over = |between: &Value, last: &Value| fails(&[(monday, refused.clone()), (tuesday, between.clone()), (wednesday, last.clone())]);
		assert_eq!(over(&refused, &refused), Some(true));
		assert_eq!(over(&unknown, &unknown), Some(true));
		assert_eq!(over(&none, &refused), Some(true), "it tried none between");
		assert_eq!(over(&clean, &refused), Some(false), "it worked between");
		assert_eq!(over(&refused, &clean), Some(false), "it works now");
		assert_eq!(over(&refused, &none), Some(false), "a day of them, then none tried");
		assert_eq!(fails(&[(sunday, refused.clone()), (tuesday, refused.clone()), (wednesday, none.clone())]), Some(true));
		assert_eq!(fails(&[(sunday, refused.clone()), (monday, none.clone())]), Some(false), "one, long ago");
		assert_eq!(fails(&[(monday, none)]), None);
		// Starred mail alone, a record home can't read, and a check that did
		// part of it: none ends two days of failures.
		let starred = json!({ "trash": { "planned": 2, "held": 2, "tried": 0, "seen": 0, "refused": 0, "unknown": 0 } });
		assert_eq!(over(&starred, &refused), Some(true));
		assert_eq!(over(&json!({ "rejections": 3 }), &refused), Some(true));
		let ends = [end(monday, &refused), partly(wednesday, &refused)];
		assert_eq!(read(&ends, &[], true, now).trash_fails, Some(true));
		// An hour short of two days, and they began that hour later.
		assert_eq!(fails(&[("20261228T163000Z", refused.clone()), (wednesday, refused.clone())]), Some(false));
	}

	/// Each way the trash can go wrong shows as itself; one held back is a
	/// message the owner starred, so it is none.
	#[test]
	fn a_refused_trash_shows_as_refused() {
		for (trash, left) in [
			(
				json!({ "planned": 4, "held": 0, "tried": 4, "seen": 0, "refused": 4, "unknown": 0 }),
				vec![Left::TrashRefused],
			),
			(json!({ "planned": 4, "held": 1, "tried": 3, "seen": 3, "refused": 0, "unknown": 0 }), vec![]),
			(
				json!({ "planned": 4, "held": 0, "tried": 4, "seen": 3, "refused": 0, "unknown": 1 }),
				vec![Left::TrashUnknown],
			),
		] {
			let said = read(&[end(MORNING, &json!({ "trash": trash }))], &[], true, at("2026-12-29T16:00:00Z"));
			assert_eq!((said.state, said.left), (Some(State::Done), Some(left)));
		}
	}

	/// A start with no end is running for two hours and has died after them,
	/// until its end arrives after all; and the check before it is not shown
	/// as the last.
	#[test]
	fn a_start_with_no_end_has_died_after_two_hours_until_its_end_arrives() {
		let (ends, starts) = ([end(MORNING, &json!({}))], [start(MORNING), start(NOON)]);
		for (now, state) in [
			("2026-12-29T21:00:00Z", State::Running),
			("2026-12-29T23:00:00Z", State::Running),
			("2026-12-29T23:00:01Z", State::Died),
		] {
			let said = read(&ends, &starts, true, at(now));
			assert_eq!(said.state, Some(state), "{now}");
			assert_eq!(said.finished, Some(seconds(MORNING_BEGAN)));
		}
		let ended = read(&[ends[0].clone(), end(NOON, &json!({}))], &starts, true, at("2026-12-29T23:30:00Z"));
		assert_eq!(ended.state, Some(State::Done), "its end came");
	}

	/// With no check for a day, the newest's own word is old news: it is late,
	/// nothing it left is said, and "none unread" is no longer known, while a
	/// day one was unread since still stands.
	#[test]
	fn a_check_a_day_old_is_late_and_its_word_is_not_shown_as_todays() {
		let done = [end(MORNING, &json!({}))];
		let fresh = read(&done, &[], true, at("2026-12-30T15:30:00Z"));
		assert_eq!((fresh.state, fresh.unread_since), (Some(State::Done), Some(0)));
		let late = read(&done, &[], true, at("2026-12-30T15:30:01Z"));
		assert_eq!((late.state, late.unread_since, late.left), (Some(State::Late), None, None));
		assert_eq!(late.finished, Some(seconds(MORNING_BEGAN)));
		let died = read(&done, &[start(NOON)], true, at("2026-12-31T00:00:00Z"));
		assert_eq!(died.state, Some(State::Late));
		let off_since = [partly(MORNING, &json!({})), stopped("20261231T153000Z", "off")];
		let off = read(&off_since, &[], true, at("2026-12-31T16:00:00Z"));
		assert_eq!((off.state, off.left), (Some(State::Off), None), "what it left two days ago");
		let unread = read(&[partly(MORNING, &json!({}))], &[], true, at("2027-01-02T00:00:00Z"));
		assert_eq!((unread.state, unread.unread_since), (Some(State::Late), Some(seconds(MONDAY))));
	}

	/// Only a finished check knows that none is unread. One that doesn't say
	/// leaves the last day said standing, and an earlier "none" not known.
	#[test]
	fn a_check_that_does_not_say_what_is_unread_is_no_none() {
		let now = at("2026-12-30T04:00:00Z");
		let after = |before: RoutineFile| read(&[before, stopped(EVENING, "no-mail")], &[], true, now).unread_since;
		assert_eq!(after(partly(NOON, &json!({}))), Some(seconds(MONDAY)));
		assert_eq!(after(end(NOON, &json!({}))), None);
		assert_eq!(read(&[stopped(EVENING, "no-mail")], &[], true, now).unread_since, None);
		let unreadable = end(EVENING, &json!({ "rejections": 3 }));
		assert_eq!(read(&[end(NOON, &json!({})), unreadable], &[], true, now).unread_since, None);
	}

	/// A check that was switched off shows as off; it is never one that
	/// finished, and it hides nothing the last that looked said.
	#[test]
	fn an_off_check_is_never_a_finished_one() {
		let alone = read(&[stopped(NOON, "off")], &[start(NOON)], true, at(AFTER_NOON));
		assert_eq!((alone.state, alone.finished, alone.unread_since, alone.left), (Some(State::Off), Some(0), None, None));
		let said = read(&[stopped(NOON, "off"), partly(MORNING, &json!({}))], &[], true, at(AFTER_NOON));
		assert_eq!((said.state, said.unread_since), (Some(State::Off), Some(seconds(MONDAY))));
		assert!(said.left.unwrap().contains(&Left::Unreached));
		let done = read(&[stopped(NOON, "off"), end(MORNING, &json!({}))], &[], true, at(AFTER_NOON));
		assert_eq!((done.finished, done.unread_since), (Some(seconds(MORNING_BEGAN)), Some(0)));
	}

	/// A record off its shape, or that breaks its own rules, is unreadable:
	/// nothing of it is shown, it finishes nothing, and an older check's word
	/// is not shown as if it were its.
	#[test]
	fn a_record_that_does_not_add_up_shows_nothing() {
		let done = |extra: Value| end(NOON, &extra);
		let part = |extra: Value| partly(NOON, &extra);
		let without = |key: &str| {
			let mut body: Value = serde_json::from_slice(&end(NOON, &json!({})).body).unwrap();
			body.as_object_mut().unwrap().remove(key).unwrap();
			file("run-mail-20261229T210000Z.json", &body)
		};
		let off = |extra: Value| {
			let mut body: Value = serde_json::from_slice(&stopped(NOON, "off").body).unwrap();
			for (key, value) in extra.as_object().unwrap() {
				body[key] = value.clone();
			}
			file("run-mail-20261229T210000Z.json", &body)
		};
		let mut unsaid: Value = serde_json::from_slice(&stopped(NOON, "no-mail").body).unwrap();
		unsaid.as_object_mut().unwrap().remove("found").unwrap();
		let unsaid = file("run-mail-20261229T210000Z.json", &unsaid);
		for off in [
			done(json!({ "reached": 21 })),
			done(json!({ "unsettled": 2 })),
			done(json!({ "classes": { "waits": 2, "nothing-to-do": 18, "rejections": 3 } })),
			done(json!({ "classes": { "waits": -1, "nothing-to-do": 21 } })),
			done(json!({ "trash": { "planned": 6, "held": 0, "tried": 5, "seen": 5, "refused": 0, "unknown": 0 } })),
			done(json!({ "trash": { "planned": 6, "held": 0, "tried": 6, "seen": 5, "refused": 0, "unknown": 0 } })),
			done(json!({ "outcome": "fine" })),
			done(json!({ "why": "tired" })),
			done(json!({ "routine": "jobs" })),
			done(json!({ "schema": "some-ui.routine-run/2" })),
			done(json!({ "startedAt": "2026-12-29T21:00:01Z" })),
			done(json!({ "finishedAt": "2026-12-29T20:59:59Z" })),
			done(json!({ "finishedAt": "9 PM" })),
			done(json!({ "rejections": 3 })),
			done(json!({ "found": 40 })),
			done(json!({ "found": null })),
			done(json!({ "why": "out-of-time" })),
			done(json!({ "why": "off" })),
			without("why"),
			without("found"),
			without("unreadSince"),
			done(json!({ "trash": { "planned": 6, "held": 0, "tried": 6, "seen": 6, "refused": 0, "unknown": 0, "rejections": 3 } })),
			done(json!({ "trash": { "planned": 5, "held": 0, "tried": 6, "seen": 6, "refused": 0, "unknown": 0 } })),
			done(json!({ "trash": { "planned": 6, "held": 0, "tried": 6, "seen": 6, "refused": 1, "unknown": 0 } })),
			done(json!({ "classes": { "waits": 2, "nothing-to-do": 17 } })),
			done(json!({ "unreadSince": "2026-12-28" })),
			part(json!({ "why": "off" })),
			part(json!({ "why": "no-index" })),
			part(json!({ "unreadSince": null })),
			off(json!({ "why": null })),
			unsaid,
			off(json!({ "why": "out-of-time" })),
			off(json!({ "why": "no-mail", "found": 0 })),
			off(json!({ "why": "no-mail", "reached": 1, "unsettled": 1 })),
			part(json!({ "found": 4 })),
			part(json!({ "found": null })),
			part(json!({ "unreadSince": "2026-12-30" })),
			part(json!({ "unreadSince": "2026-02-30" })),
			off(json!({ "found": 0 })),
			off(json!({ "unreadSince": "2026-12-28" })),
			off(json!({ "trash": { "planned": 1, "held": 1, "tried": 0, "seen": 0, "refused": 0, "unknown": 0 } })),
		] {
			let said = read(&[off.clone(), end(MORNING, &json!({}))], &[], true, at(AFTER_NOON));
			let body = String::from_utf8(off.body).unwrap();
			assert_eq!((said.state, said.left, said.unread_since), (Some(State::Unreadable), None, None), "{body}");
			assert_eq!(said.finished, Some(seconds(MORNING_BEGAN)), "{body}");
		}
	}

	/// With no record, nothing is known; once a check is due, or one began,
	/// that none finished is said, so the alert has something to tell on. A
	/// record stamped later than now, or by no time, is passed over, and one
	/// that says it finished later than now has not.
	#[test]
	fn no_record_is_not_known_and_a_due_check_that_never_came_is_said() {
		assert_eq!(read(&[], &[], false, at(AFTER_NOON)), Said::default());
		let due = read(&[], &[], true, at(AFTER_NOON));
		assert_eq!((due.state, due.finished, due.left), (None, Some(0), None));
		assert_eq!(read(&[], &[start(NOON)], false, at(AFTER_NOON)).finished, Some(0));
		let ahead = read(&[end(EVENING, &json!({}))], &[start(EVENING), start("soon")], false, at(AFTER_NOON));
		assert_eq!(ahead, Said::default());
		assert_eq!(read(&[end(NOON, &json!({}))], &[], true, at("2026-12-29T21:03:59Z")).finished, Some(0));
	}

	/// As the owner's checks are due.
	fn thrice() -> Schedule {
		parse_schedules("mail 07:30,13:30,19:30 America/Los_Angeles").unwrap().remove(0)
	}

	/// The promise MC3 (paulgsc/some-ui's ledger; #4778): a check that never
	/// started never reads as a quiet one. Each of the day's three missed in
	/// turn, at each instant around it: nothing for half an hour, then missed
	/// until the next starts, which still leaves the day saying one never came,
	/// and nothing a day on.
	#[test]
	fn a_check_that_never_started_reads_as_missed_and_stays_told_for_a_day() {
		// The checks of three days, four minutes after each time, as Gmail's are.
		let dues = crate::routine_watch::dues(&thrice(), at("2026-12-27T08:00:00Z"), at("2026-12-30T08:00:00Z"));
		assert_eq!(dues.len(), 9);
		let stamp = |due: DateTime<Utc>| (due + chrono::Duration::minutes(4)).format("%Y%m%dT%H%M%SZ").to_string();
		for gone in 3..6 {
			let ends: Vec<RoutineFile> = (0..9).filter(|i| *i != gone).map(|i| end(&stamp(dues[i]), &json!({}))).collect();
			let whole: Vec<RoutineFile> = dues.iter().map(|due| end(&stamp(*due), &json!({}))).collect();
			let (due, next) = (dues[gone], dues[gone + 1]);
			let after = |from: DateTime<Utc>, seconds: i64| from + chrono::Duration::seconds(seconds);
			for (now, state, missed) in [
				(after(due, -1), State::Done, false),
				(after(due, 1799), State::Done, false),
				(after(due, 1800), State::Missed, true),
				(after(next, 239), State::Missed, true),
				(after(next, 240 + 4 * 60), State::Done, true),
				(after(due, 86_400 + 1799), State::Done, true),
				(after(due, 86_400 + 1800), State::Done, false),
			] {
				let said = watched(&ends, &[], Some(&thrice()), now);
				assert_eq!((said.state, said.missed), (Some(state), Some(missed)), "{due} missed, at {now}");
				let all = watched(&whole, &[], Some(&thrice()), now);
				assert_eq!(all.missed, Some(false), "none missed, at {now}");
				assert_ne!(all.state, Some(State::Missed), "none missed, at {now}");
				// Nothing but what was missed differs from the records' own word.
				let alone = read(&ends, &[], true, now);
				assert_eq!(
					Said {
						state: alone.state,
						missed: None,
						..said
					},
					alone
				);
			}
		}
	}

	/// One that starts late or up to an hour early is the one due; one with no
	/// end was there; none is missed before the first home knows of, nor where
	/// none is expected; and a day with none is late, not missed.
	#[test]
	fn a_check_is_missed_only_when_none_started_for_its_time() {
		let noon = "2026-12-29T21:30:00Z";
		let said = |starts: &[RoutineFile], now: &str| {
			let said = watched(&[end(MORNING, &json!({}))], starts, Some(&thrice()), at(now));
			(said.state, said.missed)
		};
		assert_eq!(said(&[], "2026-12-29T22:00:00Z"), (Some(State::Missed), Some(true)), "{noon} missed");
		for (stamp, now, state) in [
			("20261229T203000Z", "2026-12-29T22:00:00Z", State::Running),
			("20261229T234500Z", "2026-12-29T23:50:00Z", State::Running),
			("20261229T213000Z", "2026-12-29T23:50:00Z", State::Died),
		] {
			assert_eq!(said(&[start(stamp)], now), (Some(state), Some(false)), "started at {stamp}");
		}
		// An hour and a second before, it was another run.
		assert_eq!(said(&[start("20261229T202959Z")], "2026-12-29T22:00:00Z"), (Some(State::Missed), Some(true)));
		assert_eq!(said(&[], "2026-12-30T15:30:01Z"), (Some(State::Late), Some(true)));

		// The next one, early, is not the one missed before it.
		let early = [start("20261230T023000Z")];
		assert_eq!(said(&early, "2026-12-30T02:31:00Z"), (Some(State::Running), Some(true)));
		assert_eq!(said(&[start("20261230T022959Z")], "2026-12-30T02:31:00Z"), (Some(State::Running), Some(false)));

		// With one a day, over a day of 25 hours: late, and the day says one never came.
		let daily = parse_schedules("mail 07:30 America/Los_Angeles").unwrap().remove(0);
		let once = watched(&[end("20261030T143400Z", &json!({}))], &[], Some(&daily), at("2026-10-31T15:00:00Z"));
		assert_eq!((once.state, once.missed), (Some(State::Late), Some(true)));

		let ends = [end(MORNING, &json!({}))];
		let first = watched(&ends, &[], Some(&thrice()), at("2026-12-29T16:30:00Z"));
		assert_eq!((first.state, first.missed), (Some(State::Done), Some(false)), "none home knows of before it");
		let unexpected = watched(&ends, &[], None, at(AFTER_NOON));
		assert_eq!((unexpected.state, unexpected.missed), (Some(State::Done), None));
		let none = watched(&[], &[], Some(&thrice()), at(AFTER_NOON));
		assert_eq!((none.state, none.missed, none.finished), (None, None, Some(0)));
	}

	/// Every gauge set, by name and label.
	fn gauges(snapshotter: &Snapshotter) -> Vec<(String, f64)> {
		let mut gauges: Vec<(String, f64)> = snapshotter
			.snapshot()
			.into_vec()
			.into_iter()
			.map(|(key, _, _, value)| {
				let (_, key) = key.into_parts();
				let label = key.labels().map(|label| String::from(":") + label.value()).collect::<String>();
				let DebugValue::Gauge(value) = value else {
					panic!("{value:?}");
				};
				(String::from(key.name()) + &label, value.into_inner())
			})
			.collect();
		gauges.sort_by(|a, b| a.0.cmp(&b.0));
		gauges
	}

	/// What the gauges publish: every state and thing left by name, each 1, 0
	/// or `NaN` for not known, whether the trash fails and one due never came, and two instants. No
	/// count of messages, and the same whether a check reached twenty in an
	/// hour or one in a minute.
	#[test]
	fn the_gauges_are_whole_and_count_no_message() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		super::nothing_known();
		assert!(gauges(&snapshotter).iter().all(|(_, value)| value.is_nan()));
		#[allow(clippy::cast_precision_loss)]
		let instant = |text: &str| at(text).timestamp() as f64;
		let expected = [
			("mail_run_finished_timestamp_seconds", instant(MORNING_BEGAN)),
			("mail_run_left:trash-refused", 1.0),
			("mail_run_left:trash-unknown", 0.0),
			("mail_run_left:unreached", 0.0),
			("mail_run_left:unsettled", 0.0),
			("mail_run_missed", 0.0),
			("mail_run_state:died", 0.0),
			("mail_run_state:done", 1.0),
			("mail_run_state:late", 0.0),
			("mail_run_state:missed", 0.0),
			("mail_run_state:off", 0.0),
			("mail_run_state:partly", 0.0),
			("mail_run_state:running", 0.0),
			("mail_run_state:stopped", 0.0),
			("mail_run_state:unreadable", 0.0),
			("mail_trash_fails", 0.0),
			("mail_unread_since_timestamp_seconds", 0.0),
		]
		.map(|(name, value)| (name.to_owned(), value));
		let one = json!({ "finishedAt": "2026-12-29T15:31:00Z", "found": 1, "reached": 1, "classes": { "waits": 0, "nothing-to-do": 1 },
			"trash": { "planned": 1, "held": 0, "tried": 1, "seen": 0, "refused": 1, "unknown": 0 } });
		let twenty = json!({ "finishedAt": "2026-12-29T16:30:00Z", "trash": { "planned": 18, "held": 0, "tried": 18, "seen": 1, "refused": 17, "unknown": 0 } });
		for record in [one, twenty] {
			crate::metrics::mail_run::record(&watched(&[end(MORNING, &record)], &[], Some(&thrice()), at("2026-12-29T17:00:00Z")));
			assert_eq!(gauges(&snapshotter), expected);
		}
		crate::metrics::mail_run::record(&Said {
			trash_fails: Some(true),
			..Said::default()
		});
		assert_eq!(set(&snapshotter), ["mail_trash_fails"]);
	}

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const ME: &str = "subject-me";

	async fn hold(pool: &SqlitePool, seq: i64, file: &RoutineFile) {
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'run', ?2, ?3, 's', 0, ?4, 'now')")
			.bind(ME)
			.bind(&file.name)
			.bind(seq)
			.bind(&file.body)
			.execute(pool)
			.await
			.unwrap();
	}

	/// Each gauge that is 1 or an instant, from what `stamp` read.
	fn set(snapshotter: &Snapshotter) -> Vec<String> {
		let set = gauges(snapshotter).into_iter().filter(|(_, value)| *value > 0.0);
		set.map(|(name, _)| name).collect()
	}

	/// Read from the records home holds: the mail check's own, its starts
	/// among them, over a week of `off` ones, and never another routine's nor
	/// the lists of what it settled.
	#[tokio::test]
	async fn the_records_home_holds_are_what_is_said() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let _recorder = metrics::set_default_local_recorder(&recorder);
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
			.bind(ME)
			.execute(&pool)
			.await
			.unwrap();
		let now = at("2026-12-29T23:30:00Z");
		// Due as the last of those, and not again that day.
		let once = parse_schedules("mail 03:00 America/Los_Angeles").unwrap().remove(0);
		let mut jobs = end("20261229T220000Z", &json!({}));
		jobs.name = String::from("run-jobs-20261229T220000Z.json");
		hold(&pool, 1, &jobs).await;
		hold(&pool, 2, &file("run-mailseen-20261229T230000Z.json", &json!({}))).await;
		super::stamp(&pool, ME, None, now).await;
		assert_eq!(set(&snapshotter), [""; 0], "neither is a check's record");

		hold(&pool, 3, &end("20261222T150000Z", &json!({}))).await;
		for (seq, hour) in (4..).zip(0..20) {
			let day = 23 + hour / 3;
			let stamp = String::from("202612") + &day.to_string() + "T1" + &(hour % 3).to_string() + "0000Z";
			hold(&pool, seq, &stopped(&stamp, "off")).await;
		}
		super::stamp(&pool, ME, Some(&once), now).await;
		assert_eq!(
			set(&snapshotter),
			["mail_run_finished_timestamp_seconds", "mail_run_state:off"],
			"the one that finished is found past twenty since"
		);

		hold(&pool, 30, &start(NOON)).await;
		super::stamp(&pool, ME, Some(&once), now).await;
		assert!(set(&snapshotter).contains(&String::from("mail_run_state:died")), "a start home holds with no end");
	}
}
