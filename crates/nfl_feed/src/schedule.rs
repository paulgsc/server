//! A team's season, from `/teams/<team>/schedule` (paulgsc/server#1346, CLK8).
//!
//! The scoreboard lists only the current week. A client that places a game
//! ahead of time (Clock, paulgsc/some-ui#3703) needs the weeks after it, and
//! this response has them: every game of the team's season, played or not,
//! each with ESPN's event id (the one its summary is asked for by), its
//! kickoff and its two teams.
//!
//! ESPN sends a kickoff even before the league has set one (a week-18 game
//! whose slot is flexed late), as a placeholder: `timeValid: false`. It is
//! read, and [`Game::kickoff_known`] says which it is, so a reader does not
//! place a game at a time nobody has chosen.

use crate::{int, object, scoreboard::kickoff, text, FeedError, Status};
use chrono::{DateTime, Utc};
use serde_json::Value;

/// One schedule response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schedule {
	/// The team the schedule is for, as ESPN abbreviates it (`SF`).
	pub team: Option<String>,
	pub season: Option<i64>,
	/// 1 preseason, 2 regular season, 3 postseason.
	pub season_type: Option<i64>,
	/// The week the team has no game, when ESPN says.
	pub bye_week: Option<i64>,
	/// In ESPN's order, which is the season's.
	pub games: Vec<Game>,
	/// Events with no id, which nothing can follow: left out, counted.
	pub skipped: usize,
}

/// One game on a team's schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
	/// ESPN's event id, the scoreboard's and the summary's.
	pub id: String,
	pub kickoff: Option<DateTime<Utc>>,
	/// Whether ESPN says the kickoff is set (`timeValid`). `false` is a
	/// placeholder for a game whose time the league has not chosen; a
	/// missing flag reads as set, as the scoreboard's kickoffs are.
	pub kickoff_known: bool,
	pub week: Option<i64>,
	pub season_type: Option<i64>,
	/// `SF @ ARI`.
	pub name: Option<String>,
	/// ESPN's abbreviations, as the scoreboard spells them.
	pub home: Option<String>,
	pub away: Option<String>,
	pub status: Status,
}

/// Parse a schedule response.
///
/// # Errors
/// [`FeedError`] when the body is not a JSON object. Anything missing inside
/// one is `None`, or a skipped event when it is the event's id.
pub fn parse(body: &[u8]) -> Result<Schedule, FeedError> {
	let page = object(body)?;
	let mut schedule = Schedule {
		team: text(&page["team"]["abbreviation"]),
		season: int(&page["season"]["year"]),
		season_type: int(&page["season"]["type"]),
		bye_week: int(&page["byeWeek"]),
		..Schedule::default()
	};
	for event in page["events"].as_array().map_or(&[][..], Vec::as_slice) {
		match game(event) {
			Some(game) => schedule.games.push(game),
			None => schedule.skipped += 1,
		}
	}
	Ok(schedule)
}

/// [`parse`], held to what was asked: `team`'s season, with a game in it.
///
/// A body that reads but names another team, or no team, or holds no game,
/// is [`FeedError::NotAsked`]: kept as it arrived, but never a season home
/// serves or counts as fetched, so a stray `{}` cannot stand in for a good
/// season.
///
/// # Errors
/// [`parse`]'s, and [`FeedError::NotAsked`].
pub fn parse_for(body: &[u8], team: &str) -> Result<Schedule, FeedError> {
	let schedule = parse(body)?;
	let named = schedule.team.as_deref().is_some_and(|named| named.eq_ignore_ascii_case(team));
	if named && !schedule.games.is_empty() {
		Ok(schedule)
	} else {
		Err(FeedError::NotAsked)
	}
}

fn game(event: &Value) -> Option<Game> {
	let id = text(&event["id"])?;
	let competition = &event["competitions"][0];
	let competitors = competition["competitors"].as_array().map_or(&[][..], Vec::as_slice);
	let side = |home_away: &str| competitors.iter().find(|c| c["homeAway"] == home_away).and_then(|c| text(&c["team"]["abbreviation"]));
	let date = event["date"].as_str().or_else(|| competition["date"].as_str());
	let valid = event["timeValid"].as_bool().or_else(|| competition["timeValid"].as_bool());
	Some(Game {
		id,
		kickoff: date.and_then(kickoff),
		kickoff_known: valid.unwrap_or(true),
		week: int(&event["week"]["number"]),
		season_type: int(&event["seasonType"]["type"]),
		name: text(&event["shortName"]),
		home: side("home"),
		away: side("away"),
		status: Status::read(&competition["status"]),
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::GameState;

	/// The 49ers' 2026 regular season as ESPN sent it on 2026-12-07, every
	/// event kept and each cut to the fields read here and their neighbours.
	const SF: &[u8] = include_bytes!("../testdata/schedule-sf-2026.json");

	#[test]
	fn reads_the_real_season() {
		let schedule = parse(SF).unwrap();
		assert_eq!(schedule.team.as_deref(), Some("SF"));
		assert_eq!(
			(schedule.season, schedule.season_type, schedule.bye_week, schedule.skipped),
			(Some(2026), Some(2), Some(8), 0)
		);
		assert_eq!(schedule.games.len(), 17);
		let first = &schedule.games[0];
		assert_eq!(first.id, "401872657");
		assert_eq!(first.kickoff, kickoff("2026-09-11T00:35Z"));
		assert!(first.kickoff_known);
		assert_eq!((first.week, first.season_type), (Some(1), Some(2)));
		// A neutral-site game (`SF VS LAR`): ESPN still names a home side.
		assert_eq!((first.home.as_deref(), first.away.as_deref()), (Some("LAR"), Some("SF")));
		assert!(first.status.is_final());
		let next = &schedule.games[12];
		assert_eq!((next.id.as_str(), next.week), ("401873120", Some(14)));
		assert_eq!(next.status.state, Some(GameState::Pre));
		assert_eq!((next.home.as_deref(), next.away.as_deref()), (Some("SF"), Some("LAR")));
		assert!(schedule.games.iter().all(|game| game.home.as_deref() == Some("SF") || game.away.as_deref() == Some("SF")));
	}

	#[test]
	fn a_kickoff_the_league_has_not_set_is_read_as_a_placeholder() {
		let schedule = parse(SF).unwrap();
		let last = schedule.games.last().unwrap();
		assert_eq!((last.id.as_str(), last.week), ("401873184", Some(18)));
		assert_eq!(last.kickoff, kickoff("2027-01-10T05:00Z"));
		assert!(!last.kickoff_known);
		assert_eq!(schedule.games.iter().filter(|game| !game.kickoff_known).count(), 1);
	}

	#[test]
	fn a_season_is_only_the_team_asked_for_with_a_game_in_it() {
		assert_eq!(parse_for(SF, "SF").unwrap(), parse(SF).unwrap());
		assert_eq!(parse_for(SF, "sf").unwrap().games.len(), 17, "ESPN's path is lower case");
		assert_eq!(parse_for(SF, "LAR").unwrap_err().kind(), "not_asked");
		assert_eq!(parse_for(b"{}", "SF").unwrap_err().kind(), "not_asked");
		assert_eq!(parse_for(br#"{"team":{"abbreviation":"SF"},"events":[]}"#, "SF").unwrap_err().kind(), "not_asked");
		assert_eq!(parse_for(b"<html>", "SF").unwrap_err().kind(), "not_json");
	}

	#[test]
	fn what_is_missing_is_none_and_only_an_unreadable_document_fails() {
		let schedule = parse(br#"{"events":[{"id":401},{"shortName":"no id"},{"id":"402","competitions":[{"date":"2026-12-14T01:20Z","timeValid":false}]}]}"#).unwrap();
		assert_eq!(schedule.skipped, 1);
		assert_eq!(schedule.games[0].id, "401");
		assert!(schedule.games[0].kickoff_known, "no flag reads as set");
		assert_eq!((schedule.games[0].kickoff, schedule.games[0].home.as_ref()), (None, None));
		assert_eq!(schedule.games[1].kickoff, kickoff("2026-12-14T01:20Z"), "the competition's date when the event has none");
		assert!(!schedule.games[1].kickoff_known);
		assert_eq!(parse(b"{}").unwrap(), Schedule::default());
		assert_eq!(parse(b"<html>").unwrap_err().kind(), "not_json");
		assert_eq!(parse(b"[]").unwrap_err().kind(), "not_an_object");
	}
}
