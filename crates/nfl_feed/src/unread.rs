//! What a summary holds, in the parts this crate reads, that the reading did
//! not take.
//!
//! [`crate::summary::parse`] leaves out what it does not know, which is right
//! for a reader of the game and wrong for whoever would let the response go
//! once its reading is kept (paulgsc/server#1668): what was left out is kept
//! nowhere else. So this looks at the same parts of the page again (its own
//! fields, the header, its status and teams, the weather, the drives and their
//! plays) and names everything in them that is neither read nor on the list here
//! of what is left on purpose, and each value that is there and that the reading
//! drops. **What it does not know, it names.**
//!
//! The lists are of the fields ESPN sent in 33 games of 2026, finished (three
//! in overtime) and to come, and the names and kinds home counted on 2026-12-24
//! in 356 of the answers it holds, 350 of them live (paulgsc/server#1668). That
//! count left out the fields of `gameInfo`, of the `header` itself and of each
//! team. Of live ones only three recorded college games were read whole, cut
//! down to their header and drives. Where an answer holds more, it stays, and
//! the dry run says for what. A name marked `Left` is a field this crate
//! chooses not to read, and a play's `end` is read of a live game's newest play
//! alone; ESPN's other parts of a page (the box score, the news, the odds) are
//! left whole, and not looked at.

use crate::{
	int, object,
	summary::{read_play, Play},
	text, FeedError, GameState,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// How the reading takes a field, or that it is left on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
	Int,
	Text,
	Flag,
	Object,
	List,
	Left,
}

impl Field {
	fn takes(self, value: &Value) -> bool {
		match self {
			Self::Int => int(value).is_some(),
			Self::Text => text(value).is_some(),
			Self::Flag => value.is_boolean(),
			Self::Object => value.is_object(),
			Self::List => value.is_array(),
			Self::Left => true,
		}
	}
}

use Field::{Flag, Int, Left, List, Object, Text};

type Fields = &'static [(&'static str, Field)];

const PAGE: Fields = &[
	("header", Object),
	("gameInfo", Object),
	("drives", Object),
	("againstTheSpread", Left),
	("article", Left),
	("boxscore", Left),
	("broadcasts", Left),
	("format", Left),
	("injuries", Left),
	("lastFiveGames", Left),
	("leaders", Left),
	("meta", Left),
	("news", Left),
	("odds", Left),
	("pickcenter", Left),
	("predictor", Left),
	// The scoring plays again, which the drives hold.
	("scoringPlays", Left),
	("standings", Left),
	("ticketsInfo", Left),
	("tuneInPrompt", Left),
	("videos", Left),
	("wallclockAvailable", Left),
	("winprobability", Left),
];
const GAME_INFO: Fields = &[("weather", Object), ("attendance", Left), ("officials", Left), ("venue", Left)];
const HEADER: Fields = &[
	("id", Text),
	("competitions", List),
	("gameNote", Left),
	("league", Left),
	("links", Left),
	("marquee", Left),
	("season", Left),
	("timeValid", Left),
	("uid", Left),
	("week", Left),
];
const COMPETITION: Fields = &[
	("date", Text),
	("status", Object),
	("competitors", List),
	("boxscoreAvailable", Left),
	("boxscoreMinutes", Left),
	("boxscoreSource", Left),
	("broadcasts", Left),
	("commentaryAvailable", Left),
	("conferenceCompetition", Left),
	("guid", Left),
	("id", Left),
	("liveAvailable", Left),
	("marquee", Left),
	("neutralSite", Left),
	("odds", Left),
	("onWatchESPN", Left),
	("playByPlaySource", Left),
	("recent", Left),
	("uid", Left),
	("wallclockAvailable", Left),
];
const TEAM: Fields = &[
	("abbreviation", Text),
	("id", Left),
	("uid", Left),
	("guid", Left),
	("location", Left),
	("name", Left),
	("nickname", Left),
	("displayName", Left),
	("shortDisplayName", Left),
	("color", Left),
	("alternateColor", Left),
	("links", Left),
	("logos", Left),
];
/// A play's team at a snap: its id alone, by which the header names it.
const TEAM_AT: Fields = &[("id", Text)];
const STATUS: Fields = &[("type", Object), ("period", Int), ("displayClock", Text), ("displayPeriod", Left), ("isTBDFlex", Left)];
const STATUS_TYPE: Fields = &[
	("state", Text),
	("completed", Flag),
	("id", Left),
	("name", Left),
	("description", Left),
	("detail", Left),
	("shortDetail", Left),
	("altDetail", Left),
	// Two texts of a live game's status. Home's count gave their names, not
	// what they say.
	("statusPrimary", Left),
	("statusSecondary", Left),
];
const COMPETITOR: Fields = &[
	("id", Text),
	("homeAway", Text),
	("team", Object),
	("possession", Flag),
	("timeoutsUsed", Int),
	("uid", Left),
	("order", Left),
	("score", Left),
	("winner", Left),
	("record", Left),
	("linescores", Left),
];
const WEATHER: Fields = &[
	("temperature", Int),
	("conditionId", Text),
	("displayValue", Text),
	("gust", Int),
	("precipitation", Int),
	("highTemperature", Left),
	("lowTemperature", Left),
	("link", Left),
];
const DRIVES: Fields = &[("previous", List), ("current", Object)];
const DRIVE: Fields = &[
	("plays", List),
	("team", Object),
	("id", Left),
	("description", Left),
	("start", Left),
	("end", Left),
	("timeElapsed", Left),
	("yards", Left),
	("isScore", Left),
	("offensivePlays", Left),
	("result", Left),
	("shortDisplayResult", Left),
	("displayResult", Left),
];
const PLAY: Fields = &[
	("id", Text),
	("sequenceNumber", Int),
	("wallclock", Text),
	("period", Object),
	("clock", Object),
	("start", Object),
	("end", Object),
	("type", Object),
	("scoringPlay", Flag),
	("awayScore", Int),
	("homeScore", Int),
	("text", Text),
	("priority", Left),
	("modified", Left),
	("isPenalty", Left),
	("penalty", Left),
	("isTurnover", Left),
	("participants", Left),
	("pointAfterAttempt", Left),
	("review", Left),
	("scoreValue", Left),
	("scoringType", Left),
	("statYardage", Left),
	("teamParticipants", Left),
	("yardsAfterCatch", Left),
];
const SPOT: Fields = &[
	("down", Int),
	("distance", Int),
	("yardLine", Int),
	("yardsToEndzone", Int),
	("team", Object),
	("downDistanceText", Left),
	("shortDownDistanceText", Left),
	("possessionText", Left),
];
/// Where a play left the ball, which the snap to come takes of a live game's
/// newest: the down, the distance with one, and the spot. ESPN fills in a
/// distance where no down is next, so it is looked at with the down.
const END: Fields = &[
	("down", Int),
	("yardLine", Int),
	("distance", Left),
	("yardsToEndzone", Left),
	("team", Left),
	("downDistanceText", Left),
	("shortDownDistanceText", Left),
	("possessionText", Left),
];
const PERIOD: Fields = &[("number", Int)];
const CLOCK: Fields = &[("displayValue", Text)];
const PLAY_TYPE: Fields = &[("text", Text), ("id", Left), ("abbreviation", Left)];

/// What was found, each once: a place in the page and what is wrong there.
#[derive(Debug, Default)]
struct Found(BTreeSet<String>);

impl Found {
	fn add(&mut self, place: &str, key: &str, what: &str) {
		let dot = if key.is_empty() { "" } else { "." };
		// A key is ESPN's own text, so it is made safe to print.
		let key: String = key.chars().take(60).flat_map(char::escape_debug).collect();
		self.0.insert([place, dot, key.as_str(), ": ", what].concat());
	}

	/// Look at one object of the page: every field in it is read as `fields`
	/// says, or left on purpose. One not there, or `null`, says nothing.
	fn look(&mut self, place: &str, value: &Value, fields: Fields) {
		if value.is_null() {
			return;
		}
		let Some(object) = value.as_object() else {
			self.add(place, "", "not an object");
			return;
		};
		for (key, value) in object {
			match fields.iter().find(|(name, _)| name == key) {
				None => self.add(place, key, "not known"),
				Some((_, field)) if !value.is_null() && !field.takes(value) => self.add(place, key, "not read"),
				Some(_) => {}
			}
		}
	}
}

/// What of `game`'s summary response the reading did not take, each reason once,
/// in order; empty when all of what it reads was taken.
///
/// A field ESPN sent twice in one object is not seen: `serde_json` keeps the
/// last, for the reading too.
///
/// # Errors
/// [`FeedError`] when the body is not a JSON object: then none of it was read.
pub fn in_summary(body: &[u8], game: &str) -> Result<BTreeSet<String>, FeedError> {
	let page = object(body)?;
	let mut found = Found::default();
	found.look("page", &page, PAGE);
	found.look("gameInfo", &page["gameInfo"], GAME_INFO);
	found.look("weather", &page["gameInfo"]["weather"], WEATHER);
	let header = &page["header"];
	found.look("header", header, HEADER);
	if text(&header["id"]).is_none_or(|id| id != game) {
		found.add("header", "id", "not the game asked for");
	}
	if header["competitions"].as_array().map_or(0, Vec::len) != 1 {
		found.add("header", "competitions", "not one");
	}

	let competition = &header["competitions"][0];
	found.look("competition", competition, COMPETITION);
	if !competition["date"].is_null() && competition["date"].as_str().and_then(crate::scoreboard::kickoff).is_none() {
		found.add("competition", "date", "not read");
	}
	let status = &competition["status"];
	found.look("status", status, STATUS);
	found.look("status.type", &status["type"], STATUS_TYPE);
	let state = status["type"]["state"].as_str().and_then(GameState::from_espn);
	if state.is_none() {
		found.add("status.type", "state", "not known");
	}
	let overtime = int(&status["period"]).is_some_and(|period| period > 4);
	let teams = found.look_at_teams(&competition["competitors"], state, overtime);
	found.look_at_drives(&page["drives"], &teams, state);
	Ok(found.0)
}

impl Found {
	/// The header's two teams: one home, one away, each with the id its plays
	/// name it by, returned with its abbreviation.
	fn look_at_teams(&mut self, competitors: &Value, state: Option<GameState>, overtime: bool) -> HashMap<String, String> {
		let live = state == Some(GameState::In);
		let mut teams = HashMap::new();
		let (mut sides, mut with_ball) = (Vec::new(), 0);
		for competitor in competitors.as_array().map_or(&[][..], Vec::as_slice) {
			self.look("competitor", competitor, COMPETITOR);
			self.look("competitor.team", &competitor["team"], TEAM);
			sides.push(competitor["homeAway"].as_str().unwrap_or_default());
			// Both are taken for the snap to come alone, of a live game.
			with_ball += usize::from(competitor["possession"] == true);
			if let Some(used) = int(&competitor["timeoutsUsed"]) {
				let why = match (live, overtime) {
					(false, _) => Some("not taken when the game is not on"),
					(true, true) => Some("not taken in overtime"),
					(true, false) => (!(0..=3).contains(&used)).then_some("not a count of three"),
				};
				if let Some(why) = why {
					self.add("competitor", "timeoutsUsed", why);
				}
			}
			if let (Some(id), Some(code)) = (text(&competitor["id"]), text(&competitor["team"]["abbreviation"])) {
				teams.insert(id, code);
			}
		}
		sides.sort_unstable();
		if sides != ["away", "home"] || teams.len() != 2 {
			self.add("competition", "competitors", "not one home and one away, each named");
		}
		if live && with_ball > 1 {
			self.add("competitor", "possession", "both teams'");
		} else if !live && with_ball > 0 {
			self.add("competitor", "possession", "not taken when the game is not on");
		}
		teams
	}

	fn look_at_drives(&mut self, drives: &Value, teams: &HashMap<String, String>, state: Option<GameState>) {
		self.look("drives", drives, DRIVES);
		let previous = drives["previous"].as_array().map_or(&[][..], Vec::as_slice);
		let mut told: BTreeMap<String, (Play, &Value)> = BTreeMap::new();
		for drive in previous.iter().chain(drives["current"].is_object().then_some(&drives["current"])) {
			self.look("drive", drive, DRIVE);
			self.look("drive.team", &drive["team"], TEAM);
			let drive_team = text(&drive["team"]["abbreviation"]);
			for raw in drive["plays"].as_array().map_or(&[][..], Vec::as_slice) {
				self.look_at_play(raw);
				let team = &raw["start"]["team"];
				let known = text(&team["id"]).is_some_and(|id| teams.contains_key(&id));
				if !known && (!team.is_null() || drive_team.is_none()) {
					self.add("play.start", "team", "not one of the two");
				}
				let Some(play) = read_play(raw, teams, drive_team.as_ref()) else {
					self.add("play", "id", "missing");
					continue;
				};
				// The reading keeps the later of the two.
				let now = (play, &raw["end"]);
				if told.get(&now.0.id).is_some_and(|before| *before != now) {
					self.add("play", "", "in two places, told two ways");
				}
				told.insert(now.0.id.clone(), now);
			}
		}
		let newest = told.values().max_by_key(|(play, _)| (play.sequence, &play.id));
		if let Some((_, end)) = newest.filter(|_| state == Some(GameState::In)) {
			// `-1` and `0` are ESPN's own words for no snap from scrimmage next.
			let down = int(&end["down"]);
			let to_go = &end["distance"];
			let no_distance = down.is_some_and(|down| (1..=4).contains(&down)) && !to_go.is_null() && int(to_go).is_none_or(|yards| yards < 1);
			let no_spot = int(&end["yardLine"]).is_some_and(|yard| !(0..=100).contains(&yard));
			if no_distance || no_spot || down.is_some_and(|down| !(-1..=4).contains(&down)) {
				self.add("play", "end", "a snap to come that can't be");
			}
		}
	}

	fn look_at_play(&mut self, raw: &Value) {
		self.look("play", raw, PLAY);
		for (place, key, fields) in [
			("play.start", "start", SPOT),
			("play.end", "end", END),
			("play.period", "period", PERIOD),
			("play.clock", "clock", CLOCK),
			("play.type", "type", PLAY_TYPE),
		] {
			self.look(place, &raw[key], fields);
		}
		self.look("play.start.team", &raw["start"]["team"], TEAM_AT);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	const FINAL: &[u8] = include_bytes!("../testdata/summary-401873010-final.json");
	const PRE: &[u8] = include_bytes!("../testdata/summary-401873023-pre.json");
	const LIVE: [&[u8]; 3] = [
		include_bytes!("../testdata/cfb-summary-401856734-live.json"),
		include_bytes!("../testdata/cfb-summary-401858284-live.json"),
		include_bytes!("../testdata/cfb-summary-401858508-live.json"),
	];

	fn unread(page: &Value, game: &str) -> Vec<String> {
		in_summary(page.to_string().as_bytes(), game).unwrap().into_iter().collect()
	}

	/// The game a recorded page is about.
	fn game(body: &[u8]) -> String {
		crate::summary::parse(body).unwrap().game_id.unwrap()
	}

	#[test]
	fn what_espn_sends_is_all_accounted_for() {
		for body in [FINAL, PRE].iter().chain(&LIVE) {
			assert_eq!(in_summary(body, &game(body)).unwrap(), BTreeSet::new());
		}
		assert!(in_summary(b"<html>", "1").is_err());
	}

	/// The names home's own answers hold and no recorded game here does.
	#[test]
	fn what_home_counted_and_no_recorded_game_holds_is_left_on_purpose() {
		let mut page: Value = serde_json::from_slice(LIVE[0]).unwrap();
		for (at, key, value) in [
			("/header/competitions/0/status", "displayPeriod", json!("words")),
			("/header/competitions/0/status/type", "statusPrimary", json!("words")),
			("/header/competitions/0/status/type", "statusSecondary", json!("words")),
			("/drives/previous/0/plays/0", "participants", json!([])),
			("/drives/previous/0/plays/0", "scoreValue", json!(7)),
		] {
			page.pointer_mut(at).unwrap()[key] = value;
		}
		assert_eq!(unread(&page, &game(LIVE[0])), [""; 0]);
	}

	/// Each change to a recorded game, alone, is named: a field not known, one
	/// known in another shape, and what the reading drops without a word.
	#[test]
	fn what_the_reading_leaves_out_is_named() {
		let play = "/drives/previous/0/plays/0";
		let team = "/header/competitions/0/competitors/0";
		for (at, key, value, reason) in [
			(play, "id", json!(null), "play.id: missing"),
			(play, "sequenceNumber", json!("4000a"), "play.sequenceNumber: not read"),
			(play, "text", json!({ "en": "a run" }), "play.text: not read"),
			(play, "clock", json!("15:00"), "play.clock: not read"),
			(play, "coach\n", json!("x"), "play.coach\\n: not known"),
			("/drives/previous/0/plays/0/start", "hash", json!("left"), "play.start.hash: not known"),
			("/drives/previous/0/plays/0/start/team", "id", json!("99"), "play.start.team: not one of the two"),
			(
				"/drives/previous/0/plays/0/start",
				"team",
				json!({ "abbreviation": "NE" }),
				"play.start.team: not one of the two",
			),
			("/drives/previous/0/plays/0/period", "half", json!(1), "play.period.half: not known"),
			("/drives/previous/0", "plays", json!({}), "drive.plays: not read"),
			("/drives", "next", json!([]), "drives.next: not known"),
			("", "latePlays", json!([]), "page.latePlays: not known"),
			("/header", "id", json!("1"), "header.id: not the game asked for"),
			("/header", "competitions", json!([]), "header.competitions: not one"),
			("/header/competitions/0", "situation", json!({}), "competition.situation: not known"),
			("/header/competitions/0", "date", json!("TBD"), "competition.date: not read"),
			("/header/competitions/0/status", "period", json!("OT"), "status.period: not read"),
			("/header/competitions/0/status/type", "state", json!("suspended"), "status.type.state: not known"),
			(team, "timeoutsUsed", json!([1]), "competitor.timeoutsUsed: not read"),
			(team, "timeoutsUsed", json!(2), "competitor.timeoutsUsed: not taken when the game is not on"),
			(team, "possession", json!(true), "competitor.possession: not taken when the game is not on"),
			(team, "coach", json!("x"), "competitor.coach: not known"),
			("/drives/previous/0", "tempo", json!(1), "drive.tempo: not known"),
			(team, "homeAway", json!("away"), "competition.competitors: not one home and one away, each named"),
			(
				"/header/competitions/0/competitors/0/team",
				"abbreviation",
				json!(null),
				"competition.competitors: not one home and one away, each named",
			),
			("/gameInfo", "weather", json!({ "wind": 12 }), "weather.wind: not known"),
		] {
			let mut page: Value = serde_json::from_slice(FINAL).unwrap();
			page.pointer_mut(at).unwrap()[key] = value;
			let found = unread(&page, &game(FINAL));
			assert!(found.iter().any(|found| found == reason), "{reason}: {found:?}");
		}
	}

	/// What the snap to come drops of a live game's page.
	#[test]
	fn what_a_live_page_says_and_the_snap_to_come_drops_is_named() {
		let asked = game(LIVE[0]);
		let page = || serde_json::from_slice::<Value>(LIVE[0]).unwrap();
		let mut overtime = page();
		overtime["header"]["competitions"][0]["status"]["period"] = json!(5);
		assert_eq!(unread(&overtime, &asked), ["competitor.timeoutsUsed: not taken in overtime"]);
		let mut four = page();
		four["header"]["competitions"][0]["competitors"][0]["timeoutsUsed"] = json!(4);
		assert_eq!(unread(&four, &asked), ["competitor.timeoutsUsed: not a count of three"]);
		let mut both = page();
		for team in both["header"]["competitions"][0]["competitors"].as_array_mut().unwrap() {
			team["possession"] = json!(true);
		}
		assert_eq!(unread(&both, &asked), ["competitor.possession: both teams'"]);
		for (down, distance, yard, odd) in [
			(5, json!(10), 50, true),
			(2, json!("goal"), 50, true),
			(2, json!(0), 50, true),
			(2, json!(7), 104, true),
			(2, json!(7), 50, false),
			(-1, json!(0), 35, false),
		] {
			let mut page = page();
			let drives = &mut page["drives"];
			let mut plays: Vec<&mut Value> = Vec::new();
			let (previous, current) = drives.as_object_mut().unwrap().iter_mut().partition::<Vec<_>, _>(|(key, _)| *key == "previous");
			for (_, list) in previous {
				plays.extend(list.as_array_mut().unwrap().iter_mut().flat_map(|drive| drive["plays"].as_array_mut().unwrap()));
			}
			for (_, drive) in current {
				plays.extend(drive["plays"].as_array_mut().unwrap());
			}
			for play in plays {
				play["end"]["down"] = json!(down);
				play["end"]["distance"] = distance.clone();
				play["end"]["yardLine"] = json!(yard);
			}
			let found = if odd { vec!["play.end: a snap to come that can't be"] } else { Vec::new() };
			assert_eq!(unread(&page, &asked), found, "{down} and {distance} at {yard}");
		}

		let mut page: Value = serde_json::from_slice(FINAL).unwrap();
		let mut twice = page["drives"]["previous"][0].clone();
		page["drives"]["current"] = twice.clone();
		assert_eq!(unread(&page, &game(FINAL)), [""; 0], "a play in two places, told alike");
		twice["plays"][0]["end"]["down"] = json!(3);
		page["drives"]["current"] = twice;
		assert_eq!(unread(&page, &game(FINAL)), ["play: in two places, told two ways"]);
	}
}
