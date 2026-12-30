//! What one email asks of the owner, and the appointment it led to, as the
//! mail pass reads them (paulgsc/some-ui#4550): `@some-ui/job-desk`'s
//! `request.ts`, `when.ts` and the shapes `booking.ts` shares with them,
//! mirrored by hand. Pure: no database.
//!
//! Every object is strict, and every fact the email doesn't give is there as
//! `null`, never left out. The mail pass's own findings (a zone no calendar
//! knows, a window that ends before it starts, facts with no excerpt) are
//! its checks before it puts a file, not the schema's, and home does not
//! repeat them.

use serde::{Deserialize, Serialize};

use crate::brief::{is_day, is_email, is_event_id, is_line, is_reply_body, nullable, StepKind, MAX_REPLY_SUBJECT};
use crate::model::Board;

/// The longest excerpt of the email a request keeps (`MAX_EXCERPT`, C3081).
const MAX_EXCERPT: usize = 300;
/// The longest a request may say it takes, in minutes (`MAX_WORK_MINUTES`).
const WORK_MINUTES: std::ops::RangeInclusive<f64> = 1.0..=6_000.0;
const ATTEMPTS: std::ops::RangeInclusive<f64> = 1.0..=100.0;
const MAX_ATTACHMENTS: usize = 10;
const MAX_ATTACHMENT_NAME: usize = 200;
const MAX_OFFERED: usize = 12;
/// The longest a fact is as the email says it (`MAX_FACT`, `MAX_APPLIED_PART`).
const MAX_FACT: usize = 200;
const MAX_SAVED: usize = 3;
const MAX_SAVED_TEXT: usize = 240;
const MAX_URL: usize = 2_048;
const MAX_ZONE: usize = 64;
/// How a link to a message in Gmail starts.
const GMAIL: &str = "https://mail.google.com/mail/";

/// A day an email names, with its time and zone when it gives them, and when
/// a window ends (`WhenSchema`): each as the email says it, in its own zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct When {
	pub day: String,
	/// `HH:MM`, on the zone's own clock.
	#[serde(deserialize_with = "nullable")]
	pub time: Option<String>,
	/// `HH:MM`, or `24:00` for midnight at the day's end; only beside a time.
	#[serde(deserialize_with = "nullable")]
	pub until: Option<String>,
	/// An IANA name with its area, or `UTC`; only beside a time.
	#[serde(deserialize_with = "nullable")]
	pub zone: Option<String>,
}

impl When {
	fn is_ok(&self) -> bool {
		is_day(&self.day)
			&& self.time.as_deref().map_or_else(|| self.until.is_none() && self.zone.is_none(), is_time)
			&& self.until.as_deref().is_none_or(|until| until == "24:00" || is_time(until))
			&& self.zone.as_deref().is_none_or(is_zone)
	}
}

/// 24-hour `HH:MM`.
fn is_time(text: &str) -> bool {
	match text.as_bytes() {
		[tens, ones, b':', minutes, rest] => {
			(matches!(tens, b'0' | b'1') && ones.is_ascii_digit() || *tens == b'2' && matches!(ones, b'0'..=b'3')) && matches!(minutes, b'0'..=b'5') && rest.is_ascii_digit()
		}
		_ => false,
	}
}

/// A zone's name by its shape alone, `UTC` or an area and one or two parts
/// (`America/Los_Angeles`), so one this build's calendar has never heard of
/// is kept.
fn is_zone(text: &str) -> bool {
	let part = |part: &str, rest: fn(u8) -> bool| {
		part
			.as_bytes()
			.split_first()
			.is_some_and(|(first, tail)| first.is_ascii_uppercase() && tail.iter().copied().all(rest))
	};
	if text == "UTC" {
		return true;
	}
	let Some((area, places)) = text.split_once('/') else {
		return false;
	};
	text.len() <= MAX_ZONE
		&& part(area, |byte| byte.is_ascii_alphabetic() || byte == b'_')
		&& places.split('/').count() <= 2
		&& places
			.split('/')
			.all(|place| part(place, |byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'-')))
}

/// A link copied out of an email, in the one form home, the mailbox and the
/// phone read alike (`MailLinkSchema`): `https://` in lower case, then ASCII
/// that can be seen but a backslash, the first of it no slash, and a URL.
fn is_mail_link(text: &str) -> bool {
	text.len() <= MAX_URL
		&& text
			.strip_prefix("https://")
			.is_some_and(|rest| !rest.starts_with('/') && rest.bytes().all(|byte| byte.is_ascii_graphic() && byte != b'\\'))
		&& url::Url::parse(text).is_ok()
}

/// How they meet the owner (`MEETING_MODES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
	Video,
	Phone,
	InPerson,
}

/// What a message says of an appointment, each `null` when it doesn't.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Appointment {
	#[serde(deserialize_with = "nullable")]
	pub at: Option<When>,
	#[serde(deserialize_with = "nullable")]
	pub mode: Option<Mode>,
	/// The link that joins it.
	#[serde(deserialize_with = "nullable")]
	pub join: Option<String>,
	#[serde(deserialize_with = "nullable")]
	pub place: Option<String>,
}

impl Appointment {
	/// Whether each value it says reads as the schema holds it.
	pub(crate) fn is_ok(&self) -> bool {
		self.at.as_ref().is_none_or(When::is_ok) && self.join.as_deref().is_none_or(is_mail_link) && self.place.as_deref().is_none_or(is_fact)
	}
}

fn is_fact(text: &str) -> bool {
	is_line(text, MAX_FACT)
}

fn is_whole(number: f64, within: &std::ops::RangeInclusive<f64>) -> bool {
	number.fract() == 0.0 && within.contains(&number)
}

/// When what they ask for happens: `set`, or `offered` as times to pick from.
#[derive(Debug, Deserialize)]
#[serde(tag = "is", rename_all = "kebab-case", deny_unknown_fields)]
enum Happens {
	Set { at: When },
	Offered { times: Vec<When> },
}

impl Happens {
	fn is_ok(&self) -> bool {
		match self {
			Self::Set { at } => at.is_ok(),
			Self::Offered { times } => (1..=MAX_OFFERED).contains(&times.len()) && times.iter().all(When::is_ok),
		}
	}
}

/// What the email says of AI help on the work it asks for (`AI_RULES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum AiRule {
	Allowed,
	Disclose,
	NotAllowed,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
	subject: String,
	body: String,
}

/// Who a reply goes to, and one ready to send.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
	to: String,
	#[serde(deserialize_with = "nullable")]
	ready: Option<Ready>,
}

impl Reply {
	fn is_ok(&self) -> bool {
		is_email(&self.to)
			&& self
				.ready
				.as_ref()
				.is_none_or(|ready| is_line(&ready.subject, MAX_REPLY_SUBJECT) && is_reply_body(&ready.body))
	}
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum RequestCard {
	Step,
}

/// Card 1 of a `/4` deck: the exact request (`RequestSchema`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
	/// Held to its name by its type alone, as `_kind`, `_mode` and `_ai` are.
	#[serde(rename = "card")]
	_card: RequestCard,
	#[serde(rename = "kind")]
	_kind: StepKind,
	/// The email's own words that ask it.
	#[serde(deserialize_with = "nullable")]
	excerpt: Option<String>,
	#[serde(deserialize_with = "nullable")]
	reply_by: Option<When>,
	#[serde(deserialize_with = "nullable")]
	happens: Option<Happens>,
	/// A whole number, as `z.int()` takes one: `30` or `30.0` alike.
	#[serde(deserialize_with = "nullable")]
	minutes: Option<f64>,
	#[serde(rename = "mode", deserialize_with = "nullable")]
	_mode: Option<Mode>,
	#[serde(deserialize_with = "nullable")]
	place: Option<String>,
	#[serde(deserialize_with = "nullable")]
	attempts: Option<f64>,
	#[serde(rename = "ai", deserialize_with = "nullable")]
	_ai: Option<AiRule>,
	/// The attachments' names; the files stay in Gmail.
	attachments: Vec<String>,
	#[serde(deserialize_with = "nullable")]
	page: Option<String>,
	#[serde(deserialize_with = "nullable")]
	reply: Option<Reply>,
	/// The link that opens the message in Gmail.
	#[serde(deserialize_with = "nullable")]
	message: Option<String>,
	/// The earlier ask this one takes the place of, by its reply's id.
	#[serde(deserialize_with = "nullable")]
	replaces: Option<String>,
}

impl Request {
	pub(crate) fn is_ok(&self) -> bool {
		self.excerpt.as_deref().is_none_or(|excerpt| is_line(excerpt, MAX_EXCERPT))
			&& self.reply_by.as_ref().is_none_or(When::is_ok)
			&& self.happens.as_ref().is_none_or(Happens::is_ok)
			&& self.minutes.is_none_or(|minutes| is_whole(minutes, &WORK_MINUTES))
			&& self.place.as_deref().is_none_or(is_fact)
			&& self.attempts.is_none_or(|attempts| is_whole(attempts, &ATTEMPTS))
			&& self.attachments.len() <= MAX_ATTACHMENTS
			&& self.attachments.iter().all(|name| is_line(name, MAX_ATTACHMENT_NAME))
			&& self.page.as_deref().is_none_or(is_mail_link)
			&& self.reply.as_ref().is_none_or(Reply::is_ok)
			&& self.message.as_deref().is_none_or(|link| link.starts_with(GMAIL) && is_mail_link(link))
			&& self.replaces.as_deref().is_none_or(is_event_id)
	}
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum AppliedCard {
	Applied,
}

/// Card 2 of a `/4` deck: the application as it was saved when the owner
/// sent it (`AppliedSchema`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Applied {
	/// Held to its name by its type alone, as `_board` is.
	#[serde(rename = "card")]
	_card: AppliedCard,
	#[serde(deserialize_with = "nullable")]
	on: Option<String>,
	#[serde(rename = "board", deserialize_with = "nullable")]
	_board: Option<Board>,
	#[serde(deserialize_with = "nullable")]
	location: Option<String>,
	#[serde(deserialize_with = "nullable")]
	pay: Option<String>,
	/// What the posting asked for, as saved.
	saved: Vec<String>,
}

impl Applied {
	pub(crate) fn is_ok(&self) -> bool {
		self.on.as_deref().is_none_or(is_day)
			&& self.location.as_deref().is_none_or(is_fact)
			&& self.pay.as_deref().is_none_or(is_fact)
			&& self.saved.len() <= MAX_SAVED
			&& self.saved.iter().all(|line| is_line(line, MAX_SAVED_TEXT))
	}
}
