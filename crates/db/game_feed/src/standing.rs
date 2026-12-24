//! What a summary said of its game at that moment, kept apart from it.
//!
//! `game_feed_state` (call C2910, paulgsc/server#1668): one row per summary
//! kept with a 200 and per version of the reading. It holds everything a
//! reader takes of a summary but its plays, which are the play log's.

use crate::{log, read, Fetched, Read};
use chrono::{DateTime, SecondsFormat, Utc};
use nfl_feed::{log::Entry, situation::Situation, summary::Summary, GameState, Status, Weather};
use sqlx::{Connection, SqliteConnection};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The version of the reading that makes a [`Standing`] of a summary.
///
/// **Raise it when a summary would read otherwise:** a new field here, or a
/// change to `nfl_feed::summary::parse` that moves one of these. The answers
/// home still holds are then read again into rows of their own
/// ([`read_states`]). A row of an older version stays, and a field added since
/// is unknown in it: nothing can fill it in once its answer is gone. A new
/// field therefore says, in its doc, the version that first read it, and its
/// reader asks [`Standing::reading`] before taking `None` for absent.
/// `tests::a_changed_reading_raises_its_version` fails on a change unsaid.
pub const READING: i64 = 1;

/// How many answers' ids one call of [`read_states`] looks at.
const SPAN: i64 = 1_000;

/// Where a game stood in one summary: all of it but the plays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
	/// The version of the reading that read it ([`READING`]): a field added
	/// after it is unknown here, not absent.
	pub reading: i64,
	pub status: Status,
	/// The snap to come, while the game is live.
	pub situation: Option<Situation>,
	/// Before kickoff only: a final game's summary carries none.
	pub weather: Option<Weather>,
	/// How many plays it held ([`crate::whole_final`]).
	pub plays: i64,
	/// The teams and the kickoff, from the header.
	pub home: Option<String>,
	pub away: Option<String>,
	pub kickoff: Option<DateTime<Utc>>,
}

impl From<&Summary> for Standing {
	fn from(summary: &Summary) -> Self {
		Self {
			reading: READING,
			status: summary.status.clone(),
			situation: summary.situation.clone(),
			weather: summary.weather.clone(),
			plays: summary.plays.iter().map(|_| 1).sum(),
			home: summary.home.clone(),
			away: summary.away.clone(),
			kickoff: summary.kickoff,
		}
	}
}

impl Standing {
	/// What a summary's response read as, or `None` when it did not read.
	pub(crate) fn read(read: &Read) -> Option<Self> {
		match read {
			Read::Summary(summary) => Some(Self::from(&**summary)),
			_ => None,
		}
	}
}

/// A row: the version that read the answer, and what it read, `None` when the
/// answer did not read.
pub(crate) struct Kept {
	pub reading: i64,
	pub standing: Option<Standing>,
}

/// The row of `response` by the newest version that read it.
pub(crate) async fn kept(conn: &mut SqliteConnection, response: i64) -> Result<Option<Kept>, sqlx::Error> {
	let row = sqlx::query!(
		r#"SELECT reading, readable AS "readable: bool", state, completed AS "completed: bool", period, clock, plays, home, away, kickoff,
		          snap AS "snap: bool", possession, down, distance, yard_line, yards_to_endzone, home_timeouts, away_timeouts,
		          weather AS "weather: bool", temperature, condition_id, display, gust, precipitation
		   FROM game_feed_state WHERE response_id = ?1 ORDER BY reading DESC LIMIT 1"#,
		response
	)
	.fetch_optional(&mut *conn)
	.await?;
	let Some(row) = row else { return Ok(None) };
	// A readable row has its plays (its CHECK), so an unreadable one has none.
	let Some(plays) = row.plays.filter(|_| row.readable) else {
		return Ok(Some(Kept {
			reading: row.reading,
			standing: None,
		}));
	};
	let kickoff = row.kickoff.map(|at| DateTime::parse_from_rfc3339(&at)).transpose();
	let standing = Standing {
		reading: row.reading,
		status: Status {
			state: row.state.as_deref().and_then(GameState::from_espn),
			completed: row.completed,
			period: row.period,
			clock: row.clock,
		},
		situation: (row.snap == Some(true)).then_some(Situation {
			possession: row.possession,
			down: row.down,
			distance: row.distance,
			yard_line: row.yard_line,
			yards_to_endzone: row.yards_to_endzone,
			home_timeouts: row.home_timeouts,
			away_timeouts: row.away_timeouts,
		}),
		weather: (row.weather == Some(true)).then_some(Weather {
			temperature: row.temperature,
			condition_id: row.condition_id,
			display: row.display,
			gust: row.gust,
			precipitation: row.precipitation,
		}),
		plays,
		home: row.home,
		away: row.away,
		kickoff: kickoff.map_err(|err| sqlx::Error::Decode(Box::new(err)))?.map(|at| at.to_utc()),
	};
	Ok(Some(Kept {
		reading: row.reading,
		standing: Some(standing),
	}))
}

/// Keep what `response` read as by [`READING`], `None` when it did not read;
/// one already kept stays (the table's trigger).
pub(crate) async fn keep(conn: &mut SqliteConnection, response: i64, standing: Option<&Standing>) -> Result<(), sqlx::Error> {
	let readable = standing.is_some();
	let status = standing.map(|standing| &standing.status);
	let state = status.and_then(|status| status.state).map(GameState::as_str);
	let completed = status.and_then(|status| status.completed);
	let period = status.and_then(|status| status.period);
	let clock = status.and_then(|status| status.clock.as_deref());
	let plays = standing.map(|standing| standing.plays);
	let home = standing.and_then(|standing| standing.home.as_deref());
	let away = standing.and_then(|standing| standing.away.as_deref());
	let kickoff = standing
		.and_then(|standing| standing.kickoff)
		.map(|kickoff| kickoff.to_rfc3339_opts(SecondsFormat::AutoSi, true));
	let snap = standing.map(|standing| standing.situation.is_some());
	let situation = standing.and_then(|standing| standing.situation.clone()).unwrap_or_default();
	let gave_weather = standing.map(|standing| standing.weather.is_some());
	let weather = standing.and_then(|standing| standing.weather.clone()).unwrap_or_default();
	sqlx::query!(
		"INSERT INTO game_feed_state
		   (response_id, reading, readable, state, completed, period, clock, plays, home, away, kickoff,
		    snap, possession, down, distance, yard_line, yards_to_endzone, home_timeouts, away_timeouts,
		    weather, temperature, condition_id, display, gust, precipitation)
		 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
		response,
		READING,
		readable,
		state,
		completed,
		period,
		clock,
		plays,
		home,
		away,
		kickoff,
		snap,
		situation.possession,
		situation.down,
		situation.distance,
		situation.yard_line,
		situation.yards_to_endzone,
		situation.home_timeouts,
		situation.away_timeouts,
		gave_weather,
		weather.temperature,
		weather.condition_id,
		weather.display,
		weather.gust,
		weather.precipitation
	)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

/// What one call of [`read_states`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadBack {
	/// Rows it kept.
	pub kept: usize,
	/// Where the next call starts, or `None` once every answer was looked at.
	pub after: Option<i64>,
}

/// Keep the rows [`READING`] has not made yet, for at most `most` of the
/// summaries kept after `after` whose bodies home holds.
///
/// Oldest first, over a bounded span of ids: a call that finds every row there
/// reads no body. The bodies are read and parsed before the write, so it holds
/// the write lock only for the rows, in a transaction of its own: `conn` must
/// not be in one.
///
/// # Errors
/// Any `sqlx` failure; nothing is written then.
pub async fn read_states(conn: &mut SqliteConnection, after: i64, most: usize) -> Result<ReadBack, sqlx::Error> {
	let upto = after.saturating_add(SPAN);
	let due = sqlx::query!(
		r#"SELECT response_id AS "response_id!", sha256 FROM game_feed_response r
		   WHERE response_id > ?1 AND response_id <= ?2 AND kind = 'summary' AND status = 200
		     AND NOT EXISTS (SELECT 1 FROM game_feed_state s WHERE s.response_id = r.response_id AND s.reading = ?3)
		     AND EXISTS (SELECT 1 FROM game_feed_body b WHERE b.sha256 = r.sha256)
		   ORDER BY response_id"#,
		after,
		upto,
		READING
	)
	.fetch_all(&mut *conn)
	.await?;
	let mut read_now = Vec::with_capacity(most.min(due.len()));
	for row in due.iter().take(most) {
		// Let go since the row above was read: there is nothing to read.
		if let Some(body) = sqlx::query_scalar!("SELECT body FROM game_feed_body WHERE sha256 = ?1", row.sha256)
			.fetch_optional(&mut *conn)
			.await?
		{
			read_now.push((row.response_id, Standing::read(&read(Fetched::Summary(""), 200, &body))));
		}
	}
	if !read_now.is_empty() {
		let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
		for (response, standing) in &read_now {
			keep(&mut tx, *response, standing.as_ref()).await?;
		}
		tx.commit().await?;
	}
	let newest = sqlx::query_scalar!(r#"SELECT MAX(response_id) AS "newest?: i64" FROM game_feed_response"#)
		.fetch_one(&mut *conn)
		.await?;
	let reached = if due.len() > most {
		due.iter().take(most).next_back().map_or(after, |row| row.response_id)
	} else {
		upto
	};
	Ok(ReadBack {
		kept: read_now.len(),
		after: newest.filter(|newest| reached < *newest).map(|_| reached),
	})
}

/// What every summary said, against what is kept of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proof {
	/// The summaries kept with a 200.
	pub summaries: usize,
	/// Of them, whose bodies home still holds: each was read.
	pub checked: usize,
	/// Of them all, with nothing kept of what they said: no row by [`READING`],
	/// or, once the body has gone, by no reading at all.
	pub missing: usize,
	/// Of those read, whose row says otherwise than the body.
	pub differ: usize,
	/// Of those read, that did not read as a summary.
	pub unreadable: usize,
	/// The bodies of those read that hold what the reading did not take
	/// ([`nfl_feed::unread`]), or that alone show a play withdrawn, or listed
	/// again: that is kept nowhere else, so they stay.
	pub in_part: Vec<String>,
	/// What was not taken, how many answers held it, and the first that did.
	pub unread: BTreeMap<String, (usize, i64)>,
	/// The plays in those read that the play log does not tell as they do: the
	/// version it had by then is another, or was seen at another time.
	pub plays_differ: usize,
}

impl Proof {
	/// Whether all a reader takes of every summary is kept without its body.
	#[must_use]
	pub const fn holds(&self) -> bool {
		self.missing == 0 && self.differ == 0 && self.plays_differ == 0
	}
}

/// Read every summary home holds against what is kept of it: its row, and
/// each of its plays in the log, the version it had by then.
///
/// It reads and parses the body of each, one at a time, so on home it takes
/// minutes. It holds no snapshot: no table it reads has a row that changes,
/// and what is fetched after it starts is left out. It asks nothing of one
/// body that needs one let go, so it can hold, and keep the same ones, after
/// some have gone.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn prove(conn: &mut SqliteConnection) -> Result<Proof, sqlx::Error> {
	let newest = sqlx::query_scalar!(r#"SELECT MAX(response_id) AS "newest?: i64" FROM game_feed_response"#)
		.fetch_one(&mut *conn)
		.await?;
	let mut proof = Proof::default();
	let Some(newest) = newest else { return Ok(proof) };
	// Each play's versions, oldest first.
	let mut plays: HashMap<(String, String), Vec<Entry>> = HashMap::new();
	for entry in log(conn).await? {
		plays.entry((entry.game_id.clone(), entry.play.id.clone())).or_default().push(entry);
	}
	// Of each game, each play and the answer that first told it, by the log,
	// which outlives the answers; and the plays the last answer read left out.
	let mut told: HashMap<String, Vec<(i64, String)>> = HashMap::new();
	for ((game, play), versions) in &plays {
		if let Some(first) = versions.first() {
			told.entry(game.clone()).or_default().push((first.response_id, play.clone()));
		}
	}
	let mut left_out: HashMap<String, BTreeSet<String>> = HashMap::new();
	let mut after = 0;
	while after < newest {
		let upto = after.saturating_add(SPAN).min(newest);
		let rows = sqlx::query!(
			r#"SELECT response_id AS "response_id!", game_id AS "game_id!", fetched_at, sha256 FROM game_feed_response
			   WHERE response_id > ?1 AND response_id <= ?2 AND kind = 'summary' AND status = 200 ORDER BY response_id"#,
			after,
			upto
		)
		.fetch_all(&mut *conn)
		.await?;
		for row in rows {
			proof.summaries += 1;
			let kept = kept(conn, row.response_id).await?;
			let body = sqlx::query_scalar!("SELECT body FROM game_feed_body WHERE sha256 = ?1", row.sha256)
				.fetch_optional(&mut *conn)
				.await?;
			let Some(body) = body else {
				proof.missing += usize::from(kept.is_none());
				continue;
			};
			proof.checked += 1;
			let kept = kept.filter(|kept| kept.reading == READING);
			proof.missing += usize::from(kept.is_none());
			let said = read(Fetched::Summary(&row.game_id), 200, &body);
			proof.differ += usize::from(kept.is_some_and(|kept| kept.standing != Standing::read(&said)));
			let Read::Summary(summary) = said else {
				proof.unreadable += 1;
				continue;
			};
			// It read, so it is an object, and this reads it too.
			let mut unread = nfl_feed::unread::in_summary(&body, &row.game_id).map_err(|err| sqlx::Error::Decode(Box::new(err)))?;
			let listed: BTreeSet<&String> = summary.plays.iter().map(|play| &play.id).collect();
			let by_then = told.get(&row.game_id).into_iter().flatten().filter(|(first, _)| *first <= row.response_id);
			let out: BTreeSet<String> = by_then.map(|(_, play)| play).filter(|play| !listed.contains(play)).cloned().collect();
			let before = left_out.entry(row.game_id.clone()).or_default();
			if !out.is_subset(before) {
				unread.insert(String::from("plays: one told before is gone"));
			}
			if !before.is_subset(&out) {
				unread.insert(String::from("plays: one that was gone is listed again"));
			}
			*before = out;
			if !unread.is_empty() {
				proof.in_part.push(row.sha256);
			}
			for reason in unread {
				proof.unread.entry(reason).or_insert((0, row.response_id)).0 += 1;
			}
			for play in summary.plays {
				let versions = plays.get(&(row.game_id.clone(), play.id.clone()));
				let by_then = versions.and_then(|versions| versions.iter().rfind(|version| version.response_id <= row.response_id));
				let told = match by_then {
					// This answer logged it, so it was seen at its time.
					Some(version) if version.response_id == row.response_id => version.play == play && version.seen_at == row.fetched_at,
					Some(version) => version.play == play,
					None => false,
				};
				proof.plays_differ += usize::from(!told);
			}
		}
		after = upto;
	}
	Ok(proof)
}
