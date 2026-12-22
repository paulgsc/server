//! The ringer (server#1584, RR36 paulgsc/some-ui#4058): home starts the
//! "Rust Rounds on call" routine when a `rust-` ask is due, so an ask put
//! from the phone is answered within minutes rather than at the routine's
//! next schedule.
//!
//! **One job, its own process.** `file_host` keeps each ask and writes the
//! ring marker (`${STORAGE}/routine/ring`, [`marker`]): every unanswered
//! `rust-` ask and when it is due. It never calls Anthropic and never holds
//! the token. The ringer reads only that marker and its own folder; it never
//! lists the mailbox and holds no mailbox token. A systemd path unit starts
//! it when the marker changes and a one-minute timer for asks due later
//! (`nix/modules/home-ringer.nix`); both start the same oneshot unit, so
//! two ticks never run at once.
//!
//! **Each tick** ([`tick`]): read the marker and the fires kept, decide
//! ([`plan`]), send at most one fire ([`fire`]) covering every due ask that
//! needs one, and keep it, with its stamps, status and the session it
//! started ([`record`]). A failed fire, a refused token (`401`) and a rate
//! limit (`429`) are each counted in `state.json`, which `file_host` exports
//! as `home_routine_ring_failures{step}` for `infra/prometheus/rules/home.yml`.
//!
//! **Never the real routine in a test**: the token is the owner's to mint
//! once this lands, and the tests fire a stub on the machine they run on.

pub mod config;
pub mod fire;
pub mod marker;
pub mod plan;
pub mod record;

use chrono::{DateTime, Utc};
use std::fmt;
use std::path::Path;

/// Why a tick fired nothing: what failed, and its cause as it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
	pub what: &'static str,
	pub cause: String,
}

impl Broken {
	/// `what` failed, for `cause`.
	pub fn new(what: &'static str, cause: impl fmt::Display) -> Self {
		Self { what, cause: cause.to_string() }
	}
}

impl fmt::Display for Broken {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}: {}", self.what, self.cause)
	}
}

/// What a tick did, for its exit code and its line in the journal.
#[derive(Debug, PartialEq, Eq)]
pub enum Ticked {
	/// No ask needed a fire.
	Quiet,
	/// One fire, and how it came out.
	Fired(record::Outcome),
	/// The tick could not decide or could not keep what it did.
	Broken(Broken),
}

/// One tick over the routine folder `dir` at `now`, firing through `send`.
///
/// Nothing is fired while the marker, the fires kept or the totals can't be
/// read: a fire that can't be kept could be repeated without end, and a
/// failure that can't be counted would reach no one. Systemd's failed unit
/// and the journal say so.
pub fn tick(dir: &Path, now: DateTime<Utc>, send: &mut dyn fire::Send) -> Ticked {
	match run(dir, now, send) {
		Ok(ticked) => ticked,
		Err(why) => Ticked::Broken(why),
	}
}

fn run(dir: &Path, now: DateTime<Utc>, send: &mut dyn fire::Send) -> Result<Ticked, Broken> {
	let folder = record::folder(dir);
	// Every tick says it ran, quiet or not: `file_host` reads that this
	// ringer is enabled before it counts an ask no session was started for.
	record::mark_alive(&folder, now)?;
	let ring = marker::read(dir)?;
	let kept = record::fires(&folder)?;
	let mut counts = record::counts(&folder)?;
	let asked: Vec<(String, DateTime<Utc>)> = ring.asks.into_iter().map(|ask| (ask.stamp, ask.due)).collect();
	let decided = plan::plan(&asked, &kept, now, ring.answers);
	let mut fires = kept;
	let mut ticked = Ticked::Quiet;
	if !decided.unheard.is_empty() {
		fires.push(record::Fire {
			at: now,
			stamps: decided.unheard.clone(),
			outcome: record::Outcome::Unheard,
			status: None,
			session: None,
			retry_after: None,
			answers: ring.answers,
		});
		counts.count(record::Outcome::Unheard);
	}
	let stamps: Vec<String> = asked.into_iter().map(|(stamp, _)| stamp).collect();
	if !decided.fire.is_empty() {
		// Kept before it is sent, as one that may start a session: a fire
		// that can't be kept is never sent, and one sent whose answer can't
		// be kept still counts against its ask and its hour.
		fires.push(record::Fire {
			at: now,
			stamps: decided.fire,
			outcome: record::Outcome::Unknown,
			status: None,
			session: None,
			retry_after: None,
			answers: ring.answers,
		});
		fires = record::keep(fires, &stamps, now);
		record::write_fires(&folder, fires.clone())?;
		let answer = send.fire();
		counts.count(answer.outcome);
		ticked = Ticked::Fired(answer.outcome);
		if let Some(sent) = fires.last_mut() {
			sent.outcome = answer.outcome;
			sent.status = answer.status;
			sent.session = answer.session;
			sent.retry_after = answer.retry_after;
		}
	}
	if decided.unheard.is_empty() && ticked == Ticked::Quiet {
		return Ok(ticked);
	}
	// The fire first: a fire kept and not counted is a count short; a count
	// kept and not its fire would fire again.
	record::write_fires(&folder, record::keep(fires, &stamps, now))?;
	record::write_counts(&folder, &counts)?;
	Ok(ticked)
}

#[cfg(test)]
mod tests {
	use super::fire::{Fired, Send};
	use super::record::{self, Outcome};
	use super::{tick, Ticked};
	use chrono::{DateTime, Duration, TimeZone as _, Utc};
	use std::path::Path;

	struct Stand {
		fired: usize,
		answer: Outcome,
	}

	impl Send for Stand {
		fn fire(&mut self) -> Fired {
			self.fired += 1;
			Fired {
				outcome: self.answer,
				status: Some(match self.answer {
					Outcome::Unauthorized => 401,
					Outcome::RateLimited => 429,
					Outcome::Failed | Outcome::Unknown => 503,
					Outcome::Fired | Outcome::Unheard => 200,
				}),
				session: (self.answer == Outcome::Fired).then(|| String::from("session_01")),
				retry_after: None,
			}
		}
	}

	fn now() -> DateTime<Utc> {
		Utc.with_ymd_and_hms(2026, 12, 20, 18, 0, 0).unwrap()
	}

	fn ring(dir: &Path, asks: &[(&str, &str)]) {
		ring_with(dir, asks, true);
	}

	/// The marker, with `answers` as `file_host` writes it.
	fn ring_with(dir: &Path, asks: &[(&str, &str)], answers: bool) {
		let asks: Vec<serde_json::Value> = asks.iter().map(|(stamp, due)| serde_json::json!({ "stamp": stamp, "due": due })).collect();
		let body = serde_json::json!({ "schema": "server.routine-ring/1", "at": "2026-12-20T17:00:00Z", "answers": answers, "asks": asks });
		std::fs::write(dir.join("ring"), body.to_string()).unwrap();
	}

	#[test]
	fn a_due_ask_is_fired_once_kept_and_refired_after_half_an_hour() {
		let dir = tempfile::tempdir().unwrap();
		let mut stand = Stand { fired: 0, answer: Outcome::Fired };
		assert_eq!(tick(dir.path(), now(), &mut stand), Ticked::Quiet, "no marker, nothing due");
		let written: Vec<String> = std::fs::read_dir(dir.path().join("ringer"))
			.unwrap()
			.map(|each| each.unwrap().file_name().to_string_lossy().into_owned())
			.collect();
		assert_eq!(written, ["alive.json"], "a quiet tick writes only that it ran");
		ring(
			dir.path(),
			&[
				("rust-20261220T170000000Z", "2026-12-20T17:30:00Z"),
				("rust-20261220T171000000Z", "2026-12-20T17:59:00Z"),
				("rust-20261220T172000000Z", "2026-12-21T09:00:00Z"),
			],
		);
		assert_eq!(tick(dir.path(), now(), &mut stand), Ticked::Fired(Outcome::Fired));
		assert_eq!(stand.fired, 1, "one fire covers every due ask");
		let kept = record::fires(&dir.path().join("ringer")).unwrap();
		assert_eq!(kept.len(), 1);
		assert_eq!(kept[0].stamps, ["rust-20261220T170000000Z", "rust-20261220T171000000Z"]);
		assert_eq!(kept[0].session.as_deref(), Some("session_01"));
		assert_eq!(tick(dir.path(), now() + Duration::minutes(1), &mut stand), Ticked::Quiet, "a session is on it");
		assert_eq!(tick(dir.path(), now() + Duration::minutes(30), &mut stand), Ticked::Fired(Outcome::Fired));
		assert_eq!(stand.fired, 2);
		// Answered: file_host drops it from the marker, and nothing fires.
		ring(dir.path(), &[]);
		assert_eq!(tick(dir.path(), now() + Duration::hours(2), &mut stand), Ticked::Quiet);
		assert_eq!(stand.fired, 2);
	}

	/// Before home drops answered asks (`answers: false`), each ask is fired
	/// once: never refired, never unheard, however long it stays listed.
	#[test]
	fn without_answers_each_ask_is_fired_once_and_never_unheard() {
		let dir = tempfile::tempdir().unwrap();
		let mut stand = Stand { fired: 0, answer: Outcome::Fired };
		ring_with(dir.path(), &[("rust-20261220T170000000Z", "2026-12-20T17:30:00Z")], false);
		assert_eq!(tick(dir.path(), now(), &mut stand), Ticked::Fired(Outcome::Fired));
		for hours in 1..6 {
			assert_eq!(tick(dir.path(), now() + Duration::hours(hours), &mut stand), Ticked::Quiet);
		}
		ring_with(
			dir.path(),
			&[("rust-20261220T170000000Z", "2026-12-20T17:30:00Z"), ("rust-20261220T200000000Z", "2026-12-20T20:00:00Z")],
			false,
		);
		assert_eq!(
			tick(dir.path(), now() + Duration::hours(6), &mut stand),
			Ticked::Fired(Outcome::Fired),
			"a new ask has its one"
		);
		assert_eq!(stand.fired, 2);
		assert_eq!(record::counts(&dir.path().join("ringer")).unwrap().ring_unheard, 0);
		// A fire that may have started (a timeout) is an ask's one, too.
		stand.answer = Outcome::Unknown;
		ring_with(dir.path(), &[("rust-20261220T210000000Z", "2026-12-20T21:00:00Z")], false);
		assert_eq!(tick(dir.path(), now() + Duration::hours(7), &mut stand), Ticked::Fired(Outcome::Unknown));
		stand.answer = Outcome::Fired;
		assert_eq!(tick(dir.path(), now() + Duration::hours(8), &mut stand), Ticked::Quiet);
		assert_eq!(stand.fired, 3);
		// The day answers turns true, the old asks are settled: no burst.
		ring_with(
			dir.path(),
			&[("rust-20261220T170000000Z", "2026-12-20T17:30:00Z"), ("rust-20261220T210000000Z", "2026-12-20T21:00:00Z")],
			true,
		);
		assert_eq!(tick(dir.path(), now() + Duration::hours(10), &mut stand), Ticked::Quiet);
		assert_eq!((stand.fired, record::counts(&dir.path().join("ringer")).unwrap().ring_unheard), (3, 0));
	}

	#[test]
	fn failures_are_counted_and_an_unheard_ask_is_counted_once() {
		let dir = tempfile::tempdir().unwrap();
		let folder = dir.path().join("ringer");
		ring(dir.path(), &[("rust-20261220T170000000Z", "2026-12-20T17:30:00Z")]);
		let mut stand = Stand {
			fired: 0,
			answer: Outcome::Unauthorized,
		};
		assert_eq!(tick(dir.path(), now(), &mut stand), Ticked::Fired(Outcome::Unauthorized));
		assert_eq!(tick(dir.path(), now() + Duration::minutes(10), &mut stand), Ticked::Quiet, "a refused token waits");
		stand.answer = Outcome::RateLimited;
		assert_eq!(tick(dir.path(), now() + Duration::minutes(30), &mut stand), Ticked::Fired(Outcome::RateLimited));
		let counts = record::counts(&folder).unwrap();
		assert_eq!((counts.ring_failed, counts.ring_unauthorized, counts.ring_rate_limited), (2, 1, 1));
		stand.answer = Outcome::Fired;
		let mut at = now() + Duration::minutes(45);
		for _ in 0..3 {
			assert_eq!(tick(dir.path(), at, &mut stand), Ticked::Fired(Outcome::Fired));
			at += Duration::minutes(30);
		}
		assert_eq!(tick(dir.path(), at, &mut stand), Ticked::Quiet);
		assert_eq!(record::counts(&folder).unwrap().ring_unheard, 1, "fired three times, still unanswered: the owner hears");
		assert_eq!(tick(dir.path(), at + Duration::hours(1), &mut stand), Ticked::Quiet);
		assert_eq!((stand.fired, record::counts(&folder).unwrap().ring_unheard), (5, 1), "once");
	}

	/// A fire that can't be kept is never sent: the folder is a file here.
	#[test]
	fn nothing_fires_that_cant_be_kept() {
		let dir = tempfile::tempdir().unwrap();
		ring(dir.path(), &[("rust-20261220T170000000Z", "2026-12-20T17:30:00Z")]);
		std::fs::write(dir.path().join("ringer"), b"not a folder").unwrap();
		let mut stand = Stand { fired: 0, answer: Outcome::Fired };
		assert!(matches!(tick(dir.path(), now(), &mut stand), Ticked::Broken(_)));
		assert_eq!(stand.fired, 0);
	}

	#[test]
	fn nothing_fires_over_what_cant_be_read() {
		let dir = tempfile::tempdir().unwrap();
		let mut stand = Stand { fired: 0, answer: Outcome::Fired };
		std::fs::write(dir.path().join("ring"), b"{").unwrap();
		assert!(matches!(tick(dir.path(), now(), &mut stand), Ticked::Broken(_)));
		ring(dir.path(), &[("rust-20261220T170000000Z", "2026-12-20T17:30:00Z")]);
		std::fs::create_dir_all(dir.path().join("ringer")).unwrap();
		std::fs::write(dir.path().join("ringer/fires.json"), b"garbled").unwrap();
		assert!(matches!(tick(dir.path(), now(), &mut stand), Ticked::Broken(_)));
		std::fs::remove_file(dir.path().join("ringer/fires.json")).unwrap();
		std::fs::write(dir.path().join("ringer/state.json"), b"garbled").unwrap();
		assert!(matches!(tick(dir.path(), now(), &mut stand), Ticked::Broken(_)));
		assert_eq!(stand.fired, 0);
	}
}
