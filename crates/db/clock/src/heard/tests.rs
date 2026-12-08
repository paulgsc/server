use super::{read, DayRow, Heard, SpanKind};
use serde_json::json;

fn rows(text: &str) -> Vec<DayRow> {
	let read = read(text, None);
	assert!(read.unread.is_empty(), "{text}: unread {:?}", read.unread);
	read.rows.into_iter().map(|heard| heard.row).collect()
}

const fn span(kind: SpanKind, from: Option<i64>, until: Option<i64>) -> DayRow {
	DayRow::Span { kind, from, until }
}

/// The spec's own sentence (paulgsc/some-ui#3712, "Done when").
#[test]
fn the_days_own_sentence_reads_as_its_two_rows() {
	let read = read("Slept till half six. Work ran eight to four thirty", None);
	assert_eq!(
		read.rows,
		[
			Heard {
				id: "1".to_owned(),
				words: "Slept till half six".to_owned(),
				row: span(SpanKind::Sleep, None, Some(390)),
			},
			Heard {
				id: "2".to_owned(),
				words: "Work ran eight to four thirty".to_owned(),
				row: DayRow::Shift { from: 480, until: 990 },
			},
		]
	);
	assert!(read.unread.is_empty());
	assert_eq!(
		serde_json::to_value(&read).unwrap(),
		json!({
			"rows": [
				{ "id": "1", "words": "Slept till half six", "row": "span", "kind": "sleep", "until": 390 },
				{ "id": "2", "words": "Work ran eight to four thirty", "row": "shift", "from": 480, "until": 990 },
			],
			"unread": [],
		})
	);
}

#[test]
fn clock_words_read_as_minutes_after_midnight() {
	for (said, until) in [
		("slept till six", 360),
		("slept till half past six", 390),
		("slept till quarter past seven", 435),
		("slept till quarter to seven", 405),
		("slept till seven oh five", 425),
		("slept till six forty five", 405),
		("slept till 6:30", 390),
		("slept till 6.30", 390),
		("slept till seven o'clock", 420),
		("slept till noon", 720),
	] {
		assert_eq!(rows(said), [span(SpanKind::Sleep, None, Some(until))], "{said}");
	}
}

#[test]
fn bare_times_are_placed_by_kind() {
	assert_eq!(super::read("napped from two to three", None).rows, [], "two readings fit: unread (C1886, C1887)");
	assert_eq!(rows("slept from eleven till half six"), [span(SpanKind::Sleep, Some(-60), Some(390))], "the evening before");
	assert_eq!(super::read("slept from twelve till seven", None).rows, [], "two readings fit: unread (C1886, C1887)");
	assert_eq!(super::read("slept from 1 till 7", None).rows, [], "two readings fit: unread (C1886, C1887)");
	assert_eq!(rows("slept from 11pm to 6am"), [span(SpanKind::Sleep, Some(-60), Some(360))]);
	assert_eq!(rows("drove from five pm to six"), [span(SpanKind::Drive, Some(1020), Some(1080))]);
	assert_eq!(rows("worked 9 to 5"), [DayRow::Shift { from: 540, until: 1020 }]);
	assert_eq!(rows("work ran 08:00 to 16:30"), [DayRow::Shift { from: 480, until: 990 }]);
	assert_eq!(rows("woke at half six"), [span(SpanKind::Sleep, None, Some(390))]);
	assert_eq!(read("watched tv from eight", None).rows, [], "a lone bare eight could be either half of the day");
	assert_eq!(read("watched tv from two", None).rows, [], "a bare time said alone, outside sleep, is unread");
	assert_eq!(super::read("slept from eight to eight", None).rows, [], "two readings fit: unread (C1886)");
}

#[test]
fn practice_and_check_ins_read() {
	assert_eq!(
		rows("did twenty minutes of TOPIK"),
		[DayRow::Practice {
			activity: "TOPIK".to_owned(),
			minutes: 20
		}]
	);
	assert_eq!(
		rows("did an hour on rust rounds"),
		[DayRow::Practice {
			activity: "rust rounds".to_owned(),
			minutes: 60
		}]
	);
	assert_eq!(
		rows("did half an hour of interview prep"),
		[DayRow::Practice {
			activity: "interview prep".to_owned(),
			minutes: 30
		}]
	);
	let now = read("I'm driving now, heading to bed", Some(1290));
	assert_eq!(
		now.rows.into_iter().map(|heard| heard.row).collect::<Vec<_>>(),
		[
			DayRow::CheckIn {
				kind: SpanKind::Drive,
				from: 1290
			},
			DayRow::CheckIn {
				kind: SpanKind::Sleep,
				from: 1290
			}
		]
	);
	assert_eq!(read("I'm driving now", None).unread, ["I'm driving now"], "no time to start it from");
}

#[test]
fn what_the_rules_do_not_read_is_left_unread_never_guessed() {
	let read = read("Slept till six, then had a long lunch with Sam and then worked nine till five. Slept eight hours", None);
	assert_eq!(
		read.rows.iter().map(|heard| &heard.row).collect::<Vec<_>>(),
		[&span(SpanKind::Sleep, None, Some(360)), &DayRow::Shift { from: 540, until: 1020 }]
	);
	assert_eq!(read.unread, ["had a long lunch with Sam", "Slept eight hours"]);
	assert_eq!(read.rows[1].id, "2", "ids number the rows, not the clauses");
	for said in [
		"drove and worked from six to nine",
		"drove from 9am to 8am",
		"worked from 10pm to 6pm",
		"slept",
		"worked till",
		"",
	] {
		let read = super::read(said, Some(600));
		assert!(read.rows.is_empty(), "{said}: {:?}", read.rows);
	}
}

/// The fresh review's inputs that once read a confident wrong row
/// (commit 96286b6's review).
#[test]
fn placed_times_follow_what_was_said() {
	assert_eq!(rows("Drove home at 9 p.m."), [span(SpanKind::Drive, Some(1260), None)]);
	assert_eq!(rows("slept from 11 p.m. to 6 a.m."), [span(SpanKind::Sleep, Some(-60), Some(360))]);
	assert_eq!(rows("slept from 11 P.M. to 6 AM"), [span(SpanKind::Sleep, Some(-60), Some(360))]);
	assert_eq!(rows("slept from noon till two"), [span(SpanKind::Sleep, Some(720), Some(840))], "a nap in the day");
	assert_eq!(rows("slept from 2pm till 4"), [span(SpanKind::Sleep, Some(840), Some(960))]);
	assert_eq!(
		super::read("slept from two to four in the afternoon", None).rows,
		[],
		"two readings fit: unread (C1886, C1887)"
	);
	assert_eq!(rows("slept from twelve at night till seven"), [span(SpanKind::Sleep, Some(0), Some(420))]);
	assert_eq!(rows("slept from one at night till eight"), [span(SpanKind::Sleep, Some(60), Some(480))]);
	assert_eq!(rows("slept from ten at night till six"), [span(SpanKind::Sleep, Some(-120), Some(360))]);
	assert_eq!(super::read("drove from quarter to one till two", None).rows, [], "two readings fit: unread (C1886, C1887)");
	assert_eq!(read("drove from quarter to seven till eight", None).rows, [], "seven and eight could both be either half");
	assert_eq!(super::read("slept at ten", None).rows, [], "two readings fit: unread (C1886, C1887)");
	assert_eq!(
		read("slept at ten after being up all day", None).rows,
		[],
		"a time followed by a word it cannot be followed by is no time"
	);
	for said in ["I just woke up now", "slept till now", "I'm not driving now"] {
		assert_eq!(read(said, Some(420)).rows, [], "{said}");
	}
}

/// The second review's inputs (commit d59bfab's): a clause reads only when
/// every word is one its shape allows, so what it cannot place is unread.
#[test]
fn a_clause_reads_only_when_every_word_is_accounted_for() {
	for said in [
		"Finished work at 5",
		"Left work at 5:30",
		"Stopped driving at 6",
		"Got home from work at 6",
		"Got out of bed at 7",
		"worked till 8 tonight",
		"watched tv till 1 last night",
		"Worked 9 to 5 yesterday",
		"worked 9 to 5 last Tuesday",
		"I haven't slept since 6",
		"I'm off work now",
		"back from work now",
		"just got home from work now",
		"going to work out",
		"Going to bed at eleven",
		"did an hour on the phone",
		"studied Korean for an hour on the bus",
		"Drove to 7-Eleven",
		"worked 9 to 5 at the office",
		"drove home at 6 with Sam",
	] {
		let read = read(said, Some(600));
		assert_eq!(read.rows, [], "{said}");
		assert_eq!(read.unread, [said], "{said}");
	}
}

#[test]
fn common_speech_still_reads() {
	let read = read("Drove home at 9 p.m. Slept from 11 till 6.", None);
	assert_eq!(
		read.rows.into_iter().map(|heard| heard.row).collect::<Vec<_>>(),
		[span(SpanKind::Drive, Some(1260), None), span(SpanKind::Sleep, Some(-60), Some(360))],
		"a sentence ending in p.m. still ends"
	);
	let day = super::read("Slept from eleven to seven, worked nine to five, drove home at six", None);
	assert_eq!(
		day.rows.into_iter().map(|heard| heard.row).collect::<Vec<_>>(),
		[span(SpanKind::Sleep, Some(-60), Some(420)), DayRow::Shift { from: 540, until: 1020 }]
	);
	assert_eq!(day.unread, ["drove home at six"], "six alone could be either half of the day");
	assert_eq!(rows("slept till about seven"), [span(SpanKind::Sleep, None, Some(420))]);
	assert_eq!(rows("woke at around 6"), [span(SpanKind::Sleep, None, Some(360))]);
	assert_eq!(rows("drove home at a quarter past six in the evening"), [span(SpanKind::Drive, Some(1095), None)]);
	assert_eq!(rows("drove at 6 this morning"), [span(SpanKind::Drive, Some(360), None)]);
	assert_eq!(super::read("slept from 2 till 4 this afternoon", None).rows, [], "two readings fit: unread (C1886, C1887)");
	assert_eq!(rows("worked from 4pm till midnight"), [DayRow::Shift { from: 960, until: 1440 }]);
	assert_eq!(rows("slept till six forty-five"), [span(SpanKind::Sleep, None, Some(405))]);
	assert_eq!(rows("I woke up at seven"), [span(SpanKind::Sleep, None, Some(420))]);
}

/// The third review's inputs (commit 7555da9's).
#[test]
fn markers_and_fillers_are_read_only_where_they_belong() {
	assert_eq!(rows("watched tv from 11pm till midnight"), [span(SpanKind::Leisure, Some(1380), Some(1440))]);
	assert_eq!(
		rows("drove from 7 till 12 at night"),
		[span(SpanKind::Drive, Some(1140), Some(1440))],
		"7am to midnight is over the longest span"
	);
	assert_eq!(rows("worked till midnight"), [span(SpanKind::Work, None, Some(1440))]);
	assert_eq!(super::read("Went to bed at 11 and woke up", None).rows, [], "two readings fit: unread (C1886, C1887)");
	assert_eq!(rows("drove home at 6pm"), [span(SpanKind::Drive, Some(1080), None)]);
	for said in [
		"Went home from work at 6",
		"Home from work at 5:30",
		"I was home from the office at 6",
		"From work I went home at 6",
		"Worked and ran from 6 to 7",
		"Had a nap and ran at 4",
		"did an hour of TOPIK yesterday",
		"did twenty minutes of TOPIK twice",
		"drove home at seven",
		"drove home at six",
		"watched tv from 11 till midnight",
		"worked from 10 till midnight",
		"worked till 8",
		"watched tv till 11",
		"I was working at 9pm",
		"I was driving at 6",
	] {
		let read = read(said, Some(600));
		assert_eq!(read.rows, [], "{said}");
	}
}

/// The fourth review's inputs (commit bcdc95b's): a bare hour is placed
/// only where one reading fits; where two would, the clause is unread.
#[test]
fn a_bare_hour_is_placed_only_where_one_reading_fits() {
	assert_eq!(rows("Woke up at midnight"), [span(SpanKind::Sleep, None, Some(0))]);
	assert_eq!(rows("Slept till midnight"), [span(SpanKind::Sleep, None, Some(0))]);
	assert_eq!(rows("Work ran 07:00 to 19:30"), [DayRow::Shift { from: 420, until: 1170 }]);
	assert_eq!(rows("worked from 9 to 5"), [DayRow::Shift { from: 540, until: 1020 }]);
	assert_eq!(super::read("napped from two to three", None).rows, [], "two readings fit: unread (C1886, C1887)");
	assert_eq!(rows("slept from eleven to 6am"), [span(SpanKind::Sleep, Some(-60), Some(360))]);
	for said in [
		"Worked 7 to 7:30pm",
		"Worked from 9 till 11pm",
		"Watched tv till 12",
		"Worked till 12",
		"worked till quarter to twelve",
		"Watched tv from 8 to 10",
		"Played from 7 to 9",
		"Watched tv till 1",
		"Woke at 5, drove at 6",
		"Slept till 1",
		"Slept till 12",
		"Slept till half twelve",
		"I was asleep at 3",
		"Slept till 7 and went to bed at 11",
		"Did 20 minutes of TOPIK on Monday",
		"Did 20 minutes of TOPIK a day",
	] {
		let read = read(said, Some(600));
		assert!(read.rows.iter().all(|heard| heard.row != span(SpanKind::Drive, Some(1080), None)), "{said}");
		assert!(read.rows.is_empty() || said == "Woke at 5, drove at 6", "{said}: {:?}", read.rows);
	}
}

/// The fifth review's inputs (commit 50bba23's): one placement test for
/// every clause (C1886), "ten to six" after "at" a time, practice capped.
#[test]
fn a_span_is_placed_only_where_exactly_one_pair_of_readings_fits() {
	assert_eq!(rows("Work ran eight to four thirty"), [DayRow::Shift { from: 480, until: 990 }]);
	assert_eq!(rows("slept from eleven till half six"), [span(SpanKind::Sleep, Some(-60), Some(390))]);
	assert_eq!(super::read("slept from 1 till 7", None).rows, [], "two readings fit: unread (C1886, C1887)");
	assert_eq!(super::read("drove from 6:30pm to 7", None).rows, [], "two readings fit: unread (C1886)");
	assert_eq!(super::read("watched tv from 9pm till 12", None).rows, [], "two readings fit: unread (C1886)");
	for said in [
		"Drove from 6:30 to 7",
		"Worked from 6 to 10",
		"Studied from 6 to 7",
		"Slept from 7 till 8",
		"Slept from 10 till 11",
		"Watched tv from quarter to twelve till midnight",
		"Drove home at ten to six",
		"Went to bed at ten to eleven",
		"Drove home at five to six",
		"Went to bed at ten to ten",
		"Did 25 hours of TOPIK",
		"Slept at 3",
		"Worked from 4 till 12",
		"Watched TV from 9 till 12",
		"Watched tv from 11 till 12",
		"Studied from 8 to 12",
	] {
		assert_eq!(super::read(said, Some(600)).rows, [], "{said}");
	}
}

/// C1887: a sleep that crosses midnight from its start is a night, so its
/// bare end five to eleven is the morning; one that does not keeps both
/// readings of its end, and two readings leave it unread.
#[test]
fn a_sleep_is_a_night_only_when_it_crosses_midnight() {
	assert_eq!(rows("slept from eleven till half six"), [span(SpanKind::Sleep, Some(-60), Some(390))]);
	assert_eq!(rows("slept till half six"), [span(SpanKind::Sleep, None, Some(390))]);
	for said in [
		"Slept from 3 till 6",
		"Slept from 2 till 5",
		"Slept from 5 till 7",
		"slept from 1 till 7",
		"slept from twelve till seven",
	] {
		assert_eq!(super::read(said, None).rows, [], "{said}");
	}
}

/// The seventh review's inputs (commits e809f6f and d6f7aaf): a night
/// crosses midnight (C1887); a leisure, rest or drive may (C1888).
#[test]
fn a_night_crosses_midnight_and_so_may_an_evening() {
	assert_eq!(rows("slept from eleven till half six"), [span(SpanKind::Sleep, Some(-60), Some(390))]);
	assert_eq!(rows("slept from ten at night till six"), [span(SpanKind::Sleep, Some(-120), Some(360))]);
	assert_eq!(rows("slept from 11pm to 6am"), [span(SpanKind::Sleep, Some(-60), Some(360))]);
	assert_eq!(rows("Work ran eight to four thirty"), [DayRow::Shift { from: 480, until: 990 }]);
	for said in [
		"Slept from 6pm till 7",
		"slept from 7pm till 9",
		"slept from 8 in the evening till 10",
		"slept from 6:30pm to 8",
		"went to bed at 9pm and woke up at 11",
		"Watched TV from 10 till 1",
		"gaming from 9 till 1",
		"drove from 11 till 1",
	] {
		assert_eq!(super::read(said, None).rows, [], "{said}");
	}
}

/// The module doc's "Known limits" examples, held to what it says.
#[test]
fn the_known_limits_say_what_reads_and_what_does_not() {
	for said in [
		"slept till half six",
		"work ran eight to four thirty",
		"slept from eleven till half six",
		"drove home at 6pm",
		"worked from 4pm till midnight",
		"did twenty minutes of TOPIK",
	] {
		assert_eq!(rows(said).len(), 1, "{said}");
	}
	assert_eq!(super::read("I'm driving now", Some(600)).rows.len(), 1);
	for said in [
		"drove home at six",
		"napped from two to three",
		"watched TV from 10 till 1",
		"worked 9 to 5 with Sam",
		"worked 9 to 5 yesterday",
		"Did 17 hours of TOPIK",
	] {
		assert_eq!(super::read(said, Some(600)).rows, [], "{said}");
	}
}

/// C1887 and C1888 also read clauses that had no fitting pair before
/// (cd7e092's review): the one pair now left is the plain reading.
#[test]
fn a_night_or_an_evening_said_with_its_meridiem_reads() {
	assert_eq!(rows("slept from 6pm till 11"), [span(SpanKind::Sleep, Some(1080), Some(1380))]);
	assert_eq!(rows("watched TV from 10pm till 1am"), [span(SpanKind::Leisure, Some(-120), Some(60))]);
	assert_eq!(rows("drove from 11pm till 2am"), [span(SpanKind::Drive, Some(-60), Some(120))]);
}

/// Codex on #1407: a meridiem places the hour said before the minutes to or
/// past it.
#[test]
fn a_meridiem_places_the_hour_before_the_minutes_to_it() {
	assert_eq!(
		super::read("worked from 9am till quarter to twelve pm", None).rows,
		[],
		"minutes to twelve with a meridiem read either way: unread, never 12 hours off"
	);
	assert_eq!(rows("worked from 9am till half eleven am"), [DayRow::Shift { from: 540, until: 690 }]);
	assert_eq!(rows("drove home at quarter past six pm"), [span(SpanKind::Drive, Some(1095), None)]);
	assert_eq!(rows("drove home at half eleven at night"), [span(SpanKind::Drive, Some(1410), None)]);
	assert_eq!(rows("slept till half twelve pm"), [span(SpanKind::Sleep, None, Some(750))]);
	assert_eq!(rows("slept from 11:45pm to 6am"), [span(SpanKind::Sleep, Some(-15), Some(360))]);
	assert_eq!(super::read("worked till quarter to twelve am", None).rows, [], "before midnight: unread");
	assert_eq!(super::read("worked from 14 pm", None).rows, [], "a 24-hour hour takes no meridiem");
	assert_eq!(rows("drove home at 6pm in the evening"), [span(SpanKind::Drive, Some(1080), None)], "placed once");
	assert_eq!(super::read("drove home at 6am in the evening", None).rows, [], "a contradiction is no time");
	// A phrase names the part of the day the time falls in (the fresh
	// review of 785a96c).
	assert_eq!(rows("drove home at quarter to twelve in the evening"), [span(SpanKind::Drive, Some(1425), None)]);
	assert_eq!(rows("drove home at quarter to twelve this morning"), [span(SpanKind::Drive, Some(705), None)]);
	assert_eq!(rows("slept till quarter to five at night"), [span(SpanKind::Sleep, None, Some(285))]);
	assert_eq!(rows("drove home at quarter to twelve at night"), [span(SpanKind::Drive, Some(1425), None)]);
	assert_eq!(rows("drove home at 22:00 at night"), [span(SpanKind::Drive, Some(1320), None)]);
	assert_eq!(rows("drove home at 15:30 this afternoon"), [span(SpanKind::Drive, Some(930), None)]);
	assert_eq!(rows("drove home at 07:00 in the morning"), [span(SpanKind::Drive, Some(420), None)]);
	assert_eq!(rows("drove home at five at night"), [span(SpanKind::Drive, Some(1020), None)]);
	for said in ["drove home at twelve in the evening", "drove home at 6pm in the morning", "drove home at 4pm at night"] {
		assert_eq!(super::read(said, None).rows, [], "{said}");
	}
}

/// Codex on #1407: the past-progressive guard looks past fillers.
#[test]
fn a_state_said_with_was_is_never_a_start() {
	for said in [
		"I was just driving at 6pm",
		"I was just working at 9am",
		"I was driving at 6pm",
		"we were just watching tv from 8pm",
		"I was still asleep at 7am",
	] {
		assert_eq!(super::read(said, None).rows, [], "{said}");
	}
	assert_eq!(rows("work was 9 to 5"), [DayRow::Shift { from: 540, until: 1020 }], "was with no participle still reads");
	assert_eq!(
		rows("work was 9 in the morning till 5"),
		[DayRow::Shift { from: 540, until: 1020 }],
		"morning is no participle"
	);
}
