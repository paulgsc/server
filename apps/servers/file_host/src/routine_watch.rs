//! When each scheduled routine is due, and when its newest run started
//! (AS7, paulgsc/server#525; objective RR2 in paulgsc/some-ui's ledger).
//!
//! A routine that never starts leaves no record, so "nothing found" and "did
//! not run" look alike unless something expects the run. After each mailbox
//! pass, [`stamp`] sets two gauges per routine:
//!
//! - `routine_due_timestamp_seconds`: the latest scheduled start at or before
//!   now, by the routine's own time zone's clock (`ROUTINE_SCHEDULE`);
//! - `routine_last_run_timestamp_seconds`: the `startedAt` of the newest run
//!   record home holds for it, or 0 when it holds none.
//!
//! `infra/prometheus/rules/home.yml`'s `RoutineRunOverdue` compares them.
//! Only those two instants leave home: no record's body or name.

use chrono::{DateTime, Duration, LocalResult, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use mailbox_repo::Routine;
use sqlx::SqlitePool;

/// One routine's daily starts, in its own zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
	pub routine: Routine,
	/// Each time of the day it starts, one or more, none twice.
	pub at: Vec<NaiveTime>,
	pub zone: Tz,
}

/// Parse `ROUTINE_SCHEDULE`: `<routine> <HH:MM>[,<HH:MM>…] <IANA zone>`,
/// separated by `;`, each routine and each of its times at most once. Empty
/// means no routine is expected. A routine's times are over two hours apart
/// ([`APART`]).
///
/// # Errors
/// The first entry that does not parse, by its text: a schedule that is
/// silently ignored is the failure this exists to catch.
pub(crate) fn parse_schedules(text: &str) -> Result<Vec<Schedule>, String> {
	let mut schedules: Vec<Schedule> = Vec::new();
	for entry in text.split(';').map(str::trim).filter(|entry| !entry.is_empty()) {
		let parts: Vec<&str> = entry.split_whitespace().collect();
		let [routine, at, zone] = parts.as_slice() else {
			return Err(String::from("\"") + entry + "\" is not \"<routine> <HH:MM>[,<HH:MM>] <zone>\"");
		};
		let routine = Routine::named(routine).ok_or_else(|| String::from("\"") + routine + "\" is not " + &Routine::ALL.map(Routine::name).join(" or "))?;
		let at = times(at)?;
		let zone = zone.parse::<Tz>().map_err(|_| String::from("\"") + zone + "\" is not a time zone")?;
		if schedules.iter().any(|schedule| schedule.routine == routine) {
			return Err(String::from(routine.name()) + " is scheduled twice");
		}
		schedules.push(Schedule { routine, at, zone });
	}
	Ok(schedules)
}

/// The least two of a routine's times may be apart by the clock, round
/// midnight too: over two hours.
///
/// `RoutineRunOverdue` counts a run for a time up to an hour after it
/// started, so one run would count for two times no further apart than that,
/// and the second's never coming would go untold. The other hour is what
/// clocks going forward take from the two, or by which a run may start late.
const APART: Duration = Duration::minutes(121);

/// The times of the day in `text`, `<HH:MM>[,<HH:MM>…]`.
fn times(text: &str) -> Result<Vec<NaiveTime>, String> {
	let mut times: Vec<NaiveTime> = Vec::new();
	for at in text.split(',') {
		let Ok(time) = NaiveTime::parse_from_str(at, "%H:%M") else {
			return Err(String::from("\"") + at + "\" is not HH:MM");
		};
		if times.contains(&time) {
			return Err(String::from("\"") + at + "\" is said twice");
		}
		// `-` between two times is signed; the other way round is the rest of a day.
		let near = |other: &NaiveTime| {
			let gap = (time - *other).abs();
			gap.min(Duration::days(1) - gap) < APART
		};
		if times.iter().any(near) {
			return Err(String::from("\"") + at + "\" is not over two hours from its routine's other times");
		}
		times.push(time);
	}
	Ok(times)
}

/// The latest scheduled start at or before `now`, by the routine's zone.
///
/// Today's latest that has come, or else yesterday's latest. On a day the clock skips the time, the run
/// is due at the first instant after the gap; on a day it repeats it, at the
/// first of the two.
#[must_use]
pub(crate) fn last_due(schedule: &Schedule, now: DateTime<Utc>) -> DateTime<Utc> {
	let today = now.with_timezone(&schedule.zone).date_naive();
	let latest_on = |day: NaiveDate| schedule.at.iter().filter_map(|at| due_on(schedule.zone, day, *at)).filter(|due| *due <= now).max();
	latest_on(today)
		.or_else(|| latest_on(today - Duration::days(1)))
		// No zone skips the same three hours two days running. Were one to,
		// a day back reads as due, so the run is expected, not excused.
		.unwrap_or(now - Duration::days(1))
}

/// Every scheduled start after `since` and at or before `until`, oldest first.
#[must_use]
pub(crate) fn dues(schedule: &Schedule, since: DateTime<Utc>, until: DateTime<Utc>) -> Vec<DateTime<Utc>> {
	let day = |at: DateTime<Utc>| at.with_timezone(&schedule.zone).date_naive();
	let mut dues: Vec<DateTime<Utc>> = day(since)
		.iter_days()
		.take_while(|on| *on <= day(until))
		.flat_map(|on| schedule.at.iter().filter_map(move |at| due_on(schedule.zone, on, *at)))
		.filter(|due| *due > since && *due <= until)
		.collect();
	dues.sort_unstable();
	dues
}

fn due_on(zone: Tz, day: NaiveDate, at: NaiveTime) -> Option<DateTime<Utc>> {
	let local = day.and_time(at);
	match zone.from_local_datetime(&local) {
		LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => Some(at.with_timezone(&Utc)),
		LocalResult::None => (1..=180)
			.find_map(|minutes| zone.from_local_datetime(&(local + Duration::minutes(minutes))).earliest())
			.map(|at| at.with_timezone(&Utc)),
	}
}

/// How many of a routine's newest records to read for the latest start: a
/// re-run can arrive after the run it follows.
const RECORDS_READ: i64 = 5;

/// The newest `startedAt` at or before `now` of `routine`'s runs.
///
/// Among the run records home holds for `subject`, or `None` when it holds
/// none. A start in the future (a clock or a typo) is not a run, or it would
/// excuse every due time until it passed.
///
/// # Errors
/// Any storage failure.
pub(crate) async fn last_started(db: &SqlitePool, subject: &str, routine: Routine, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, mailbox_repo::MailboxError> {
	let mut conn = db.acquire().await.map_err(mailbox_repo::MailboxError::Storage)?;
	let records = mailbox_repo::runs(&mut conn, subject, routine, RECORDS_READ).await?;
	Ok(records.iter().filter_map(|record| started_at(&record.body)).filter(|started| *started <= now).max())
}

fn started_at(body: &[u8]) -> Option<DateTime<Utc>> {
	let record: serde_json::Value = serde_json::from_slice(body).ok()?;
	let at = record.get("startedAt")?.as_str()?;
	DateTime::parse_from_rfc3339(at).ok().map(|at| at.with_timezone(&Utc))
}

/// Set both gauges for every scheduled routine. A read that fails leaves
/// that routine's last-run gauge as it was and says so in the log.
pub(crate) async fn stamp(db: &SqlitePool, subject: &str, schedules: &[Schedule], now: DateTime<Utc>) {
	for schedule in schedules {
		let routine = schedule.routine.name();
		crate::metrics::routine::record_due(routine, last_due(schedule, now));
		match last_started(db, subject, schedule.routine, now).await {
			Ok(started) => crate::metrics::routine::record_last_run(routine, started),
			Err(err) => tracing::error!(error = %err, routine, "could not read the routine's newest run"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{dues, last_due, last_started, parse_schedules, started_at, Routine, Schedule};
	use chrono::{DateTime, NaiveTime, Utc};
	use sqlx::sqlite::SqlitePoolOptions;
	use sqlx::SqlitePool;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const A: &str = "subject-a";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?1)")
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		pool
	}

	/// A run record the poller kept, as the routine names it.
	async fn run(pool: &SqlitePool, seq: i64, routine: &str, body: &str) {
		let name = String::from("run-") + routine + "-" + &seq.to_string() + ".json";
		sqlx::query("INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'run', ?2, ?3, 's', 0, ?4, 'now')")
			.bind(A)
			.bind(&name)
			.bind(seq)
			.bind(body.as_bytes())
			.execute(pool)
			.await
			.unwrap();
	}

	#[tokio::test]
	async fn each_routines_latest_start_is_read_from_its_own_records() {
		let pool = pool().await;
		let now = utc("2026-10-28T18:00:00Z");
		assert_eq!(last_started(&pool, A, Routine::Jobs, now).await.unwrap(), None);
		run(&pool, 1, "jobs", r#"{"startedAt":"2026-10-27T14:52:07Z"}"#).await;
		// A re-run of an earlier morning, arriving after a later one.
		run(&pool, 2, "jobs", r#"{"startedAt":"2026-10-28T14:52:07Z"}"#).await;
		run(&pool, 3, "jobs", r#"{"startedAt":"2026-10-26T15:10:00Z"}"#).await;
		run(&pool, 4, "reflections", r#"{"startedAt":"2026-10-28T16:00:03Z"}"#).await;
		run(&pool, 5, "reflections", "not json").await;
		// A start in the future is no run: it would excuse every due time.
		run(&pool, 6, "jobs", r#"{"startedAt":"2027-10-28T14:52:07Z"}"#).await;
		assert_eq!(last_started(&pool, A, Routine::Jobs, now).await.unwrap(), Some(utc("2026-10-28T14:52:07Z")));
		assert_eq!(last_started(&pool, A, Routine::Reflections, now).await.unwrap(), Some(utc("2026-10-28T16:00:03Z")));
	}

	/// A run of a routine home does not know is no routine's: it neither
	/// stands in for a run that never started nor takes a place among the
	/// records read.
	#[tokio::test]
	async fn an_unknown_routines_runs_hide_no_missed_run() {
		let pool = pool().await;
		let now = utc("2026-10-28T18:00:00Z");
		run(&pool, 1, "jobs", r#"{"startedAt":"2026-10-26T14:52:07Z"}"#).await;
		run(&pool, 2, "reflections", r#"{"startedAt":"2026-10-26T16:00:03Z"}"#).await;
		for seq in 3..20 {
			run(&pool, seq, "chores", r#"{"startedAt":"2026-10-28T17:00:00Z"}"#).await;
		}
		assert_eq!(last_started(&pool, A, Routine::Jobs, now).await.unwrap(), Some(utc("2026-10-26T14:52:07Z")));
		assert_eq!(last_started(&pool, A, Routine::Reflections, now).await.unwrap(), Some(utc("2026-10-26T16:00:03Z")));
	}

	fn utc(at: &str) -> DateTime<Utc> {
		DateTime::parse_from_rfc3339(at).unwrap().with_timezone(&Utc)
	}

	fn jobs() -> Schedule {
		parse_schedules("jobs 07:52 America/Los_Angeles").unwrap().remove(0)
	}

	#[test]
	fn the_default_schedule_parses() {
		let schedules = parse_schedules(crate::config::DEFAULT_ROUTINE_SCHEDULE).unwrap();
		assert_eq!(schedules.iter().map(|s| s.routine).collect::<Vec<_>>(), [Routine::Jobs, Routine::Reflections]);
		assert_eq!(schedules[1].at, [NaiveTime::from_hms_opt(9, 0, 0).unwrap()]);
	}

	#[test]
	fn a_bad_entry_is_refused_by_its_text() {
		for (text, said) in [
			("jobs 07:52", "is not \"<routine> <HH:MM>[,<HH:MM>] <zone>\""),
			("chores 07:52 UTC", "\"chores\" is not jobs or reflections"),
			("jobs 7.52 UTC", "\"7.52\" is not HH:MM"),
			("jobs 07:52,1pm UTC", "\"1pm\" is not HH:MM"),
			("jobs 07:52, UTC", "\"\" is not HH:MM"),
			("jobs 07:52,13:00,07:52 UTC", "\"07:52\" is said twice"),
			("jobs 07:52, 13:00 UTC", "is not \"<routine>"),
			("jobs 07:52,09:52 UTC", "\"09:52\" is not over two hours"),
			("jobs 13:00,07:52,12:01 UTC", "\"12:01\" is not over two hours"),
			("jobs 23:30,01:30 UTC", "\"01:30\" is not over two hours"),
			("jobs 07:52 Mars/Olympus", "\"Mars/Olympus\" is not a time zone"),
			("jobs 07:52 UTC; jobs 08:00 UTC", "jobs is scheduled twice"),
		] {
			assert!(parse_schedules(text).unwrap_err().contains(said), "{text}");
		}
		assert_eq!(parse_schedules(" ; ").unwrap(), []);
		assert_eq!(
			parse_schedules("jobs 07:52,09:53 UTC; reflections 23:30,01:31 UTC").unwrap().len(),
			2,
			"over two hours apart"
		);
	}

	#[test]
	fn a_run_is_due_by_its_zones_clock_across_standard_and_daylight_time() {
		// 07:52 Pacific is 14:52Z in daylight time and 15:52Z in standard.
		assert_eq!(last_due(&jobs(), utc("2026-10-28T15:00:00Z")), utc("2026-10-28T14:52:00Z"));
		assert_eq!(last_due(&jobs(), utc("2026-10-28T14:51:00Z")), utc("2026-10-27T14:52:00Z"));
		assert_eq!(last_due(&jobs(), utc("2026-12-01T16:00:00Z")), utc("2026-12-01T15:52:00Z"));
	}

	/// A routine with several times a day is due at the latest that has come,
	/// in whatever order they are written; before the day's first, at
	/// yesterday's last.
	#[test]
	fn a_routine_with_several_times_a_day_is_due_at_each() {
		for text in ["jobs 07:30,13:00,19:15 America/Los_Angeles", "jobs 19:15,07:30,13:00 America/Los_Angeles"] {
			let thrice = parse_schedules(text).unwrap().remove(0);
			for (now, due) in [
				("2026-12-01T15:29:59Z", "2026-12-01T03:15:00Z"),
				("2026-12-01T15:30:00Z", "2026-12-01T15:30:00Z"),
				("2026-12-01T20:59:00Z", "2026-12-01T15:30:00Z"),
				("2026-12-01T21:00:00Z", "2026-12-01T21:00:00Z"),
				("2026-12-02T03:14:00Z", "2026-12-01T21:00:00Z"),
				("2026-12-02T07:00:00Z", "2026-12-02T03:15:00Z"),
			] {
				assert_eq!(last_due(&thrice, utc(now)), utc(due), "{text} at {now}");
			}
		}
	}

	/// Each start of a stretch, oldest first, the first instant left out and
	/// the last in, over midnight and a change of clocks.
	#[test]
	fn the_starts_of_a_stretch_are_each_there_once() {
		let thrice = parse_schedules("mail 19:30,07:30,13:30 America/Los_Angeles").unwrap().remove(0);
		for (since, until, expected) in [
			(
				"2026-12-29T15:30:00Z",
				"2026-12-30T15:30:00Z",
				vec!["2026-12-29T21:30:00Z", "2026-12-30T03:30:00Z", "2026-12-30T15:30:00Z"],
			),
			("2026-12-29T15:29:59Z", "2026-12-29T15:30:00Z", vec!["2026-12-29T15:30:00Z"]),
			("2026-12-29T15:30:00Z", "2026-12-29T21:29:59Z", vec![]),
			// 2027-03-14: an hour sooner by UTC from that day on.
			(
				"2027-03-13T22:00:00Z",
				"2027-03-14T21:00:00Z",
				vec!["2027-03-14T03:30:00Z", "2027-03-14T14:30:00Z", "2027-03-14T20:30:00Z"],
			),
		] {
			let expected: Vec<DateTime<Utc>> = expected.into_iter().map(utc).collect();
			assert_eq!(dues(&thrice, utc(since), utc(until)), expected, "{since} to {until}");
		}
	}

	/// Today is the zone's day, not UTC's: in Seoul, nine hours ahead, 08:00
	/// is 23:00Z of the day before.
	#[test]
	fn a_zone_ahead_of_utc_is_read_by_its_own_day() {
		let seoul = parse_schedules("jobs 08:00,20:00 Asia/Seoul").unwrap().remove(0);
		for (now, due) in [
			("2026-12-01T22:59:00Z", "2026-12-01T11:00:00Z"),
			("2026-12-01T23:00:00Z", "2026-12-01T23:00:00Z"),
			("2026-12-02T10:59:00Z", "2026-12-01T23:00:00Z"),
		] {
			assert_eq!(last_due(&seoul, utc(now)), utc(due), "{now}");
		}
	}

	#[test]
	fn a_start_the_clock_skips_is_due_just_after_the_gap() {
		let at_two = parse_schedules("jobs 02:30 America/Los_Angeles").unwrap().remove(0);
		// 2027-03-14: 02:00 Pacific jumps to 03:00, 10:00Z.
		assert_eq!(last_due(&at_two, utc("2027-03-14T12:00:00Z")), utc("2027-03-14T10:00:00Z"));
	}

	/// The closest two times may be are still over an hour apart on the day clocks
	/// go forward, so the first's run never counts for the second.
	#[test]
	fn the_closest_times_are_over_an_hour_apart_as_clocks_go_forward() {
		let close = parse_schedules("jobs 01:59,04:00 America/Los_Angeles").unwrap().remove(0);
		let (first, second) = (last_due(&close, utc("2027-03-14T10:00:00Z")), last_due(&close, utc("2027-03-14T11:00:00Z")));
		assert_eq!((first, second), (utc("2027-03-14T09:59:00Z"), utc("2027-03-14T11:00:00Z")));
		assert!(second - first > chrono::Duration::hours(1));
	}

	#[test]
	fn a_start_the_clock_repeats_is_due_at_the_first_of_the_two() {
		let at_one = parse_schedules("jobs 01:30 America/Los_Angeles").unwrap().remove(0);
		// 2026-11-01: 01:30 Pacific happens at 08:30Z (daylight) and 09:30Z.
		assert_eq!(last_due(&at_one, utc("2026-11-01T12:00:00Z")), utc("2026-11-01T08:30:00Z"));
	}

	#[test]
	fn a_record_says_when_it_started_or_nothing() {
		assert_eq!(started_at(br#"{"startedAt":"2026-10-26T14:52:07Z"}"#), Some(utc("2026-10-26T14:52:07Z")));
		for body in [&b"{}"[..], b"not json", br#"{"startedAt":"yesterday"}"#] {
			assert_eq!(started_at(body), None);
		}
	}
}
