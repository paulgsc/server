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
		("slept till twelve", 720),
	] {
		assert_eq!(rows(said), [span(SpanKind::Sleep, None, Some(until))], "{said}");
	}
}

#[test]
fn bare_times_are_placed_by_kind() {
	assert_eq!(rows("napped from two to three"), [span(SpanKind::Rest, Some(840), Some(900))]);
	assert_eq!(rows("slept from eleven till half six"), [span(SpanKind::Sleep, Some(-60), Some(390))], "the evening before");
	assert_eq!(rows("slept from twelve till seven"), [span(SpanKind::Sleep, Some(0), Some(420))], "midnight");
	assert_eq!(rows("slept from 1 till 7"), [span(SpanKind::Sleep, Some(60), Some(420))], "after midnight");
	assert_eq!(rows("slept from 11pm to 6am"), [span(SpanKind::Sleep, Some(-60), Some(360))]);
	assert_eq!(rows("drove from five to six in the evening"), [span(SpanKind::Drive, Some(1020), Some(1080))]);
	assert_eq!(rows("worked 9 to 5"), [DayRow::Shift { from: 540, until: 1020 }]);
	assert_eq!(rows("work ran 08:00 to 16:30"), [DayRow::Shift { from: 480, until: 990 }]);
	assert_eq!(rows("woke at half six"), [span(SpanKind::Sleep, None, Some(390))]);
	assert_eq!(rows("watched tv from eight"), [span(SpanKind::Leisure, Some(480), None)]);
	assert_eq!(
		rows("slept from eight to eight"),
		[span(SpanKind::Sleep, Some(-240), Some(480))],
		"a long night, not a contradiction"
	);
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
		rows("an hour on rust rounds"),
		[DayRow::Practice {
			activity: "rust rounds".to_owned(),
			minutes: 60
		}]
	);
	assert_eq!(
		rows("half an hour of interview prep"),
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
		let read = super::read(said, None);
		assert!(read.rows.is_empty(), "{said}: {:?}", read.rows);
	}
}
