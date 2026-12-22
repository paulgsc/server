//! The owner's voice notes (paulgsc/server#460), audio included: what the
//! phone sends home so home can keep each note and transcribe it.
//!
//! `20261025000100_create_voice_note.up.sql` records the design; in short:
//!
//! - **The one place home holds audio** (docs/identity.md invariant 23). A
//!   note is described in `voice_note` and its bytes sit beside it in
//!   `voice_note_audio`, written together in one transaction, so a read of
//!   what home holds never pulls audio.
//! - **Append-only, and kept for good.** [`put_note`] stores a note under its
//!   id, or nothing when that id already holds the same note; other bytes or
//!   another description under a held id are refused
//!   ([`VoiceError::Rewritten`]), never stored. No row is ever updated (the
//!   triggers abort an `UPDATE`). Account deletion deletes every note: its
//!   generic sweep of `SUBJECT_SCOPED_TABLES`, and the migration's trigger
//!   on `account`. The one other delete is [`delete`]'s, of a kind the owner
//!   switched on, from My data, with a receipt; none is switched on yet.
//! - **Checked before it is kept.** A write passes [`describe`]: an id, what
//!   the note was said for, when, a container the transcriber reads, and a
//!   size within [`NOTE_CEILING`].
//! - **A game bite is a voice note** (paulgsc/some-ui#2074, "Decided" 1,
//!   2026-10-26). Said for [`Of::Game`], its `ref` is the game's id, or
//!   `day:YYYY-MM-DD` for a bite said with no game known (GWB22, [`day_of`]),
//!   and what it was said about and what the screen showed ([`Bite`]) is `game_bite`'s
//!   row beside it, written in the same transaction as the note and its
//!   audio, compared on a replay as the note is, and never updated. Only a
//!   game note carries a bite, and every game note carries one.
//! - **A Studio take is a voice note** (paulgsc/server#552, paulgsc/some-ui
//!   ST12). Said for [`Of::Studio`], its `ref` is the take,
//!   `<project>:<shot>:<take>` (an idea's answer `idea:<idea>:<question>`,
//!   a take with no scene whatever the phone names it), and it carries
//!   nothing beside the note: no side table, no fields of its own. A redo is
//!   a new take under a new id. Its audio is read back ([`PLAYED_BACK`]).
//! - **A soundbite, a grammar-lens take and a `LeetType` spoken answer are
//!   voice notes** (paulgsc/some-ui#2180, HF5). Said for [`Of::Soundbite`],
//!   [`Of::Lens`] or [`Of::Leetype`], each carries nothing beside the note,
//!   as a Studio take does; what the phone wrote beside a soundbite or an
//!   answer is `study_note_repo`'s, keyed by the phone's ids.
//! - **A Rust Rounds note is a voice note** (paulgsc/some-ui#2237, RR6),
//!   said for [`Of::RustRound`], its `ref` as [`is_rust_round_ref`] says,
//!   and nothing beside it. Its audio is read back, as a Studio take's is
//!   ([`PLAYED_BACK`], [`audio_head`], [`audio_body`]).
//! - **An interview take is a voice note** (paulgsc/some-ui#2932, IW1), said
//!   for [`Of::Interview`], its `ref` as [`is_interview_ref`] says, and
//!   nothing beside it. Its audio is read back as a Rust Rounds note's is.
//! - **Per subject, and only per subject.** Every query takes the subject and
//!   filters on it; nothing reads across subjects.
//! - **No background writer of a note.** The one caller of [`put_note`] is
//!   `file_host`'s `handlers::voice` (`PUT /api/v1/voice-notes/:id`). A
//!   `git grep -n 'voice_note\b\|voice_note_audio\|game_bite' -- '*.rs'`
//!   shows no other writer.
//!
//! Which Studio takes home knows Drive holds too is [`on_drive`]'s:
//! `studio_take_on_drive`, from the build-journal session's lists of
//! SHA-256s (paulgsc/some-ui#2401), written only there: by `file_host`'s
//! mailbox poller when a list arrives, and by [`put_note`] when a `studio`
//! take arrives after a list naming it (paulgsc/some-ui#2416).
//!
//! What home heard in each note is [`transcript`]'s: `voice_transcript`, and
//! each heard word with its time in `voice_transcript_word`, both written
//! only by `file_host`'s `transcribe` worker, which reads a note's audio and
//! never writes it. The phone reads a note's text back through
//! [`transcript::heard`] (paulgsc/some-ui#2428).
//!
//! What home keeps, counted for the phone's My data page, is [`kept`]'s.
//!
//! The take library, every Studio take with the words home heard in it and
//! a search of them, by words or by meaning, is [`takes`]'s
//! (docs/take-library.md). The meaning index it searches, one vector per
//! take made from its words, is [`meaning`]'s: `voice_note_meaning`,
//! written only by `file_host`'s transcriber.
//!
//! Deleting a note for good, only of a kind the owner switched on
//! ([`delete::SWITCHED_ON`]: Studio takes and idea answers since
//! 2026-11-04, and a note of any kind home could not hear since
//! paulgsc/some-ui#3076), and keeping its receipt in
//! `voice_note_deletion`, is [`delete`]'s (paulgsc/some-ui#2477, MD3).
//!
//! Which takes home could not hear still wait on the owner, and every act
//! of the owner's reconciling one (kept, record again, deleted), is
//! [`attention`]'s: `voice_note_attention`, append-only, written only by
//! `file_host`'s `handlers::voice` (`POST /api/v1/voice-notes/:id/attention`,
//! and `DELETE /api/v1/voice-notes/:id` through [`delete`];
//! paulgsc/server#912, HEARD3).
//!
//! Where each Studio take is on the conveyor, and every move that put it
//! there, is [`conveyor`]'s: `studio_take_move`, one row per move, written
//! only by `file_host`'s `handlers::voice` (`POST
//! /api/v1/voice-notes/:id/station`; paulgsc/some-ui epic #2872, CONVEYOR1).
//!
//! Which notes the owner let go of on the phone is [`set_aside`]'s:
//! `voice_note_set_aside`, one mark per note, the first standing, written
//! only by `file_host`'s `handlers::voice` (`PUT
//! /api/v1/voice-notes/:id/set-aside`; the owner's D3 on paulgsc/some-ui
//! epic #2368). A note set aside is kept, its audio and transcripts with
//! it; the transcriber's queue, the transcripts filed for the mailbox and
//! the reflections index skip it, unless it is a Jobs note: a decisions or
//! scouts file naming it is what puts it in front of the routine, and a
//! mark does not unname it.

pub mod about;
pub mod attention;
pub mod bite_match;
pub mod conveyor;
pub mod delete;
pub mod fast_track;
pub mod interview;
pub mod kept;
pub mod meaning;
pub mod on_drive;
pub mod set_aside;
pub mod takes;
pub mod transcript;
pub mod used;
pub mod verdict;

use chrono::{DateTime, SecondsFormat, Utc};
use rust_round_repo::{
	interview::is_session_id,
	round::is_slug,
	week::{is_ticket_key, is_week_id},
};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use sqlx::SqliteConnection;

/// A field and why it was refused.
pub type Problem = (&'static str, &'static str);

/// The most bytes one note may hold.
///
/// About four minutes at the phone's 32 kbps: four times its own one-minute
/// cap (`SOUNDBITE_TAKE_MAX_BYTES` in paulgsc/some-ui, 240,000 bytes), and
/// under axum's default body limit.
pub const NOTE_CEILING: usize = 1024 * 1024;

const MAX_ID_CHARS: usize = 64;
const MAX_REF_CHARS: usize = 200;

/// What a note was said for: the closed family of take kinds.
///
/// The enum, [`Of::ALL`] and [`Of::as_str`] are made from this one list, so
/// a kind added here is in every walk of `ALL` (the transcriber's backfill
/// test among them, C976) and has its stored name, by the compiler.
macro_rules! kinds {
	($($(#[$doc:meta])* $kind:ident => $name:literal,)*) => {
		#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
		pub enum Of {
			$($(#[$doc])* #[serde(rename = $name)] $kind,)*
		}

		impl Of {
			/// Every kind, in the order they are listed.
			const ALL: [Self; [$($name),*].len()] = [$(Self::$kind),*];

			/// The wire and stored name.
			#[must_use]
			pub const fn as_str(self) -> &'static str {
				match self {
					$(Self::$kind => $name,)*
				}
			}
		}
	};
}

kinds! {
	/// A study session's reflection.
	Reflection => "reflection",
	/// A Jobs pick or scout.
	Jobs => "jobs",
	/// A drama prompt's next scene, said aloud.
	Scene => "scene",
	/// A game bite: said while watching an NFL game, about one scenario
	/// (paulgsc/some-ui#2074). Its `ref` is the game's id, and the bite's own
	/// description is [`Bite`].
	Game => "game",
	/// A Studio take: the phone's Studio records one per shot of a video
	/// (paulgsc/some-ui#2260, ST12). Its `ref` names the take as
	/// `<project>:<shot>:<take>` (`build-journal-ep04:s3:2`), within the rule
	/// every `ref` meets and checked no further, as no other kind's `ref` is.
	/// A redo is a new take, so a new note: nothing is ever rewritten.
	Studio => "studio",
	/// A soundbite (paulgsc/some-ui#2180, HF5): something the owner said on
	/// the phone's soundbites page. Its `ref` is how it came to be recorded
	/// (`direct`, `sessions`, `reminder`, or the retired `capture` and
	/// `wrap`), checked no further. What the phone noted around it is the
	/// soundbite's `study_note`.
	Soundbite => "soundbite",
	/// The owner reading a grammar-lens line aloud after its reveal
	/// (paulgsc/some-ui#2180, HF5). Its `ref` is the line, as the phone names
	/// it.
	Lens => "lens",
	/// A spoken answer in a `LeetType` phone session (paulgsc/some-ui#2180,
	/// HF5). Its `ref` is the session file and its screen, `<file>:<screen>`.
	/// What it answered and the points ticked are the answer's `study_note`,
	/// which names the take by this note's id.
	Leetype => "leetype",
	/// A note said on a Rust Rounds card (paulgsc/some-ui#2237, RR6), its
	/// `ref` as [`is_rust_round_ref`] says.
	RustRound => "rust-round",
	/// A take said in a week of mock interview (paulgsc/some-ui#2932, IW1):
	/// an answer to one of the week's questions, or a teleprompter card read
	/// aloud. Its `ref` as [`is_interview_ref`] says.
	Interview => "interview",
	/// A hunch said on KPLAY's shop (paulgsc/server#1261, KP4): what the
	/// owner wants to say in Korean, said in English. Its `ref` is the
	/// phone's name for the hunch (`korean_repo::hunch::is_hunch`'s shape,
	/// within the rule every `ref` meets), the one its lookup sends, so a
	/// hunch no phrase did finds its take by it. Heard in English, never told
	/// a phrase ([`crate::verdict::expected_language`]).
	Hunch => "hunch",
	/// The owner's day said aloud for Clock (paulgsc/some-ui#3712, CLK9):
	/// what they slept, worked, drove and practised. Its `ref` is the day it
	/// is about, a bare ISO date ([`date_of`]). Heard in English, and read
	/// into Clock rows only when the phone asks (`clock_repo::heard`):
	/// nothing is stored from it but the note and its hearing.
	Day => "day",
}

impl Of {
	/// The kind `name` names, if any.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|of| of.as_str() == name)
	}
}

/// How a bite's scenario came to be said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum How {
	/// The screen offered the scenario.
	Offered,
	/// The owner said what just happened.
	JustHappened,
	/// Said before any scenario was chosen: the bite names the scenario
	/// picked after it, or none when it was left for later.
	SaidFirst,
	/// Chosen from the whole set.
	EveryScenario,
}

impl How {
	const ALL: [Self; 4] = [Self::Offered, Self::JustHappened, Self::SaidFirst, Self::EveryScenario];

	/// The wire and stored name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Offered => "offered",
			Self::JustHappened => "just-happened",
			Self::SaidFirst => "said-first",
			Self::EveryScenario => "every-scenario",
		}
	}

	/// The way `name` names, if any.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|how| how.as_str() == name)
	}
}

/// How much the screen offered while a bite was said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
	Light,
	Standard,
	Full,
}

impl Mode {
	const ALL: [Self; 3] = [Self::Light, Self::Standard, Self::Full];

	/// The wire and stored name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Light => "light",
			Self::Standard => "standard",
			Self::Full => "full",
		}
	}

	/// The mode `name` names, if any.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|mode| mode.as_str() == name)
	}
}

/// What a game bite was said about, and what the screen showed: `game_bite`'s
/// row beside the note, whose `ref` is the game's id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bite {
	/// The scenario's id as the phone's copy of the set names it
	/// (`in.third-long`); `None` only for a bite said first and left for
	/// later. See [`SaidBite::scenario`].
	pub scenario: Option<String>,
	/// How the scenario came to be said.
	pub how: How,
	/// Which offer the screen was showing, when it showed one.
	pub seq: Option<i64>,
	/// The live strip as the screen showed it.
	pub strip: String,
	/// The line of context the screen showed, if any.
	pub context: Option<String>,
	/// Whether the owner said they were watching the game.
	pub watching: bool,
	/// When the owner started saying it, on the phone's clock, as ISO-8601
	/// UTC to the millisecond.
	pub started: String,
	/// Home's clock minus the phone's, in milliseconds, when known. Not
	/// compared on a replay: see [`SaidBite::offset`].
	pub offset: Option<i64>,
	/// How much the screen offered.
	pub mode: Mode,
	/// The version of the scenario set it was said under.
	pub catalog: i64,
	/// What part of a team the bite is about (#3049), as the phone said;
	/// `None` when it said none.
	pub unit: Option<game_scenarios::Unit>,
	/// Whose unit: the team's code (`CHI`); `None` when the bite is about no
	/// one team, or said no unit.
	pub unit_side: Option<String>,
	/// For a bite said with no game known (a `day:` ref, GWB22), the phone's
	/// UTC offset then, in east-positive minutes, when it said one; `None`
	/// for every other bite, and absent from the wire. A hint kept as said:
	/// home places the bite by when it was said, never by this.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub tz: Option<i64>,
}

/// The containers the phone records in, and the transcriber reads.
pub const CONTENT_TYPES: [&str; 3] = ["audio/webm", "audio/ogg", "audio/mp4"];

/// A note as home describes it: everything but its bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
	/// The phone's id for the note.
	pub id: String,
	/// What it was said for.
	pub of: Of,
	/// Which one: the session's id, the pick's or scout's id, or the drama
	/// prompt's stamp, as the phone names it.
	#[serde(rename = "ref")]
	pub of_ref: String,
	/// When the phone recorded it, as ISO-8601 UTC to the millisecond.
	pub at: String,
	/// Its container, one of [`CONTENT_TYPES`].
	pub content_type: &'static str,
	/// Its length in bytes.
	pub size: i64,
	/// The lowercase hex SHA-256 of its bytes.
	pub sha256: String,
	/// For a note said for [`Of::Game`], the bite; for any other, `None`,
	/// and absent from the wire.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub bite: Option<Bite>,
}

/// What the phone says about a note it sends, before home checks it.
#[derive(Debug, Clone, Copy)]
pub struct Said<'a> {
	pub of: Option<&'a str>,
	pub of_ref: Option<&'a str>,
	pub at: Option<&'a str>,
	/// The request's `Content-Type`, parameters and all.
	pub content_type: Option<&'a str>,
	/// What the phone says about a game bite: required for [`Of::Game`]
	/// (all but the fields a bite may lack) and refused for any other.
	pub bite: SaidBite<'a>,
}

/// What the phone says about a game bite, before home checks it: the query's
/// bite fields, each named as here. This is the one full list; the handler,
/// the route and docs/identity.md point to it.
///
/// `how`, `strip`, `watching`, `started`, `mode` and `catalog` are required;
/// `scenario` is required unless the bite was said first; `seq`, `context`
/// and `offset` are said when the bite has them.
/// `strip` and `context` are the game situation the screen showed, not what
/// was said, and travel in the request's URL (docs/identity.md invariant 23).
#[derive(Debug, Clone, Copy, Default)]
pub struct SaidBite<'a> {
	/// The scenario's id as the phone's copy of the scenario set names it
	/// (`in.third-long`). Required unless `how` is `said-first`. A bite said
	/// first (paulgsc/some-ui#2080's "Say it first": talk, then pick what it
	/// was about, or leave it for later) names the scenario picked after it,
	/// or none when it was left for later; `how` still says it was said
	/// first. A bite is never rewritten, so a scenario sent for a held bite
	/// is refused: home's later mapping of one left for later (the
	/// reconciler, GWB7) goes in its own table. Checked for shape only, never against
	/// `game_scenarios`' set: a bite said under a newer set than home's is
	/// still kept.
	pub scenario: Option<&'a str>,
	/// `offered`, `just-happened`, `said-first` or `every-scenario`.
	pub how: Option<&'a str>,
	/// Which offer the screen was showing, a whole number from 0.
	pub seq: Option<&'a str>,
	/// The live strip as the screen showed it, empty included.
	pub strip: Option<&'a str>,
	/// The line of context the screen showed; empty is the same as absent.
	pub context: Option<&'a str>,
	/// `1` (watching) or `0`.
	pub watching: Option<&'a str>,
	/// When the owner started saying it, on the phone's clock (RFC 3339).
	pub started: Option<&'a str>,
	/// Home's clock minus the phone's, in whole milliseconds, once known.
	///
	/// **Not part of a bite's identity.** A retry may learn the offset after
	/// the first try (absent, then said) or learn a better one, and a bite
	/// refused for that would be stranded on the phone. So a replay is
	/// compared without it: the first stored value stays, and a replay that
	/// differs only here is [`Change::Unchanged`].
	pub offset: Option<&'a str>,
	/// `light`, `standard` or `full`.
	pub mode: Option<&'a str>,
	/// The scenario set's version, a whole number from 1.
	pub catalog: Option<&'a str>,
	/// What part of a team the bite is about (#3049): `offense`, `defense`,
	/// `special-teams` or `coaching` (`game_scenarios::Unit`). Optional; part
	/// of what a replay must match.
	pub unit: Option<&'a str>,
	/// Whose unit (`unitSide`): a team's code as ESPN writes it, 2 to 4
	/// capital letters (`CHI`). Optional, and only with `unit`.
	pub unit_side: Option<&'a str>,
	/// The phone's UTC offset when the bite was said, in east-positive whole
	/// minutes (JavaScript's `-getTimezoneOffset()`), -840 to 840. Only a
	/// bite said with no game known (a `day:YYYY-MM-DD` ref, GWB22) carries
	/// it, and optionally: home places such a bite by `started`, not by
	/// this. Part of what a replay must match.
	pub tz: Option<&'a str>,
}

impl SaidBite<'_> {
	/// The fields said, by their query names.
	fn said(&self) -> impl Iterator<Item = &'static str> + '_ {
		[
			("scenario", self.scenario),
			("how", self.how),
			("seq", self.seq),
			("strip", self.strip),
			("context", self.context),
			("watching", self.watching),
			("started", self.started),
			("offset", self.offset),
			("mode", self.mode),
			("catalog", self.catalog),
			("unit", self.unit),
			("unitSide", self.unit_side),
			("tz", self.tz),
		]
		.into_iter()
		.filter_map(|(field, value)| value.map(|_| field))
	}
}

/// The most characters a bite's strip or context line may hold.
pub const MAX_LINE_CHARS: usize = 500;
/// The most a phone's clock may be off home's, either way: a day.
const MAX_OFFSET_MS: i64 = 86_400_000;
const MAX_SCENARIO_CHARS: usize = 64;
/// The first catalogue version to name units (#3049).
const UNITS_SINCE: i64 = 2;

/// `at` as ISO-8601 UTC to the millisecond, if it is an RFC 3339 instant.
pub(crate) fn instant(at: &str) -> Option<String> {
	DateTime::parse_from_rfc3339(at)
		.ok()
		.map(|at| at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// A content type's container without its parameters (`audio/webm;codecs=opus`
/// is `audio/webm`), if it is one the transcriber reads.
fn container(content_type: &str) -> Option<&'static str> {
	let base = content_type.split(';').next().unwrap_or_default().trim();
	CONTENT_TYPES.into_iter().find(|known| known.eq_ignore_ascii_case(base))
}

/// The names under `/voice-notes/` that are routes of their own, never a
/// note's id: `PUT /voice-notes/on-drive` reaches the `GET` route of that
/// name, not a note's, and so do `PUT /voice-notes/kept`,
/// `DELETE /voice-notes/deleted` and `PUT /voice-notes/conveyor`. `file_host`'s `handlers::voice` tests that
/// every such route is named here.
const ROUTE_NAMES: [&str; 6] = ["on-drive", "kept", "deleted", "takes", "conveyor", "attention"];

/// Whether `id` reads as a note's id, as [`describe`] takes one: a name, and
/// not one of [`ROUTE_NAMES`].
#[must_use]
pub fn is_note_id(id: &str) -> bool {
	is_name(id, MAX_ID_CHARS) && !ROUTE_NAMES.contains(&id)
}

/// Whether `of_ref` names what a [`Of::RustRound`] note is said for: a card
/// of a round, or a ticket, point, paste, opening question, friction, focus or
/// reflection on a reading of a week.
///
/// - **A card:** `<round>:<card>`, or `<round>:<card>:<note>` on a refine
///   card, `<note>` the earlier note's id (which may itself hold `:`): a
///   refine's new take names the note it refines, so the pair is home's
///   record. The round and card are ids as a round has them
///   (`rust_round_repo::round::is_slug`).
/// - **A ticket** (RR13, paulgsc/some-ui#2688): `<week>:<ticket>`, like
///   `2026-w46:QM-311`, the week's id and the ticket's key as a week has them
///   (`rust_round_repo::week::is_week_id`, `is_ticket_key`). A ticket's key
///   holds a capital and a slug never does, so no ref reads as both.
/// - **A point of a ticket** (RR24, paulgsc/some-ui#3248): `<week>:<ticket>:<n>`,
///   like `2026-w46:QM-311:2`, the take for the ticket's second speak-to
///   point, counted from 1 ([`is_point`]). The point is read from the `ref`,
///   never from what was said; `<week>:<ticket>` stays the take for the whole
///   ticket.
/// - **An error pasted from the owner's own code** (RR13, paulgsc/some-ui#2504):
///   `<week>:PASTE:<at>`, like `2026-w46:PASTE:2026-11-09T17:04:00.000Z`, the
///   week it was pasted in and when, as an instant to the millisecond in UTC
///   (the form [`instant`] gives). `PASTE` is neither a slug nor a ticket's
///   key, so it reads as neither.
///
/// - **Friction at a step of a ticket** (RR33, paulgsc/some-ui#4055, C2551):
///   `<week>:<ticket>:<step>:friction`, like `2026-w46:QM-311:academy:friction`,
///   what is in the way at that step of the ticket's flow, one of
///   [`FRICTION_STEPS`]; a ticket has no whole-ticket or per-fork friction.
///   Several takes may share one, each its own note. It is never an answer: no answer's `ref` ends in
///   [`FRICTION`], so a send naming one is refused
///   (`rust_round_repo::sent::take_refs`), and the week's record lists it on
///   its own ([`week_takes`]).
///
/// - **What to focus on next** (RR34, paulgsc/some-ui#4056):
///   `<week>:FOCUS:<at>`, like `2026-w46:FOCUS:2026-11-09T17:04:00.000Z`, the
///   week it was said in and the moment the phone names it by, in the
///   paste's form ([`instant`]). It is never an answer: no answer's `ref`
///   names [`FOCUS`], so a send naming one is refused, and the week's record
///   lists it on its own ([`week_takes`]). `FOCUS` is neither a slug nor a
///   ticket's key, so it reads as neither.
///
/// - **A reflection said on a reading** (RR40, paulgsc/some-ui#4156):
///   `<week>:<ticket>:reading:<n>:<at>`, like
///   `2027-w02:RR-101:reading:2:2027-01-12T17:04:00.000Z`: the reading's place
///   in its ticket, from 1 and counted as a point is ([`is_point`]), and when
///   the take was started, in the paste's form ([`instant`]), which makes each
///   reflection its own. Shape only: whether the ticket has that reading is
///   not checked, as a friction's ticket isn't. It is never an answer: no
///   answer's `ref` names [`READING`], so a send naming one is refused, and
///   the week's record lists it on its own ([`week_takes`]).
///
/// - **An answer to a week's opening question** (paulgsc/some-ui#3269, C736):
///   `<week>:opening:<n>`, like `2026-w47:opening:2`, n from 1 to 3, the
///   week it was said in. A card's ref never reads as one: a round named
///   like a week with a card named `opening` is refused.
///
/// Both sit within the rule every `ref` meets, which [`describe`] checks too.
#[must_use]
pub fn is_rust_round_ref(of_ref: &str) -> bool {
	let mut parts = of_ref.splitn(3, ':');
	let (Some(first), Some(second)) = (parts.next(), parts.next()) else {
		return false;
	};
	let rest = parts.next();
	let opening = is_week_id(first) && second == OPENING;
	let card = !opening && is_slug(first) && is_slug(second) && rest.is_none_or(is_note_id);
	let ticket = is_week_id(first) && is_ticket_key(second) && rest.is_none_or(|rest| is_point(rest) || friction_step(rest).is_some() || reading_said(rest).is_some());
	let paste = is_week_id(first) && (second == PASTE || second == FOCUS) && rest.is_some_and(|at| instant(at).as_deref() == Some(at));
	let answer = opening && rest.is_some_and(is_opening_question);
	card || ticket || paste || answer
}

/// The second part of an opening answer's `ref` ([`is_rust_round_ref`]).
pub const OPENING: &str = "opening";

/// The last part of a friction take's `ref` ([`is_rust_round_ref`], RR33).
pub const FRICTION: &str = "friction";

/// The steps of a ticket's flow friction may be said at (RR33): reading
/// it, its academy, and speaking to it. The phone's routine reads `step` as
/// this same closed set.
pub const FRICTION_STEPS: [&str; 3] = ["read", "academy", "voice"];

/// The step `rest`, what follows a ticket in a `ref`, names when it is
/// `<step>:friction`, as one of [`FRICTION_STEPS`].
fn friction_step(rest: &str) -> Option<&'static str> {
	let (step, last) = rest.split_once(':')?;
	if last != FRICTION {
		return None;
	}
	FRICTION_STEPS.into_iter().find(|known| *known == step)
}

/// The ticket and step a friction take's `ref` names in `week`
/// (`<week>:<ticket>:<step>:friction`, RR33), or `None` for any other `ref`.
#[must_use]
pub fn friction_of(week: &str, of_ref: &str) -> Option<(String, &'static str)> {
	let rest = of_ref.strip_prefix(week)?.strip_prefix(':')?;
	let (ticket, rest) = rest.split_once(':')?;
	let step = friction_step(rest)?;
	(is_week_id(week) && is_ticket_key(ticket)).then(|| (ticket.to_owned(), step))
}

/// An opening question's number in an answer's `ref`: `1`, `2` or `3`.
#[must_use]
pub fn is_opening_question(part: &str) -> bool {
	matches!(part, "1" | "2" | "3")
}

/// A speak-to point's number in a ticket's `ref`: 1 to 99, no leading zero.
///
/// RR24. A week caps a ticket's points (`SPEAK_TO_MAX` in paulgsc/some-ui's
/// week format); this is only the shape, which the week's send checks
/// against the ticket's own count.
#[must_use]
pub fn is_point(part: &str) -> bool {
	part.parse::<u8>().is_ok_and(|n| (1..=99).contains(&n)) && !part.starts_with('0') && part.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether `of_ref` names what an [`Of::Interview`] take was said for
/// (paulgsc/some-ui#2932, IW1): a question of a session, or a teleprompter
/// card of a session read aloud (paulgsc/some-ui#2936).
///
/// - **An answer:** `<week>:<question>`, like `2026-w47:about-you`.
/// - **A read:** `<week>:read:<card>`, like `2026-w47:read:home-first`.
///
/// The first part names the session (`rust_round_repo::interview::is_session_id`):
/// a week, `YYYY-wNN`, or a real job step's session, `step-mail-18c2f`
/// (paulgsc/some-ui#3844), so `step-mail-18c2f:pay` is an answer. A
/// question and a card are slugs (`rust_round_repo::round::is_slug`). A
/// question is never named [`READ`], so no answer's `ref` reads as the start
/// of a read's.
#[must_use]
pub fn is_interview_ref(of_ref: &str) -> bool {
	let mut parts = of_ref.splitn(3, ':');
	let (Some(week), Some(second)) = (parts.next(), parts.next()) else {
		return false;
	};
	if !is_session_id(week) {
		return false;
	}
	parts.next().map_or_else(|| is_slug(second) && second != READ, |card| second == READ && is_slug(card))
}

/// The second part of a teleprompter read's `ref` ([`is_interview_ref`]).
const READ: &str = "read";

/// The second part of a pasted error's `ref` ([`is_rust_round_ref`]).
const PASTE: &str = "PASTE";

/// The second part of a focus take's `ref` ([`is_rust_round_ref`], RR34).
pub const FOCUS: &str = "FOCUS";

/// The moment a focus take's `ref` names in `week` (`<week>:FOCUS:<at>`,
/// RR34), or `None` for any other `ref`.
#[must_use]
pub fn focus_of(week: &str, of_ref: &str) -> Option<String> {
	let at = of_ref.strip_prefix(week)?.strip_prefix(':')?.strip_prefix(FOCUS)?.strip_prefix(':')?;
	(is_week_id(week) && instant(at).as_deref() == Some(at)).then(|| at.to_owned())
}

/// The third part of a reflection's `ref` ([`is_rust_round_ref`], RR40).
pub const READING: &str = "reading";

/// The reading and the moment `rest`, what follows a ticket in a `ref`,
/// names when it is `reading:<n>:<at>`.
fn reading_said(rest: &str) -> Option<(u8, &str)> {
	let (n, at) = rest.strip_prefix(READING)?.strip_prefix(':')?.split_once(':')?;
	if !is_point(n) || instant(at).as_deref() != Some(at) {
		return None;
	}
	// `is_point` read it as a number already.
	let Ok(n) = n.parse() else {
		return None;
	};
	Some((n, at))
}

/// The ticket, reading and moment a reflection's `ref` names in `week`
/// (`<week>:<ticket>:reading:<n>:<at>`, RR40), or `None` for any other `ref`.
#[must_use]
pub fn reflection_of(week: &str, of_ref: &str) -> Option<(String, u8, String)> {
	let rest = of_ref.strip_prefix(week)?.strip_prefix(':')?;
	let (ticket, rest) = rest.split_once(':')?;
	let (reading, at) = reading_said(rest)?;
	(is_week_id(week) && is_ticket_key(ticket)).then(|| (ticket.to_owned(), reading, at.to_owned()))
}

/// What a game bite said with no game known starts its `ref` with
/// (paulgsc/some-ui#3721, GWB22): `day:YYYY-MM-DD`.
pub const DAY: &str = "day:";

/// The day a game bite's `ref` names, when it is `day:YYYY-MM-DD` with a
/// real calendar date.
///
/// That is a bite said with no game known (GWB22). The day is
/// the phone's own, a hint only: home places such a bite by when it was
/// said, in whatever game was in play then, of any day.
#[must_use]
pub fn day_of(of_ref: &str) -> Option<chrono::NaiveDate> {
	date_of(of_ref.strip_prefix(DAY)?)
}

/// The real calendar date `text` is, as `YYYY-MM-DD` and nothing else, in
/// the years 2000 to 2100: a game bite's day ([`day_of`]) and a day note's
/// `ref` ([`Of::Day`]) alike.
#[must_use]
pub fn date_of(text: &str) -> Option<chrono::NaiveDate> {
	let date = text.as_bytes();
	let [y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2] = *date else {
		return None;
	};
	let digits = [y1, y2, y3, y4, m1, m2, d1, d2];
	if !digits.iter().all(u8::is_ascii_digit) {
		return None;
	}
	// At most four digits each, so no sum overflows.
	let number = |part: &[u8]| part.iter().fold(0_u32, |n, digit| n * 10 + u32::from(digit - b'0'));
	let year = digits[..4].iter().fold(0_i32, |n, digit| n * 10 + i32::from(digit - b'0'));
	// A day a note could be said on: none before 2000 or after 2100.
	if !(2000..=2100).contains(&year) {
		return None;
	}
	chrono::NaiveDate::from_ymd_opt(year, number(&digits[4..6]), number(&digits[6..]))
}

/// Whether `of_ref` names what a game bite was said about: ESPN's event id
/// (one or more ASCII digits), or a day ([`day_of`]) for a bite said with no
/// game known (GWB22).
#[must_use]
pub fn is_game_ref(of_ref: &str) -> bool {
	(!of_ref.is_empty() && of_ref.bytes().all(|byte| byte.is_ascii_digit())) || day_of(of_ref).is_some()
}

/// The most minutes a phone's UTC offset may be either way: UTC+14 to
/// UTC-14, which spans every zone in use.
const MAX_TZ_MINUTES: i64 = 840;

/// Whether `text` is a non-empty name of at most `max` characters, each a
/// letter, digit, `-`, `_`, `.` or `:`, as the phone's ids and stamps are.
fn is_name(text: &str, max: usize) -> bool {
	!text.is_empty() && text.chars().count() <= max && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

/// `text` as a whole number of at most `max`, if it is one: ASCII digits
/// only, with a leading `-` when `signed`.
fn whole(text: &str, signed: bool, max: i64) -> Option<i64> {
	let digits = if signed { text.strip_prefix('-').unwrap_or(text) } else { text };
	if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
		return None;
	}
	let value: i64 = text.parse().ok()?;
	(-max..=max).contains(&value).then_some(value)
}

/// Whether `text` is a line of at most [`MAX_LINE_CHARS`] characters, none a
/// control character.
fn is_line(text: &str) -> bool {
	text.chars().count() <= MAX_LINE_CHARS && !text.chars().any(char::is_control)
}

/// A bite's unit and whose, as the phone sent them (#3049).
///
/// Catalogue 1 names no units: a bite said under it is about none. A unit
/// with no side is about no one team (halftime's coaching, or the owner
/// clearing the side), whatever the unit; a side always names its unit.
fn describe_unit(unit: Option<&str>, side: Option<&str>, catalog: Option<i64>, problems: &mut Vec<Problem>) -> (Option<game_scenarios::Unit>, Option<String>) {
	let named = unit.and_then(|unit| {
		let parsed = game_scenarios::Unit::named(unit);
		if parsed.is_none() {
			problems.push(("unit", "not what a bite is about: offense, defense, special-teams or coaching"));
		} else if catalog.is_some_and(|catalog| catalog < UNITS_SINCE) {
			problems.push(("unit", "catalogue 1 names no units"));
			return None;
		}
		parsed
	});
	let side = side.and_then(|side| {
		if !is_team(side) {
			problems.push(("unitSide", "not a team's code: 2 to 4 capital letters"));
			None
		} else if unit.is_none() {
			problems.push(("unitSide", "a team's unit names the unit"));
			None
		} else {
			Some(side.to_owned())
		}
	});
	(named, side)
}

/// The bite the phone `said`, or `None` with its problems pushed.
///
/// `day` is whether the note's `ref` names a day (GWB22): only such a bite
/// may say `tz`.
fn describe_bite(said: SaidBite<'_>, day: bool, problems: &mut Vec<Problem>) -> Option<Bite> {
	let before = problems.len();
	let how = said.how.and_then(How::named);
	if how.is_none() {
		problems.push(("how", "not how a bite was said: offered, just-happened, said-first or every-scenario"));
	}
	let scenario = match (how, said.scenario) {
		(Some(How::SaidFirst) | None, None) => None,
		(_, Some(scenario)) if is_name(scenario, MAX_SCENARIO_CHARS) => Some(scenario.to_owned()),
		(_, Some(_)) => {
			problems.push(("scenario", "not a scenario id: 1 to 64 letters, digits, '-', '_', '.' or ':'"));
			None
		}
		(Some(_), None) => {
			problems.push(("scenario", "missing: a bite not said first names its scenario"));
			None
		}
	};
	let seq = said.seq.and_then(|seq| {
		let parsed = whole(seq, false, i64::from(u32::MAX));
		if parsed.is_none() {
			problems.push(("seq", "not an offer's number: a whole number from 0"));
		}
		parsed
	});
	let strip = said.strip.filter(|strip| is_line(strip));
	if strip.is_none() {
		problems.push(("strip", "not the live strip: at most 500 characters, no control characters"));
	}
	// An empty context is no context: a bite is never refused for it.
	let context = match said.context.filter(|context| !context.is_empty()) {
		None => None,
		Some(context) if is_line(context) => Some(context.to_owned()),
		Some(_) => {
			problems.push(("context", "not a context line: at most 500 characters, no control characters"));
			None
		}
	};
	let watching = match said.watching {
		Some("1") => Some(true),
		Some("0") => Some(false),
		_ => None,
	};
	if watching.is_none() {
		problems.push(("watching", "not 1 (watching) or 0 (not)"));
	}
	let started = said.started.and_then(instant);
	if started.is_none() {
		problems.push(("started", "not an RFC 3339 instant"));
	}
	let offset = said.offset.and_then(|offset| {
		let parsed = whole(offset, true, MAX_OFFSET_MS);
		if parsed.is_none() {
			problems.push(("offset", "not a clock offset: whole milliseconds, at most a day either way"));
		}
		parsed
	});
	let mode = said.mode.and_then(Mode::named);
	if mode.is_none() {
		problems.push(("mode", "not a mode: light, standard or full"));
	}
	let catalog = said.catalog.and_then(|catalog| whole(catalog, false, i64::from(u32::MAX))).filter(|catalog| *catalog >= 1);
	if catalog.is_none() {
		problems.push(("catalog", "not a catalogue version: a whole number from 1"));
	}
	let (unit, unit_side) = describe_unit(said.unit, said.unit_side, catalog, problems);
	let tz = said.tz.and_then(|tz| {
		let parsed = whole(tz, true, MAX_TZ_MINUTES);
		if !day {
			problems.push(("tz", "only a bite said with no game known (a day: ref) says its UTC offset"));
			return None;
		}
		if parsed.is_none() {
			problems.push(("tz", "not a UTC offset: whole minutes east of UTC, -840 to 840"));
		}
		parsed
	});
	match (how, strip, watching, started, mode, catalog) {
		(Some(how), Some(strip), Some(watching), Some(started), Some(mode), Some(catalog)) if problems.len() == before => Some(Bite {
			scenario,
			how,
			seq,
			strip: strip.to_owned(),
			context,
			watching,
			started,
			offset,
			mode,
			catalog,
			unit,
			unit_side,
			tz,
		}),
		_ => None,
	}
}

/// A team's code as ESPN writes it: 2 to 4 capital letters (`SF`, `CHI`,
/// `WSH`).
fn is_team(code: &str) -> bool {
	(2..=4).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_uppercase())
}

/// The note `body` is, as the phone `said`, under id `id`; or every problem
/// with it, by field.
///
/// # Errors
/// Every refused field: `id`, `of`, `ref`, `at`, `contentType` or `body`,
/// then, for a game bite, any of its fields that is missing or wrong, or, for
/// any other note, each bite field said at all (only a game bite carries one).
pub fn describe(id: &str, said: Said<'_>, body: &[u8]) -> Result<Note, Vec<Problem>> {
	let mut problems: Vec<Problem> = Vec::new();
	if !is_note_id(id) {
		problems.push(("id", "not a note id: 1 to 64 letters, digits, '-', '_', '.' or ':', and not on-drive or kept"));
	}
	let of = said.of.and_then(Of::named);
	if of.is_none() {
		problems.push((
			"of",
			"not what a note is said for: reflection, jobs, scene, game, studio, soundbite, lens, leetype, rust-round, interview, hunch or day",
		));
	}
	let of_ref = said.of_ref.filter(|of_ref| is_name(of_ref, MAX_REF_CHARS));
	if of_ref.is_none() {
		problems.push(("ref", "not which one: 1 to 200 letters, digits, '-', '_', '.' or ':'"));
	}
	let of_ref = match (of, of_ref) {
		(Some(Of::RustRound), Some(of_ref)) if !is_rust_round_ref(of_ref) => {
			problems.push((
				"ref",
				"not what a Rust Rounds note answers: <round>:<card>, <round>:<card>:<note> on a refine card, <week>:<ticket>, <week>:<ticket>:<n>, <week>:<ticket>:<step>:friction, <week>:opening:<n>, <week>:<ticket>:reading:<n>:<at>, <week>:PASTE:<at>, or <week>:FOCUS:<at>",
			));
			None
		}
		(Some(Of::Interview), Some(of_ref)) if !is_interview_ref(of_ref) => {
			problems.push(("ref", "not what an interview take is said for: <week>:<question> or <week>:read:<card>"));
			None
		}
		(Some(Of::Hunch), Some(of_ref)) if !is_name(of_ref, MAX_ID_CHARS) => {
			problems.push(("ref", "not the hunch's name: 1 to 64 letters, digits, '-', '_', '.' or ':'"));
			None
		}
		(Some(Of::Day), Some(of_ref)) if date_of(of_ref).is_none() => {
			problems.push(("ref", "not the day it is about: YYYY-MM-DD"));
			None
		}
		(Some(Of::Game), Some(of_ref)) if !is_game_ref(of_ref) => {
			problems.push(("ref", "not what a game bite is about: ESPN's event id (digits), or day:YYYY-MM-DD"));
			None
		}
		(_, of_ref) => of_ref,
	};
	let at = said.at.and_then(instant);
	if at.is_none() {
		problems.push(("at", "not an RFC 3339 instant"));
	}
	let content_type = said.content_type.and_then(container);
	if content_type.is_none() {
		problems.push(("contentType", "not audio/webm, audio/ogg or audio/mp4"));
	}
	if body.is_empty() {
		problems.push(("body", "empty: a note holds audio"));
	} else if body.len() > NOTE_CEILING {
		problems.push(("body", "larger than a note may be (1 MiB)"));
	}
	let size = i64::try_from(body.len()).ok();
	let bite = match of {
		Some(Of::Game) => describe_bite(said.bite, said.of_ref.is_some_and(|of_ref| day_of(of_ref).is_some()), &mut problems),
		Some(_) => {
			for field in said.bite.said() {
				problems.push((field, "not said for a game: only a game bite carries it"));
			}
			None
		}
		None => None,
	};
	match (of, of_ref, at, content_type, size) {
		(Some(of), Some(of_ref), Some(at), Some(content_type), Some(size)) if problems.is_empty() => Ok(Note {
			id: id.to_owned(),
			of,
			of_ref: of_ref.to_owned(),
			at,
			content_type,
			size,
			sha256: hex::encode(Sha256::digest(body)),
			bite,
		}),
		_ => Err(problems),
	}
}

/// What a put did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
	/// Home did not hold it: it is stored now.
	Added,
	/// Home already holds this very note: nothing written.
	Unchanged,
}

impl Change {
	/// The wire name.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Added => "added",
			Self::Unchanged => "unchanged",
		}
	}
}

/// Why a put wrote nothing.
#[derive(Debug)]
pub enum VoiceError {
	/// The id already holds a different note, which is never replaced.
	Rewritten,
	/// A stored description this crate wrote does not read back.
	Unreadable,
	Storage(sqlx::Error),
}

impl std::fmt::Display for VoiceError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Rewritten => f.write_str(REWRITTEN),
			Self::Unreadable => f.write_str("a stored voice note does not read back"),
			Self::Storage(err) => write!(f, "database error: {err}"),
		}
	}
}

impl std::error::Error for VoiceError {}

impl From<sqlx::Error> for VoiceError {
	fn from(err: sqlx::Error) -> Self {
		Self::Storage(err)
	}
}

/// Whether `subject` holds note `note_id` now: false once it left with the
/// account or was deleted for good from My data ([`delete`]). Read it in the
/// transaction that acts on the answer.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn holds(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<bool, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT EXISTS (SELECT 1 FROM voice_note WHERE subject_id = ?1 AND note_id = ?2) AS "held!: bool""#,
		subject,
		note_id
	)
	.fetch_one(&mut *conn)
	.await
}

/// What home holds about a note, whatever it was said for: what a reader
/// that names a take by its id alone (a cards essay's spoken card, WALK7,
/// paulgsc/server#1052) hands on beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteHead {
	/// What it was said for, as stored ([`Of::as_str`]).
	pub of_kind: String,
	pub of_ref: String,
	/// When the phone recorded it.
	pub recorded_at: String,
	/// One of [`CONTENT_TYPES`].
	pub content_type: &'static str,
}

/// The head of `subject`'s note `note_id`, of any kind, while its audio is
/// held; `None` for a note the subject does not hold, another subject's
/// included, and for one whose recording was let go.
///
/// # Errors
/// [`VoiceError::Unreadable`] for a held container this crate would not have
/// written, and [`VoiceError::Storage`] for any `sqlx` failure.
pub async fn note_head(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Option<NoteHead>, VoiceError> {
	let row = sqlx::query!(
		"SELECT note.of_kind, note.of_ref, note.recorded_at, note.content_type FROM voice_note AS note
		 WHERE note.subject_id = ?1 AND note.note_id = ?2
		   AND EXISTS (SELECT 1 FROM voice_note_audio AS audio WHERE audio.subject_id = note.subject_id AND audio.note_id = note.note_id)",
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?;
	row
		.map(|row| {
			Ok(NoteHead {
				of_kind: row.of_kind,
				of_ref: row.of_ref,
				recorded_at: row.recorded_at,
				content_type: container(&row.content_type).ok_or(VoiceError::Unreadable)?,
			})
		})
		.transpose()
}

/// The `ref` of `subject`'s note `note_id`, when home holds it.
///
/// `Some(None)` when it is said for another kind than `of`, `None` when home
/// does not hold it. Read it in the transaction that acts on the answer.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn ref_of(conn: &mut SqliteConnection, subject: &str, note_id: &str, of: Of) -> Result<Option<Option<String>>, sqlx::Error> {
	let row = sqlx::query!("SELECT of_kind, of_ref FROM voice_note WHERE subject_id = ?1 AND note_id = ?2", subject, note_id)
		.fetch_optional(&mut *conn)
		.await?;
	Ok(row.map(|row| (row.of_kind == of.as_str()).then_some(row.of_ref)))
}

/// A friction take of a week (RR33, paulgsc/some-ui#4055), as [`week_takes`]
/// reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Friction {
	/// The ticket its `ref` names.
	pub ticket: String,
	/// The step of the ticket's flow its `ref` names, one of [`FRICTION_STEPS`].
	pub step: &'static str,
	/// The take's voice-note id.
	pub take: String,
	/// When the phone recorded it.
	pub recorded_at: String,
}

/// A focus take of a week (RR34, paulgsc/some-ui#4056), as [`week_takes`]
/// reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Focus {
	/// The moment its `ref` names, which the phone and the routine match it by.
	pub at: String,
	/// The take's voice-note id.
	pub take: String,
	/// When the phone recorded it.
	pub recorded_at: String,
}

/// A reflection said on a reading of a week (RR40, paulgsc/some-ui#4156), as
/// [`week_takes`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reflection {
	/// The ticket its `ref` names.
	pub ticket: String,
	/// The reading's place in its ticket, from 1.
	pub reading: u8,
	/// The moment its `ref` names: when the take was started.
	pub at: String,
	/// The take's voice-note id.
	pub take: String,
	/// When the phone recorded it.
	pub recorded_at: String,
}

/// The takes of a week that answer nothing, as [`week_takes`] reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WeekTakes {
	/// Its friction takes (RR33).
	pub friction: Vec<Friction>,
	/// Its focus takes (RR34).
	pub focus: Vec<Focus>,
	/// Its reflections on readings (RR40).
	pub reflections: Vec<Reflection>,
}

/// Every friction take (RR33), focus take (RR34) and reflection (RR40)
/// `subject` holds said in `week`.
///
/// A friction take is an [`Of::RustRound`] note whose `ref` is
/// `<week>:<ticket>:<step>:friction` ([`friction_of`]), a focus take one
/// whose `ref` is `<week>:FOCUS:<at>` ([`focus_of`]), a reflection one whose
/// `ref` is `<week>:<ticket>:reading:<n>:<at>` ([`reflection_of`]). Each list
/// is in the order they were recorded (as instants, then by id for a tie).
///
/// A note deleted from My data is no longer held, so it is not listed. It
/// reads the notes, never a send: a take said after the week's deadline
/// is listed as any other. One range of `voice_note_by_ref`, filtered on
/// the subject, as `interview`'s week read is.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn week_takes(conn: &mut SqliteConnection, subject: &str, week: &str) -> Result<WeekTakes, sqlx::Error> {
	let of = Of::RustRound.as_str();
	// Every ref of the week, and no other: `:` sorts just before `;`.
	let from = String::from(week) + ":";
	let to = String::from(week) + ";";
	let notes = sqlx::query!(
		r#"SELECT note_id AS "note_id!", of_ref AS "of_ref!", recorded_at AS "recorded_at!"
		   FROM voice_note
		   WHERE of_kind = ?1 AND of_ref >= ?2 AND of_ref < ?3 AND subject_id = ?4"#,
		of,
		from,
		to,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	let mut takes = WeekTakes::default();
	for note in notes {
		if let Some((ticket, step)) = friction_of(week, &note.of_ref) {
			takes.friction.push(Friction {
				ticket,
				step,
				take: note.note_id,
				recorded_at: note.recorded_at,
			});
		} else if let Some(at) = focus_of(week, &note.of_ref) {
			takes.focus.push(Focus {
				at,
				take: note.note_id,
				recorded_at: note.recorded_at,
			});
		} else if let Some((ticket, reading, at)) = reflection_of(week, &note.of_ref) {
			takes.reflections.push(Reflection {
				ticket,
				reading,
				at,
				take: note.note_id,
				recorded_at: note.recorded_at,
			});
		}
	}
	let order = |take: &str, at: &str| (rust_round_repo::time_order_key(at), take.to_owned());
	takes.friction.sort_by_key(|each| order(&each.take, &each.recorded_at));
	takes.focus.sort_by_key(|each| order(&each.take, &each.recorded_at));
	takes.reflections.sort_by_key(|each| order(&each.take, &each.recorded_at));
	Ok(takes)
}

/// What [`VoiceError::Rewritten`] says.
pub const REWRITTEN: &str = "this note id already holds a different note: voice notes are append-only";

/// Stores `note`, whose bytes are `body`, for `subject` as of `now`: its
/// description and its audio together.
///
/// Run it in a `BEGIN IMMEDIATE` transaction, so the read that decides and
/// both writes see one snapshot, and land together or not at all.
///
/// # Errors
/// [`VoiceError::Rewritten`] when the note's id already holds other bytes or
/// another description (a bite's offset aside: see [`SaidBite::offset`]),
/// [`VoiceError::Unreadable`] for a held description
/// that does not read back, and [`VoiceError::Storage`] for any `sqlx`
/// failure. A refusal is decided before anything is written.
pub async fn put_note(conn: &mut SqliteConnection, subject: &str, note: &Note, body: &[u8], now: &str) -> Result<Change, VoiceError> {
	let standing = sqlx::query!(
		r#"SELECT of_kind, of_ref, recorded_at, content_type, size, sha256 FROM voice_note WHERE subject_id = ?1 AND note_id = ?2"#,
		subject,
		note.id
	)
	.fetch_optional(&mut *conn)
	.await?;
	if let Some(standing) = standing {
		let of = Of::named(&standing.of_kind).ok_or(VoiceError::Unreadable)?;
		let bite = if of == Of::Game {
			let mut held = held_bite(conn, subject, &note.id).await?;
			// The offset is no part of a bite's identity (`SaidBite::offset`):
			// the stored one stays, and a replay is compared without it.
			if let Some(said) = &note.bite {
				held.offset = said.offset;
			}
			Some(held)
		} else {
			None
		};
		let held = Note {
			id: note.id.clone(),
			of,
			of_ref: standing.of_ref,
			at: standing.recorded_at,
			content_type: container(&standing.content_type).ok_or(VoiceError::Unreadable)?,
			size: standing.size,
			sha256: standing.sha256,
			bite,
		};
		return if held == *note { Ok(Change::Unchanged) } else { Err(VoiceError::Rewritten) };
	}
	let of = note.of.as_str();
	sqlx::query!(
		"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
		 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
		subject,
		note.id,
		of,
		note.of_ref,
		note.at,
		note.content_type,
		note.size,
		note.sha256,
		now
	)
	.execute(&mut *conn)
	.await?;
	sqlx::query!("INSERT INTO voice_note_audio (subject_id, note_id, body) VALUES (?1, ?2, ?3)", subject, note.id, body)
		.execute(&mut *conn)
		.await?;
	if let Some(bite) = &note.bite {
		let (how, mode, watching) = (bite.how.as_str(), bite.mode.as_str(), i64::from(bite.watching));
		let unit = bite.unit.map(game_scenarios::Unit::as_str);
		sqlx::query!(
			"INSERT INTO game_bite (subject_id, note_id, scenario_id, how, offer_seq, live_strip, context_line, watching,
			                        started_at, clock_offset_ms, mode, catalog_version, unit, unit_side, tz_minutes)
			 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
			subject,
			note.id,
			bite.scenario,
			how,
			bite.seq,
			bite.strip,
			bite.context,
			watching,
			bite.started,
			bite.offset,
			mode,
			bite.catalog,
			unit,
			bite.unit_side,
			bite.tz
		)
		.execute(&mut *conn)
		.await?;
	}
	if note.of == Of::Studio {
		on_drive::match_take(conn, subject, &note.id, &note.sha256, &note.at, now).await?;
	}
	Ok(Change::Added)
}

/// The kinds of note whose audio home gives back to the owner's paired
/// phone, and why each:
///
/// - [`Of::RustRound`]: a refine card plays an earlier note the phone let go
///   once home held it (the owner's D4 on paulgsc/some-ui#2237, 2026-10-29).
/// - [`Of::Studio`]: every take, an idea's spoken answer included, is kept
///   and played from home (the owner's decision 8 on paulgsc/some-ui#2248,
///   2026-11-04; ST32).
/// - [`Of::Interview`]: a week's takes play back in My data, to the paired
///   phone (paulgsc/some-ui#2932, IW1, under the epic paulgsc/some-ui#2931's
///   decisions of 2026-11-13). An essay's render is not this list's: it
///   reads `rust-round` takes only (docs/identity.md invariant 23).
/// - Every other kind: My data plays any recording home keeps to the owner's
///   paired phone, so the owner can hear what they would delete (the owner,
///   2026-11-13, on paulgsc/some-ui#2473 (issuecomment-6861770728), MY-DATA).
///
/// - [`Of::Hunch`]: as every other kind, under the same ruling: a spoken
///   hunch is a recording home keeps (paulgsc/server#1261, KP4).
/// - [`Of::Day`]: as every other kind, under the same ruling: a day said
///   for Clock is a recording home keeps (paulgsc/some-ui#3712, CLK9).
///
/// So every kind is played back, and still only to the note's own subject's
/// paired phone. The kinds are listed one by one, not taken from every
/// [`Of`], so a kind added later is not played back until someone lists it
/// and says why.
pub const PLAYED_BACK: [Of; 12] = [
	Of::Reflection,
	Of::Jobs,
	Of::Scene,
	Of::Game,
	Of::Studio,
	Of::Soundbite,
	Of::Lens,
	Of::Leetype,
	Of::RustRound,
	Of::Interview,
	Of::Hunch,
	Of::Day,
];

/// What home holds of a note's audio short of its bytes: its container and
/// their SHA-256, enough to answer a read that already has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioHead {
	/// One of [`CONTENT_TYPES`].
	pub content_type: &'static str,
	/// The lowercase hex SHA-256 of its bytes, as [`Note::sha256`] has it.
	pub sha256: String,
}

/// The hunch `subject`'s note `note_id` was said for, if it is a spoken one.
///
/// That is a [`Of::Hunch`] note's `ref`, the phone's name for the hunch
/// (paulgsc/server#1261), and when the phone recorded it. `None` for a note
/// of any other kind, or none.
///
/// One read by the note's key. `file_host`'s transcriber reads it in the
/// transaction that keeps a hunch's hearing, to look the words up itself.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn hunch_of(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Option<(String, String)>, VoiceError> {
	let hunch = Of::Hunch.as_str();
	let row = sqlx::query!(
		r#"SELECT of_ref AS "of_ref!: String", recorded_at AS "recorded_at!: String" FROM voice_note
		   WHERE subject_id = ?1 AND note_id = ?2 AND of_kind = ?3"#,
		subject,
		note_id,
		hunch
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(row.map(|row| (row.of_ref, row.recorded_at)))
}

/// The head of `subject`'s note `note_id`'s audio when it is said for `of`.
///
/// `None` for a note the subject does not hold, another subject's included,
/// for one said for anything else, and for one whose recording was let go
/// ([`delete::let_go_audio`]): there is nothing to play. It reads no audio: [`audio_body`]
/// does, under the same filter, only when the bytes are wanted.
///
/// Reads only. With [`audio_body`], its callers are `file_host`'s
/// `handlers::voice` (`GET /api/v1/voice-notes/:id/audio`), which serves the
/// kinds in [`PLAYED_BACK`] only, to a paired phone, and `rust_essays`, which copies a final week's `rust-round` or `interview` takes into its
/// essay's render input on home's drive (docs/identity.md invariant 23's one
/// named exception).
///
/// # Errors
/// [`VoiceError::Unreadable`] for a held container this crate would not have
/// written, and [`VoiceError::Storage`] for any `sqlx` failure.
pub async fn audio_head(conn: &mut SqliteConnection, subject: &str, note_id: &str, of: Of) -> Result<Option<AudioHead>, VoiceError> {
	let of = of.as_str();
	let row = sqlx::query!(
		"SELECT note.content_type, note.sha256 FROM voice_note AS note
		 WHERE note.subject_id = ?1 AND note.note_id = ?2 AND note.of_kind = ?3
		   AND EXISTS (SELECT 1 FROM voice_note_audio AS audio WHERE audio.subject_id = note.subject_id AND audio.note_id = note.note_id)",
		subject,
		note_id,
		of
	)
	.fetch_optional(&mut *conn)
	.await?;
	row
		.map(|row| {
			Ok(AudioHead {
				content_type: container(&row.content_type).ok_or(VoiceError::Unreadable)?,
				sha256: row.sha256,
			})
		})
		.transpose()
}

/// The bytes of `subject`'s note `note_id`'s audio as the phone sent them,
/// when it is said for `of`; `None` as [`audio_head`] has it.
///
/// # Errors
/// [`VoiceError::Storage`] for any `sqlx` failure.
pub async fn audio_body(conn: &mut SqliteConnection, subject: &str, note_id: &str, of: Of) -> Result<Option<Vec<u8>>, VoiceError> {
	let of = of.as_str();
	let body = sqlx::query_scalar!(
		r#"SELECT audio.body
		   FROM voice_note AS note
		   JOIN voice_note_audio AS audio ON audio.subject_id = note.subject_id AND audio.note_id = note.note_id
		   WHERE note.subject_id = ?1 AND note.note_id = ?2 AND note.of_kind = ?3"#,
		subject,
		note_id,
		of
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(body)
}

/// The bite held beside `subject`'s game note `note_id`.
///
/// # Errors
/// [`VoiceError::Unreadable`] when the note has no bite, or one that does not
/// read back as this crate wrote it, and [`VoiceError::Storage`] for any
/// `sqlx` failure.
async fn held_bite(conn: &mut SqliteConnection, subject: &str, note_id: &str) -> Result<Bite, VoiceError> {
	let row = sqlx::query!(
		r#"SELECT scenario_id, how, offer_seq, live_strip, context_line, watching, started_at, clock_offset_ms, mode, catalog_version, unit, unit_side,
		          tz_minutes
		   FROM game_bite WHERE subject_id = ?1 AND note_id = ?2"#,
		subject,
		note_id
	)
	.fetch_optional(&mut *conn)
	.await?
	.ok_or(VoiceError::Unreadable)?;
	Ok(Bite {
		scenario: row.scenario_id,
		how: How::named(&row.how).ok_or(VoiceError::Unreadable)?,
		seq: row.offer_seq,
		strip: row.live_strip,
		context: row.context_line,
		watching: row.watching != 0,
		started: row.started_at,
		offset: row.clock_offset_ms,
		mode: Mode::named(&row.mode).ok_or(VoiceError::Unreadable)?,
		catalog: row.catalog_version,
		unit: row.unit.map(|unit| game_scenarios::Unit::named(&unit).ok_or(VoiceError::Unreadable)).transpose()?,
		unit_side: row.unit_side,
		tz: row.tz_minutes,
	})
}

#[cfg(test)]
mod tests {
	use super::{
		audio_body, audio_head, date_of, day_of, describe, focus_of, friction_of, is_game_ref, is_interview_ref, is_note_id, is_rust_round_ref, put_note, reflection_of,
		week_takes, whole, AudioHead, Change, Note, Of, Reflection, Said, SaidBite, VoiceError, MAX_LINE_CHARS, NOTE_CEILING, PLAYED_BACK,
	};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	const PREVIOUS_MIGRATION: i64 = 20_261_023_000_200;
	/// The migration before `game` was a note's kind.
	const BEFORE_GAME: i64 = 20_261_026_000_300;
	/// The migration before a bite said first could keep its scenario.
	const BEFORE_SAID_FIRST_SCENARIO: i64 = 20_261_028_000_200;
	/// The migration before `studio` was a note's kind.
	const BEFORE_STUDIO: i64 = 20_261_029_000_200;
	/// The migration before `soundbite`, `lens` and `leetype` were a note's
	/// kinds: the last before HF5's, whichever story's it is.
	const BEFORE_TAKES: i64 = 20_261_101_000_400;
	/// The migration before `rust-round` was a note's kind.
	const BEFORE_RUST_ROUND: i64 = 20_261_101_002_600;
	/// The migration before `hunch` was a note's kind
	/// (`20261127000200_add_hunch_to_voice_note`).
	const BEFORE_HUNCH: i64 = 20_261_127_000_100;
	/// The migration before `voice_note`'s last rebuild (C1893).
	const BEFORE_TYPE_HOLDS_KINDS: i64 = 20_261_207_000_800;
	/// The last migration before it to touch `voice_note`: the precedent.
	const HUNCH: i64 = 20_261_127_000_200;
	/// The migration before `interview` was a note's kind.
	const BEFORE_INTERVIEW: i64 = 20_261_113_000_500;
	const NOW: &str = "2026-10-25T03:00:00.000Z";
	const A: &str = "subject-a";
	const B: &str = "subject-b";

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	/// `on-drive`, `kept` and `deleted` are routes' names under
	/// `/voice-notes/`, so never a note's id, though each reads as one; a
	/// name that only starts with one is one.
	#[test]
	fn a_route_name_is_not_a_note_id() {
		for name in ["on-drive", "kept", "deleted"] {
			assert!(!is_note_id(name), "{name}");
			let refused = describe(name, said(NOW), b"frames").unwrap_err();
			assert_eq!(refused.iter().map(|(field, _)| *field).collect::<Vec<_>>(), ["id"]);
		}
		assert!(is_note_id("on-drive-2") && is_note_id("kept-1") && is_note_id("deleted-3") && is_note_id("t1"));
	}

	fn said(at: &str) -> Said<'_> {
		Said {
			of: Some("reflection"),
			of_ref: Some("session-7f2a"),
			at: Some(at),
			content_type: Some("audio/webm;codecs=opus"),
			bite: SaidBite::default(),
		}
	}

	/// What the phone says about a bite on game `401772981`, every field said.
	fn said_bite() -> SaidBite<'static> {
		SaidBite {
			scenario: Some("in.third-long"),
			how: Some("offered"),
			seq: Some("12"),
			strip: Some("KC 17 – BUF 14 · Q3 4:12 · 3rd & 8 at BUF 41 ✓"),
			context: Some("Mahomes 9/14 on third down"),
			watching: Some("1"),
			started: Some("2026-10-26T13:41:07.250-07:00"),
			offset: Some("-1350"),
			mode: Some("standard"),
			catalog: Some("2"),
			unit: Some("defense"),
			unit_side: Some("BUF"),
			tz: None,
		}
	}

	/// `bite` with no unit, as a phone from before #3049 says it.
	fn without_unit(bite: SaidBite<'_>) -> SaidBite<'_> {
		SaidBite {
			unit: None,
			unit_side: None,
			..bite
		}
	}

	fn said_game(bite: SaidBite<'_>) -> Said<'_> {
		Said {
			of: Some("game"),
			of_ref: Some("401772981"),
			at: Some("2026-10-26T13:41:09-07:00"),
			content_type: Some("audio/mp4"),
			bite,
		}
	}

	fn game(id: &str, body: &[u8]) -> Note {
		describe(id, said_game(said_bite()), body).unwrap()
	}

	/// What the phone says about take 2 of shot 3 of a Studio project.
	fn said_studio(of_ref: &str) -> Said<'_> {
		Said {
			of: Some("studio"),
			of_ref: Some(of_ref),
			at: Some("2026-10-30T18:20:00Z"),
			content_type: Some("audio/mp4"),
			bite: SaidBite::default(),
		}
	}

	fn take(id: &str, body: &[u8]) -> Note {
		describe(id, said_studio("build-journal-ep04:s3:2"), body).unwrap()
	}

	fn fields(problems: Vec<(&'static str, &'static str)>) -> Vec<&'static str> {
		problems.into_iter().map(|(field, _)| field).collect()
	}

	fn note(id: &str, body: &[u8]) -> Note {
		describe(id, said("2026-10-24T20:10:00-07:00"), body).unwrap()
	}

	async fn put(pool: &SqlitePool, subject: &str, note: &Note, body: &[u8]) -> Result<Change, VoiceError> {
		let mut tx = pool.begin().await.unwrap();
		let change = put_note(&mut tx, subject, note, body, NOW).await?;
		tx.commit().await.unwrap();
		Ok(change)
	}

	async fn rows(pool: &SqlitePool, table: &str) -> i64 {
		sqlx::query_scalar(&(String::from("SELECT COUNT(*) FROM ") + table)).fetch_one(pool).await.unwrap()
	}

	#[tokio::test]
	async fn the_migration_round_trips() {
		let pool = pool().await;
		let tables = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('voice_note', 'voice_note_audio', 'game_bite')");
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 3);
		MIGRATOR.undo(&pool, PREVIOUS_MIGRATION).await.unwrap();
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 0, "down drops them");
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(tables().fetch_one(&pool).await.unwrap(), 3, "up recreates them");
	}

	/// The columns the migration describes and no others: a new one is a
	/// decision about what the server learns from a note.
	#[tokio::test]
	async fn the_tables_hold_exactly_their_described_columns() {
		let pool = pool().await;
		for (table, expected) in [
			(
				"voice_note",
				&["subject_id", "note_id", "of_kind", "of_ref", "recorded_at", "content_type", "size", "sha256", "stored_at"][..],
			),
			("voice_note_audio", &["subject_id", "note_id", "body"][..]),
			(
				"game_bite",
				&[
					"subject_id",
					"note_id",
					"scenario_id",
					"how",
					"offer_seq",
					"live_strip",
					"context_line",
					"watching",
					"started_at",
					"clock_offset_ms",
					"mode",
					"catalog_version",
					"unit",
					"unit_side",
					// GWB22 (paulgsc/some-ui#3721): a day bite's UTC offset, as
					// agreed with the coordinator and the UI session.
					"tz_minutes",
				][..],
			),
		] {
			let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?1) ORDER BY cid")
				.bind(table)
				.fetch_all(&pool)
				.await
				.unwrap();
			assert_eq!(columns, expected, "{table}");
		}
	}

	#[test]
	fn a_note_is_described_as_home_keeps_it() {
		let body = b"opus frames";
		let held = note("n1", body);
		assert_eq!(held.of, Of::Reflection);
		assert_eq!(held.at, "2026-10-25T03:10:00.000Z", "the instant in UTC, to the millisecond");
		assert_eq!(held.content_type, "audio/webm", "the container, without its parameters");
		assert_eq!(held.size, 11);
		assert_eq!(held.sha256.len(), 64);
		assert!(held.sha256.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
	}

	#[test]
	fn a_refused_note_names_every_field() {
		let nothing = Said {
			of: None,
			of_ref: None,
			at: None,
			content_type: None,
			bite: SaidBite::default(),
		};
		let fields: Vec<&str> = describe("", nothing, b"").unwrap_err().into_iter().map(|(field, _)| field).collect();
		assert_eq!(fields, ["id", "of", "ref", "at", "contentType", "body"]);

		let wrong = Said {
			of: Some("diary"),
			of_ref: Some("has a space"),
			at: Some("yesterday"),
			content_type: Some("video/webm"),
			bite: SaidBite::default(),
		};
		let fields: Vec<&str> = describe("a/b", wrong, &vec![0; NOTE_CEILING + 1])
			.unwrap_err()
			.into_iter()
			.map(|(field, _)| field)
			.collect();
		assert_eq!(fields, ["id", "of", "ref", "at", "contentType", "body"]);

		for content_type in ["audio/webm", "AUDIO/OGG; codecs=opus", "audio/mp4"] {
			let ok = Said {
				content_type: Some(content_type),
				..said("2026-10-25T03:10:00Z")
			};
			assert!(describe("n1", ok, b"x").is_ok(), "{content_type}");
		}
		assert!(
			describe("n1", said("2026-10-25T03:10:00Z"), &vec![0; NOTE_CEILING]).is_ok(),
			"the ceiling itself is allowed"
		);
	}

	#[tokio::test]
	async fn a_note_is_stored_once_and_never_replaced() {
		let pool = pool().await;
		let first = note("n1", b"take one");
		assert_eq!(put(&pool, A, &first, b"take one").await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &first, b"take one").await.unwrap(), Change::Unchanged, "the same note writes nothing");

		let other_bytes = note("n1", b"take two");
		assert!(
			matches!(put(&pool, A, &other_bytes, b"take two").await, Err(VoiceError::Rewritten)),
			"other bytes under a held id"
		);
		let mut other_ref = first.clone();
		other_ref.of_ref = String::from("session-other");
		assert!(
			matches!(put(&pool, A, &other_ref, b"take one").await, Err(VoiceError::Rewritten)),
			"another description under a held id"
		);
		assert_eq!((rows(&pool, "voice_note").await, rows(&pool, "voice_note_audio").await), (1, 1));

		assert_eq!(put(&pool, B, &other_bytes, b"take two").await.unwrap(), Change::Added, "B's ids are B's");

		for update in ["UPDATE voice_note SET of_ref = 'x'", "UPDATE voice_note_audio SET body = x'00'"] {
			let refused = sqlx::query(update).execute(&pool).await;
			assert!(refused.unwrap_err().to_string().contains("append-only"), "no row is ever updated: {update}");
		}
	}

	#[tokio::test]
	async fn the_audio_is_kept_byte_for_byte_beside_its_note() {
		let pool = pool().await;
		let body: Vec<u8> = (0..=255).collect();
		put(&pool, A, &note("n1", &body), &body).await.unwrap();
		let held: Vec<u8> = sqlx::query_scalar("SELECT body FROM voice_note_audio WHERE subject_id = ?1 AND note_id = 'n1'")
			.bind(A)
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(held, body);
		let orphans: i64 = sqlx::query_scalar(
			"SELECT COUNT(*) FROM voice_note_audio a WHERE NOT EXISTS
			 (SELECT 1 FROM voice_note n WHERE n.subject_id = a.subject_id AND n.note_id = a.note_id)",
		)
		.fetch_one(&pool)
		.await
		.unwrap();
		assert_eq!(orphans, 0);
	}

	#[tokio::test]
	async fn a_note_whose_audio_fails_leaves_no_description() {
		let pool = pool().await;
		// Audio already held under the id with no description: the second
		// insert fails, and the transaction keeps neither half.
		sqlx::query("INSERT INTO voice_note_audio (subject_id, note_id, body) VALUES (?1, 'n1', x'00')")
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		assert!(matches!(put(&pool, A, &note("n1", b"take"), b"take").await, Err(VoiceError::Storage(_))));
		assert_eq!(rows(&pool, "voice_note").await, 0);
	}

	#[tokio::test]
	async fn the_notes_leave_with_the_account() {
		let pool = pool().await;
		for subject in [A, B] {
			sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
				.bind(subject)
				.bind(subject.as_bytes())
				.execute(&pool)
				.await
				.unwrap();
			put(&pool, subject, &note("n1", b"take"), b"take").await.unwrap();
			put(&pool, subject, &game("b1", b"take"), b"take").await.unwrap();
		}
		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		for table in ["voice_note", "voice_note_audio", "game_bite"] {
			let left: Vec<String> = sqlx::query_scalar(&(String::from("SELECT DISTINCT subject_id FROM ") + table))
				.fetch_all(&pool)
				.await
				.unwrap();
			assert_eq!(left, [B], "{table}: A's notes went with A's account, B's stayed");
		}
	}

	/// Every field of a whole bite is checked as stored, in
	/// `a_bite_is_stored_once_with_every_field_and_never_replaced`; this is
	/// the bite that leaves out all it may.
	#[test]
	fn a_bite_is_described_as_home_keeps_it() {
		let held = game("b1", b"take");
		assert_eq!((held.of, held.of_ref.as_str(), held.content_type), (Of::Game, "401772981", "audio/mp4"));
		assert_eq!(note("n1", b"take").bite, None, "a note said for anything else has none");

		let first = SaidBite {
			scenario: None,
			how: Some("said-first"),
			seq: None,
			context: None,
			offset: None,
			strip: Some(""),
			watching: Some("0"),
			..said_bite()
		};
		let said_first = describe("b2", said_game(first), b"take").unwrap().bite.unwrap();
		assert_eq!(
			(said_first.scenario, said_first.seq, said_first.context, said_first.offset, said_first.watching),
			(None, None, None, None, false),
			"said first: no scenario, and every nullable field may be left out"
		);
		assert_eq!(said_first.strip, "", "an empty strip is what the screen showed");

		let empty_context = SaidBite { context: Some(""), ..said_bite() };
		let bite = describe("b3", said_game(empty_context), b"take").unwrap().bite.unwrap();
		assert_eq!(bite.context, None, "an empty context is no context, never a refusal");
	}

	#[test]
	fn a_game_note_missing_or_misstating_its_bite_is_refused() {
		let missing = describe("b1", said_game(SaidBite::default()), b"take").unwrap_err();
		assert_eq!(fields(missing), ["how", "strip", "watching", "started", "mode", "catalog"]);

		let wrong = SaidBite {
			scenario: Some("in third"),
			how: Some("guessed"),
			seq: Some("-1"),
			strip: Some("line\nbreak"),
			context: Some("tab\there"),
			watching: Some("true"),
			started: Some("at kickoff"),
			offset: Some("86400001"),
			mode: Some("loud"),
			catalog: Some("0"),
			unit: Some("defence"),
			unit_side: Some("Buffalo"),
			tz: Some("60"),
		};
		assert_eq!(
			fields(describe("b1", said_game(wrong), b"take").unwrap_err()),
			["how", "scenario", "seq", "strip", "context", "watching", "started", "offset", "mode", "catalog", "unit", "unitSide", "tz"]
		);
		for odd in ["defense:ours", "DEFENSE", "special teams", ""] {
			let mut unit = said_bite();
			unit.unit = Some(odd);
			assert_eq!(fields(describe("b1", said_game(unit), b"take").unwrap_err()), ["unit"], "{odd}");
		}
		for odd in ["buf", "B", "BUFFA", "B1"] {
			let mut side = said_bite();
			side.unit_side = Some(odd);
			assert_eq!(fields(describe("b1", said_game(side), b"take").unwrap_err()), ["unitSide"], "{odd}");
		}
		let mut no_unit = said_bite();
		no_unit.unit = None;
		assert_eq!(fields(describe("b1", said_game(no_unit), b"take").unwrap_err()), ["unitSide"], "a side names its unit");
		let mut no_side = said_bite();
		no_side.unit_side = None;
		assert!(describe("b1", said_game(no_side), b"take").is_ok(), "a unit about no one team");
		let mut first_catalog = said_bite();
		first_catalog.catalog = Some("1");
		assert_eq!(
			fields(describe("b1", said_game(first_catalog), b"take").unwrap_err()),
			["unit"],
			"catalogue 1 names no units"
		);
		let first_catalog = SaidBite {
			catalog: Some("1"),
			unit: None,
			unit_side: None,
			..said_bite()
		};
		assert!(describe("b1", said_game(first_catalog), b"take").is_ok(), "an old phone's bite");

		let long = "x".repeat(MAX_LINE_CHARS + 1);
		let too_long = SaidBite {
			strip: Some(&long),
			context: Some(&long),
			..said_bite()
		};
		assert_eq!(fields(describe("b1", said_game(too_long), b"take").unwrap_err()), ["strip", "context"]);

		for how in ["offered", "just-happened", "every-scenario"] {
			let no_scenario = SaidBite {
				scenario: None,
				how: Some(how),
				..said_bite()
			};
			assert_eq!(
				fields(describe("b1", said_game(no_scenario), b"take").unwrap_err()),
				["scenario"],
				"{how}: a bite not said first names its scenario"
			);
		}
		let odd_pick = SaidBite {
			scenario: Some("in third"),
			how: Some("said-first"),
			..said_bite()
		};
		assert_eq!(
			fields(describe("b1", said_game(odd_pick), b"take").unwrap_err()),
			["scenario"],
			"a scenario picked after saying it is checked for shape too"
		);
		for number in ["+1", "1.0", "1e3", " 1", "0x1", "99999999999999999999"] {
			let mut odd = said_bite();
			odd.catalog = Some(number);
			assert_eq!(fields(describe("b1", said_game(odd), b"take").unwrap_err()), ["catalog"], "{number}");
		}
	}

	/// GWB22 (paulgsc/some-ui#3721): a game bite's `ref` is ESPN's event id
	/// or `day:YYYY-MM-DD` with a real date, and only a day bite says `tz`,
	/// which it may leave out.
	#[test]
	fn a_bite_said_with_no_game_known_names_a_real_day_and_may_say_its_utc_offset() {
		let on = |of_ref: &'static str, tz: Option<&'static str>| Said {
			of_ref: Some(of_ref),
			..said_game(SaidBite { tz, ..said_bite() })
		};
		let day = describe("b1", on("day:2026-12-07", Some("-300")), b"take").unwrap();
		assert_eq!((day.of_ref.as_str(), day.bite.as_ref().unwrap().tz), ("day:2026-12-07", Some(-300)));
		let no_tz = describe("b1", on("day:2026-12-07", None), b"take").unwrap();
		assert_eq!(no_tz.bite.as_ref().unwrap().tz, None, "a day bite may leave its UTC offset out");
		for edge in ["840", "-840", "0"] {
			assert!(describe("b1", on("day:2024-02-29", Some(edge)), b"take").is_ok(), "{edge}");
		}
		for of_ref in [
			"day:2026-02-30",
			"day:2025-02-29",
			"day:2026-13-01",
			"day:2026-1-07",
			"day:26-12-07",
			"day:",
			"day:2026-12-07x",
			"g",
			"40177298a",
			"week:1",
		] {
			assert_eq!(fields(describe("b1", on(of_ref, None), b"take").unwrap_err()), ["ref"], "{of_ref}");
		}
		for tz in ["841", "-841", "60.5", "+60", "", "east"] {
			assert_eq!(fields(describe("b1", on("day:2026-12-07", Some(tz)), b"take").unwrap_err()), ["tz"], "{tz}");
		}
		assert_eq!(
			fields(describe("b1", on("401772981", Some("60")), b"take").unwrap_err()),
			["tz"],
			"a bite said with the game's id says no UTC offset"
		);
		let wire = serde_json::to_value(&no_tz).unwrap();
		assert!(wire["bite"].get("tz").is_none(), "absent from the wire when not said");
		assert_eq!(serde_json::to_value(&day).unwrap()["bite"]["tz"], -300);
	}

	/// GWB22: a day bite's UTC offset is kept with it, and a replay must say
	/// the same one.
	#[tokio::test]
	async fn a_day_bites_utc_offset_is_kept_and_part_of_a_replay() {
		let pool = pool().await;
		let said = |tz| Said {
			of_ref: Some("day:2026-12-07"),
			..said_game(SaidBite { tz, ..said_bite() })
		};
		let note = describe("b1", said(Some("-480")), b"take").unwrap();
		let mut tx = pool.begin().await.unwrap();
		assert_eq!(put_note(&mut tx, "s", &note, b"take", NOW).await.unwrap(), Change::Added);
		assert_eq!(put_note(&mut tx, "s", &note, b"take", NOW).await.unwrap(), Change::Unchanged);
		let other = describe("b1", said(Some("60")), b"take").unwrap();
		assert!(matches!(put_note(&mut tx, "s", &other, b"take", NOW).await, Err(VoiceError::Rewritten)));
		let held: Option<i64> = sqlx::query_scalar("SELECT tz_minutes FROM game_bite WHERE note_id = 'b1'")
			.fetch_one(&mut *tx)
			.await
			.unwrap();
		assert_eq!(held, Some(-480));
	}

	#[test]
	fn a_note_said_for_anything_else_carries_no_bite() {
		for of in ["reflection", "jobs", "scene", "studio", "soundbite", "lens", "leetype"] {
			let mut with_bite = said("2026-10-25T03:10:00Z");
			with_bite.of = Some(of);
			with_bite.bite = SaidBite { tz: Some("60"), ..said_bite() };
			assert_eq!(
				fields(describe("n1", with_bite, b"take").unwrap_err()),
				["scenario", "how", "seq", "strip", "context", "watching", "started", "offset", "mode", "catalog", "unit", "unitSide", "tz"],
				"{of}"
			);
			with_bite.bite = SaidBite {
				context: Some("one"),
				..SaidBite::default()
			};
			assert_eq!(fields(describe("n1", with_bite, b"take").unwrap_err()), ["context"], "{of}: even one");
		}
	}

	/// A Studio take is a note like any other: described, kept with its
	/// audio, carrying nothing beside it, and never replaced; a redo is a new
	/// take under a new id.
	#[tokio::test]
	async fn a_studio_take_is_kept_as_a_note_and_a_redo_is_a_new_one() {
		let pool = pool().await;
		let first = take("t1", b"take one");
		assert_eq!(
			(first.of, first.of_ref.as_str(), first.content_type, first.bite.as_ref()),
			(Of::Studio, "build-journal-ep04:s3:2", "audio/mp4", None)
		);
		assert_eq!(put(&pool, A, &first, b"take one").await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &first, b"take one").await.unwrap(), Change::Unchanged, "a retry writes nothing");
		assert!(
			matches!(put(&pool, A, &take("t1", b"take two"), b"take two").await, Err(VoiceError::Rewritten)),
			"a redo is never written over the take it redoes"
		);
		let redo = describe("t2", said_studio("build-journal-ep04:s3:3"), b"take two").unwrap();
		assert_eq!(put(&pool, A, &redo, b"take two").await.unwrap(), Change::Added, "a redo is a new take");

		let held: Vec<(String, String, String)> = sqlx::query_as("SELECT note_id, of_kind, of_ref FROM voice_note ORDER BY note_id")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(
			held,
			[
				("t1".into(), "studio".into(), "build-journal-ep04:s3:2".into()),
				("t2".into(), "studio".into(), "build-journal-ep04:s3:3".into())
			]
		);
		let audio: Vec<u8> = sqlx::query_scalar("SELECT body FROM voice_note_audio WHERE note_id = 't1'").fetch_one(&pool).await.unwrap();
		assert_eq!(audio, b"take one");
		assert_eq!(rows(&pool, "game_bite").await, 0, "a take carries nothing beside its note");
	}

	/// A take's `ref` meets the rule every `ref` meets, and no other.
	#[test]
	fn a_studio_take_whose_ref_breaks_the_rule_is_refused() {
		let too_long = "p".repeat(201);
		for of_ref in ["build journal:s3:2", "ep04/s3/2", "", too_long.as_str()] {
			assert_eq!(fields(describe("t1", said_studio(of_ref), b"take").unwrap_err()), ["ref"], "{of_ref:?}");
		}
		let longest = "p".repeat(200);
		assert!(describe("t1", said_studio(&longest), b"take").is_ok(), "200 characters is allowed");
	}

	#[tokio::test]
	async fn a_bite_is_stored_once_with_every_field_and_never_replaced() {
		type Row = (Option<String>, String, Option<i64>, String, Option<String>, i64, String, Option<i64>, String, i64);
		let pool = pool().await;
		let first = game("b1", b"take one");
		assert_eq!(put(&pool, A, &first, b"take one").await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &first, b"take one").await.unwrap(), Change::Unchanged, "the same bite writes nothing");

		let row: Row = sqlx::query_as(
			"SELECT scenario_id, how, offer_seq, live_strip, context_line, watching, started_at, clock_offset_ms, mode, catalog_version
			 FROM game_bite WHERE subject_id = ?1 AND note_id = 'b1'",
		)
		.bind(A)
		.fetch_one(&pool)
		.await
		.unwrap();
		assert_eq!(
			row,
			(
				Some(String::from("in.third-long")),
				String::from("offered"),
				Some(12),
				String::from("KC 17 – BUF 14 · Q3 4:12 · 3rd & 8 at BUF 41 ✓"),
				Some(String::from("Mahomes 9/14 on third down")),
				1,
				String::from("2026-10-26T20:41:07.250Z"),
				Some(-1350),
				String::from("standard"),
				2
			),
			"every field, the strip and context byte for byte"
		);
		let of_kind: String = sqlx::query_scalar("SELECT of_kind FROM voice_note WHERE note_id = 'b1'").fetch_one(&pool).await.unwrap();
		assert_eq!(of_kind, "game");

		let mut other_strip = first.clone();
		if let Some(bite) = other_strip.bite.as_mut() {
			bite.strip.push('!');
		}
		let unit: (Option<String>, Option<String>) = sqlx::query_as("SELECT unit, unit_side FROM game_bite WHERE note_id = 'b1'").fetch_one(&pool).await.unwrap();
		assert_eq!(unit, (Some("defense".to_owned()), Some("BUF".to_owned())), "what the bite is about, as said");
		let mut other_unit = first.clone();
		if let Some(bite) = other_unit.bite.as_mut() {
			bite.unit_side = Some("KC".to_owned());
		}
		let mut other_game = first.clone();
		other_game.of_ref = String::from("401772982");
		for (changed, what) in [(other_strip, "another strip"), (other_unit, "another unit"), (other_game, "another game")] {
			assert!(matches!(put(&pool, A, &changed, b"take one").await, Err(VoiceError::Rewritten)), "{what} under a held id");
		}
		assert!(
			matches!(put(&pool, A, &game("b1", b"take two"), b"take two").await, Err(VoiceError::Rewritten)),
			"other bytes under a held id"
		);
		assert!(
			matches!(put(&pool, A, &note("b1", b"take one"), b"take one").await, Err(VoiceError::Rewritten)),
			"the same audio said for something else"
		);
		assert_eq!(
			(rows(&pool, "voice_note").await, rows(&pool, "voice_note_audio").await, rows(&pool, "game_bite").await),
			(1, 1, 1)
		);
		assert!(
			matches!(put(&pool, A, &game("n1", b"take"), b"take").await, Ok(Change::Added)),
			"a game note beside the rest"
		);

		let refused = sqlx::query("UPDATE game_bite SET live_strip = 'x'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "no bite is ever updated");
	}

	/// A retry whose clock offset became known, or changed, is the same bite:
	/// the first stored offset stays, and nothing is refused or stranded.
	#[tokio::test]
	async fn a_bite_replayed_with_another_offset_is_unchanged() {
		let pool = pool().await;
		let offset_of = |id: &'static str| {
			let pool = pool.clone();
			async move {
				sqlx::query_scalar::<_, Option<i64>>("SELECT clock_offset_ms FROM game_bite WHERE note_id = ?1")
					.bind(id)
					.fetch_one(&pool)
					.await
					.unwrap()
			}
		};
		let with_offset = |id: &str, offset: Option<&'static str>| {
			let mut bite = said_bite();
			bite.offset = offset;
			describe(id, said_game(bite), b"take").unwrap()
		};

		assert_eq!(put(&pool, A, &with_offset("b1", None), b"take").await.unwrap(), Change::Added);
		for later in [Some("-1350"), Some("20"), None] {
			assert_eq!(put(&pool, A, &with_offset("b1", later), b"take").await.unwrap(), Change::Unchanged, "{later:?}");
		}
		assert_eq!(offset_of("b1").await, None, "the first stored offset stays: unknown");

		assert_eq!(put(&pool, A, &with_offset("b2", Some("-1350")), b"take").await.unwrap(), Change::Added);
		for later in [Some("20"), None] {
			assert_eq!(put(&pool, A, &with_offset("b2", later), b"take").await.unwrap(), Change::Unchanged, "{later:?}");
		}
		assert_eq!(offset_of("b2").await, Some(-1350), "the first stored offset stays");
		assert_eq!(rows(&pool, "game_bite").await, 2);
	}

	/// "Say it first" (paulgsc/some-ui#2080): the owner talks, then picks
	/// what it was about or leaves it for later. Either way `how` stays
	/// `said-first`, and a picked scenario is kept as said.
	#[tokio::test]
	async fn a_bite_said_first_keeps_the_scenario_picked_after_it() {
		type Row = (Option<String>, String, Option<i64>, String, Option<String>, i64, String, Option<i64>, String, i64);
		let pool = pool().await;
		let picked = SaidBite {
			how: Some("said-first"),
			seq: None,
			..said_bite()
		};
		let left = SaidBite { scenario: None, ..picked };
		let picked_note = describe("b1", said_game(picked), b"take one").unwrap();
		let left_note = describe("b2", said_game(left), b"take two").unwrap();
		let held = picked_note.bite.as_ref().unwrap();
		assert_eq!((held.scenario.as_deref(), held.how), (Some("in.third-long"), super::How::SaidFirst));
		assert_eq!(left_note.bite.as_ref().unwrap().scenario, None, "left for later: not yet mapped");

		assert_eq!(put(&pool, A, &picked_note, b"take one").await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &left_note, b"take two").await.unwrap(), Change::Added);
		for (note, body) in [(&picked_note, &b"take one"[..]), (&left_note, &b"take two"[..])] {
			assert_eq!(put(&pool, A, note, body).await.unwrap(), Change::Unchanged, "{}: a replay writes nothing", note.id);
		}

		let row = |id: &'static str| {
			let pool = pool.clone();
			async move {
				sqlx::query_as::<_, Row>(
					"SELECT scenario_id, how, offer_seq, live_strip, context_line, watching, started_at, clock_offset_ms, mode, catalog_version
					 FROM game_bite WHERE subject_id = ?1 AND note_id = ?2",
				)
				.bind(A)
				.bind(id)
				.fetch_one(&pool)
				.await
				.unwrap()
			}
		};
		let expected = |scenario: Option<&str>| -> Row {
			(
				scenario.map(String::from),
				String::from("said-first"),
				None,
				String::from("KC 17 – BUF 14 · Q3 4:12 · 3rd & 8 at BUF 41 ✓"),
				Some(String::from("Mahomes 9/14 on third down")),
				1,
				String::from("2026-10-26T20:41:07.250Z"),
				Some(-1350),
				String::from("standard"),
				2,
			)
		};
		assert_eq!(row("b1").await, expected(Some("in.third-long")), "the picked scenario, byte for byte");
		assert_eq!(row("b2").await, expected(None), "left for later");

		// A bite is never rewritten: mapping one left for later is not a
		// replay of it, and another pick is not either.
		let mut mapped_later = left_note.clone();
		if let Some(bite) = mapped_later.bite.as_mut() {
			bite.scenario = Some(String::from("in.third-long"));
		}
		let mut picked_again = picked_note.clone();
		if let Some(bite) = picked_again.bite.as_mut() {
			bite.scenario = Some(String::from("in.red-zone"));
		}
		for (changed, body) in [(&mapped_later, &b"take two"[..]), (&picked_again, &b"take one"[..])] {
			assert!(matches!(put(&pool, A, changed, body).await, Err(VoiceError::Rewritten)), "{}", changed.id);
		}
		assert_eq!(rows(&pool, "game_bite").await, 2);
	}

	#[tokio::test]
	async fn a_bite_whose_write_fails_leaves_no_note() {
		let pool = pool().await;
		// A bite already held under the id with no note: its insert fails, and
		// the transaction keeps neither the note nor its audio.
		sqlx::query(
			"INSERT INTO game_bite (subject_id, note_id, how, live_strip, watching, started_at, mode, catalog_version)
			 VALUES (?1, 'b1', 'said-first', '', 0, 'then', 'light', 1)",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
		assert!(matches!(put(&pool, A, &game("b1", b"take"), b"take").await, Err(VoiceError::Storage(_))));
		assert_eq!((rows(&pool, "voice_note").await, rows(&pool, "voice_note_audio").await), (0, 0));
	}

	/// The rule between two columns, which the schema holds on its own; each
	/// column's own values are `describe`'s, tested above.
	#[tokio::test]
	async fn the_schema_refuses_a_bite_that_breaks_its_rules() {
		let pool = pool().await;
		let insert =
			|id: &str, scenario: &str, how: &str| {
				String::from(
					"INSERT INTO game_bite (subject_id, note_id, scenario_id, how, watching, mode, catalog_version, live_strip, started_at)
				 VALUES ('s', '",
				) + id + "', "
					+ scenario
					+ ", '"
					+ how + "', 0, 'light', 1, '', 'then')"
			};
		for how in ["offered", "just-happened", "every-scenario"] {
			assert!(sqlx::query(&insert("b", "NULL", how)).execute(&pool).await.is_err(), "{how}: a scenario unless said first");
		}
		for (id, scenario, why) in [("picked", "'in.x'", "said first, then picked"), ("left", "NULL", "said first, left for later")] {
			assert!(sqlx::query(&insert(id, scenario, "said-first")).execute(&pool).await.is_ok(), "{why}");
		}
	}

	/// The rebuild that let a bite said first keep its scenario keeps every
	/// bite held before it, still append-only and still leaving with the
	/// account; going back refuses while a said-first bite holds a scenario.
	#[tokio::test]
	async fn the_rebuilt_bites_keep_what_was_held_before() {
		type Row = (String, Option<String>, String, Option<i64>, String, Option<String>, i64, String, Option<i64>, String, i64);
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		MIGRATOR.undo(&pool, BEFORE_SAID_FIRST_SCENARIO).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(A)
			.bind(A.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		for values in [
			"(?1, 'old1', NULL, 'said-first', NULL, 'strip one', NULL, 0, 'then', NULL, 'light', 1)",
			"(?1, 'old2', 'in.x', 'offered', 3, 'strip two', 'line', 1, 'later', -20, 'full', 2)",
		] {
			sqlx::query(
				&(String::from(
					"INSERT INTO game_bite (subject_id, note_id, scenario_id, how, offer_seq, live_strip, context_line, watching,
					 started_at, clock_offset_ms, mode, catalog_version) VALUES ",
				) + values),
			)
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		}
		MIGRATOR.run(&pool).await.unwrap();

		let held: Vec<Row> = sqlx::query_as(
			"SELECT note_id, scenario_id, how, offer_seq, live_strip, context_line, watching, started_at, clock_offset_ms, mode, catalog_version
			 FROM game_bite ORDER BY note_id",
		)
		.fetch_all(&pool)
		.await
		.unwrap();
		assert_eq!(
			held,
			[
				(
					"old1".into(),
					None,
					"said-first".into(),
					None,
					"strip one".into(),
					None,
					0,
					"then".into(),
					None,
					"light".into(),
					1
				),
				(
					"old2".into(),
					Some("in.x".into()),
					"offered".into(),
					Some(3),
					"strip two".into(),
					Some("line".into()),
					1,
					"later".into(),
					Some(-20),
					"full".into(),
					2
				),
			]
		);
		let refused = sqlx::query("UPDATE game_bite SET live_strip = 'x'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "still append-only");

		// No unit, so the refusal tested is this rollback's own, not the
		// unit migration's (undone first).
		let picked = SaidBite {
			how: Some("said-first"),
			..without_unit(said_bite())
		};
		put(&pool, A, &describe("b1", said_game(picked), b"take").unwrap(), b"take").await.unwrap();
		assert!(
			MIGRATOR.undo(&pool, BEFORE_SAID_FIRST_SCENARIO).await.is_err(),
			"a said-first bite with a scenario refuses the rollback"
		);
		let kept: Option<String> = sqlx::query_scalar("SELECT scenario_id FROM game_bite WHERE note_id = 'b1'").fetch_one(&pool).await.unwrap();
		assert_eq!((rows(&pool, "game_bite").await, kept.as_deref()), (3, Some("in.third-long")), "and nothing went");

		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		assert_eq!(rows(&pool, "game_bite").await, 0, "still leaves with the account");
	}

	/// The rebuild that widened `voice_note` for `game` keeps every note held
	/// before it, still append-only, still indexed for the transcriber, and
	/// still leaving with the account.
	#[tokio::test]
	async fn the_rebuilt_notes_keep_what_was_held_before() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		MIGRATOR.undo(&pool, BEFORE_GAME).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(A)
			.bind(A.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, 'old', 'scene', 'stamp-1', 'then', 'audio/ogg', 4, 'abc', 'now')",
		)
		.bind(A)
		.execute(&pool)
		.await
		.unwrap();
		sqlx::query("INSERT INTO voice_note_audio (subject_id, note_id, body) VALUES (?1, 'old', x'01020304')")
			.bind(A)
			.execute(&pool)
			.await
			.unwrap();
		MIGRATOR.run(&pool).await.unwrap();

		let held: (String, String, String, String, String, i64, String, String) =
			sqlx::query_as("SELECT note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at FROM voice_note")
				.fetch_one(&pool)
				.await
				.unwrap();
		assert_eq!(
			held,
			(
				"old".into(),
				"scene".into(),
				"stamp-1".into(),
				"then".into(),
				"audio/ogg".into(),
				4,
				"abc".into(),
				"now".into()
			)
		);
		let refused = sqlx::query("UPDATE voice_note SET of_ref = 'x'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "still append-only");
		let index: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'voice_note_by_stored_at'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(index, 1, "the transcriber's index is back");

		// Going back refuses rather than discards once a bite is held: one with
		// no unit, so the refusal is this rollback's own.
		put(&pool, A, &describe("b1", said_game(without_unit(said_bite())), b"take").unwrap(), b"take")
			.await
			.unwrap();
		assert!(MIGRATOR.undo(&pool, BEFORE_GAME).await.is_err(), "a held bite refuses the rollback");
		assert_eq!((rows(&pool, "voice_note").await, rows(&pool, "game_bite").await), (2, 1), "and nothing went");

		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		assert_eq!(rows(&pool, "voice_note").await + rows(&pool, "voice_note_audio").await, 0, "still leaves with the account");
	}

	/// The rebuild that widened `voice_note` for `studio` keeps every note
	/// held before it, a game bite's included, still append-only, still
	/// indexed for the transcriber, and still leaving with the account; going
	/// back refuses once a take is held.
	#[tokio::test]
	async fn the_notes_rebuilt_for_studio_keep_what_was_held_before() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		MIGRATOR.undo(&pool, BEFORE_STUDIO).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(A)
			.bind(A.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		assert!(
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, 'early', 'studio', 'p:s1:1', 'then', 'audio/mp4', 1, 'abc', 'now')",
			)
			.bind(A)
			.execute(&pool)
			.await
			.is_err(),
			"before the rebuild a take is refused"
		);
		put(&pool, A, &note("n1", b"take"), b"take").await.unwrap();
		// Today's code writes a bite's unit, a column this schema predates: a
		// bite as the code of then kept it.
		let then = game("b1", b"bite");
		let bite = then.bite.as_ref().unwrap();
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'game', ?3, ?4, ?5, ?6, ?7, 'now');
			 INSERT INTO voice_note_audio (subject_id, note_id, body) VALUES (?1, ?2, ?8);
			 INSERT INTO game_bite (subject_id, note_id, scenario_id, how, live_strip, watching, started_at, mode, catalog_version)
			 VALUES (?1, ?2, ?9, ?10, ?11, 1, ?12, ?13, ?14)",
		)
		.bind(A)
		.bind(&then.id)
		.bind(&then.of_ref)
		.bind(&then.at)
		.bind(then.content_type)
		.bind(then.size)
		.bind(&then.sha256)
		.bind(&b"bite"[..])
		.bind(&bite.scenario)
		.bind(bite.how.as_str())
		.bind(&bite.strip)
		.bind(&bite.started)
		.bind(bite.mode.as_str())
		.bind(bite.catalog)
		.execute(&pool)
		.await
		.unwrap();
		MIGRATOR.run(&pool).await.unwrap();

		let held: Vec<(String, String, String, i64, String)> = sqlx::query_as("SELECT note_id, of_kind, of_ref, size, sha256 FROM voice_note ORDER BY note_id")
			.fetch_all(&pool)
			.await
			.unwrap();
		let (reflection, bite) = (note("n1", b"take"), game("b1", b"bite"));
		assert_eq!(
			held,
			[
				("b1".into(), "game".into(), "401772981".into(), 4, bite.sha256),
				("n1".into(), "reflection".into(), "session-7f2a".into(), 4, reflection.sha256)
			]
		);
		assert_eq!(rows(&pool, "game_bite").await, 1, "the bite beside its note stays");
		let refused = sqlx::query("UPDATE voice_note SET of_ref = 'x'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "still append-only");
		let index: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'voice_note_by_stored_at'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(index, 1, "the transcriber's index is back");

		put(&pool, A, &take("t1", b"take"), b"take").await.unwrap();
		assert!(MIGRATOR.undo(&pool, BEFORE_STUDIO).await.is_err(), "a held take refuses the rollback");
		assert_eq!(rows(&pool, "voice_note").await, 3, "and nothing went");

		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		assert_eq!(
			rows(&pool, "voice_note").await + rows(&pool, "voice_note_audio").await + rows(&pool, "game_bite").await,
			0,
			"still leaves with the account"
		);
	}

	/// What the phone says about a soundbite, a lens take or a `LeetType`
	/// answer: `of` and `ref` as the phone sends them.
	fn said_take<'a>(of: &'a str, of_ref: &'a str) -> Said<'a> {
		Said {
			of: Some(of),
			of_ref: Some(of_ref),
			at: Some("2026-11-01T09:12:00Z"),
			content_type: Some("audio/webm;codecs=opus"),
			bite: SaidBite::default(),
		}
	}

	/// A soundbite, a lens take, a `LeetType` answer and a Rust Rounds note
	/// (RR6) are notes like any other: each described for its kind, kept with
	/// its audio, carrying nothing beside it, and never replaced.
	#[tokio::test]
	async fn a_soundbite_a_lens_take_and_a_spoken_answer_are_kept_as_notes() {
		let pool = pool().await;
		let cases = [
			("s1", Of::Soundbite, "soundbite", "reminder"),
			("l1", Of::Lens, "lens", "two-cups"),
			("y1", Of::Leetype, "leetype", "two-sum.json:explain-1"),
			("r1", Of::RustRound, "rust-round", "indexing-01:a"),
		];
		for (id, of, name, of_ref) in cases {
			let said = describe(id, said_take(name, of_ref), b"said").unwrap();
			assert_eq!((said.of, said.of_ref.as_str(), said.bite.as_ref()), (of, of_ref, None), "{name}");
			assert_eq!(put(&pool, A, &said, b"said").await.unwrap(), Change::Added, "{name}");
			assert_eq!(put(&pool, A, &said, b"said").await.unwrap(), Change::Unchanged, "{name}: a retry writes nothing");
			let other = describe(id, said_take(name, of_ref), b"other").unwrap();
			assert!(matches!(put(&pool, A, &other, b"other").await, Err(VoiceError::Rewritten)), "{name}: never replaced");
		}
		let held: Vec<(String, String)> = sqlx::query_as("SELECT note_id, of_kind FROM voice_note ORDER BY note_id").fetch_all(&pool).await.unwrap();
		assert_eq!(
			held,
			[
				("l1".into(), "lens".into()),
				("r1".into(), "rust-round".into()),
				("s1".into(), "soundbite".into()),
				("y1".into(), "leetype".into())
			]
		);
		assert_eq!(rows(&pool, "voice_note_audio").await, 4);
		assert_eq!(rows(&pool, "game_bite").await, 0, "none carries a bite");
	}

	/// The rebuild that widened `voice_note` for HF5's kinds keeps every note
	/// held before it, still append-only, still indexed for the transcriber,
	/// and still leaving with the account; going back refuses once one of
	/// the new kinds is held.
	#[tokio::test]
	async fn the_notes_rebuilt_for_takes_keep_what_was_held_before() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		MIGRATOR.undo(&pool, BEFORE_TAKES).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(A)
			.bind(A.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		assert!(
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, 'early', 'soundbite', 'direct', 'then', 'audio/webm', 1, 'abc', 'now')",
			)
			.bind(A)
			.execute(&pool)
			.await
			.is_err(),
			"before the rebuild a soundbite is refused"
		);
		put(&pool, A, &note("n1", b"take"), b"take").await.unwrap();
		put(&pool, A, &take("t1", b"shot"), b"shot").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();

		let held: Vec<(String, String, String)> = sqlx::query_as("SELECT note_id, of_kind, sha256 FROM voice_note ORDER BY note_id")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(
			held,
			[
				("n1".into(), "reflection".into(), note("n1", b"take").sha256),
				("t1".into(), "studio".into(), take("t1", b"shot").sha256)
			]
		);
		let refused = sqlx::query("UPDATE voice_note SET of_ref = 'x'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "still append-only");
		let index: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'voice_note_by_stored_at'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(index, 1, "the transcriber's index is back");

		let bite = describe("s1", said_take("soundbite", "direct"), b"said").unwrap();
		put(&pool, A, &bite, b"said").await.unwrap();
		assert!(MIGRATOR.undo(&pool, BEFORE_TAKES).await.is_err(), "a held soundbite refuses the rollback");
		assert_eq!(rows(&pool, "voice_note").await, 3, "and nothing went");

		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		assert_eq!(rows(&pool, "voice_note").await + rows(&pool, "voice_note_audio").await, 0, "still leaves with the account");
	}

	/// RR6 (paulgsc/some-ui#2237): a Rust Rounds note names its card, and on
	/// a refine card the earlier note too; RR13 (#2688): or a week's ticket,
	/// or an error pasted in a week, by when (#2504); RR24 (#3248): or one
	/// speak-to point of a ticket, by its number from 1.
	/// Any other `ref` is refused for it, and its rule binds no other kind.
	#[test]
	fn a_rust_round_note_names_its_card_and_what_it_refines() {
		for good in [
			"indexing-01:a",
			"indexing-01:b-2:9f1c2d3e-0000-4000-8000-000000000001",
			"r:c:note:with:colons",
			"2026-w46:QM-311",
			"2026-w01:A-1",
			"2026-w46:PASTE:2026-11-09T17:04:00.000Z",
			"2026-w46:QM-311:1",
			"2026-w46:QM-311:8",
			"2026-w46:QM-311:99",
			"2026-w46:opening:1",
			"2026-w46:opening:3",
			"2026-w46:QM-311:read:friction",
			"2026-w46:QM-311:academy:friction",
			"2026-w46:QM-311:voice:friction",
			"2026-w46:FOCUS:2026-11-09T17:04:00.000Z",
			"2026-w46:QM-311:reading:1:2026-11-09T17:04:00.000Z",
			"2026-w46:QM-311:reading:12:2026-11-09T17:04:00.000Z",
		] {
			assert!(is_rust_round_ref(good), "{good}");
			let note = describe("r1", said_take("rust-round", good), b"said").unwrap();
			assert_eq!((note.of, note.of_ref.as_str()), (Of::RustRound, good));
		}
		for bad in [
			"indexing-01",
			"Indexing-01:a",
			"indexing--01:a",
			"indexing-01:",
			":a",
			"indexing-01:a:",
			"indexing-01:a:on-drive",
			"r/c",
			"2026-w54:QM-311",
			"2026-w46:QM-311:note",
			"2026-w46:QM-311:0",
			"2026-w46:QM-311:01",
			"2026-w46:QM-311:100",
			"2026-w46:QM-311:+1",
			"2026-w46:QM-311:1:2",
			"2026-w46:QM-311:",
			"2026-w46:QM311",
			"w46:QM-311",
			"2026-w46:PASTE",
			"2026-w46:PASTE:",
			"2026-w46:PASTE:yesterday",
			"2026-w46:PASTE:2026-11-09T17:04:00Z",
			"2026-w46:PASTE:2026-11-09T09:04:00.000-08:00",
			"2026-w54:PASTE:2026-11-09T17:04:00.000Z",
			"2026-w46:opening",
			"2026-w46:opening:0",
			"2026-w46:opening:4",
			"2026-w46:opening:01",
			"2026-w46:opening:note-1",
			"2026-w46:QM-311:friction",
			"2026-w46:QM-311:1:friction",
			"2026-w46:QM-311:fork:friction",
			"2026-w46:QM-311:Academy:friction",
			"2026-w46:QM-311:academy:Friction",
			"2026-w46:QM-311:academy:friction:2",
			"2026-w46:QM-311:academy:",
			"2026-w46:QM-311:academy",
			"2026-w46:QM-311:1:verdict",
			"2026-w46:opening:read:friction",
			"2026-w46:PASTE:read:friction",
			"2026-w46:FOCUS",
			"2026-w46:FOCUS:",
			"2026-w46:FOCUS:2026-11-09T17:04:00Z",
			"2026-w54:FOCUS:2026-11-09T17:04:00.000Z",
			"2026-w46:QM-311:reading",
			"2026-w46:QM-311:reading:2",
			"2026-w46:QM-311:reading:2:",
			"2026-w46:QM-311:reading:0:2026-11-09T17:04:00.000Z",
			"2026-w46:QM-311:reading:02:2026-11-09T17:04:00.000Z",
			"2026-w46:QM-311:reading:2026-11-09T17:04:00.000Z",
			"2026-w46:QM-311:reading:2:2026-11-09T17:04:00Z",
			"2026-w46:QM-311:reading:2:2026-11-09T17:04:00.000Z:1",
			"2026-w46:QM-311:Reading:2:2026-11-09T17:04:00.000Z",
			"2026-w46:reading:2:2026-11-09T17:04:00.000Z",
			"2026-w54:QM-311:reading:2:2026-11-09T17:04:00.000Z",
		] {
			assert!(!is_rust_round_ref(bad), "{bad}");
			let refused = describe("r1", said_take("rust-round", bad), b"said").unwrap_err();
			assert_eq!(refused.iter().map(|(field, _)| *field).collect::<Vec<_>>(), ["ref"], "{bad}");
		}
		assert!(describe("l1", said_take("lens", "two-cups"), b"said").is_ok(), "the rule is Rust Rounds' alone");
	}

	/// A Rust Rounds note's audio is read back for its own subject only, and
	/// only for that kind.
	#[tokio::test]
	async fn a_rust_round_notes_audio_is_read_back_by_its_subject_only() {
		let pool = pool().await;
		let said = describe("r1", said_take("rust-round", "indexing-01:a"), b"said").unwrap();
		put(&pool, A, &said, b"said").await.unwrap();
		let lens = describe("l1", said_take("lens", "two-cups"), b"lens").unwrap();
		put(&pool, A, &lens, b"lens").await.unwrap();

		let mut conn = pool.acquire().await.unwrap();
		let head = audio_head(&mut conn, A, "r1", Of::RustRound).await.unwrap();
		assert_eq!(
			head,
			Some(AudioHead {
				content_type: "audio/webm",
				sha256: said.sha256.clone()
			})
		);
		assert_eq!(audio_body(&mut conn, A, "r1", Of::RustRound).await.unwrap(), Some(b"said".to_vec()));
		for (subject, id, why) in [
			(B, "r1", "another subject's note is not theirs"),
			(A, "nope", "an unknown note"),
			(A, "l1", "a note of another kind is not read"),
		] {
			assert_eq!(audio_head(&mut conn, subject, id, Of::RustRound).await.unwrap(), None, "{why}");
			assert_eq!(audio_body(&mut conn, subject, id, Of::RustRound).await.unwrap(), None, "{why}");
		}
	}

	/// RR33 (paulgsc/some-ui#4055) and RR34 (paulgsc/some-ui#4056): a week's
	/// friction and focus takes are its subject's Rust Rounds notes whose
	/// `ref` is `<week>:<ticket>:<step>:friction` or `<week>:FOCUS:<at>`, in
	/// the order they were recorded, as instants; no answer, no paste's note,
	/// no other week's, no other subject's and no other kind's.
	#[tokio::test]
	async fn a_weeks_friction_and_focus_are_its_takes_in_recorded_order() {
		let pool = pool().await;
		for (subject, id, of, of_ref, at) in [
			(A, "late", "rust-round", "2026-w46:QM-311:academy:friction", "2026-11-10T09:00:00Z"),
			(A, "early", "rust-round", "2026-w46:QM-312:read:friction", "2026-11-10T09:30:00+02:00"),
			(A, "again", "rust-round", "2026-w46:QM-311:academy:friction", "2026-11-10T09:00:00Z"),
			(A, "answer", "rust-round", "2026-w46:QM-311:2", "2026-11-10T08:00:00Z"),
			(A, "whole", "rust-round", "2026-w46:QM-311", "2026-11-10T08:00:00Z"),
			(A, "next-week", "rust-round", "2026-w47:QM-311:voice:friction", "2026-11-17T08:00:00Z"),
			(A, "card", "rust-round", "indexing-01:a", "2026-11-10T08:00:00Z"),
			(A, "interview", "interview", "2026-w46:about-you", "2026-11-10T08:00:00Z"),
			(B, "theirs", "rust-round", "2026-w46:QM-311:voice:friction", "2026-11-10T08:00:00Z"),
			(A, "focus-late", "rust-round", "2026-w46:FOCUS:2026-11-11T10:00:00.000Z", "2026-11-11T10:00:00Z"),
			(A, "focus-early", "rust-round", "2026-w46:FOCUS:2026-11-10T10:00:00.000Z", "2026-11-10T10:00:00Z"),
			(A, "paste-note", "rust-round", "2026-w46:PASTE:2026-11-10T10:00:00.000Z", "2026-11-10T10:00:00Z"),
			(A, "focus-next", "rust-round", "2026-w47:FOCUS:2026-11-17T10:00:00.000Z", "2026-11-17T10:00:00Z"),
		] {
			let said = Said {
				at: Some(at),
				..said_take(of, of_ref)
			};
			let note = describe(id, said, id.as_bytes()).unwrap();
			put(&pool, subject, &note, id.as_bytes()).await.unwrap();
		}
		let mut conn = pool.acquire().await.unwrap();
		let takes = week_takes(&mut conn, A, "2026-w46").await.unwrap();
		let held = takes.friction;
		let listed: Vec<(&str, &str, &str)> = held.iter().map(|each| (each.ticket.as_str(), each.step, each.take.as_str())).collect();
		assert_eq!(
			listed,
			[("QM-312", "read", "early"), ("QM-311", "academy", "again"), ("QM-311", "academy", "late")],
			"07:30Z is before 09:00Z; two takes of one ref, by id at a tie"
		);
		assert_eq!(held[0].recorded_at, "2026-11-10T07:30:00.000Z", "as home keeps it: UTC");
		let focus: Vec<(&str, &str)> = takes.focus.iter().map(|each| (each.at.as_str(), each.take.as_str())).collect();
		assert_eq!(
			focus,
			[("2026-11-10T10:00:00.000Z", "focus-early"), ("2026-11-11T10:00:00.000Z", "focus-late")],
			"this week's focus takes, by when recorded, with the moment their ref names"
		);
		let theirs = week_takes(&mut conn, B, "2026-w46").await.unwrap();
		assert_eq!(
			theirs.friction.iter().map(|each| each.take.as_str()).collect::<Vec<_>>(),
			["theirs"],
			"B's own, and none of A's"
		);
		assert!(theirs.focus.is_empty());
		assert_eq!(focus_of("2026-w46", "2026-w46:FOCUS:2026-11-10T10:00:00.000Z").as_deref(), Some("2026-11-10T10:00:00.000Z"));
		for other in [
			"2026-w46:PASTE:2026-11-10T10:00:00.000Z",
			"2026-w47:FOCUS:2026-11-10T10:00:00.000Z",
			"2026-w46:FOCUS:2026-11-10T10:00:00Z",
		] {
			assert_eq!(focus_of("2026-w46", other), None, "{other}");
		}
		assert_eq!(friction_of("2026-w46", "2026-w46:QM-311:voice:friction"), Some((String::from("QM-311"), "voice")));
		for other in [
			"2026-w46:QM-311:2",
			"2026-w47:QM-311:voice:friction",
			"2026-w46:QM-311:2:friction",
			"2026-w46:QM-311:2:verdict",
		] {
			assert_eq!(friction_of("2026-w46", other), None, "{other}");
		}
	}

	/// RR40 (paulgsc/some-ui#4156): a week's reflections are its subject's
	/// Rust Rounds notes said on a reading, `<week>:<ticket>:reading:<n>:<at>`,
	/// in the order they were recorded, each with what its `ref` names, and
	/// none is friction or focus.
	#[tokio::test]
	async fn a_weeks_reflections_are_its_takes_in_recorded_order() {
		let pool = pool().await;
		for (subject, id, of_ref, at) in [
			(A, "late", "2026-w46:QM-311:reading:1:2026-11-09T11:00:00.000Z", "2026-11-11T11:00:00Z"),
			(A, "early", "2026-w46:QM-312:reading:2:2026-11-10T11:00:00.000Z", "2026-11-10T11:00:00Z"),
			(A, "next-week", "2026-w47:QM-311:reading:1:2026-11-17T11:00:00.000Z", "2026-11-17T11:00:00Z"),
			(A, "answer", "2026-w46:QM-311:2", "2026-11-10T11:00:00Z"),
			(B, "theirs", "2026-w46:QM-311:reading:1:2026-11-10T11:00:00.000Z", "2026-11-10T11:00:00Z"),
		] {
			let said = Said {
				at: Some(at),
				..said_take("rust-round", of_ref)
			};
			let note = describe(id, said, id.as_bytes()).unwrap();
			put(&pool, subject, &note, id.as_bytes()).await.unwrap();
		}
		let takes = week_takes(&mut pool.acquire().await.unwrap(), A, "2026-w46").await.unwrap();
		let said = |ticket: &str, reading: u8, at: &str, take: &str, recorded_at: &str| Reflection {
			ticket: ticket.to_owned(),
			reading,
			at: at.to_owned(),
			take: take.to_owned(),
			recorded_at: recorded_at.to_owned(),
		};
		assert_eq!(
			takes.reflections,
			[
				said("QM-312", 2, "2026-11-10T11:00:00.000Z", "early", "2026-11-10T11:00:00.000Z"),
				said("QM-311", 1, "2026-11-09T11:00:00.000Z", "late", "2026-11-11T11:00:00.000Z")
			],
			"by when recorded, not by the moment the ref names"
		);
		assert!(takes.friction.is_empty() && takes.focus.is_empty());
		let said = "2026-w46:QM-311:reading:2:2026-11-10T10:00:00.000Z";
		assert_eq!(reflection_of("2026-w46", said), Some((String::from("QM-311"), 2, String::from("2026-11-10T10:00:00.000Z"))));
		for (week, other) in [
			("2026-w47", said),
			("2026-w46", "2026-w46:QM-311:2"),
			("2026-w46", "2026-w46:QM-311:read:friction"),
			("2026-w46", "2026-w46:FOCUS:2026-11-10T10:00:00.000Z"),
		] {
			assert_eq!(reflection_of(week, other), None, "{other} in {week}");
		}
	}

	/// The rebuild that widened `voice_note` for `rust-round` keeps every note
	/// held before it, still append-only, still indexed, still leaving with
	/// the account; going back refuses once a Rust Rounds note is held.
	#[tokio::test]
	async fn the_notes_rebuilt_for_rust_rounds_keep_what_was_held_before() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		MIGRATOR.undo(&pool, BEFORE_RUST_ROUND).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(A)
			.bind(A.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		assert!(
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, 'early', 'rust-round', 'r:c', 'then', 'audio/webm', 1, 'abc', 'now')",
			)
			.bind(A)
			.execute(&pool)
			.await
			.is_err(),
			"before the rebuild a Rust Rounds note is refused"
		);
		let lens = describe("l1", said_take("lens", "two-cups"), b"lens").unwrap();
		put(&pool, A, &lens, b"lens").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();

		let held: Vec<(String, String, String)> = sqlx::query_as("SELECT note_id, of_kind, sha256 FROM voice_note ORDER BY note_id")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(held, [("l1".into(), "lens".into(), lens.sha256.clone())]);
		let refused = sqlx::query("UPDATE voice_note SET of_ref = 'x'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "still append-only");
		let index: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'voice_note_by_stored_at'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(index, 1, "the transcriber's index is back");

		let said = describe("r1", said_take("rust-round", "indexing-01:a"), b"said").unwrap();
		put(&pool, A, &said, b"said").await.unwrap();
		assert!(MIGRATOR.undo(&pool, BEFORE_RUST_ROUND).await.is_err(), "a held Rust Rounds note refuses the rollback");
		assert_eq!(rows(&pool, "voice_note").await, 2, "and nothing went");

		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		assert_eq!(rows(&pool, "voice_note").await + rows(&pool, "voice_note_audio").await, 0, "still leaves with the account");
	}

	/// Every kind a note is said for, by the name the phone sends and home
	/// stores (the type holds the set, C1893); and the kinds whose audio home
	/// gives back, listed by hand so a kind added later stays home until it
	/// is listed (IW1,
	/// paulgsc/some-ui#2932, adds `interview` to both; KP4,
	/// paulgsc/server#1261, adds `hunch` to both).
	#[test]
	fn the_kinds_and_the_kinds_played_back_are_pinned() {
		assert_eq!(
			Of::ALL.map(Of::as_str),
			[
				"reflection",
				"jobs",
				"scene",
				"game",
				"studio",
				"soundbite",
				"lens",
				"leetype",
				"rust-round",
				"interview",
				"hunch",
				"day"
			]
		);
		for of in Of::ALL {
			assert_eq!(Of::named(of.as_str()), Some(of));
		}
		assert_eq!(
			PLAYED_BACK.map(Of::as_str),
			[
				"reflection",
				"jobs",
				"scene",
				"game",
				"studio",
				"soundbite",
				"lens",
				"leetype",
				"rust-round",
				"interview",
				"hunch",
				"day"
			]
		);
	}

	/// IW1 (paulgsc/some-ui#2932): an interview take names the week's
	/// question it answers, or the week's teleprompter card it reads
	/// (paulgsc/some-ui#2936). Any other `ref` is refused for it, and its rule
	/// binds no other kind.
	#[test]
	fn an_interview_take_names_its_question_or_the_card_it_reads() {
		for good in [
			"2026-w47:about-you",
			"2026-w01:q1",
			"2026-w47:read:home-first",
			"2026-w53:read:c2",
			"step-mail-18c2f:pay",
			"step-mail-18c2f:read:epic-2931",
		] {
			assert!(is_interview_ref(good), "{good}");
			let note = describe("i1", said_take("interview", good), b"said").unwrap();
			assert_eq!((note.of, note.of_ref.as_str()), (Of::Interview, good));
		}
		for bad in [
			"about-you",
			"2026-w47",
			"2026-w47:",
			"2026-w47:read",
			"2026-w47:read:",
			"2026-w47:read:Home",
			"2026-w47:about-you:extra",
			"2026-w47:ask:c1",
			"2026-w47:About-you",
			"2026-w47:about--you",
			"2026-w54:about-you",
			"w47:about-you",
			"2026-w47:read:c1:more",
			"step-:pay",
			"step-mail.18c2f:pay",
			"Step-mail:pay",
			"step-mail-18c2f",
			"step-mail-18c2f:read",
			"mail-18c2f:pay",
		] {
			assert!(!is_interview_ref(bad), "{bad}");
			let refused = describe("i1", said_take("interview", bad), b"said").unwrap_err();
			assert_eq!(refused.iter().map(|(field, _)| *field).collect::<Vec<_>>(), ["ref"], "{bad}");
		}
		assert!(describe("l1", said_take("lens", "about-you"), b"said").is_ok(), "the rule is the interview's alone");
	}

	/// The rebuild that widened `voice_note` for `hunch` (KP4,
	/// paulgsc/server#1261) keeps every note held before it, row for row,
	/// still append-only, with both its indexes, still leaving with the
	/// account; going back refuses once a hunch is held, and loses nothing.
	#[tokio::test]
	async fn the_notes_rebuilt_for_hunch_keep_every_row_held_before() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		MIGRATOR.undo(&pool, BEFORE_HUNCH).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(A)
			.bind(A.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		let insert = |id: &'static str, of: &'static str, of_ref: &'static str| {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, ?3, ?4, 'then', 'audio/webm', 1, 'abc', 'now')",
			)
			.bind(A)
			.bind(id)
			.bind(of)
			.bind(of_ref)
		};
		assert!(insert("h0", "hunch", "h-1").execute(&pool).await.is_err(), "before the rebuild a hunch is refused");
		for (id, of, of_ref) in [
			("n1", "reflection", "session-7f2a"),
			("n2", "studio", "ep04:s1:1"),
			("n3", "interview", "2026-w47:about-you"),
			("n4", "rust-round", "2026-w46:QM-311"),
		] {
			insert(id, of, of_ref).execute(&pool).await.unwrap();
		}
		let held = || {
			sqlx::query_as::<_, (String, String, String, String, String, i64, String, String)>(
				"SELECT subject_id, note_id, of_kind, of_ref, recorded_at, size, sha256, stored_at FROM voice_note ORDER BY note_id",
			)
		};
		let before = held().fetch_all(&pool).await.unwrap();
		assert_eq!(before.len(), 4);
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(held().fetch_all(&pool).await.unwrap(), before, "every row, as it was");

		insert("h1", "hunch", "0b9c1f0e-5a3f-4c1e-9d6b-2f1d8e7a6c5b-1").execute(&pool).await.unwrap();
		let refused = sqlx::query("UPDATE voice_note SET of_ref = 'x'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "still append-only");
		let indexes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('voice_note_by_stored_at', 'voice_note_by_ref')")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert_eq!(indexes, 2, "the transcriber's and the reconciler's indexes are back");

		assert!(MIGRATOR.undo(&pool, BEFORE_HUNCH).await.is_err(), "a held hunch refuses the rollback");
		assert_eq!(rows(&pool, "voice_note").await, 5, "and nothing went");

		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		assert_eq!(rows(&pool, "voice_note").await, 0, "still leaves with the account");
	}

	/// `voice_note` and everything named on it, as `sqlite_master` writes them,
	/// the renamed table's quoted name read unquoted.
	async fn note_schema(pool: &SqlitePool) -> Vec<(String, String)> {
		let objects: Vec<(String, String)> =
			sqlx::query_as("SELECT name, sql FROM sqlite_master WHERE tbl_name = 'voice_note' OR name = 'voice_note_leaves_with_account' ORDER BY name")
				.fetch_all(pool)
				.await
				.unwrap();
		objects
			.into_iter()
			.map(|(name, sql)| (name, sql.replacen("CREATE TABLE \"voice_note\" (", "CREATE TABLE voice_note (", 1)))
			.collect()
	}

	/// The last rebuild (C1893): every row kept, both triggers and both
	/// indexes word for word, and the table the earlier migrations made less
	/// only its `of_kind` CHECK; its down refuses while a `day` note is held
	/// (C1873's rule) and otherwise restores that table exactly.
	#[tokio::test]
	async fn the_last_rebuild_drops_only_the_kind_check_and_keeps_every_note() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		let after = note_schema(&pool).await;
		MIGRATOR.undo(&pool, BEFORE_TYPE_HOLDS_KINDS).await.unwrap();
		let before = note_schema(&pool).await;
		// What 20261127000200 and every migration before it made, run on their
		// own: the precedent the rebuild is held to, not this migration's down.
		let original = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		for migration in MIGRATOR.iter().filter(|migration| migration.version <= HUNCH && migration.migration_type.is_up_migration()) {
			sqlx::raw_sql(&migration.sql).execute(&original).await.unwrap();
		}
		let original = note_schema(&original).await;
		assert_eq!(before, original, "down restores what the earlier migrations made");
		let check = " CHECK (of_kind IN ('reflection', 'jobs', 'scene', 'game', 'studio', 'soundbite', 'lens', 'leetype', 'rust-round', 'interview', 'hunch'))";
		let unchecked: Vec<(String, String)> = original.iter().map(|(name, sql)| (name.clone(), sql.replacen(check, "", 1))).collect();
		assert_ne!(unchecked, original, "the earlier table had the CHECK");
		assert_eq!(after, unchecked, "the same table, columns, CHECKs, triggers and indexes, less only of_kind's CHECK");

		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(A)
			.bind(A.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		for (id, of) in [("n1", "reflection"), ("n2", "hunch"), ("n3", "game")] {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, ?3, 'r', 'then', 'audio/webm', 1, 'abc', 'now')",
			)
			.bind(A)
			.bind(id)
			.bind(of)
			.execute(&pool)
			.await
			.unwrap();
		}
		let held = || {
			sqlx::query_as::<_, (String, String, String, String, String, String, i64, String, String)>(
				"SELECT subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at FROM voice_note ORDER BY note_id",
			)
		};
		let kept = held().fetch_all(&pool).await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(held().fetch_all(&pool).await.unwrap(), kept, "every row, as it was");
		assert_eq!(note_schema(&pool).await, after);

		let day = describe("d1", said_take("day", "2026-12-07"), b"said").unwrap();
		assert_eq!(put(&pool, A, &day, b"said").await.unwrap(), Change::Added, "a day note is stored now");
		let refused = sqlx::query("UPDATE voice_note SET of_ref = 'x'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "still append-only");
		let refused = MIGRATOR.undo(&pool, BEFORE_TYPE_HOLDS_KINDS).await.unwrap_err();
		assert!(refused.to_string().contains("CHECK constraint failed"), "a held day note refuses the rollback: {refused}");
		assert_eq!(rows(&pool, "voice_note").await, 4, "and nothing went");
		assert_eq!(note_schema(&pool).await, after, "the table is as it was");
		// With the day note gone (with its account), down keeps every other
		// note and restores the CHECK exactly.
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(B)
			.bind(B.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		let day_left = sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		assert_eq!(day_left.rows_affected(), 1);
		assert_eq!(rows(&pool, "voice_note").await, 0, "still leaves with the account");
		for (id, of) in [("k1", "reflection"), ("k2", "hunch")] {
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, ?2, ?3, 'r', 'then', 'audio/webm', 1, 'abc', 'now')",
			)
			.bind(B)
			.bind(id)
			.bind(of)
			.execute(&pool)
			.await
			.unwrap();
		}
		let kept = held().fetch_all(&pool).await.unwrap();
		MIGRATOR.undo(&pool, BEFORE_TYPE_HOLDS_KINDS).await.unwrap();
		assert_eq!(held().fetch_all(&pool).await.unwrap(), kept, "down keeps every note");
		assert_eq!(note_schema(&pool).await, original, "with no day note held, down restores the CHECK exactly");
	}

	/// With no `of_kind` CHECK (C1893), the type and its one writer hold the
	/// set: a note of every kind written goes in through `describe` and
	/// `put_note`, under its `Of::as_str`, and the table lists no kinds.
	/// That `put_note` is the only production writer is `file_host`'s
	/// `voice_note_has_one_production_writer_which_holds_its_kinds`.
	#[tokio::test]
	async fn voice_notes_hold_only_the_kinds_of_the_type() {
		let pool = pool().await;
		for (id, of, of_ref) in [
			("t1", "reflection", "session-7f2a"),
			("t2", "hunch", "h-1"),
			("t3", "day", "2026-12-07"),
			("t4", "lens", "line-3"),
		] {
			let note = describe(id, said_take(of, of_ref), b"said").unwrap();
			put(&pool, A, &note, b"said").await.unwrap();
		}
		let held: Vec<String> = sqlx::query_scalar("SELECT DISTINCT of_kind FROM voice_note ORDER BY of_kind")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(held, ["day", "hunch", "lens", "reflection"]);
		assert!(held.iter().all(|kind| Of::named(kind).is_some()), "every kind held is the type's: {held:?}");
		assert!(
			Of::ALL.iter().all(|of| Of::named(of.as_str()) == Some(*of)),
			"and every kind of the type has its stored name"
		);
		let sql: String = sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE name = 'voice_note'")
			.fetch_one(&pool)
			.await
			.unwrap();
		assert!(!sql.contains("of_kind IN"), "no CHECK lists the kinds: {sql}");
		assert!(sql.contains("content_type IN"), "the other CHECKs stay");
	}

	/// KP4 (paulgsc/server#1261): a spoken hunch names the hunch its lookup
	/// sends, which a hunch no phrase did is kept under, so its `ref` is no
	/// longer than a hunch's name may be.
	#[test]
	fn a_hunch_names_the_hunch_its_lookup_sends() {
		let hunch = "0b9c1f0e-5a3f-4c1e-9d6b-2f1d8e7a6c5b-1";
		let note = describe("h1", said_take("hunch", hunch), b"said").unwrap();
		assert_eq!((note.of, note.of_ref.as_str()), (Of::Hunch, hunch));
		assert!(describe("h1", said_take("hunch", &"a".repeat(64)), b"said").is_ok());
		let refused = describe("h1", said_take("hunch", &"a".repeat(65)), b"said").unwrap_err();
		assert_eq!(refused.iter().map(|(field, _)| *field).collect::<Vec<_>>(), ["ref"]);
		assert!(describe("l1", said_take("lens", &"a".repeat(65)), b"said").is_ok(), "the rule is the hunch's alone");
	}

	/// A day note names its day as a bare date, by the date rule a game
	/// bite's `day:` ref meets (CLK9), which is unchanged.
	#[test]
	fn a_day_note_names_its_day() {
		let note = describe("d1", said_take("day", "2026-12-07"), b"said").unwrap();
		assert_eq!((note.of, note.of_ref.as_str()), (Of::Day, "2026-12-07"));
		for refused in ["2026-13-01", "2026-02-30", "day:2026-12-07", "2026-12-7", "1999-12-31", "2101-01-01"] {
			let problems = describe("d1", said_take("day", refused), b"said").unwrap_err();
			assert_eq!(problems, [("ref", "not the day it is about: YYYY-MM-DD")], "{refused}");
		}
		assert_eq!(day_of("day:2026-12-07"), date_of("2026-12-07"));
		assert!(day_of("2026-12-07").is_none(), "a game bite's day keeps its prefix");
		assert!(is_game_ref("day:2026-12-07") && !is_game_ref("2026-12-07"));
	}

	/// An interview take is kept as a note like any other, and its audio is
	/// read back for its own subject only, and only as that kind.
	#[tokio::test]
	async fn an_interview_takes_audio_is_kept_and_read_back_by_its_subject_only() {
		let pool = pool().await;
		let said = describe("i1", said_take("interview", "2026-w47:read:home-first"), b"said").unwrap();
		assert_eq!(put(&pool, A, &said, b"said").await.unwrap(), Change::Added);
		assert_eq!(put(&pool, A, &said, b"said").await.unwrap(), Change::Unchanged, "a retry writes nothing");
		let other = describe("i1", said_take("interview", "2026-w47:read:home-first"), b"other").unwrap();
		assert!(matches!(put(&pool, A, &other, b"other").await, Err(VoiceError::Rewritten)), "never replaced");
		assert_eq!(rows(&pool, "game_bite").await, 0, "it carries no bite");

		let mut conn = pool.acquire().await.unwrap();
		assert_eq!(
			audio_head(&mut conn, A, "i1", Of::Interview).await.unwrap(),
			Some(AudioHead {
				content_type: "audio/webm",
				sha256: said.sha256.clone()
			})
		);
		assert_eq!(audio_body(&mut conn, A, "i1", Of::Interview).await.unwrap(), Some(b"said".to_vec()));
		assert_eq!(audio_head(&mut conn, B, "i1", Of::Interview).await.unwrap(), None, "another subject's note is not theirs");
		assert_eq!(audio_head(&mut conn, A, "i1", Of::RustRound).await.unwrap(), None, "read only as its own kind");
	}

	/// The rebuild that widened `voice_note` for `interview` keeps every note
	/// held before it, still append-only, still indexed for the transcriber
	/// and the reconciler, still leaving with the account; going back refuses
	/// once an interview take is held.
	#[tokio::test]
	async fn the_notes_rebuilt_for_interviews_keep_what_was_held_before() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		MIGRATOR.undo(&pool, BEFORE_INTERVIEW).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(A)
			.bind(A.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		assert!(
			sqlx::query(
				"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
				 VALUES (?1, 'early', 'interview', '2026-w47:q1', 'then', 'audio/webm', 1, 'abc', 'now')",
			)
			.bind(A)
			.execute(&pool)
			.await
			.is_err(),
			"before the rebuild an interview take is refused"
		);
		let round = describe("r1", said_take("rust-round", "indexing-01:a"), b"round").unwrap();
		put(&pool, A, &round, b"round").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();

		let held: Vec<(String, String, String)> = sqlx::query_as("SELECT note_id, of_kind, sha256 FROM voice_note ORDER BY note_id")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(held, [("r1".into(), "rust-round".into(), round.sha256.clone())]);
		let refused = sqlx::query("UPDATE voice_note SET of_ref = 'x'").execute(&pool).await;
		assert!(refused.unwrap_err().to_string().contains("append-only"), "still append-only");
		let indexes: Vec<String> = sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'voice_note' AND sql IS NOT NULL ORDER BY name")
			.fetch_all(&pool)
			.await
			.unwrap();
		assert_eq!(indexes, ["voice_note_by_ref", "voice_note_by_stored_at"], "both indexes are back");

		let said = describe("i1", said_take("interview", "2026-w47:q1"), b"said").unwrap();
		put(&pool, A, &said, b"said").await.unwrap();
		assert!(MIGRATOR.undo(&pool, BEFORE_INTERVIEW).await.is_err(), "a held interview take refuses the rollback");
		assert_eq!(rows(&pool, "voice_note").await, 2, "and nothing went");

		sqlx::query("DELETE FROM account WHERE subject_id = ?1").bind(A).execute(&pool).await.unwrap();
		assert_eq!(rows(&pool, "voice_note").await + rows(&pool, "voice_note_audio").await, 0, "still leaves with the account");
	}

	#[test]
	fn a_number_is_whole_and_in_range_or_refused() {
		assert_eq!(whole("-86400000", true, 86_400_000), Some(-86_400_000));
		assert_eq!(whole("-86400001", true, 86_400_000), None);
		assert_eq!(whole("-9223372036854775808", true, 86_400_000), None, "i64::MIN is refused, not wrapped");
		assert_eq!(whole("+1", true, 10), None);
		assert_eq!(whole("-1", false, 10), None);
	}

	/// #3049's columns go back only while no bite holds a unit: one that does
	/// refuses the rollback and nothing goes; without, the round trip is clean.
	#[tokio::test]
	async fn the_unit_columns_go_back_only_while_no_bite_holds_one() {
		// The version before the unit migration: #1071's `cards_essay_video_deletion`,
		// whose own down is not this test's to run.
		const BEFORE_UNIT: i64 = 20_261_121_000_200;
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(A)
			.bind(A.as_bytes())
			.execute(&pool)
			.await
			.unwrap();
		put(&pool, A, &describe("plain", said_game(without_unit(said_bite())), b"one").unwrap(), b"one")
			.await
			.unwrap();
		MIGRATOR.undo(&pool, BEFORE_UNIT).await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		assert_eq!(rows(&pool, "game_bite").await, 1, "a bite with no unit survives the round trip");

		put(&pool, A, &game("b1", b"two"), b"two").await.unwrap();
		assert!(MIGRATOR.undo(&pool, BEFORE_UNIT).await.is_err(), "a held unit refuses the rollback");
		let held: (Option<String>, Option<String>) = sqlx::query_as("SELECT unit, unit_side FROM game_bite WHERE note_id = 'b1'").fetch_one(&pool).await.unwrap();
		assert_eq!(held, (Some("defense".to_owned()), Some("BUF".to_owned())), "and nothing went");
	}
}
