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
//! - **One placement test** (C1886): every reading of each time, the pairs
//!   that make a span of at most 16 hours, and the span only if exactly one
//!   pair is left. Two conventions shape the readings, each one a call the
//!   owner may move: a sleep that crosses midnight is a night, so its bare
//!   end five to eleven is the morning (C1887); work stays within the day,
//!   while a leisure, a rest or a drive may cross midnight, a reading the
//!   others do not get (C1888).
//! - **Wall times, not instants.** A [`Clock`] is minutes after midnight on
//!   the note's day, negative for the evening before; the phone places it in
//!   its own zone. Home knows no zone, so "now" is the phone's to give.
//!
//! # Known limits
//!
//! Precision over recall: an unread clause costs the owner a moment, as
//! the phone says "I didn't catch: …" with it; a wrong row costs their
//! trust in every row.
//!
//! - **Reads:** a sleep, work, drive, practice, leisure or rest span whose
//!   times have one placement ("slept till half six", "work ran eight to
//!   four thirty", "slept from eleven till half six", "drove home at 6pm",
//!   "worked from 4pm till midnight"); a practice said with "did" or a
//!   practice word and its minutes ("did twenty minutes of TOPIK"); a
//!   check-in going on now, when the phone gives `now`.
//! - **Unread:** any clause with a word outside its shape's short list
//!   (names, most places, "yesterday", "finished", "with Sam"; "home" only
//!   for a drive); a bare time said
//!   alone outside sleep ("drove home at six"); any span two readings fit
//!   ("napped from two to three", "watched TV from 10 till 1"); two kinds
//!   or two spans in one clause; a negation; a duration under any kind but
//!   practice; a practice over [`MAX_PRACTICE_MINUTES`].
//! - **Where the next rule comes from:** seven fresh reviews found the
//!   cases above by imagining sentences. Any further rule comes only from
//!   the owner's real day notes, which home keeps as voice notes and their
//!   hearing: a real note that read wrong, or went unread when it plainly
//!   said one thing, is the evidence a new rule needs.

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
	let text = meridiems(text);
	let mut out = Read::default();
	for clause in clauses(&text) {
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

/// `text` with "a.m." and "p.m." (dots optional, any case) written `am`
/// and `pm`, so their dots end no clause.
fn meridiems(text: &str) -> String {
	let chars: Vec<char> = text.chars().collect();
	let mut out = String::with_capacity(text.len());
	let mut at = 0;
	while at < chars.len() {
		let c = chars[at];
		let starts_word = at == 0 || !chars[at - 1].is_alphanumeric();
		let dotted = matches!(c.to_ascii_lowercase(), 'a' | 'p') && chars.get(at + 1) == Some(&'.') && chars.get(at + 2).is_some_and(|m| m.eq_ignore_ascii_case(&'m'));
		if starts_word && dotted {
			let ends = chars.get(at + 3) == Some(&'.');
			let after = at + 3 + usize::from(ends);
			if chars.get(after).is_none_or(|next| !next.is_alphanumeric()) {
				out.push(c.to_ascii_lowercase());
				out.push('m');
				// "p.m." ending a sentence ends it still: the next sentence
				// starts with a capital, or nothing follows.
				let next = chars[after..].iter().find(|next| !next.is_whitespace());
				if ends && next.is_none_or(|next| next.is_uppercase()) {
					out.push('.');
				}
				at = after;
				continue;
			}
		}
		out.push(c);
		at += 1;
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
		// "forty-five" and "7-Eleven" are one word each.
		let hyphenated = c == '-' && n.checked_sub(1).is_some_and(|m| chars[m].1.is_alphanumeric()) && chars.get(n + 1).is_some_and(|next| next.1.is_alphanumeric());
		let inside = c.is_alphanumeric() || c == '\'' || c == '\u{2019}' || between_digits(c) || hyphenated;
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
		_ if word.contains('-') => {
			let (tens, unit) = word.split_once('-')?;
			match (number(tens)?, number(unit)?) {
				(tens @ (20 | 30 | 40 | 50), unit @ 1..=9) if !word.ends_with("-a") && !word.ends_with("-an") && !word.ends_with("-oh") => tens + unit,
				_ => return None,
			}
		}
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
		if let Some(unit) = words
			.get(at + 1)
			.filter(|word| !is_article(word))
			.and_then(|word| number(word))
			.filter(|unit| (1..10).contains(unit))
		{
			return Some((first + unit, 2));
		}
	}
	Some((first, 1))
}

/// "a", "an" and "oh": words [`number`] reads that are seldom numbers.
fn is_article(word: &str) -> bool {
	matches!(word, "a" | "an" | "oh")
}

/// Whether a time said was placed in the day ("pm", "in the morning",
/// "noon", a 24-hour hour) or left bare, with the hour said ("six", "half
/// six" and "quarter to seven" say 6, 6 and 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
	Placed,
	Bare(Clock),
}

/// A time of day at `at`: minutes after midnight, whether it was placed,
/// and how many words it took. "half six" is 6:30, as said in Britain.
fn time_at(words: &[&str], at: usize) -> Option<(Clock, Said, usize)> {
	let word = *words.get(at)?;
	let (mut minutes, mut said, mut took) = match word {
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
			(minutes, Said::Bare(hour), 2 + skip)
		}
		_ if word.contains([':', '.']) => {
			let (hour_text, minute) = word.split_once([':', '.'])?;
			if minute.len() != 2 {
				return None;
			}
			let (hour, minute) = (number(hour_text)?, number(minute)?);
			if hour > 23 || minute > 59 {
				return None;
			}
			// "07:00" is a 24-hour time: placed.
			(hour * HOUR + minute, if hour_text.starts_with('0') { Said::Placed } else { bare_or_placed(hour) }, 1)
		}
		_ => {
			let hour = number(word)?;
			if is_article(word) || hour > 23 {
				return None;
			}
			let mut minutes = hour * HOUR;
			let mut took = 1;
			if words.get(at + 1) == Some(&"oh") {
				if let Some(minute) = words.get(at + 2).and_then(|word| number(word)).filter(|minute| (1..10).contains(minute)) {
					minutes += minute;
					took = 3;
				}
			} else if let Some((minute, used)) = number_at(words, at + 1).filter(|(minute, _)| (10..60).contains(minute)) {
				if !words.get(at + 1).is_some_and(|next| is_article(next)) {
					minutes += minute;
					took += used;
				}
			}
			(minutes, bare_or_placed(hour), took)
		}
	};
	// A meridiem places the hour said, then the minutes before or after it
	// follow: "quarter to twelve pm" is 11:45, not 23:45.
	let hour = match said {
		Said::Bare(hour) => hour,
		Said::Placed => minutes.div_euclid(HOUR),
	};
	let next = words.get(at + took).copied();
	let said_meridiem = match next {
		Some("am") => Some((false, 1)),
		Some("pm") => Some((true, 1)),
		_ => None,
	};
	if next == Some("oclock") {
		took += 1;
	}
	let rest = &words[(at + took + said_meridiem.map_or(0, |(_, taken)| taken)).min(words.len())..];
	// A phrase names the part of the day the time falls in, not a meridiem
	// on the hour said: "quarter to twelve in the evening" is 23:45, "quarter
	// to five at night" 04:45.
	let phrase: Option<(&[(Clock, Clock)], usize)> = if rest.starts_with(&["in", "the", "morning"]) {
		Some((MORNING, 3))
	} else if rest.starts_with(&["this", "morning"]) {
		Some((MORNING, 2))
	} else if rest.starts_with(&["in", "the", "afternoon"]) {
		Some((AFTERNOON, 3))
	} else if rest.starts_with(&["this", "afternoon"]) {
		Some((AFTERNOON, 2))
	} else if rest.starts_with(&["in", "the", "evening"]) {
		Some((EVENING, 3))
	} else if rest.starts_with(&["this", "evening"]) {
		Some((EVENING, 2))
	} else if rest.starts_with(&["at", "night"]) {
		Some((NIGHT, 2))
	} else {
		None
	};
	if said_meridiem.is_some() || phrase.is_some() {
		// "am" or "pm" places the hour said, and the minutes to or past it
		// follow ("quarter to twelve pm" is 11:45); without one, a bare time
		// has both halves of the day. A phrase keeps the readings in its
		// part of the day, and the time is read only if one is left.
		let mut readings = match (said_meridiem, said) {
			(Some((pm, _)), _) => vec![meridiem(hour, minutes - hour * HOUR, pm)?],
			(None, Said::Placed) => vec![minutes],
			(None, Said::Bare(_)) => vec![minutes % HALF_DAY, minutes % HALF_DAY + HALF_DAY],
		};
		if let Some((parts, _)) = phrase {
			readings.retain(|at| parts.iter().any(|(from, until)| from <= at && at < until));
		}
		minutes = one(readings.into_iter())?;
		said = Said::Placed;
		took += said_meridiem.map_or(0, |(_, taken)| taken) + phrase.map_or(0, |(_, taken)| taken);
	}
	Some((minutes, said, took))
}

/// The parts of the day a phrase names, as minutes after midnight: the
/// morning from 01:00 to noon, the afternoon from noon to 18:00, the
/// evening from 17:00 to midnight, the night from 17:00 to 05:00.
/// Each part is a list of `(from, until)`, `until` exclusive.
const MORNING: &[(Clock, Clock)] = &[(HOUR, HALF_DAY)];
const AFTERNOON: &[(Clock, Clock)] = &[(HALF_DAY, 18 * HOUR)];
const EVENING: &[(Clock, Clock)] = &[(17 * HOUR, DAY)];
const NIGHT: &[(Clock, Clock)] = &[(17 * HOUR, DAY), (0, 5 * HOUR)];

/// The minute of the day `hour` (one to twelve) names in the morning or,
/// `pm`, the afternoon, `offset` minutes after it (before it when
/// negative): twelve am is midnight, twelve pm noon. None for a 24-hour hour,
/// a time before midnight, or minutes to twelve, which speakers read either
/// way.
fn meridiem(hour: Clock, offset: Clock, pm: bool) -> Option<Clock> {
	// "quarter to twelve pm" is 11:45 to some and 23:45 to others: two
	// readings, so no time (C1886).
	if hour == 12 && offset < 0 {
		return None;
	}
	let on = match (hour, pm) {
		(1..=11, false) => hour,
		(12, false) => 0,
		(1..=11, true) => hour + 12,
		(12, true) => 12,
		_ => return None,
	};
	let minutes = on * HOUR + offset;
	(minutes >= 0).then_some(minutes)
}

/// "ten to six" right after "at": minutes to the hour (5, 10, 20 or 25),
/// a time, never a range. "quarter to" is [`time_at`]'s own.
fn minutes_to(words: &[&str], at: usize) -> Option<(Clock, Said, usize)> {
	let marker = (0..at).rev().map(|n| words[n]).find(|word| !matches!(*word, "about" | "around"));
	let minutes = number(words.get(at)?).filter(|minutes| matches!(minutes, 5 | 10 | 20 | 25))?;
	if marker != Some("at") || words.get(at + 1) != Some(&"to") {
		return None;
	}
	let hour = hour_word(words.get(at + 2)?)?;
	Some((hour * HOUR - minutes, Said::Bare(hour), 3))
}

/// A 24-hour hour (0, or 13 to 23) is placed; 1 to 12 is bare.
const fn bare_or_placed(hour: i64) -> Said {
	if hour == 0 || hour > 12 {
		Said::Placed
	} else {
		Said::Bare(hour)
	}
}

/// An hour said as a word or digits, 1 to 12.
fn hour_word(word: &str) -> Option<Clock> {
	number(word).filter(|hour| (1..=12).contains(hour) && !is_article(word))
}

/// The most minutes a practice may be read as (policy: no one practises
/// longer in a day; "twenty five hours" is a mishearing, left unread).
pub const MAX_PRACTICE_MINUTES: u32 = 16 * 60;

/// Minutes at `at`: "twenty minutes", "an hour", "half an hour", "two
/// hours", and how many words it took.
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
		Ok(minutes) if minutes > 0 && minutes <= MAX_PRACTICE_MINUTES => Some((minutes, used + 1)),
		_ => None,
	}
}

/// A word that counts something: a number other than an article, any
/// digits, or a unit of time. Each must be read into a row, or its clause is
/// left unread.
fn counts(word: &str) -> bool {
	(number(word).is_some() && !is_article(word))
		|| word.bytes().any(|byte| byte.is_ascii_digit())
		|| matches!(word, "minute" | "minutes" | "min" | "mins" | "hour" | "hours" | "hr" | "hrs" | "half" | "quarter")
}

/// Words a clause may hold beside its kind word and its times and still be
/// read: who, when-words, range words and a few verbs that add nothing.
/// Every other word leaves the clause unread (the shape the second review
/// of the parser asked for: a whitelist, not a guess at what a word means).
///
/// A marker ("from", "till", "at") is no filler: it is read only as the
/// word that places the time beside it.
const FILLER: [&str; 15] = ["i", "im", "ive", "id", "my", "the", "was", "were", "then", "and", "so", "just", "today", "about", "around"];

/// Words that may stand between a marker and its time ("till about
/// seven", "at a quarter past six").
const APPROXIMATE: [&str; 3] = ["about", "around", "a"];

/// Words a check-in may hold beside its kind word.
const CHECK_IN: [&str; 13] = ["i", "im", "am", "just", "now", "heading", "going", "off", "to", "then", "and", "so", "right"];

/// Words a practice may hold before its duration.
const PRACTICE_LEAD: [&str; 8] = ["i", "did", "just", "then", "and", "so", "today", "also"];

/// Whether `word`, at `at` in `lower`, is one a span of `kind` may hold:
/// a [`FILLER`]; "up" after "woke", "wake" or "got", and "got" before "up";
/// "ran" just after a work word ("work ran"); "went" and "to" in "went to
/// bed"; "a" before "quarter"; "home" only for a drive.
fn filler(lower: &[&str], at: usize, kind: SpanKind) -> bool {
	let word = lower[at];
	let before = at.checked_sub(1).map(|n| lower[n]);
	let after = lower.get(at + 1).copied();
	FILLER.contains(&word)
		|| (word == "up" && matches!(before, Some("woke" | "wake" | "got")))
		|| (word == "got" && after == Some("up"))
		|| (word == "ran" && before.and_then(kind_of) == Some(SpanKind::Work))
		|| (word == "went" && after == Some("to") && lower.get(at + 2) == Some(&"bed"))
		|| (word == "to" && after == Some("bed") && before == Some("went"))
		|| (word == "a" && after == Some("quarter"))
		|| (word == "home" && kind == SpanKind::Drive)
}

/// Words that say a practice was not just this day's ("TOPIK yesterday",
/// "twice", "every day").
const NOT_ONE_DAY: [&str; 26] = [
	"yesterday",
	"last",
	"night",
	"every",
	"twice",
	"times",
	"tomorrow",
	"week",
	"again",
	"morning",
	"evening",
	"daily",
	"day",
	"days",
	"each",
	"per",
	"most",
	"weekend",
	"monday",
	"tuesday",
	"wednesday",
	"thursday",
	"friday",
	"saturday",
	"sunday",
	"a",
];

/// Whether a kind word says a thing going on now: a present participle
/// ("driving") or a place someone heads to ("to bed", "to work").
fn ongoing(lower: &[&str], at: usize) -> bool {
	lower[at].ends_with("ing") || (at > 0 && lower[at - 1] == "to")
}

/// What may follow a time that is one: the end of the clause, a range word
/// or "and". Anything else ("2 parties", "this morning") is no time.
fn may_follow_time(word: Option<&str>) -> bool {
	matches!(word, None | Some("to" | "till" | "until" | "til" | "through" | "thru" | "and" | "then" | "today"))
}

/// The one row `words` make, if the rules read one: only when every word is
/// read into it or is one its shape allows (a practice's activity, after
/// "of" or "on", is the owner's words, held only to [`NOT_ONE_DAY`]).
fn row(words: &[(String, &str)], now: Option<Clock>) -> Option<DayRow> {
	let lower: Vec<&str> = words.iter().map(|(word, _)| word.as_str()).collect();
	let mut kinds = lower.iter().enumerate().filter_map(|(at, word)| kind_of(word).map(|kind| (at, kind)));
	let found = kinds.next();
	if kinds.any(|(_, other)| found.is_some_and(|(_, kind)| kind != other)) {
		return None;
	}
	let kind_word = |at: usize| found.is_some_and(|(_, kind)| kind_of(lower[at]) == Some(kind));
	if let Some((at, (minutes, took))) = (0..lower.len()).find_map(|at| duration_at(&lower, at).map(|found| (at, found))) {
		// Practice: "did twenty minutes of TOPIK". Before the duration only a
		// practice word or a lead word; after it "of" or "on" and the
		// activity, as said. A duration under any other kind is not read.
		if found.is_some_and(|(_, kind)| kind != SpanKind::Practice) {
			return None;
		}
		if !(0..at).all(|n| kind_word(n) || PRACTICE_LEAD.contains(&lower[n])) || !lower[..at].iter().any(|word| *word == "did" || kind_of(word).is_some()) {
			return None;
		}
		let after = at + took;
		if !matches!(lower.get(after), Some(&("of" | "on"))) || after + 1 >= words.len() {
			return None;
		}
		let activity = &lower[after + 1..];
		if activity.len() > 4 || activity.iter().any(|word| counts(word) || NOT_ONE_DAY.contains(word)) || matches!(activity.first(), Some(&("the" | "my" | "a" | "an" | "some")))
		{
			return None;
		}
		return Some(DayRow::Practice {
			activity: words[after + 1..].iter().map(|(_, heard)| *heard).collect::<Vec<_>>().join(" "),
			minutes,
		});
	}
	let (kind_at, kind) = found?;
	// Where waking was said: an "at" after it is the night's end; one before
	// it ("went to bed at 11 and woke up") is not.
	let woke = lower
		.iter()
		.position(|word| matches!(*word, "woke" | "wake"))
		.or_else(|| lower.windows(2).position(|pair| pair == ["got", "up"]));
	// "was driving at 6pm", "I was just working at 9am": a state, not when it
	// started. Any "was" or "were" with a kind's participle ("driving") or
	// "asleep" after it, whatever stands between; "morning" is no participle.
	if let Some(was) = lower.iter().position(|word| matches!(*word, "was" | "were")) {
		if lower[was + 1..].iter().any(|word| (word.ends_with("ing") && kind_of(word).is_some()) || *word == "asleep") {
			return None;
		}
	}
	let mut used = vec![false; lower.len()];
	let mut from = None;
	let mut until = None;
	let mut at = 0;
	while at < lower.len() {
		let Some((minutes, said, took)) = minutes_to(&lower, at)
			.or_else(|| time_at(&lower, at))
			.filter(|(_, _, took)| may_follow_time(lower.get(at + took).copied()))
		else {
			at += 1;
			continue;
		};
		// The marker, past any "about" or "a" between it and the time.
		let before = (0..at).rev().map(|n| lower[n]).find(|word| !APPROXIMATE.contains(word));
		let next = lower.get(at + took).copied();
		let end = match before {
			Some("till" | "until" | "til" | "to" | "through" | "thru") => true,
			Some("at") if kind == SpanKind::Sleep && woke.is_some_and(|woke| woke < at) => true,
			Some("from" | "since" | "started" | "start" | "began" | "begun" | "at") => false,
			_ if from.is_none() && until.is_none() && matches!(next, Some("to" | "till" | "until" | "til" | "through" | "thru")) => false,
			_ => {
				at += 1;
				continue;
			}
		};
		// A start said after its end ("slept till 7 and went to bed at 11")
		// is another span.
		if !end && until.is_some() {
			return None;
		}
		let slot = if end { &mut until } else { &mut from };
		if slot.is_some() {
			return None;
		}
		*slot = Some((minutes, said));
		used[at..at + took].fill(true);
		// The marker is read too.
		if let Some(marker) = (0..at).rev().find(|n| !APPROXIMATE.contains(&lower[*n])) {
			if matches!(
				lower[marker],
				"till" | "until" | "til" | "to" | "through" | "thru" | "from" | "since" | "started" | "start" | "began" | "begun" | "at"
			) {
				used[marker] = true;
			}
		}
		at += took;
	}
	if from.is_none() && until.is_none() {
		// A check-in: "I'm driving now", "heading to bed".
		let now_said = lower.contains(&"now") || lower.windows(2).any(|pair| matches!(pair, ["heading" | "going" | "off", "to"]));
		let allowed = (0..lower.len()).all(|n| n == kind_at || CHECK_IN.contains(&lower[n]));
		if !now_said || !allowed || kind == SpanKind::Practice || !ongoing(&lower, kind_at) {
			return None;
		}
		return Some(DayRow::CheckIn { kind, from: now? });
	}
	if !(0..lower.len()).all(|n| used[n] || kind_word(n) || filler(&lower, n, kind)) {
		return None;
	}
	let (from, until) = placed(kind, from, until)?;
	Some(match (kind, from, until) {
		(SpanKind::Work, Some(from), Some(until)) => DayRow::Shift { from, until },
		_ => DayRow::Span { kind, from, until },
	})
}

/// The longest span a pair of readings may make.
const LONGEST: Clock = 16 * HOUR;

/// The readings a time said may have, as a span's `start` or its end.
///
/// A placed time has its own; a bare one the morning's and the
/// afternoon's (twelve o'clock: midnight and noon). A sleep's start may also be the
/// evening before, when it would fall from 18:00; no other span crosses
/// midnight but a leisure, a rest or a drive, whose start [`placed`] gives
/// the evening before too (C1888). A sleep's bare end five to eleven is only
/// the morning when the sleep is a `night`: said alone ("slept till half
/// six"), or crossing midnight from its start on the clock's face (C1887, a
/// convention the owner may move).
/// Midnight as any other span's end is the day's end.
fn readings((minutes, said): (Clock, Said), sleep: bool, start: bool, night: bool) -> Vec<Clock> {
	let mut all = match said {
		Said::Placed if !sleep && !start && minutes == 0 => vec![DAY],
		Said::Placed => vec![minutes],
		Said::Bare(5..=11) if sleep && !start && night => vec![minutes],
		// The two halves of the day: "half twelve" 00:30 and 12:30,
		// "quarter to twelve" 11:45 and 23:45.
		Said::Bare(_) => vec![minutes % HALF_DAY, minutes % HALF_DAY + HALF_DAY],
	};
	// Midnight as any other span's end is the day's end, a bare twelve's
	// too ("worked from 4 till 12").
	if !sleep && !start {
		for at in &mut all {
			if *at == 0 {
				*at = DAY;
			}
		}
	}
	if sleep && start {
		let evening: Vec<Clock> = all.iter().filter(|at| **at >= 18 * HOUR).map(|at| at - DAY).collect();
		all.extend(evening);
	}
	all
}

/// Times placed in the day, by one test: every reading of each time
/// ([`readings`]), the pairs that make a span of at most [`LONGEST`], and
/// the span only if exactly one pair is left. A time said alone keeps its
/// one reading, if it has one: a placed time, or a sleep's bare end five to
/// eleven; any other bare time said alone, and a sleep's start said alone,
/// is unread. Where two readings fit, the clause is unread: no convention
/// picks a half of the day (C1886).
fn placed(kind: SpanKind, from: Option<(Clock, Said)>, until: Option<(Clock, Said)>) -> Option<(Option<Clock>, Option<Clock>)> {
	let sleep = kind == SpanKind::Sleep;
	let (from, until) = match (from, until) {
		(Some(start), Some(end)) => {
			let mut starts = readings(start, sleep, true, false);
			// A leisure, a rest or a drive may cross midnight too ("watched
			// TV from 10 till 1"): its start may be the evening before, so a
			// clause that reads either way is unread (C1888). Work keeps the
			// day-shift scope; a sleep has its own (above).
			if matches!(kind, SpanKind::Leisure | SpanKind::Rest | SpanKind::Drive) {
				let evening: Vec<Clock> = starts.iter().filter(|at| **at >= 18 * HOUR).map(|at| at - DAY).collect();
				starts.extend(evening);
			}
			// A sleep is a night when its end crosses midnight from its
			// start, on the clock's face: "eleven till half six" (6:30 is
			// before 11), not "6pm till 7". A night's bare end five to eleven
			// is the morning (C1887); any other keeps both readings.
			let night = start.0.rem_euclid(HALF_DAY) > end.0.rem_euclid(HALF_DAY);
			let ends = readings(end, sleep, false, night);
			let pairs = starts.into_iter().flat_map(|start| ends.iter().map(move |end| (start, *end)));
			let (start, end) = one(pairs.filter(|(start, end)| start < end && end - start <= LONGEST))?;
			(Some(start), Some(end))
		}
		(Some(_), None) if sleep => return None,
		(Some(start), None) => (Some(one(readings(start, sleep, true, false).into_iter())?), None),
		// A sleep's end said alone is the night's (C1887): "slept till half
		// six".
		(None, Some(end)) => (None, Some(one(readings(end, sleep, false, true).into_iter())?)),
		(None, None) => (None, None),
	};
	Some((from, until))
}

/// The only item of `items`, or none when there are none or several.
fn one<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
	let first = items.next()?;
	items.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests;
