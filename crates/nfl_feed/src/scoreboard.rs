//! The week's games, from `/scoreboard`.
//!
//! Home reads it at a slow cadence to learn which games exist this week,
//! when each kicks off, and which are live. The current week is whatever
//! ESPN says it is: the response carries it (`week.number`).

use crate::{int, object, situation::Situation, text, FeedError, Status, Weather};
use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};
use serde_json::Value;

/// One scoreboard response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scoreboard {
	pub season: Option<i64>,
	/// 1 preseason, 2 regular season, 3 postseason.
	pub season_type: Option<i64>,
	pub week: Option<i64>,
	pub games: Vec<Game>,
	/// Events with no id, which nothing can follow: left out, counted.
	pub skipped: usize,
	/// The league's calendar for the season (`leagues[0].calendar`): when
	/// each week starts and ends. `None` when the board carries none that
	/// reads (GWB22, paulgsc/server#1388).
	pub calendar: Option<Calendar>,
}

/// The season type ESPN's calendar gives no game weeks: the Off Season.
pub const OFF_SEASON: i64 = 4;

/// One week of ESPN's league calendar, or a season type with no weeks (the
/// Off Season), as one span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Week {
	/// The season's year (`leagues[0].season.year`): 2026 for the season
	/// whose Super Bowl is in February 2027, as the board's own `season`.
	pub season: i64,
	/// 1 preseason, 2 regular season, 3 postseason, [`OFF_SEASON`].
	pub season_type: i64,
	/// The week's number within its type, as the board's `week.number`;
	/// `None` for a type with no weeks.
	pub week: Option<i64>,
	/// Its first instant.
	pub start: DateTime<Utc>,
	/// The instant after it: ESPN writes an end as its last minute
	/// (`2026-11-04T07:59Z`, the next week starting at `08:00Z`), so this is
	/// that minute's end, and the weeks are contiguous.
	pub end: DateTime<Utc>,
}

impl Week {
	/// Whether `at` falls in it: `start <= at < end`.
	#[must_use]
	pub fn holds(&self, at: DateTime<Utc>) -> bool {
		self.start <= at && at < self.end
	}

	/// Whether a scoreboard says it shows this week.
	#[must_use]
	pub fn is_of(&self, board: &Scoreboard) -> bool {
		self.week.is_some() && board.season == Some(self.season) && board.season_type == Some(self.season_type) && board.week == self.week
	}
}

/// ESPN's league calendar for one season: its weeks in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Calendar {
	/// Every week of every season type, and each type with no weeks as one
	/// span, in start order.
	pub weeks: Vec<Week>,
}

impl Calendar {
	/// The week `at` falls in, if any.
	#[must_use]
	pub fn week_of(&self, at: DateTime<Utc>) -> Option<&Week> {
		self.weeks.iter().find(|week| week.holds(at))
	}

	/// The week just before `week` in the calendar, if it has one.
	#[must_use]
	pub fn before(&self, week: &Week) -> Option<&Week> {
		let at = self.weeks.iter().position(|held| held == week)?;
		at.checked_sub(1).and_then(|before| self.weeks.get(before))
	}

	/// The calendar's first instant.
	#[must_use]
	pub fn start(&self) -> Option<DateTime<Utc>> {
		self.weeks.iter().map(|week| week.start).min()
	}

	/// The instant after its last span.
	#[must_use]
	pub fn end(&self) -> Option<DateTime<Utc>> {
		self.weeks.iter().map(|week| week.end).max()
	}

	/// Read `leagues[0]`'s calendar. `None` when it names no season or
	/// holds no span that reads; a span whose dates do not read is left out.
	fn read(league: &Value, season: Option<i64>) -> Option<Self> {
		let season = int(&league["season"]["year"]).or(season)?;
		let span = |entry: &Value| {
			let start = entry["startDate"].as_str().and_then(kickoff)?;
			let end = entry["endDate"].as_str().and_then(kickoff)? + TimeDelta::minutes(1);
			(start < end).then_some((start, end))
		};
		let mut weeks = Vec::new();
		for kind in league["calendar"].as_array().map_or(&[][..], Vec::as_slice) {
			let Some(season_type) = int(&kind["value"]) else { continue };
			let entries = kind["entries"].as_array().map_or(&[][..], Vec::as_slice);
			if entries.is_empty() {
				if let Some((start, end)) = span(kind) {
					weeks.push(Week {
						season,
						season_type,
						week: None,
						start,
						end,
					});
				}
			}
			for entry in entries {
				if let (Some(week), Some((start, end))) = (int(&entry["value"]), span(entry)) {
					weeks.push(Week {
						season,
						season_type,
						week: Some(week),
						start,
						end,
					});
				}
			}
		}
		weeks.sort_by_key(|week| week.start);
		(!weeks.is_empty()).then_some(Self { weeks })
	}
}

/// One game on the scoreboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
	/// ESPN's event id, which its summary is asked for by.
	pub id: String,
	pub kickoff: Option<DateTime<Utc>>,
	pub status: Status,
	/// `CAR @ GB`.
	pub name: Option<String>,
	pub home: Side,
	pub away: Side,
	pub weather: Option<Weather>,
	/// The snap to come, while the game is live.
	pub situation: Option<Situation>,
}

/// One team in a game.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Side {
	/// ESPN's abbreviation (`WSH`, `LAR`), as ESPN spells it.
	pub team: Option<String>,
	pub score: Option<i64>,
}

/// Parse a scoreboard response.
///
/// # Errors
/// [`FeedError`] when the body is not a JSON object. Anything missing inside
/// one is `None`, or a skipped event when it is the event's id.
pub fn parse(body: &[u8]) -> Result<Scoreboard, FeedError> {
	let page = object(body)?;
	let mut board = Scoreboard {
		season: int(&page["season"]["year"]),
		season_type: int(&page["season"]["type"]),
		week: int(&page["week"]["number"]),
		..Scoreboard::default()
	};
	board.calendar = Calendar::read(&page["leagues"][0], board.season);
	for event in page["events"].as_array().map_or(&[][..], Vec::as_slice) {
		match game(event) {
			Some(game) => board.games.push(game),
			None => board.skipped += 1,
		}
	}
	Ok(board)
}

fn game(event: &Value) -> Option<Game> {
	let id = text(&event["id"])?;
	let competition = &event["competitions"][0];
	let competitors = competition["competitors"].as_array().map_or(&[][..], Vec::as_slice);
	let side = |home_away: &str| {
		competitors.iter().find(|c| c["homeAway"] == home_away).map_or_else(Side::default, |c| Side {
			team: text(&c["team"]["abbreviation"]),
			score: int(&c["score"]),
		})
	};
	let status = Status::read(if event["status"].is_object() { &event["status"] } else { &competition["status"] });
	Some(Game {
		id,
		kickoff: event["date"].as_str().and_then(kickoff),
		situation: Situation::from_scoreboard(competition, &status),
		status,
		name: text(&event["shortName"]),
		home: side("home"),
		away: side("away"),
		weather: Weather::read(&event["weather"]),
	})
}

/// ESPN writes kickoffs without seconds (`2026-10-30T00:15Z`), which RFC
/// 3339 does not allow; both spellings are read.
#[must_use]
pub fn kickoff(date: &str) -> Option<DateTime<Utc>> {
	DateTime::parse_from_rfc3339(date)
		.map(|at| at.with_timezone(&Utc))
		.ok()
		.or_else(|| NaiveDateTime::parse_from_str(date, "%Y-%m-%dT%H:%MZ").ok().map(|at| at.and_utc()))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::GameState;

	const WEEK8: &[u8] = include_bytes!("../testdata/scoreboard-2026-week8.json");

	#[test]
	fn reads_the_real_week() {
		let board = parse(WEEK8).unwrap();
		assert_eq!((board.season, board.season_type, board.week, board.skipped), (Some(2026), Some(2), Some(8), 0));
		assert_eq!(board.games.len(), 14);
		let first = &board.games[0];
		assert_eq!(first.id, "401873023");
		assert_eq!(first.name.as_deref(), Some("CAR @ GB"));
		assert_eq!(first.kickoff, kickoff("2026-10-30T00:15:00Z"));
		assert_eq!(first.status.state, Some(GameState::Pre));
		assert_eq!(first.status.completed, Some(false));
		assert_eq!(first.home.team.as_deref(), Some("GB"));
		assert_eq!(first.away.team.as_deref(), Some("CAR"));
		let weather = first.weather.as_ref().unwrap();
		assert_eq!((weather.temperature, weather.display.as_deref()), (Some(52), Some("Mostly cloudy")));
		assert!(board.games.iter().all(|g| g.kickoff.is_some() && g.status.state == Some(GameState::Pre)));
	}

	#[test]
	fn the_league_calendar_says_each_weeks_start_and_end() {
		let calendar = parse(WEEK8).unwrap().calendar.unwrap();
		// Preseason 4, regular season 18, postseason 4, and the Off Season
		// as one span.
		assert_eq!(calendar.weeks.len(), 27);
		assert!(calendar.weeks.windows(2).all(|two| two[0].end == two[1].start), "contiguous: every instant in one week");
		let at = |time: &str| kickoff(time).unwrap();
		let week8 = calendar.week_of(at("2026-10-30T00:15:00Z")).unwrap();
		assert_eq!((week8.season, week8.season_type, week8.week), (2026, 2, Some(8)));
		assert_eq!((week8.start, week8.end), (at("2026-10-28T07:00:00Z"), at("2026-11-04T08:00:00Z")));
		assert!(week8.is_of(&parse(WEEK8).unwrap()));
		assert_eq!(calendar.week_of(at("2026-11-04T07:59:59Z")), Some(week8), "its last minute is its own");
		assert_eq!(calendar.week_of(at("2026-11-04T08:00:00Z")).unwrap().week, Some(9));
		let wild_card = calendar.week_of(at("2027-01-15T00:00:00Z")).unwrap();
		assert_eq!((wild_card.season_type, wild_card.week), (3, Some(1)));
		assert_eq!(
			calendar.before(wild_card).map(|week| (week.season_type, week.week)),
			Some((2, Some(18))),
			"the week before crosses the type"
		);
		let off = calendar.week_of(at("2027-03-01T00:00:00Z")).unwrap();
		assert_eq!((off.season_type, off.week), (OFF_SEASON, None));
		assert_eq!(calendar.week_of(at("2027-08-02T00:00:00Z")), None, "past the calendar");
		assert_eq!(calendar.start(), Some(at("2026-08-06T07:00:00Z")));
	}

	#[test]
	fn a_calendar_that_does_not_read_is_none() {
		assert_eq!(parse(b"{}").unwrap().calendar, None);
		let unnamed = br#"{"leagues":[{"calendar":[{"value":"2","entries":[{"value":"1","startDate":"2026-09-06T07:00Z","endDate":"2026-09-16T06:59Z"}]}]}]}"#;
		assert_eq!(parse(unnamed).unwrap().calendar, None, "no season");
		let named = br#"{"season":{"year":2026},"leagues":[{"calendar":[{"value":"2","entries":[{"value":"1","startDate":"Sunday","endDate":"2026-09-16T06:59Z"},{"value":"2","startDate":"2026-09-16T07:00Z","endDate":"2026-09-23T06:59Z"}]}]}]}"#;
		let calendar = parse(named).unwrap().calendar.unwrap();
		assert_eq!(calendar.weeks.len(), 1, "a week whose dates do not read is left out");
		assert_eq!(calendar.weeks[0].season, 2026, "the board's season when the league names none");
	}

	#[test]
	fn a_kickoff_reads_with_or_without_seconds() {
		assert_eq!(kickoff("2026-10-30T00:15Z"), kickoff("2026-10-30T00:15:00Z"));
		assert!(kickoff("2026-10-30T00:15Z").is_some());
		assert_eq!(kickoff("Thursday"), None);
	}

	#[test]
	fn what_is_missing_is_none_and_only_an_unreadable_document_fails() {
		let board = parse(br#"{"events":[{"id":401},{"shortName":"no id"},{"id":"402","status":{"type":{"state":"halftime"}}}]}"#).unwrap();
		assert_eq!(board.skipped, 1);
		assert_eq!(board.games[0].id, "401");
		assert_eq!(board.games[0].status, Status::default());
		assert_eq!(board.games[1].status.state, None);
		assert_eq!(parse(b"{}").unwrap(), Scoreboard::default());
		assert_eq!(parse(b"<html>").unwrap_err().kind(), "not_json");
		assert_eq!(parse(b"[]").unwrap_err().kind(), "not_an_object");
	}
}
