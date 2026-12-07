//! A day said aloud, read into Clock rows (paulgsc/some-ui#3712, CLK9).
//!
//! The owner says what their day was ("Slept till half six. Work ran eight
//! to four thirty") in a voice note of the day (`voice_repo::Of::Day`), and
//! [`read`] turns the words home heard into rows the phone offers back as
//! "Here's what I heard". Nothing here stores anything or writes a Clock
//! record: the owner's tick on the phone is the only write, as an ordinary
//! record through `PUT /clock/records/:id`.
//!
//! - **Rules, not a model.** Number and clock words ("half six", "eight",
//!   "four thirty", "noon") and kind words ("slept", "work", "drove"), with
//!   fixed rules for morning and evening. No model reads the words.
//! - **What the rules don't read is left unread,** never guessed: each
//!   clause that makes no row is returned in [`Read::unread`], as said, so
//!   the phone can say "I didn't catch: …".
//! - **Pure.** The same words read the same rows every time, so the rows are
//!   derived on each read and never kept.
//! - **Wall times, not instants.** A [`Clock`] is minutes after midnight on
//!   the note's day, negative for the evening before; the phone places it in
//!   its own zone. Home knows no zone, so "now" is the phone's to give.

use serde::Serialize;

/// Minutes after midnight on the note's day; negative for the evening
/// before (a night's sleep from 23:00 is `-60`).
pub type Clock = i64;

const HOUR: Clock = 60;
const HALF_DAY: Clock = 12 * HOUR;
const DAY: Clock = 24 * HOUR;

/// What the owner was doing, as Clock's own buckets name it (the phone's
/// `lib/clock/types.ts` `Kind`, less `appointment`, which an event carries,
/// and `unknown`, which no one says).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SpanKind {
	Sleep,
	Work,
	Drive,
	Practice,
	Leisure,
	Rest,
	Other,
}

/// One thing the owner said about their day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "row", rename_all = "kebab-case")]
pub enum DayRow {
	/// "slept till half six", "napped from two to three".
	Span {
		kind: SpanKind,
		#[serde(skip_serializing_if = "Option::is_none")]
		from: Option<Clock>,
		#[serde(skip_serializing_if = "Option::is_none")]
		until: Option<Clock>,
	},
	/// "work ran eight to four thirty": the day's shift, corrected.
	Shift { from: Clock, until: Clock },
	/// "did twenty minutes of TOPIK".
	Practice { activity: String, minutes: u32 },
	/// "I'm driving now", "heading to bed".
	CheckIn { kind: SpanKind, from: Clock },
}

/// A row and the words it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Heard {
	/// Its place in what was said, from `1`: stable for the same words.
	pub id: String,
	/// The span of the transcript it was read from, as heard.
	pub words: String,
	#[serde(flatten)]
	pub row: DayRow,
}

/// What [`read`] made of a day said aloud.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Read {
	pub rows: Vec<Heard>,
	/// Each clause that made no row, as heard.
	pub unread: Vec<String>,
}

/// Reads `text`, what home heard in a voice note of the day, into rows.
///
/// `now` is the wall time the note was said, when the phone gave it: a
/// check-in ("I'm driving now") starts then, and without it is left unread.
#[must_use]
pub fn read(text: &str, now: Option<Clock>) -> Read {
	let mut out = Read::default();
	for clause in clauses(text) {
		match row(&words(clause), now) {
			Some(row) => {
				let id = (out.rows.len() + 1).to_string();
				out.rows.push(Heard {
					id,
					words: clause.to_owned(),
					row,
				});
			}
			None => out.unread.push(clause.to_owned()),
		}
	}
	out
}

/// The clauses of `text`: split at sentence marks and commas (not a `.`
/// inside a time like `4.30`) and before a standalone "then" (with an "and"
/// just before it); trimmed, empty ones gone.
fn clauses(text: &str) -> Vec<&str> {
	let bytes = text.as_bytes();
	let digit = |at: Option<usize>| at.and_then(|at| bytes.get(at)).is_some_and(u8::is_ascii_digit);
	let mut pieces = Vec::new();
	let mut start = 0;
	for (i, c) in text.char_indices() {
		let in_time = c == '.' && digit(i.checked_sub(1)) && digit(Some(i + 1));
		if matches!(c, '.' | '!' | '?' | ';' | ',' | '\n') && !in_time {
			pieces.push(&text[start..i]);
			start = i + c.len_utf8();
		}
	}
	pieces.push(&text[start..]);
	let mut out = Vec::new();
	for piece in pieces {
		let spans = word_spans(piece);
		let mut from = 0;
		for (n, &(at, end)) in spans.iter().enumerate() {
			if piece[at..end].eq_ignore_ascii_case("then") {
				let cut = match n.checked_sub(1).map(|m| spans[m]) {
					Some((and_at, and_end)) if piece[and_at..and_end].eq_ignore_ascii_case("and") => and_at,
					_ => at,
				};
				out.push(&piece[from..cut]);
				from = end;
			}
		}
		out.push(&piece[from..]);
	}
	out.into_iter().map(str::trim).filter(|clause| !clause.is_empty()).collect()
}

/// The byte spans of `text`'s words: runs of letters, digits, `'`, `:` and
/// a `.` between digits.
fn word_spans(text: &str) -> Vec<(usize, usize)> {
	let mut spans = Vec::new();
	let mut start = None;
	let chars: Vec<(usize, char)> = text.char_indices().collect();
	for (n, &(i, c)) in chars.iter().enumerate() {
		let between_digits =
			|c: char| matches!(c, '.' | ':') && n.checked_sub(1).is_some_and(|m| chars[m].1.is_ascii_digit()) && chars.get(n + 1).is_some_and(|next| next.1.is_ascii_digit());
		let inside = c.is_alphanumeric() || c == '\'' || c == '\u{2019}' || between_digits(c);
		match (inside, start) {
			(true, None) => start = Some(i),
			(false, Some(at)) => {
				spans.push((at, i));
				start = None;
			}
			_ => {}
		}
	}
	if let Some(at) = start {
		spans.push((at, text.len()));
	}
	spans
}

/// `clause`'s words, lowercased, apostrophes dropped ("I'm" is `im`),
/// each beside the word as heard. A time run into its meridiem ("11pm",
/// "6:30am") is two words.
fn words(clause: &str) -> Vec<(String, &str)> {
	let mut out = Vec::new();
	for (at, end) in word_spans(clause) {
		let heard = &clause[at..end];
		let word = heard.to_lowercase().replace(['\'', '\u{2019}'], "");
		match word.strip_suffix("am").or_else(|| word.strip_suffix("pm")) {
			Some(time) if !time.is_empty() && time.bytes().all(|b| b.is_ascii_digit() || b == b':' || b == b'.') => {
				let meridiem = word[time.len()..].to_owned();
				out.push((time.to_owned(), heard));
				out.push((meridiem, heard));
			}
			_ => out.push((word, heard)),
		}
	}
	out
}

/// The kind a word names, if it names one.
fn kind_of(word: &str) -> Option<SpanKind> {
	Some(match word {
		"sleep" | "slept" | "sleeping" | "asleep" | "bed" | "woke" | "wake" => SpanKind::Sleep,
		"work" | "worked" | "working" | "shift" | "job" | "office" => SpanKind::Work,
		"drive" | "drove" | "driving" | "driven" | "commute" | "commuted" | "commuting" => SpanKind::Drive,
		"practice" | "practiced" | "practised" | "practicing" | "practising" | "studied" | "study" | "studying" => SpanKind::Practice,
		"watched" | "watching" | "tv" | "gaming" | "gamed" | "played" | "playing" | "leisure" => SpanKind::Leisure,
		"rest" | "rested" | "resting" | "nap" | "napped" | "napping" | "relaxed" | "relaxing" => SpanKind::Rest,
		_ => return None,
	})
}

/// A number said as a word (one to fifty-nine, "oh" as nought) or digits.
fn number(word: &str) -> Option<i64> {
	Some(match word {
		"oh" | "zero" => 0,
		"one" | "a" | "an" => 1,
		"two" => 2,
		"three" => 3,
		"four" => 4,
		"five" => 5,
		"six" => 6,
		"seven" => 7,
		"eight" => 8,
		"nine" => 9,
		"ten" => 10,
		"eleven" => 11,
		"twelve" => 12,
		"thirteen" => 13,
		"fourteen" => 14,
		"fifteen" => 15,
		"sixteen" => 16,
		"seventeen" => 17,
		"eighteen" => 18,
		"nineteen" => 19,
		"twenty" => 20,
		"thirty" => 30,
		"forty" => 40,
		"fifty" => 50,
		_ => match word.parse::<i64>() {
			Ok(n) if (0..1000).contains(&n) => n,
			_ => return None,
		},
	})
}

/// A number of one or two words at `at` ("forty five" is 45), and how many
/// words it took.
fn number_at(words: &[&str], at: usize) -> Option<(i64, usize)> {
	let first = number(words.get(at)?)?;
	if matches!(first, 20 | 30 | 40 | 50) {
		if let Some(unit) = words.get(at + 1).and_then(|word| number(word)).filter(|unit| (1..10).contains(unit)) {
			if !matches!(words[at + 1], "a" | "an") {
				return Some((first + unit, 2));
			}
		}
	}
	Some((first, 1))
}

/// Whether a time said was placed in the day ("pm", "in the morning",
/// "noon", a 24-hour hour) or left bare ("six").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
	Placed,
	Bare,
}

/// A time of day at `at`: minutes after midnight, whether it was placed,
/// and how many words it took. "half six" is 6:30, as said in Britain.
fn time_at(words: &[&str], at: usize) -> Option<(Clock, Said, usize)> {
	let word = *words.get(at)?;
	let (minutes, mut said, mut took) = match word {
		"noon" | "midday" => return Some((HALF_DAY, Said::Placed, 1)),
		"midnight" => return Some((0, Said::Placed, 1)),
		"half" | "quarter" => {
			let past = words.get(at + 1).is_some_and(|next| matches!(*next, "past" | "after"));
			let to = word == "quarter" && words.get(at + 1).is_some_and(|next| *next == "to");
			let skip = usize::from(past || to);
			let hour = hour_word(words.get(at + 1 + skip)?)?;
			let minutes = match (word, to) {
				("half", _) => hour * HOUR + 30,
				(_, true) => hour * HOUR - 15,
				_ => hour * HOUR + 15,
			};
			(minutes, Said::Bare, 2 + skip)
		}
		_ if word.contains([':', '.']) => {
			let (hour, minute) = word.split_once([':', '.'])?;
			let (hour, minute) = (number(hour)?, number(minute)?);
			if hour > 23 || minute > 59 {
				return None;
			}
			(hour * HOUR + minute, if hour > 12 || hour == 0 { Said::Placed } else { Said::Bare }, 1)
		}
		_ => {
			let hour = number(word)?;
			if matches!(word, "a" | "an" | "oh") || hour > 23 {
				return None;
			}
			let mut minutes = hour * HOUR;
			let mut took = 1;
			if let Some(next) = words.get(at + 1) {
				if *next == "oh" {
					if let Some(minute) = words.get(at + 2).and_then(|word| number(word)).filter(|minute| (1..10).contains(minute)) {
						minutes += minute;
						took = 3;
					}
				} else if !matches!(*next, "a" | "an") {
					if let Some((minute, used)) = number_at(words, at + 1).filter(|(minute, _)| (10..60).contains(minute)) {
						minutes += minute;
						took += used;
					}
				}
			}
			(minutes, if hour > 12 || hour == 0 { Said::Placed } else { Said::Bare }, took)
		}
	};
	let mut minutes = minutes;
	match words.get(at + took).copied() {
		Some("oclock") => took += 1,
		Some("am") => {
			said = Said::Placed;
			took += 1;
			if minutes >= HALF_DAY {
				minutes -= HALF_DAY;
			}
		}
		Some("pm") => {
			said = Said::Placed;
			took += 1;
			if minutes < HALF_DAY {
				minutes += HALF_DAY;
			}
		}
		_ => {}
	}
	let rest = &words[(at + took).min(words.len())..];
	if rest.starts_with(&["in", "the", "morning"]) {
		said = Said::Placed;
		took += 3;
		if minutes >= HALF_DAY {
			minutes -= HALF_DAY;
		}
	} else if rest.starts_with(&["in", "the", "afternoon"]) || rest.starts_with(&["in", "the", "evening"]) || rest.starts_with(&["at", "night"]) {
		said = Said::Placed;
		took += if rest[0] == "at" { 2 } else { 3 };
		if minutes < HALF_DAY {
			minutes += HALF_DAY;
		}
	}
	Some((minutes, said, took))
}

/// An hour said as a word or digits, 1 to 12.
fn hour_word(word: &str) -> Option<Clock> {
	number(word).filter(|hour| (1..=12).contains(hour) && !matches!(word, "a" | "an"))
}

/// Minutes of practice at `at`: "twenty minutes", "an hour", "half an
/// hour", "two hours", and how many words it took.
fn duration_at(words: &[&str], at: usize) -> Option<(u32, usize)> {
	if words.get(at..at + 3) == Some(&["half", "an", "hour"][..]) {
		return Some((30, 3));
	}
	let (n, used) = number_at(words, at)?;
	let per = match *words.get(at + used)? {
		"minute" | "minutes" | "min" | "mins" => 1,
		"hour" | "hours" | "hr" | "hrs" => 60,
		_ => return None,
	};
	match u32::try_from(n * per) {
		Ok(minutes) if minutes > 0 => Some((minutes, used + 1)),
		_ => None,
	}
}

/// The one row `words` make, if the rules read one.
fn row(words: &[(String, &str)], now: Option<Clock>) -> Option<DayRow> {
	let lower: Vec<&str> = words.iter().map(|(word, _)| word.as_str()).collect();
	// Practice: "did twenty minutes of TOPIK", "an hour on rust".
	for at in 0..lower.len() {
		if let Some((minutes, used)) = duration_at(&lower, at) {
			let after = at + used;
			if matches!(lower.get(after), Some(&("of" | "on"))) && after + 1 < words.len() {
				let activity = words[after + 1..].iter().map(|(_, heard)| *heard).collect::<Vec<_>>().join(" ");
				return Some(DayRow::Practice { activity, minutes });
			}
			return None;
		}
	}
	let mut kinds = lower.iter().filter_map(|word| kind_of(word));
	let kind = kinds.next()?;
	if kinds.any(|other| other != kind) {
		return None;
	}
	let mut from = None;
	let mut until = None;
	let mut at = 0;
	while at < lower.len() {
		let Some((minutes, said, took)) = time_at(&lower, at) else {
			at += 1;
			continue;
		};
		let before = at.checked_sub(1).map(|n| lower[n]);
		let next = lower.get(at + took).copied();
		let woke = lower.iter().any(|word| matches!(*word, "woke" | "wake" | "up"));
		let end = match before {
			Some("till" | "until" | "til" | "to" | "through" | "thru") => true,
			Some("from" | "since" | "started" | "start" | "began" | "begun") => false,
			_ if from.is_none() && until.is_none() && matches!(next, Some("to" | "till" | "until" | "til" | "through" | "thru")) => false,
			_ if kind == SpanKind::Sleep && woke => true,
			_ => from.is_some(),
		};
		let slot = if end { &mut until } else { &mut from };
		if slot.is_some() {
			return None;
		}
		*slot = Some((minutes, said));
		at += took;
	}
	if from.is_none() && until.is_none() {
		let now_said = lower.contains(&"now") || lower.windows(2).any(|pair| matches!(pair, ["heading" | "going" | "off", "to"]));
		return (now_said && kind != SpanKind::Practice).then_some(now).flatten().map(|from| DayRow::CheckIn { kind, from });
	}
	let (from, until) = placed(kind, from, until)?;
	match (kind, from, until) {
		(SpanKind::Work, Some(from), Some(until)) => Some(DayRow::Shift { from, until }),
		_ => Some(DayRow::Span { kind, from, until }),
	}
}

/// Bare times placed in the day. Sleep starts in the evening before (from
/// seven) or after midnight (to six), and ends in the morning; anything else
/// said bare from one to six is the afternoon. An end at or before its start
/// is twelve hours later. A span that still ends before it starts is unread.
fn placed(kind: SpanKind, from: Option<(Clock, Said)>, until: Option<(Clock, Said)>) -> Option<(Option<Clock>, Option<Clock>)> {
	let sleep = kind == SpanKind::Sleep;
	let from = from.map(|(minutes, said)| match said {
		Said::Placed if sleep && minutes >= HALF_DAY => minutes - DAY,
		// "from eleven" is 23:00 the evening before; "from twelve" midnight.
		Said::Bare if sleep && minutes >= 7 * HOUR => minutes - HALF_DAY,
		Said::Bare if !sleep && (HOUR..7 * HOUR).contains(&minutes) => minutes + HALF_DAY,
		Said::Placed | Said::Bare => minutes,
	});
	let until = until.map(|(minutes, said)| match (said, from) {
		(Said::Bare, Some(from)) if minutes <= from && !sleep => minutes + HALF_DAY,
		(Said::Bare, None) if !sleep && (HOUR..7 * HOUR).contains(&minutes) => minutes + HALF_DAY,
		_ => minutes,
	});
	match (from, until) {
		(Some(from), Some(until)) if until <= from || until - from >= DAY => None,
		(_, Some(until)) if until > DAY => None,
		pair => Some(pair),
	}
}

#[cfg(test)]
mod tests;
