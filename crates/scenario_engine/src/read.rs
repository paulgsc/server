//! The game so far, read from its play log as of a time, and what each play
//! says in ESPN's spelling. ESPN's play types and play text are read here and
//! nowhere else.

use crate::Game;
use chrono::{DateTime, TimeDelta, Utc};
use game_scenarios::Kind;
use nfl_feed::{log::Entry, summary::Play, GameState};
use std::collections::HashMap;

/// One play as of `now`: its latest version home had seen by then.
pub(crate) struct Seen<'a> {
	pub(crate) play: &'a Play,
	/// When home first saw the play: what "just happened" counts from.
	pub(crate) first: DateTime<Utc>,
	/// When it happened: ESPN's wallclock, or else when home first saw it.
	pub(crate) at: DateTime<Utc>,
}

/// How long after ESPN's own time for a play home first sees it when it is
/// up: ESPN's delay in serving it and one live poll (every 15 s). A play home
/// first saw more than [`BACKFILL`] after ESPN's time came in a backfill:
/// home was down when it happened.
const SEEN_LIVE: TimeDelta = TimeDelta::seconds(20);

/// How late after ESPN's own time home may first see a play and still have
/// seen it live (C1843, paulgsc/server#1349). Policy: well past
/// [`SEEN_LIVE`], so a slow poll is not a backfill.
const BACKFILL: TimeDelta = TimeDelta::minutes(2);

impl Seen<'_> {
	/// When home would have first seen the play had it been up: when it did,
	/// or, for a play it saw only in a backfill, ESPN's time for it plus
	/// [`SEEN_LIVE`] (C1843, paulgsc/server#1349).
	///
	/// Only the matcher reads it, to find the snap an offer was about across
	/// an outage. Everything that says what the phone could have shown reads
	/// [`Seen::first`], as SE2 says: the phone was shown nothing new then.
	pub(crate) fn sighted(&self) -> DateTime<Utc> {
		if self.first - self.at > BACKFILL {
			self.at + SEEN_LIVE
		} else {
			self.first
		}
	}
}

/// The game's plays as of `now`, in ESPN's order, with what the engine
/// derives from them.
pub(crate) struct SoFar<'a> {
	pub(crate) game: &'a Game,
	pub(crate) plays: Vec<Seen<'a>>,
	/// The score (away, home) after each play, a missing one carried forward.
	scores: Vec<(i64, i64)>,
	/// Each snap's possession run: a run is the snaps one team has in a row,
	/// within one half (all of overtime being one) and with no kick-off
	/// between them.
	runs: Vec<Option<usize>>,
	/// The first run of each team.
	first_run: HashMap<&'a str, usize>,
	/// Whether a kick-off or the end of a half has closed the latest run.
	run_closed: bool,
}

impl<'a> SoFar<'a> {
	pub(crate) fn new(game: &'a Game, log: &'a [Entry], now: DateTime<Utc>) -> Self {
		let mut latest: HashMap<&str, Seen<'a>> = HashMap::new();
		for entry in log.iter().filter(|e| e.game_id == game.id) {
			let Some(seen) = time(&entry.seen_at).filter(|seen| *seen <= now) else {
				continue;
			};
			// The log is appended in the order home saw it, so the first entry
			// kept for a play is when home first saw it.
			let first = latest.get(entry.play.id.as_str()).map_or(seen, |held| held.first);
			let at = entry.play.wallclock.as_deref().and_then(time).unwrap_or(first);
			latest.insert(entry.play.id.as_str(), Seen { play: &entry.play, first, at });
		}
		let mut plays: Vec<Seen<'a>> = latest.into_values().collect();
		plays.sort_by(|a, b| (a.play.sequence, &a.play.id).cmp(&(b.play.sequence, &b.play.id)));
		let mut scores = Vec::with_capacity(plays.len());
		let mut score = (0, 0);
		for seen in &plays {
			score = (seen.play.away_score.unwrap_or(score.0), seen.play.home_score.unwrap_or(score.1));
			scores.push(score);
		}
		let mut runs = Vec::with_capacity(plays.len());
		let mut first_run = HashMap::new();
		// The run going: its index and the team snapping. A kick-off (an onside
		// kick the kickers recover included) or the end of a half closes it, so
		// the next snap starts a new one even by the same team; so does a snap
		// in a different half from the last snap whose half is known, which
		// matters when the log lacks both. All of overtime counts as one half
		// here: regulation's end splits a run, but an overtime period's break
		// carries possession over (the playoffs). `half` itself keeps each
		// overtime period apart, for timeouts.
		let mut run: Option<(usize, &str)> = None;
		let mut last_half: Option<i64> = None;
		let mut closed = false;
		for seen in &plays {
			let team = seen.play.possession.as_deref().filter(|_| is_snap(seen.play));
			let its_half = seen.play.period.map(|period| half(period.min(5)));
			runs.push(team.map(|team| {
				let new_half = matches!((last_half, its_half), (Some(last), Some(now)) if last != now);
				let index = match run {
					Some((index, held)) if held == team && !closed && !new_half => index,
					Some((index, _)) => index + 1,
					None => 0,
				};
				run = Some((index, team));
				last_half = its_half.or(last_half);
				closed = false;
				first_run.entry(team).or_insert(index);
				index
			}));
			closed |= kind(seen.play).contains("kickoff") || ends_the_half(seen.play);
		}
		Self {
			game,
			plays,
			scores,
			runs,
			first_run,
			run_closed: closed,
		}
	}

	/// The score (away, home) now.
	pub(crate) fn score(&self) -> (i64, i64) {
		self.scores.last().copied().unwrap_or((0, 0))
	}

	/// The score (away, home) after play `i`.
	pub(crate) fn score_after(&self, i: usize) -> (i64, i64) {
		self.scores[i]
	}

	/// The score (away, home) before play `i`.
	pub(crate) fn score_before(&self, i: usize) -> (i64, i64) {
		i.checked_sub(1).map_or((0, 0), |before| self.scores[before])
	}

	/// `team`'s points minus the other side's, in `score` (away, home).
	pub(crate) fn margin(&self, team: &str, score: (i64, i64)) -> Option<i64> {
		if team == self.game.home {
			Some(score.1 - score.0)
		} else if team == self.game.away {
			Some(score.0 - score.1)
		} else {
			None
		}
	}

	/// The other side of the game from `team`.
	pub(crate) fn other(&self, team: &str) -> Option<&'a str> {
		if team == self.game.home {
			Some(&self.game.away)
		} else if team == self.game.away {
			Some(&self.game.home)
		} else {
			None
		}
	}

	/// Whether the game is over: its status says final, or the log has its
	/// last play.
	pub(crate) fn over(&self) -> bool {
		self.game.status.is_final() || self.plays.iter().any(|seen| kind(seen.play) == "end of game")
	}

	/// Whether the game ended without being played: ESPN says `post` but not
	/// completed (postponed or cancelled), and no play is in the log.
	pub(crate) fn not_played(&self) -> bool {
		self.plays.is_empty() && self.game.status.state == Some(GameState::Post) && !self.over()
	}

	/// Play `i`'s possession run, if it is a snap.
	pub(crate) fn run(&self, i: usize) -> Option<usize> {
		self.runs[i]
	}

	/// The index of the opening kickoff, the first kickoff in the log.
	pub(crate) fn opening_kickoff(&self) -> Option<usize> {
		self.plays.iter().position(|seen| kind(seen.play) == "kickoff")
	}

	/// The index of the latest snap.
	pub(crate) fn last_snap(&self) -> Option<usize> {
		self.plays.iter().rposition(|seen| is_snap(seen.play))
	}

	/// How many snaps came after play `i`.
	pub(crate) fn snaps_since(&self, i: usize) -> usize {
		self.plays[i + 1..].iter().filter(|seen| is_snap(seen.play)).count()
	}

	/// Whether play `i` is a snap in its team's first possession.
	pub(crate) fn in_first_run(&self, i: usize) -> bool {
		match (self.runs[i], self.plays[i].play.possession.as_deref()) {
			(Some(run), Some(team)) => self.first_run.get(team) == Some(&run),
			_ => false,
		}
	}

	/// Whether `team`'s first possession is still to come or still going: no
	/// kick-off or end of a half has closed it.
	pub(crate) fn first_run_open(&self, team: &str) -> bool {
		self.first_run.get(team).is_none_or(|first| {
			!self.run_closed
				&& self
					.last_snap()
					.is_some_and(|last| self.runs[last] == Some(*first) && self.plays[last].play.possession.as_deref() == Some(team))
		})
	}

	/// Timeouts `team` has left in the half of `period`: three a half, two in
	/// overtime, less each "Timeout ... by TEAM" play in that half.
	pub(crate) fn timeouts_left(&self, team: &str, period: i64) -> i64 {
		let by_team = |text: &str| text.split(" by ").skip(1).any(|rest| rest.split_once(" at ").is_some_and(|(by, _)| self::team(by) == team));
		let used = self
			.plays
			.iter()
			.filter(|seen| seen.play.period.is_some_and(|p| half(p) == half(period)))
			.filter(|seen| kind(seen.play) == "timeout" && by_team(&text(seen.play)))
			.count();
		let allowed = if period >= 5 { 2 } else { 3 };
		(allowed - i64::try_from(used).unwrap_or(allowed)).max(0)
	}
}

/// The half of `period`: 1 for the 1st and 2nd quarters, 2 for the 3rd and
/// 4th, and each overtime period its own.
pub(crate) const fn half(period: i64) -> i64 {
	if period >= 5 {
		period
	} else {
		(period + 1) / 2
	}
}

/// The teams ESPN's play text spells otherwise than its header (and so
/// `possession`, and the game's teams), as (text, header).
const SPELLED: [(&str, &str); 6] = [("ARZ", "ARI"), ("BLT", "BAL"), ("CLV", "CLE"), ("HST", "HOU"), ("LA", "LAR"), ("WAS", "WSH")];

/// A team named in ESPN's play text ("PENALTY on HST", "recovered by
/// BLT-S.Kane"), as the header names it ("HOU", "BAL"), in upper case.
pub(crate) fn team(code: &str) -> String {
	let code = code.to_ascii_uppercase();
	SPELLED.iter().find(|(text, _)| *text == code).map_or(code, |(_, header)| (*header).to_owned())
}

/// An ISO-8601 time as ESPN and the log write it.
pub(crate) fn time(at: &str) -> Option<DateTime<Utc>> {
	DateTime::parse_from_rfc3339(at).ok().map(|at| at.with_timezone(&Utc))
}

/// ESPN's play type, lower-cased.
pub(crate) fn kind(play: &Play) -> String {
	play.play_type.as_deref().unwrap_or_default().to_ascii_lowercase()
}

/// ESPN's play text, lower-cased (ASCII only, so byte offsets still match the
/// original).
pub(crate) fn text(play: &Play) -> String {
	play.text.as_deref().unwrap_or_default().to_ascii_lowercase()
}

/// A play from scrimmage, or a flag on one: it has a down and a spot, and is
/// not a timeout, a kickoff or the end of a period.
pub(crate) fn is_snap(play: &Play) -> bool {
	let kind = kind(play);
	play.down.is_some()
		&& play.yards_to_endzone.is_some_and(|y| y > 0)
		&& !["timeout", "end ", "end of", "warning", "kickoff", "coin toss"].iter().any(|word| kind.contains(word))
}

/// Words in a touchdown's text that begin its try.
const TRY_WORDS: [&str; 3] = ["extra point", "two-point", "kick is"];

/// A play a flag wiped out: "No Play" before its try, so a flag on the try
/// alone leaves its touchdown standing. Only a touchdown has a try
/// (`before_the_try`), so a try word on any other play ("onside kick is
/// recovered") hides no flag after it (#1121). Every outcome below reads a
/// wiped-out play as having none.
pub(crate) fn wiped_out(play: &Play) -> bool {
	text(&before_the_try(play)).contains("no play")
}

pub(crate) fn is_touchdown(play: &Play) -> bool {
	!wiped_out(play) && (kind(play).contains("touchdown") || text(play).contains("touchdown"))
}

/// A touchdown whose try is not in the log yet. ESPN's scoring-summary text
/// (#1089) writes the try in its parentheses ("(Harrison Mevis Kick)",
/// "(Ryan Fitzgerald PAT blocked)"), so it is never one to come.
pub(crate) fn try_pending(play: &Play) -> bool {
	let text = text(play);
	let tried_in_parentheses = short_form(&text).is_some() && text.contains('(');
	is_touchdown(play) && !TRY_WORDS.iter().any(|word| text.contains(word)) && !tried_in_parentheses
}

/// How a touchdown's try went, as far as its text says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Try {
	/// Not in the log yet.
	ToCome,
	Kicked,
	WentForTwo,
}

pub(crate) fn try_of(play: &Play) -> Try {
	if try_pending(play) {
		Try::ToCome
	} else if text(play).contains("two-point") {
		Try::WentForTwo
	} else {
		Try::Kicked
	}
}

pub(crate) fn is_run(play: &Play) -> bool {
	kind(play).contains("rush")
}

pub(crate) fn is_pass(play: &Play) -> bool {
	let kind = kind(play);
	kind.contains("pass") || kind == "sack"
}

pub(crate) fn is_punt(play: &Play) -> bool {
	kind(play).contains("punt")
}

/// Yards gained, from ESPN's "for 12 yards" / "for no gain", unless the play
/// was wiped out ("No Play"). A reviewed play is read as the review left it:
/// from the text after the last "reversed." or "upheld.", or, when an upheld
/// ruling is not restated, from the ruling before it. A touchdown's try is
/// not the play (`before_the_try`).
pub(crate) fn gain(play: &Play) -> Option<i64> {
	let text = text(&before_the_try(play));
	let review = ["reversed.", "upheld."]
		.into_iter()
		.filter_map(|word| text.rfind(word).map(|at| (at, word)))
		.max_by_key(|(at, _)| *at);
	match review {
		Some((at, word)) => {
			let (ruling, after) = (&text[..at], &text[at + word.len()..]);
			gain_in(after).or_else(|| (word == "upheld.").then(|| gain_in(ruling)).flatten())
		}
		None => gain_in(&text).or_else(|| short_form(&text).map(|(_, yards, _)| yards)),
	}
}

/// ESPN's scoring-summary text for a play, in place of its play-by-play one
/// (#1089): "Darren Waller 50 Yd pass from Bryce Young (Ryan Fitzgerald PAT
/// blocked)", "Jared Verse 76 Yd Return of Blocked Field Goal (Harrison Mevis
/// Kick)", "Marshawn Kneeland Blocked Punt Recovery in End Zone (Brandon
/// Aubrey Kick)". Its kind, yards, and whether the side that gained is the
/// team ESPN gave the ball; none for a field goal (a kick, no gain) or a text
/// with ESPN's "for N yards" (the play-by-play form). `text` is lower case.
fn short_form(text: &str) -> Option<(Kind, i64, bool)> {
	// The play-by-play form says "for N yards"; the summary's try, in its
	// parentheses, may say "for Two-Point Conversion".
	let play = text.split('(').next().unwrap_or_default();
	if play.contains(" for ") {
		return None;
	}
	if text.contains("blocked punt recovery") {
		return Some((Kind::PuntReturn, 0, false));
	}
	if text.contains("blocked field goal recovery") {
		return Some((Kind::KickReturn, 0, false));
	}
	let at = text.find(" yd ")?;
	let yards = match text[..at].rsplit(' ').next()?.parse::<i64>() {
		Ok(yards) => yards,
		// Words before " yd " that are no number: not ESPN's summary form.
		Err(_not_a_number) => return None,
	};
	let rest = &text[at + " yd ".len()..];
	let kinds = [
		("pass from", Kind::Pass, true),
		("run", Kind::Run, true),
		("interception return", Kind::InterceptionReturn, false),
		("fumble return", Kind::FumbleReturn, false),
		("kickoff return", Kind::KickReturn, false),
		("punt return", Kind::PuntReturn, false),
		("return of blocked field goal", Kind::KickReturn, false),
		("return of blocked punt", Kind::PuntReturn, false),
		("missed field goal return", Kind::KickReturn, false),
	];
	kinds.into_iter().find(|(words, ..)| rest.starts_with(words)).map(|(_, kind, theirs)| (kind, yards, theirs))
}

fn gain_in(text: &str) -> Option<i64> {
	if text.contains("no play") {
		return None;
	}
	text.match_indices(" for ").find_map(|(at, _)| {
		let rest = &text[at + 5..];
		if rest.starts_with("no gain") {
			return Some(0);
		}
		let digits = rest.find(|c: char| !(c.is_ascii_digit() || c == '-')).map_or(rest, |end| &rest[..end]);
		rest[digits.len()..].starts_with(" yard").then(|| digits.parse().ok()).flatten()
	})
}

/// A play's gain as the big-play algebra reads it (#3048): its kind, the
/// yards, and whether the side that gained is the team ESPN gave the ball
/// (the offense on a snap, the kicking team on a kick). A return is the
/// returner's: a pick-six is the defense's interception return, never the
/// offense's pass, whose text names the target with "intended for" and the
/// return's yards after it. A touchdown's try is not the play: no flag,
/// turnover or yards of it are read (`before_the_try`).
pub(crate) fn gain_by(play: &Play) -> Option<(Kind, i64, bool)> {
	let play = &*before_the_try(play);
	if wiped_out(play) || touchdown_nullified(play) {
		return None;
	}
	let text = text(play);
	let after = |word: &str| text.find(word).map(|at| &text[at + word.len()..]);
	// A return's yards are the returner's only while nothing undid them: a
	// flag on the returning side (not the team ESPN gave the ball: the kicking
	// team, or the offense that lost it) is enforced from a spot ESPN does not
	// restate as yards, and a muff or fumble on it is the kicking team's ball.
	let clean_return = !flagged_against_the_returners(play) && !text.contains("reversed.");
	let kept = !text.contains("muff") && !text.contains("fumble");
	if let Some(form) = short_form(&text) {
		return Some(form);
	}
	// The kickers' own ball off the returners' muff or fumble (C1841): its
	// return is theirs, from their last recovery (#1102 item 4).
	if kick_turned_over(play, play) == Some(true) {
		return (!text.contains("reversed."))
			.then(|| after_last(&text, "recovered by").and_then(return_yards).map(|y| (Kind::FumbleReturn, y, true)))
			.flatten();
	}
	// A blocked punt or field goal the other side recovers is its return, from
	// "is BLOCKED by ..., RECOVERED by DEN-T.Hufanga at DEN 37. T.Hufanga to
	// DEN 42 for 5 yards": a punt's is a punt return, a field goal's a kick
	// return. The kicking team's own recovery gains nothing.
	if is_blocked_kick(play) {
		let kind = if is_punt(play) { Kind::PuntReturn } else { Kind::KickReturn };
		return (recovered_by_the_other_side(play) && clean_return && kept)
			.then(|| after("recovered by").and_then(return_yards).map(|y| (kind, y, false)))
			.flatten();
	}
	// A missed field goal the other side ran back is its kick return (C1840):
	// "is No Good, Short ... CHI-X.Y to NE 0 for 109 yards".
	if missed_returned(play) {
		return (clean_return && kept)
			.then(|| after("no good").and_then(return_yards).map(|y| (Kind::KickReturn, y, false)))
			.flatten();
	}
	if field_goal(play).is_some() {
		return None;
	}
	if kind(play).contains("kickoff") {
		return (!is_onside(play) && clean_return && kept)
			.then(|| after("kicks").and_then(return_yards).map(|y| (Kind::KickReturn, y, false)))
			.flatten();
	}
	if is_punt(play) {
		return (clean_return && kept)
			.then(|| after("punts").and_then(return_yards).map(|y| (Kind::PuntReturn, y, false)))
			.flatten();
	}
	if let Some(rest) = after("intercepted by") {
		return clean_return.then(|| return_yards(rest).map(|y| (Kind::InterceptionReturn, y, false))).flatten();
	}
	if lost_fumble(play, &text) {
		return clean_return
			.then(|| after("recovered by").and_then(return_yards).map(|y| (Kind::FumbleReturn, y, false)))
			.flatten();
	}
	if !is_snap(play) {
		return None;
	}
	// ESPN types some gains by what came after them ("Fumble Recovery
	// (Own)", "Penalty" with the play standing): read the kind from the text.
	let kind = if is_run(play) {
		Kind::Run
	} else if is_pass(play) || text.contains(" pass ") {
		Kind::Pass
	} else {
		Kind::Run
	};
	gain(play).map(|y| (kind, y, true))
}

/// A punt or field goal ESPN says was blocked.
fn is_blocked_kick(play: &Play) -> bool {
	text(play).contains(" is blocked") && (is_punt(play) || field_goal(play).is_some())
}

/// A blocked kick's return by the other side, in either of ESPN's texts:
/// "is BLOCKED ..., RECOVERED by" or "Return of Blocked Field Goal". It is
/// big from 20 yards, as a blocked punt's is: a blocked kick has no ordinary
/// return the kickoff's 40-yard bar stands above (C1842).
pub(crate) fn is_blocked_kick_return(play: &Play) -> bool {
	let text = text(play);
	(is_blocked_kick(play) && recovered_by_the_other_side(play)) || text.contains("return of blocked") || text.contains("blocked field goal recovery")
}

/// A missed field goal the other side ran back (C1840): ESPN's "No Good",
/// then a return, or a touchdown.
fn missed_returned(play: &Play) -> bool {
	matches!(field_goal(play), Some((Kick::Missed, _)))
		&& text(play).find("no good").is_some_and(|at| {
			let rest = text(play)[at..].to_owned();
			return_yards(&rest).is_some() || rest.contains("touchdown")
		})
}

/// The text after the last `word` in `text`: the ball's last change of hands.
fn after_last<'t>(text: &'t str, word: &str) -> Option<&'t str> {
	text.rfind(word).map(|at| &text[at + word.len()..])
}

/// The team ESPN last says recovered the ball: whose it was at the end
/// (#1102 item 5: a returner's own recovery, then a fumble to the kickers).
fn last_recovered_by(play: &Play) -> Option<String> {
	let play = &*before_the_try(play);
	let original = play.text.as_deref()?;
	let at = original.to_ascii_lowercase().rfind("recovered by ")? + "recovered by ".len();
	let (team, _) = original[at..].split_once('-')?;
	(matches!(team.len(), 2 | 3) && team.bytes().all(|b| b.is_ascii_uppercase())).then(|| self::team(team))
}

/// The words that say a kick happened, in ESPN's play-by-play.
const KICKED: [&str; 4] = ["kicks", "punts", "punt is", "field goal"];

/// A kick read as one: whether the returners turned it over, a ball they
/// muffed or fumbled after the kick that the kickers had at the end. On a
/// kick ESPN gives the ball to the kickers, so a recovery is read against
/// them, never against `possession` as a snap's is (#1092). `None` when the
/// play is not read as a kick: no kick, or a fumble before it (the punter's,
/// a bad snap: ESPN's "(Aborted)"), which is the kicking team's from
/// scrimmage. An onside kick is the kickers' to recover, never a turnover.
/// `play` gives the kind; `stood` the text (`as_it_stood`).
fn kick_turned_over(play: &Play, stood: &Play) -> Option<bool> {
	let kickoff = kind(play).contains("kickoff");
	if !(kickoff || is_punt(play) || is_blocked_kick(play) || missed_returned(play)) {
		return None;
	}
	// A punt or field goal with no kick in its text at all ("(Punt formation)
	// R.Dixon FUMBLES ..."): the snap never became a kick, so it is read from
	// scrimmage (#1102 item 10). Read on the whole text: a review's ruling
	// after "REVERSED." need not restate the kick. A kickoff is always one.
	if !kickoff && !KICKED.iter().any(|word| text(play).contains(word)) {
		return None;
	}
	let text = text(stood);
	let kicked = KICKED.iter().filter_map(|word| text.find(word)).min();
	let fumbled = ["muff", "fumble"].iter().filter_map(|word| text.find(word)).min();
	let before_the_kick = text.contains("(aborted)") || fumbled.is_some_and(|fumbled| kicked.is_some_and(|kicked| fumbled < kicked));
	if before_the_kick {
		return None;
	}
	let kickers = last_recovered_by(stood).is_some_and(|team| play.possession.as_deref() == Some(team.as_str()));
	Some(fumbled.is_some() && kickers && !is_onside(play))
}

/// Whether the ball the play turned over was the returners', on a kick: the
/// team that lost it is then the one ESPN did not give the ball (#1092). A
/// snap's turnover is the offense's, the team ESPN gave it.
pub(crate) fn lost_by_the_returners(play: &Play) -> bool {
	let play = &*before_the_try(play);
	kick_turned_over(play, &as_it_stood(play)) == Some(true)
}

/// Whether the side ESPN did not give the ball recovered it ("RECOVERED by
/// TEN-O.Oladejo" on IND's punt).
fn recovered_by_the_other_side(play: &Play) -> bool {
	recovered_by(play).is_some_and(|team| play.possession.as_deref() != Some(team.as_str()))
}

/// A play that is a big play whatever its yards (the owner, 2026-11-21,
/// C967): any turnover, and any special-teams touchdown (a kick, punt or
/// blocked-kick return). Its kind, and whether the side that gained is the
/// team ESPN gave the ball. Its size is at least big; its yards may make it
/// bigger. A touchdown's try is not the play (`before_the_try`).
pub(crate) fn always_big(play: &Play) -> Option<(Kind, bool)> {
	let play = &*before_the_try(play);
	if wiped_out(play) || touchdown_nullified(play) {
		return None;
	}
	// Read the play as it stood: after a review that reversed it, only the
	// ruling ESPN writes after "REVERSED." counts, and its type (written for
	// the play as first ruled) is not read for a score or a turnover.
	let stood = as_it_stood(play);
	let text = text(&stood);
	let kickoff = kind(play).contains("kickoff");
	// ESPN's scoring-summary text (#1089): a return the other side scored.
	if let Some((kind, _, false)) = short_form(&text) {
		if is_touchdown(play) {
			return Some((kind, false));
		}
	}
	if let Some(turned_over) = kick_turned_over(play, &stood) {
		// The returners' muff or fumble the kickers had at the end: a
		// turnover, the kickers' (C1841).
		if turned_over {
			return Some((Kind::FumbleReturn, true));
		}
		let returned = !is_blocked_kick(play) || recovered_by_the_other_side(&stood);
		let kind = if kickoff || !is_punt(play) { Kind::KickReturn } else { Kind::PuntReturn };
		// A return under an accepted flag on the returners was not the play
		// (`stood` holds no try, so a flag on the try leaves it standing).
		let scored = is_touchdown(&stood) && !flagged_against_the_returners(&stood);
		let kickers = last_recovered_by(&stood).is_some_and(|team| play.possession.as_deref() == Some(team.as_str()));
		return (scored && returned && !kickers).then_some((kind, false));
	}
	match turnover(&stood)? {
		Turnover::Interception => Some((Kind::InterceptionReturn, false)),
		Turnover::Fumble => Some((Kind::FumbleReturn, false)),
		// Not a big play (the owner, 2026-11-21, C967 closed): no kind in
		// catalog v2 names a stop.
		Turnover::OnDowns => None,
	}
}

/// A touchdown `play` up to its try: what follows the try's words after
/// "TOUCHDOWN" (a flag on the try, a foul on the kickoff after) is not the
/// play. Only a touchdown has a try, so any other play is itself, and a try
/// word before the score ("onside kick is recovered") cuts nothing. A
/// touchdown only its type names is cut at the first try word. Every reader
/// of the play, `wiped_out` included, cuts here (#1121).
fn before_the_try(play: &Play) -> std::borrow::Cow<'_, Play> {
	let original = play.text.as_deref().unwrap_or_default();
	let lower = original.to_ascii_lowercase();
	let from = lower.find("touchdown").or_else(|| kind(play).contains("touchdown").then_some(0));
	from
		.and_then(|from| TRY_WORDS.iter().filter_map(|word| lower[from..].find(word)).min().map(|at| from + at))
		.map_or(std::borrow::Cow::Borrowed(play), |end| {
			std::borrow::Cow::Owned(Play {
				text: Some(original[..end].to_owned()),
				..play.clone()
			})
		})
}

/// `play` as it stood: up to its try (`before_the_try`), and after a review
/// that reversed it, ESPN's text after the last "REVERSED." before the try,
/// with no type, which ESPN writes for the play as first ruled. A review of
/// the try is the try's, not the play's. A play no review reversed is itself
/// up to its try.
pub(crate) fn as_it_stood(play: &Play) -> std::borrow::Cow<'_, Play> {
	let cut = before_the_try(play);
	let original = cut.text.as_deref().unwrap_or_default();
	let ruling = original
		.to_ascii_lowercase()
		.rfind("reversed.")
		.map(|at| original[at + "reversed.".len()..].trim().to_owned());
	ruling.map_or(cut, |text| {
		std::borrow::Cow::Owned(Play {
			text: Some(text),
			play_type: None,
			..play.clone()
		})
	})
}

/// Whether an accepted flag on the play is on the side ESPN did not give the
/// ball (the receivers of a kick, the defense on a turnover): every "PENALTY
/// on" clause is read, and one its text declines is no flag.
fn flagged_against_the_returners(play: &Play) -> bool {
	let original = play.text.as_deref().unwrap_or_default();
	let lower = original.to_ascii_lowercase();
	let starts: Vec<usize> = lower.match_indices("penalty on ").map(|(at, _)| at).collect();
	starts.iter().enumerate().any(|(n, start)| {
		let end = starts.get(n + 1).copied().unwrap_or(lower.len());
		let clause = &lower[*start..end];
		let team = original[start + "penalty on ".len()..end].split(['-', ',', ' ']).next().unwrap_or_default();
		// A foul after the play ("enforced between downs", a celebration) does
		// not undo the return before it.
		!clause.contains("declined") && !clause.contains("between downs") && !team.is_empty() && play.possession.as_deref() != Some(self::team(team).as_str())
	})
}

/// The yards of the return a kick's or turnover's text tells after its
/// start: "C.Kiner to NE 31 for 26 yards"; none for a fair catch, a
/// touchback or a return for no gain.
fn return_yards(rest: &str) -> Option<i64> {
	if rest.contains("fair catch") {
		return None;
	}
	gain_in(rest)
}

/// A kickoff the kicking team tried to get back.
pub(crate) fn is_onside(play: &Play) -> bool {
	kind(play).contains("kickoff") && text(play).contains("onside")
}

/// The team that recovered an onside kick, from "recovered by NE-B.Bolden":
/// ESPN's team, or none when the text names none ("recovered by B.Bolden").
/// A recovery on a touchdown's try is the try's (`before_the_try`).
pub(crate) fn recovered_by(play: &Play) -> Option<String> {
	let play = &*before_the_try(play);
	let original = play.text.as_deref()?;
	let at = original.to_ascii_lowercase().find("recovered by ")? + "recovered by ".len();
	let (team, _) = original[at..].split_once('-')?;
	(matches!(team.len(), 2 | 3) && team.bytes().all(|b| b.is_ascii_uppercase())).then(|| self::team(team))
}

/// Whether ESPN's text says a touchdown on the play was taken away.
pub(crate) fn touchdown_nullified(play: &Play) -> bool {
	text(play).contains("touchdown nullified")
}

/// Whether play `play` ends the first half: ESPN's "End of Half", or its
/// end of the 2nd quarter by another name.
pub(crate) fn ends_the_half(play: &Play) -> bool {
	let kind = kind(play);
	play.period == Some(2) && (kind == "end of half" || kind == "end period")
}

/// The team flagged and the foul, from "PENALTY on NE-W.Campbell, False
/// Start, 5 yards".
pub(crate) fn penalty(play: &Play) -> Option<(String, Option<String>)> {
	let original = play.text.as_deref().unwrap_or_default();
	let at = text(play).find("penalty on ")? + "penalty on ".len();
	let rest = &original[at..];
	let team = rest.split(['-', ',', ' ']).next().filter(|team| !team.is_empty())?;
	let foul = rest
		.split(", ")
		.nth(1)
		.map(|foul| foul.trim().to_ascii_lowercase())
		.filter(|foul| !foul.is_empty() && !foul.ends_with("yards"));
	Some((self::team(team), foul))
}

/// How a field goal went, and from how far.
pub(crate) fn field_goal(play: &Play) -> Option<(Kick, Option<i64>)> {
	if wiped_out(play) {
		return None;
	}
	let text = text(play);
	// "(Field Goal formation)" opens a fake, or a flag before the kick: the
	// kick is a later "field goal", if there is one.
	let kick = text
		.match_indices("field goal")
		.map(|(at, _)| at)
		.find(|at| !text[*at..].starts_with("field goal formation"))?;
	let at = text[..kick].strip_suffix("yard ").or_else(|| text[..kick].strip_suffix("yd ")).map_or(kick, str::len);
	let distance = text[..at].trim_end().rsplit(' ').next().and_then(|word| word.parse().ok());
	// "Return of Blocked Field Goal" (#1089) says it was blocked before it.
	let result = if text.contains("blocked field goal") {
		Kick::Blocked
	} else if text.contains("missed field goal") {
		Kick::Missed
	} else {
		kick_result(&text[at..])
	};
	Some((result, distance))
}

/// An extra point that missed or was blocked, from a touchdown's text.
pub(crate) fn extra_point_missed(play: &Play) -> Option<Kick> {
	let text = text(play);
	let at = text.find("extra point")?;
	match kick_result(&text[at..]) {
		Kick::Made => None,
		other => Some(other),
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kick {
	Made,
	Missed,
	Blocked,
}

fn kick_result(text: &str) -> Kick {
	if text.contains("blocked") {
		Kick::Blocked
	} else if text.contains("no good") {
		Kick::Missed
	} else {
		Kick::Made
	}
}

/// How the ball changed hands on a play, if it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Turnover {
	Interception,
	Fumble,
	OnDowns,
}

/// How the ball changed hands on the play, never on its try: a fumble or an
/// interception on a touchdown's try is the try's (`before_the_try`). Read
/// as the play stood (#1093): after a review that reversed it, only ESPN's
/// ruling after "REVERSED." counts. A kick is read against the kickers
/// (`kick_turned_over`, #1092): the returners' muff the kickers had at the
/// end is a fumble lost ([`lost_by_the_returners`] says whose), and a ball
/// the returners kept, or a blocked kick the other side ran back, is none.
pub(crate) fn turnover(play: &Play) -> Option<Turnover> {
	let play = &*before_the_try(play);
	if wiped_out(play) {
		return None;
	}
	let stood = as_it_stood(play);
	let text = text(&stood);
	match kick_turned_over(play, &stood) {
		Some(true) => Some(Turnover::Fumble),
		Some(false) => None,
		None if text.contains("intercepted") || kind(&stood).contains("interception") => Some(Turnover::Interception),
		None if lost_fumble(&stood, &text) => Some(Turnover::Fumble),
		None => on_downs(play).then_some(Turnover::OnDowns),
	}
}

fn lost_fumble(play: &Play, text: &str) -> bool {
	let (Some(offense), Some(at)) = (play.possession.as_deref(), text.find("recovered by ")) else {
		return false;
	};
	let by = text[at + "recovered by ".len()..].split(['-', ' ']).next();
	text.contains("fumble") && by.is_some_and(|by| team(by) != offense)
}

/// A fourth-down try from scrimmage that came up short: no kick, no score,
/// and less gained than the line to gain. A wiped-out play gains nothing
/// (`gain`), so it is never one.
fn on_downs(play: &Play) -> bool {
	play.down == Some(4)
		&& is_snap(play)
		&& !is_punt(play)
		&& field_goal(play).is_none()
		&& !is_touchdown(play)
		&& play.distance.is_some_and(|distance| gain(play).is_some_and(|gained| gained < distance))
}

/// A sack on the play, never on its try (`before_the_try`).
pub(crate) fn is_sack(play: &Play) -> bool {
	!wiped_out(play) && (kind(play) == "sack" || text(&before_the_try(play)).contains(" sacked"))
}

/// The team of the player an injury note names, from "NE-K.Byard has
/// returned to the game": the last `TEAM-Player` before "was injured" or
/// "has returned", else the first in the text; none when it names none.
pub(crate) fn injured_team(play: &Play) -> Option<String> {
	let original = play.text.as_deref()?;
	let lower = original.to_ascii_lowercase();
	let named = |text: &str| -> Vec<String> {
		text
			.split(|c: char| c.is_whitespace() || c == '(' || c == ';')
			.filter_map(|word| {
				let (team, player) = word.split_once('-')?;
				(matches!(team.len(), 2 | 3) && team.bytes().all(|b| b.is_ascii_uppercase()) && player.starts_with(|c: char| c.is_ascii_uppercase())).then(|| self::team(team))
			})
			.collect()
	};
	let note = ["was injured", "has returned"].into_iter().filter_map(|word| lower.find(word)).min();
	note.and_then(|at| named(&original[..at]).pop()).or_else(|| named(original).into_iter().next())
}

/// Whether the play's text says a player was hurt, or came back.
pub(crate) fn injury(play: &Play) -> Option<bool> {
	let text = text(play);
	if text.contains("has returned") {
		Some(false)
	} else if text.contains("was injured") || text.contains("injury") {
		Some(true)
	} else {
		None
	}
}

/// The game clock in seconds, from `1:52`.
pub(crate) fn clock_seconds(clock: &str) -> Option<i64> {
	let (minutes, seconds) = clock.split_once(':')?;
	Some(minutes.trim().parse::<i64>().ok()? * 60 + seconds.trim().parse::<i64>().ok()?)
}
