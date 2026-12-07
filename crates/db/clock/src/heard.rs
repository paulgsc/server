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
	if rest.starts_with(&["in", "the", "morning"]) || rest.starts_with(&["this", "morning"]) {
		took += usize::from(rest[0] == "in");
		said = Said::Placed;
		took += 2;
		if minutes >= HALF_DAY {
			minutes -= HALF_DAY;
		}
	} else if rest.starts_with(&["in", "the", "afternoon"])
		|| rest.starts_with(&["in", "the", "evening"])
		|| rest.starts_with(&["this", "afternoon"])
		|| rest.starts_with(&["this", "evening"])
	{
		said = Said::Placed;
		took += if rest[0] == "in" { 3 } else { 2 };
		if minutes < HALF_DAY {
			minutes += HALF_DAY;
		}
	} else if rest.starts_with(&["at", "night"]) {
		// Five to eleven at night is the evening; twelve is midnight; one to
		// four are the small hours.
		said = Said::Placed;
		took += 2;
		if (5 * HOUR..HALF_DAY).contains(&minutes) {
			minutes += HALF_DAY;
		} else if (HALF_DAY..13 * HOUR).contains(&minutes) {
			minutes -= HALF_DAY;
		}
	}
	Some((minutes, said, took))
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
		Ok(minutes) if minutes > 0 => Some((minutes, used + 1)),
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
	// "was working at 9pm" says a state, not when it started.
	if lower
		.windows(2)
		.any(|pair| matches!(pair[0], "was" | "were") && (pair[1].ends_with("ing") || pair[1] == "asleep"))
	{
		return None;
	}
	let mut used = vec![false; lower.len()];
	let mut from = None;
	let mut until = None;
	let mut at = 0;
	while at < lower.len() {
		let Some((minutes, said, took)) = time_at(&lower, at).filter(|(_, _, took)| may_follow_time(lower.get(at + took).copied())) else {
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

/// The readings a time said may have: a placed one, its own; a bare one,
/// the morning's and the afternoon's (twelve: just after midnight, and
/// noon).
fn readings((minutes, said): (Clock, Said)) -> Vec<Clock> {
	match said {
		Said::Placed => vec![minutes],
		Said::Bare(12) => vec![minutes - HALF_DAY, minutes],
		Said::Bare(_) => vec![minutes, minutes + HALF_DAY],
	}
}

/// Times placed in the day. A bare time ("seven") is placed only where one
/// reading fits the rule below; where two would, the clause is unread.
///
/// - **Sleep.** A bare start seven to eleven is the evening before, twelve
///   midnight, one to four the small hours; five or six is unread. A bare
///   end five to eleven is the morning; twelve or one to four is unread. A
///   bare start before a placed end, or a bare end after a placed start in
///   the day (a nap), is the one reading within twelve hours of the other.
///   A placed start from 18:00 is the evening before.
/// - **Anything else.** A bare time said alone is unread. Two bare times
///   read by the waking day (a start seven to eleven the morning, twelve
///   noon, one to six the afternoon), the end the first reading after the
///   start; both said seven to eleven is unread. A bare time beside a
///   placed one is the one reading that makes a span; two readings that
///   both do is unread. Midnight as an end is the day's end.
///
/// A span that ends at or before it starts, lasts a day or more, or ends
/// after the day, is unread.
fn placed(kind: SpanKind, from: Option<(Clock, Said)>, until: Option<(Clock, Said)>) -> Option<(Option<Clock>, Option<Clock>)> {
	let bare = |time: Option<(Clock, Said)>| match time {
		Some((_, Said::Bare(hour))) => Some(hour),
		_ => None,
	};
	let (from, until) = if kind == SpanKind::Sleep {
		let from = match (from, until) {
			(Some(start), Some(end @ (_, Said::Placed))) if bare(Some(start)).is_some() => {
				let night = readings(start).into_iter().chain([start.0 + HALF_DAY - DAY]);
				Some(one(night.filter(|at| *at < end.0 && end.0 - at <= HALF_DAY))?)
			}
			(Some((minutes, Said::Placed)), _) if minutes >= 18 * HOUR => Some(minutes - DAY),
			(Some((minutes, Said::Placed)), _) => Some(minutes),
			(Some((minutes, Said::Bare(hour))), _) => Some(match hour {
				// Seven to eleven the evening before; twelve midnight.
				7..=12 => minutes - HALF_DAY,
				1..=4 => minutes,
				_ => return None,
			}),
			(None, _) => None,
		};
		let until = match (until, from) {
			(Some(end @ (_, Said::Bare(_))), Some(start)) if start >= 6 * HOUR => Some(one(readings(end).into_iter().filter(|at| *at > start && at - start <= HALF_DAY))?),
			(Some((minutes, Said::Placed | Said::Bare(5..=11))), _) => Some(minutes),
			(Some(_), _) => return None,
			(None, _) => None,
		};
		(from, until)
	} else {
		// Midnight as an end is the day's end.
		let until = until.map(|(minutes, said)| if said == Said::Placed && minutes == 0 { (DAY, said) } else { (minutes, said) });
		match (from, until) {
			(Some((_, Said::Bare(_))), None) | (None, Some((_, Said::Bare(_)))) => return None,
			(Some((from, _)), None) => (Some(from), None),
			(None, Some((until, _))) => (None, Some(until)),
			(Some(start @ (_, Said::Bare(first))), Some(end @ (_, Said::Bare(last)))) => {
				if (7..=11).contains(&first) && (7..=11).contains(&last) {
					return None;
				}
				let start = if (7..=11).contains(&first) { readings(start)[0] } else { readings(start)[1] };
				let end = readings(end).into_iter().find(|at| *at > start)?;
				(Some(start), Some(end))
			}
			(Some(start), Some(end)) => {
				let pairs = readings(start).into_iter().flat_map(|start| readings(end).into_iter().map(move |end| (start, end)));
				let (start, end) = one(pairs.filter(|(start, end)| start < end && end - start < DAY && *end <= DAY))?;
				(Some(start), Some(end))
			}
			(None, None) => (None, None),
		}
	};
	match (from, until) {
		(Some(from), Some(until)) if until <= from || until - from >= DAY => None,
		(_, Some(until)) if until > DAY => None,
		pair => Some(pair),
	}
}

/// The only item of `items`, or none when there are none or several.
fn one<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
	let first = items.next()?;
	items.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests;
