//! Whose request is this?
//!
//! Everything per-person — the charge ledger, the subscription table, the
//! intervention log, study sessions — is keyed by subject, and this is the one
//! place a request's subject is decided: [`SubjectId::from_request_parts`]
//! reads the session (a browser's cookie, or a paired phone's bearer token)
//! and looks it up. [`BrowserSubject`] narrows it to a browser's passkey
//! sign-in, for what a phone's token must not reach. A request with no live
//! session is refused with `401`, and a state-changing one from an untrusted
//! origin with `403` (`auth::csrf`); there is no fallback subject. Passkey auth changed this
//! module's extractor body and nothing downstream of it, as the seam was built
//! to allow (#252, #261, #372). See docs/identity.md.

use crate::{
	auth::{
		cookie::{Carrier, SessionToken},
		AuthContext,
	},
	write_order::Its,
	FileHostError,
};
use axum::extract::{FromRef, FromRequestParts};
use axum::http::request::Parts;
use rand::RngCore;
use std::sync::{Arc, OnceLock};
use tokio::sync::OwnedRwLockReadGuard;

/// Tables whose rows belong to one subject, and what they hold.
///
/// Each is keyed by a `subject_id` column. Deleting an account deletes the subject's rows
/// from every one of them (`handlers::auth::delete_account`), and the privacy
/// schema test fails if a migrated table has a `subject_id` and is missing
/// here, so a new per-person table cannot outlive its account by omission.
/// A table here is also named, under the kind the person is told it is, in
/// docs/identity.md's "What deleting an account erases" (invariant 22).
pub const SUBJECT_SCOPED_TABLES: &[(&str, &str)] = &[
	("account", "the account itself: a subject id and its WebAuthn user handle"),
	("activity_outcome", "per-block study outcomes"),
	(
		"app_event",
		"how each obligation the owner's phone ran ended (paulgsc/some-ui CK2): which process and screen by the code's names, the ending, whether it worked, how long it took to be ready and to run, a take's peak level, the build, and when it started and reached home; no audio, words or content. See docs/identity.md invariant 34",
	),
	(
		"aph_entry",
		"the owner's aph log (paulgsc/some-ui `packages/ui/aph`), every revision of every entry: the figures, labels and note as written, and when each revision was written; see docs/identity.md",
	),
	("aph_settings", "the checkpoints, goals and labels the aph log is read against, every revision"),
	("auth_session", "hashes of the account's sign-in sessions, when they expire, and which are paired phones and what the owner named them"),
	(
		"bite_mapping",
		"the scenario home accepted for each of the owner's game bites said first and left for later (paulgsc/some-ui#2081, GWB7): the bite by id, the scenario, what proposed it, the versions it was checked under, and when; see docs/identity.md invariant 23",
	),
	(
		"bite_match",
		"which play each of the owner's game bites was matched to (paulgsc/some-ui#2081, GWB7): the bite by id, the scenario, ESPN's play id or why none, the seconds between them, the engine's version, and when; for a bite said with no game known, the game home placed it in or why none (no row carries those yet, paulgsc/server#1388); see docs/identity.md invariant 23",
	),
	("engagement_charge", "engagement model state"),
	("engagement_gate", "the waker's due index"),
	(
		"game_bite",
		"what each of the owner's game bites (a voice note said while watching a game) was said about and what the screen showed: the scenario and how it came to be said, the offer, the live strip and context line, whether they were watching, when they started saying it, the phone's clock offset, for a bite said with no game known the phone's UTC offset (coarse location), the mode and the scenario set's version; see docs/identity.md invariant 23",
	),
	(
		"idea_answer",
		"each answer of each revision of the owner's ideas (STUDIO ST26): the question it answers and either the studio voice note that answers it, by id, or the words the owner typed when voice failed (at most 1,000 characters); see docs/identity.md invariant 32",
	),
	(
		"idea_furnishing",
		"each time the owner marked one of their ideas as still being furnished or not (STUDIO ST26), and when home recorded it; the owner's alone, read for no routine; see docs/identity.md invariant 32",
	),
	(
		"idea_list_mark",
		"each entry the owner added to or took off the topics and keywords lists their ideas pick from (STUDIO ST26), and when; see docs/identity.md invariant 32",
	),
	(
		"idea_revision",
		"every revision of the owner's ideas sent home (STUDIO ST26): the title they typed, the topic, the format (short or video), the keywords, the question set's version, when the idea was begun and the revision sent, and when it reached home; see docs/identity.md invariant 32",
	),
	(
		"idea_set_aside",
		"each of the owner's ideas the owner set aside (STUDIO ST26), and when home recorded it; the idea itself is kept; see docs/identity.md invariant 32",
	),
	("intervention_log", "what the waker decided and when"),
	(
		"interview_essay_video_deletion",
		"each step of a week of mock interview's essay video let go (paulgsc/some-ui#2937, IW6): the week, video or rest, whether the owner let it go or a take it played was deleted (that take's voice-note id), its YouTube id, the bytes that went and when. See docs/identity.md invariant 23",
	),
	(
		"interview_essay_video_link",
		"each YouTube link the owner recorded for a week of mock interview's essay video (paulgsc/some-ui#2937, IW6): the week, the video's id and when. The video plays the owner's own takes. See docs/identity.md invariant 23",
	),
	(
		"interview_week_draft",
		"the owner's current draft of each week of mock interview not yet final (paulgsc/some-ui#2935, IW4): which questions they answered and which teleprompter cards they read, each with which take (a voice note, by id) and when it was recorded, which they passed over, when they sent it and when it reached home; replaced by each later send before the week's deadline, and gone once the week is final. See docs/identity.md invariant 28",
	),
	(
		"interview_week_final",
		"each week of mock interview as it stood at its deadline (paulgsc/some-ui#2935, IW4), the owner's draft then: which questions they answered and which teleprompter cards they read, each with which take (a voice note, by id) and when it was recorded, which they passed over, when they sent it and when it reached home. See docs/identity.md invariant 28",
	),
	(
		"jobs_event",
		"the owner's Jobs log (paulgsc/some-ui `apps/www/src/lib/jobs`), every event: picks taken, passed or archived and why, why the owner fits one taken, how applying went, outcomes, postings found by hand, as written, and when each was recorded and reached home; see docs/identity.md",
	),
	(
		"jobs_notice_device",
		"the owner's phones that asked to be told when a morning run's record arrives: each one's FCM registration token, which names that install of the app to Google, and when it asked; see docs/identity.md invariant 24",
	),
	(
		"jobs_notice_sent",
		"which of the owner's morning runs home told the phones of: the run record's name, what was said (picks, couldn't finish, or nothing for a re-run), to how many phones, and when; see docs/identity.md invariant 24",
	),
	(
		"korean_entry",
		"the owner's Korean record (paulgsc/some-ui#2100), every revision of every entry: the word sets they study on, each word's pace, each sentence's tally, the lens record, the practice record, the set left unfinished and their answers at a sitting's end, as the phone sent them, and when each revision was written; see docs/identity.md invariant 25",
	),
	(
		"session_note",
		"what the owner's phone noted around each study session (paulgsc/some-ui#4281), every revision of every note: each stop, when and how, the reason picked and how it ended, how a finished session was opened and picked up again, and the owner's answers at its end, each one of a fixed few, as the phone sent them, and when each revision was written; see docs/identity.md invariant 43",
	),
	(
		"learner_shelf",
		"items a learner generated and chose to keep (#387): key, content hash, when kept, and the body verbatim — nothing derived from play; see docs/identity.md",
	),
	(
		"leetype_session_event",
		"the owner's LeetType session log (paulgsc/some-ui `packages/ui/leetype/src/lib/leetype/session-log`), every event of every session sent home: the session file played, each pick and how long it took, readings placed, opened, saved or read, rounds parked, returned and confirmed, how each spoken answer was given and whether it was strong (never what was said, typed or ticked), which round a take's rubric was shown for (by name only), how the session ended, and when each was recorded and reached home; see docs/identity.md",
	),
	(
		"mailbox_archive",
		"the owner's files home archived from the Jobs mailbox, from any folder: their bytes as the mailbox held them, hash, size, sequence number, when each was first put and when home stored it; see docs/identity.md invariants 19 and 21",
	),
	(
		"mailbox_archive_answer",
		"each answer the Jobs mailbox gave when home asked it to drop one of the owner's written reflections or drama prompts home had archived, and when; see docs/identity.md invariant 21",
	),
	(
		"mailbox_handed",
		"each answer the Jobs mailbox gave when home handed it one of the owner's files, and when; see docs/identity.md invariant 19",
	),
	(
		"mailbox_item",
		"the files home read from the Jobs mailbox for the owner (paulgsc/some-ui `apps/mailbox`), each a routine's file (such as the Jobs digest, the reflections routine's word sets, dramas and run records, a LeetType session file, a week of Rust Rounds, or the on-call routine's answer to one of the owner's asks, which may hold its reply to a reflection of theirs): its bytes as the mailbox held them, its hash, size and sequence number, and when home read it; see docs/identity.md invariant 19",
	),
	(
		"mailbox_leetype_log",
		"each decision home made on the owner's finished LeetType sessions for the mailbox: the session, the highest of its events the decision covered, and either the number its filed file's name carries or why it could not be filed (unreadable, no_file, too_big), and when; see docs/identity.md invariants 18 and 19",
	),
	(
		"mailbox_outgoing",
		"the owner's Jobs decisions and scouts (voice notes named by id only), which of the reflections routine's lessons they opened (names only), what home heard in their voice notes (text only), how each of their finished LeetType sessions went (every event home holds of it, never what was said, typed or ticked), their written reflections (the typed line, its session and when), the drama prompts they asked for (the prompt's stamp and markdown), and their Rust Rounds asks (the ask's stamp, kind, due and the id of what it is about), filed with home for the mailbox: their bytes and hash, and when each was filed; see docs/identity.md invariant 19",
	),
	(
		"mailbox_spoken",
		"which of what the owner said a spoken note is about home told the mailbox (paulgsc/some-ui#4724): the note, the number of what they said, the number its file's name carries, and when; see docs/identity.md invariant 19",
	),
	(
		"mailbox_transcript",
		"which of what home heard in the owner's voice notes it filed for the mailbox: the note, the model that heard it, the number its file's name carries, and when; see docs/identity.md invariant 19",
	),
	("passkey", "the account's passkeys: public keys and counters, no attestation"),
	(
		"phone_running",
		"how each of the owner's paired phones last said it is running (paulgsc/some-ui#4345): the app's build and that commit's time, counts of what waits, was refused or failed by names home lists, how full the app's store is, which permissions are off, the UTC day that last changed, the last UTC day the app was opened there and tried to send, and, for each kind that was left, the UTC day the oldest one began to wait; no word, id or title of a record, no error's text, no device model; see docs/identity.md invariant 44",
	),
	("presence_leases", "which session a subject is looking at, right now"),
	(
		"push_subscriptions",
		"a browser's push endpoint — stable per browser, and known to its push service; see docs/identity.md",
	),
	(
		"quickfire_pick",
		"what the owner picked on each Quickfire card (paulgsc/some-ui#4472): the set, the card, the choice's letter, when they picked and when it reached home, every pick kept. Never whether it was right, which home does not know. See docs/identity.md invariant 28",
	),
	(
		"report_video_deletion",
		"each step of a week's engagement report video let go (paulgsc/some-ui ENG12, #2700): the week, video or rest, its YouTube id, the bytes that went and when. See docs/identity.md invariant 34",
	),
	(
		"report_video_link",
		"each YouTube link the owner recorded for a week's engagement report video (paulgsc/some-ui ENG12, #2700): the week, the video's id and when. See docs/identity.md invariant 34",
	),
	(
		"report_week",
		"each ended week's engagement report as home first wrote it for its render worker (paulgsc/some-ui ENG12, #2700): the owner's counts per pipeline, affordance and surface for the week and the three it is compared with, and the days each was first seen and last taken; no time of day, answer or content. See docs/identity.md invariant 34",
	),
	(
		"rust_round",
		"each Rust Rounds round the owner's phone put (paulgsc/some-ui#2234), as the tutor wrote it: its cards and programs, and a refine card's voice-note id and the tutor's nudge, which can paraphrase what the owner said; and when it reached home. See docs/identity.md invariant 28",
	),
	(
		"rust_round_log",
		"each session of the owner's card-era Rust Rounds log (paulgsc/some-ui#2689, RR14), every revision as the phone sent it: the cards played, what was picked or skipped, which voice notes were said on them (by id), what rustc printed, the pins, the errors pasted from their own code, and the cards the tutor guessed wrong; when it started and reached home. See docs/identity.md invariant 28",
	),
	(
		"cards_essay_own_link",
		"each YouTube link the owner recorded for a cards essay of their own (paulgsc/some-ui#4472): the essay's key, the video's id and when. See docs/identity.md invariant 23",
	),
	(
		"cards_essay_own_deletion",
		"each cards essay of the owner's own that went (paulgsc/some-ui#4472): the essay's key, whether a take it played was deleted (and that take's voice-note id) or a later essay replaced it, its YouTube id if it had one, the bytes that went and when. See docs/identity.md invariant 23",
	),
	(
		"cards_essay_video_deletion",
		"each cards essay withdrawn because a take its spoken cards played was deleted from My data or let go (paulgsc/server#1055): the essay's key, video or rest, that take's voice-note id, the essay's YouTube id if it had one, the bytes that went and when. See docs/identity.md invariant 23",
	),
	(
		"rust_essay_video_deletion",
		"each step of a week's Rust Rounds essay video let go (paulgsc/some-ui#2691, RR16): the week, video or rest, whether the owner let it go or a take it played was deleted (that take's voice-note id), its YouTube id, the bytes that went and when. See docs/identity.md invariant 23",
	),
	(
		"rust_essay_video_link",
		"each YouTube link the owner recorded for a week's Rust Rounds essay video (paulgsc/some-ui#2691, RR16): the week, the video's id and when. The video plays the owner's own takes. See docs/identity.md invariant 23",
	),
	(
		"rust_week_draft",
		"the owner's current draft of each week of Rust Rounds not yet final (paulgsc/some-ui#2832, RR22): which tickets they answered, with which take (a voice note, by id) and when it was recorded, which they passed over, when they sent it and when it reached home; replaced by each later send before the week's deadline, and gone once the week is final. See docs/identity.md invariant 28",
	),
	(
		"rust_week_final",
		"each week of Rust Rounds as it stood at its deadline (paulgsc/some-ui#2832, RR22), the owner's draft then: which tickets they answered, with which take (a voice note, by id) and when it was recorded, which they passed over, when they sent it and when it reached home. See docs/identity.md invariant 28",
	),
	(
		"rust_week_paste",
		"each error the owner pasted from their own code in a week of Rust Rounds (paulgsc/some-ui#2689, RR14), as pasted (at most 20,000 characters), the voice note said on it by id, when it was pasted and reached home. See docs/identity.md invariant 28",
	),
	(
		"rust_week_sent",
		"each week of Rust Rounds the owner sent while a week was sent once (paulgsc/some-ui#2689, RR14), kept as it was: which tickets they answered, with which take (a voice note, by id) and when it was recorded, which they passed over, when they sent it and when it reached home. See docs/identity.md invariant 28",
	),
	(
		"rust_work_span_event",
		"each span of time the owner's phone tracked them working on a week of Rust Rounds (paulgsc/some-ui#3250, RR26): the week, ticket, step, exercise and speak-to points, the phone's own name for the device that started it, when it started and stopped, who stopped it, whether the owner says they worked all, part or none of it and for how many seconds, and when each reached home. See docs/identity.md invariant 28",
	),
	(
		"rust_desk_stretch",
		"each stretch of work the owner's desk measured on an exercise of a week of Rust Rounds (paulgsc/some-ui#4660, RR43): the week, ticket and exercise, when it began, for how many seconds, how many times its program was run and whether a changed one passed, and when it reached home; never what was typed. See docs/identity.md invariant 28",
	),
	(
		"reading_mark",
		"each time the owner marked one of the readings home's web app lists as read or as saved on their computer, or took that back (paulgsc/some-ui#4684, RR46; #4692, RR47): the reading's name, which mark, whether it stands, and when. See docs/identity.md invariant 48",
	),
	(
		"desk_session",
		"the account's paired desk, if any (paulgsc/some-ui#4659, RR42): the hash of its token and when it expires. See docs/identity.md, \"Pairing the desk\"",
	),
	("sessions", "study sessions"),
	(
		"session_deletion",
		"a receipt for each study session the owner deleted (paulgsc/server#1717): the session's id and when it was deleted, nothing of what was in it; see docs/identity.md invariant 45",
	),
	(
		"studio_friction",
		"how each of the owner's Studio sittings went (paulgsc/some-ui ST9): smooth, some snags or rough, the cause chosen or said (at most 200 characters, possibly typed), the sitting and its kind, the shot it was on and a voice note's id, and when each was recorded and reached home; see docs/identity.md invariant 26",
	),
	(
		"studio_sitting_event",
		"the owner's Studio time log (paulgsc/some-ui ST9), every event of every sitting sent home: the sitting and its kind, each screen entered and left by name, the page hidden and shown, the sitting opened and closed, and when each was recorded and reached home; see docs/identity.md invariant 26",
	),
	(
		"studio_video_queued",
		"each revision of a finished Studio video the owner queued on home (paulgsc/some-ui ST33): its DNA as the phone sent it (the template it goes through, the shape built in Studio, the takes by voice note id only, and the data that fills it), its SHA-256, the title, which template and version, when the owner finished it and when it reached home; never logged or filed for the mailbox; see docs/identity.md invariant 36",
	),
	(
		"study_note",
		"the text the owner's phone keeps beside a soundbite or a LeetType spoken answer (paulgsc/some-ui#2180), as the phone sent it: a soundbite's record (when it was recorded, how long it ran, how it came to be recorded, the sessions the phone knew of and its time zone), and an answer's note (the session file and screen, the prompt, the rubric, the points ticked, the answer typed and the take it notes), and when each reached home; see docs/identity.md invariant 30",
	),
	(
		"voice_note",
		"the owner's voice notes sent home by the phone (paulgsc/server#460), game bites, Studio takes, soundbites, grammar-lens takes, LeetType spoken answers, Rust Rounds notes and interview takes included, each described: what it was said for and which one, when it was recorded and reached home, its container, size and hash; see docs/identity.md invariant 23",
	),
	(
		"voice_note_audio",
		"the audio of each of the owner's voice notes, byte for byte as the phone sent it; see docs/identity.md invariant 23",
	),
	(
		"voice_transcript",
		"what home heard in each of the owner's voice notes, every attempt: the model and engine, what was heard (or that nothing was said, or why it could not be heard), the language and its probability, the audio's length, and when; see docs/identity.md invariant 23",
	),
	(
		"voice_transcript_word",
		"each word home heard in the owner's voice notes (paulgsc/some-ui GWB11), per transcript that heard something: the word as heard, its place, and when it began and ended in the note; see docs/identity.md invariant 23",
	),
	(
		"voice_transcript_verdict",
		"what home made of each of the owner's voice notes it heard (paulgsc/server#908, HEARD1): heard, garbled, nothing said or failed, why, under which rule, and the transcriber's own signals it was judged on (how sure the model was, how repetitive and how silent the speech, the languages detected and expected, words per second, the speech's length and loudness); never what was said; see docs/identity.md invariant 23",
	),
	(
		"voice_note_attention",
		"each act of the owner's reconciling a voice note home could not hear (paulgsc/server#912, HEARD3): the note's id, whether the owner kept it, will record it again or deleted it, which verdict that answered, and when; never what was said; see docs/identity.md invariant 23",
	),
	(
		"voice_note_hear_again_supersedes",
		"per request to hear a take again (paulgsc/some-ui#3339), the transcription keys (model names) that had made something of the note when the owner asked: what that request may supersede; the note's id and the request's number, never what was said; see docs/identity.md invariant 23",
	),
	(
		"voice_note_fast_track",
		"each time the owner put one of their takes at the front of home's transcriber's line, or took that back (paulgsc/server#1090): the take's id, the act and when; never what was said; see docs/identity.md invariant 23",
	),
	(
		"stage_want",
		"which of the owner's voice notes a cards essay home holds back is waiting to have heard (paulgsc/server#1091): the essay's key and the note's id, so the transcriber hears those first; rewritten each pass, never what was said; see docs/shared-stages.md",
	),
	(
		"studio_take_on_drive",
		"each of the owner's Studio takes home holds that the build-journal session found in Drive's takes folder too (paulgsc/some-ui#2401): the take's id, when the session looked and the mailbox list that said so; no audio and nothing of Drive's; see docs/identity.md invariant 23",
	),
	(
		"voice_note_meaning",
		"the take library's meaning index (paulgsc/some-ui#2590, ST32): for each of the owner's Studio takes home heard words in, a vector made from those words by a static embedding model, under that model's name; no ref, no text, no time; see docs/identity.md invariant 35",
	),
	(
		"voice_note_about",
		"what the owner said each note said with Speak is about (paulgsc/some-ui#4724): the note's id, 'this' or 'app', when they said so and when home recorded it; the one said last stands; see docs/identity.md invariant 23",
	),
	(
		"voice_note_set_aside",
		"each of the owner's voice notes the owner let go of on the phone (paulgsc/some-ui#2372, D3): the note's id, when it was let go and when home recorded it; the note itself is kept; see docs/identity.md invariant 23",
	),
	(
		"voice_note_deletion",
		"a receipt for each of the owner's voice notes the owner deleted for good from My data on the phone (paulgsc/some-ui#2477): the note's id and kind, when it was recorded, reached home and was deleted, its size, and what went and what stayed in fixed words; never what was said; see docs/identity.md invariant 23",
	),
	(
		"studio_take_move",
		"each move the owner made of a Studio take along the conveyor (paulgsc/some-ui epic #2872, CONVEYOR1): the take's id, the station it left and the one it reached, when, the owner's labels and a short comment if any, and the issue a pickup filed it as; the take itself is a voice note; see docs/identity.md invariant 23",
	),
	(
		"drama_prompt",
		"each next scene's prompt the owner's phone asked for and sent home (paulgsc/some-ui#2179): the prompt's markdown as written, which holds the scene asked for and the last drama's review in the owner's words, its stamp, and when it reached home; and each Rust Rounds ask for the on-call routine (paulgsc/server#1584): its stamp, whether to try a paste, fold in a focus take or answer a reflection said on a reading, when it is due, and the id of the paste, take or reflection; see docs/identity.md invariant 31",
	),
	(
		"phrase_hunch",
		"each hunch no Korean phrase did that the owner asked home (paulgsc/server#1261, KPLAY's KP4): the phone's name for the hunch, the owner's words as typed or as home heard them, and when home kept it; a spoken hunch's take is a voice note named by the same hunch, and nothing here points at it; see docs/identity.md invariant 41",
	),
	(
		"conversation_event",
		"each event of the owner's conversation essays' records (paulgsc/server#1243, HOST16-S): the topic and points the owner gave, each podcast version the agent wrote, the owner's flags and withdrawals, home's measure of a version's audio, the green light, the agent's emotion notes and the owner's preview approvals, each as sent, with when it reached home; a take is named by its id only; see docs/identity.md invariant 40",
	),
	(
		"conversation_render",
		"each step of the owner's conversation versions home handed the render worker (PDG2 d2): the conversation and version, the podcast or the video, the video's episode key, the feed and the agent's line voice, and when it was given; no words; see docs/identity.md invariant 40",
	),
	(
		"conversation_render_withdrawal",
		"a receipt per conversation version home withdrew because a take it plays was deleted from My data or its recording let go (#1426): the conversation and version, the note, and when; see docs/identity.md invariant 40",
	),
	(
		"conversation_render_link",
		"each YouTube link the owner recorded for one of their conversation episodes (#1343): the episode's key, the video's id, and when; see docs/identity.md invariant 40",
	),
	(
		"conversation_render_deletion",
		"a receipt per step of one of the owner's conversation episodes let go (#1343): the episode's key, the step, the link it had, the bytes that went, and when; see docs/identity.md invariant 40",
	),
	(
		"episode_note",
		"each note the owner's phone left at a moment of a feed's episode and sent home (paulgsc/some-ui#2745): the feed and episode, the moment, the categories picked from the fixed set, the voice note id of the take said for it if any, when it was written, and when it reached home; see docs/identity.md invariant 38",
	),
	(
		"written_reflection",
		"each written reflection the owner's phone sent home (paulgsc/some-ui#2178): the typed line as typed, the session it is about, when it was written and how far into the session, and when it reached home; see docs/identity.md invariant 29",
	),
	(
		"clock_record",
		"each record the owner's phone kept for Clock and sent home (paulgsc/some-ui#3705): what the owner said they were doing and when, skipped practice and why, corrected shifts, appointments and errands with their notes, guesses a correction dropped, each day's plan, each tune the owner accepted or declined (paulgsc/some-ui#3714), each mode the owner set on the dial (paulgsc/some-ui#3845), each step of a routine they marked done or skipped, and each change Clock learned and proposed that they accepted or declined, as sent, with the day it is about and when it reached home; see docs/identity.md invariant 42",
	),
];

/// Who a request is acting for.
///
/// Only this module can make one (#372). The extractor below is the single
/// place a request's subject is decided, which only holds if nothing else can
/// construct a `SubjectId` and hand it to a repository. Code outside this
/// module that tries does not compile. (The first example does compile, so a
/// `compile_fail` below can only be failing on the constructor, not on a
/// wrong path.)
///
/// ```
/// fn accepts(subject: &file_host::subject::SubjectId) -> &str {
///     subject.as_str()
/// }
/// ```
///
/// ```compile_fail
/// let _: file_host::subject::SubjectId = serde_json::from_str("\"subject-forged\"").unwrap();
/// ```
///
/// ```compile_fail
/// let _ = file_host::subject::SubjectId { id: "subject-forged".to_owned(), _hold: todo!() };
/// ```
///
/// It also carries the request's hold against the account being deleted
/// while the request runs (`AuthContext::hold_against_deletion`), so a write
/// a handler makes through it cannot outlive the account.
///
/// Background work that already holds a stored subject id (the waker reads
/// them back from `engagement_gate`) works with that `&str` directly; it is
/// not deciding who a request is for, so it has no reason to mint one.
#[derive(Debug, Clone)]
pub struct SubjectId {
	id: String,
	_hold: Hold,
}

/// A request's hold against its account being deleted while it runs
/// (`AuthContext::hold_against_deletion`). Released when the last clone of
/// the `SubjectId` carrying it is dropped.
#[derive(Debug, Clone)]
struct Hold {
	_guard: Arc<OwnedRwLockReadGuard<()>>,
	/// Its phone's turn to write, when the write is numbered
	/// (`crate::write_order`): the phone's next waits until this one is done.
	_turn: Option<Arc<Its>>,
}

impl SubjectId {
	#[must_use]
	pub fn as_str(&self) -> &str {
		&self.id
	}

	/// The subject id, with this request's hold against deletion released.
	/// For an account deletion, before it waits for every other hold to be
	/// released, and for a socket (`websocket::moved`), which would hold one
	/// off for as long as it is open.
	pub(crate) fn release(self) -> String {
		self.id
	}
}

impl PartialEq for SubjectId {
	fn eq(&self, other: &Self) -> bool {
		self.id == other.id
	}
}

impl Eq for SubjectId {}

/// The subject id for a new account: `subject-` and 32 random hex digits.
///
/// Nothing about the person, the request, or the time goes into it. The
/// owner's is no different: which account is the owner's is read from the
/// `account` table (`auth::owner`), never from the id.
///
/// Rows written before auth existed carry `subject-local`, a placeholder no
/// account holds now that the one-time claim that could take them over is
/// retired (#510); they are ordinary rows under a subject nobody can sign in
/// as.
#[must_use]
pub fn new_account_subject() -> String {
	let mut bytes = [0_u8; 16];
	rand::rng().fill_bytes(&mut bytes);
	String::from("subject-") + &hex::encode(bytes)
}

/// Whose request a middleware let through, for it to read once the request
/// has been answered (`websocket::moved::tell`).
///
/// It puts one among the request's extensions and [`SubjectId`]'s extractor
/// fills it, so the session is looked up once and still decided in one place.
/// It is the account's name alone, with no hold against deletion.
#[derive(Debug, Clone, Default)]
pub(crate) struct Asked(Arc<OnceLock<String>>);

impl Asked {
	fn fill(&self, subject: &str) {
		self.0.get_or_init(|| subject.to_owned());
	}

	pub(crate) fn subject(&self) -> Option<&str> {
		self.0.get().map(String::as_str)
	}
}

// `axum-core` 0.4 still defines this trait through `async_trait`, so the impl
// has to be written the same way.
#[axum::async_trait]
impl<S> FromRequestParts<S> for SubjectId
where
	AuthContext: FromRef<S>,
	S: Send + Sync,
{
	type Rejection = FileHostError;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let auth = AuthContext::from_ref(state);
		// A same-site sibling page can make the browser attach the cookie to
		// a form post; see `auth::csrf`.
		auth.check_origin(&parts.method, &parts.headers)?;
		// Taken before the session is looked up: once a deletion has
		// committed, a request that gets a hold afterwards finds no session.
		let guard = Arc::new(auth.hold_against_deletion().await);
		let subject = auth.session_subject(&parts.headers).await?.ok_or(FileHostError::Unauthorized)?;
		if let Some(asked) = parts.extensions.get::<Asked>() {
			asked.fill(&subject);
		}
		// After the session: a number is a live phone's or nobody's.
		let hold = Hold {
			_guard: guard,
			_turn: auth.write_order().turn(parts).await?.map(Arc::new),
		};
		Ok(Self { id: subject, _hold: hold })
	}
}

/// A subject whose session is a browser's passkey sign-in (the cookie), not a
/// paired phone's bearer token, which answers `403` here.
///
/// A phone is paired to act on the account's study data. Adding a passkey,
/// pairing another phone, deleting the account and the operator routes would
/// outlive or widen the session that asked, and a phone's token sits in app
/// storage, easier to lift than an `HttpOnly` cookie. So none of them take
/// one (docs/identity.md, "Pairing a phone").
///
/// Sound because a session's kind is how it arrived: a phone's token is
/// stored under a digest no cookie matches (`auth::cookie::SessionToken::hash`).
#[derive(Debug)]
pub struct BrowserSubject(pub SubjectId);

#[axum::async_trait]
impl<S> FromRequestParts<S> for BrowserSubject
where
	AuthContext: FromRef<S>,
	S: Send + Sync,
{
	type Rejection = FileHostError;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let subject = SubjectId::from_request_parts(parts, state).await?;
		match SessionToken::from_headers(&parts.headers) {
			Some((_, Carrier::Bearer)) => Err(FileHostError::Forbidden),
			_ => Ok(Self(subject)),
		}
	}
}

/// A paired phone's request, which a browser's session answers `403` here.
///
/// The mirror of [`BrowserSubject`]: the session must be a phone's bearer
/// token. It reads the session `SubjectId` resolved, as both read the bearer
/// first (`SessionToken::from_headers`).
#[derive(Debug)]
pub struct Paired {
	pub subject: SubjectId,
}

#[axum::async_trait]
impl<S> FromRequestParts<S> for Paired
where
	AuthContext: FromRef<S>,
	S: Send + Sync,
{
	type Rejection = FileHostError;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let subject = SubjectId::from_request_parts(parts, state).await?;
		match SessionToken::from_headers(&parts.headers) {
			Some((_, Carrier::Bearer)) => Ok(Self { subject }),
			_ => Err(FileHostError::Forbidden),
		}
	}
}

/// The owner's desk: the one machine an account paired to work Rust Rounds'
/// exercises on (paulgsc/some-ui#4659), by the token it sends as
/// `Authorization: Desk`.
///
/// Not a [`SubjectId`], and nothing turns it into one: only
/// `routes::rust_desk` takes it (docs/identity.md, "Pairing the desk").
#[derive(Debug)]
pub struct Desk {
	id: String,
	_guard: OwnedRwLockReadGuard<()>,
}

impl Desk {
	#[must_use]
	pub fn subject(&self) -> &str {
		&self.id
	}
}

#[axum::async_trait]
impl<S> FromRequestParts<S> for Desk
where
	AuthContext: FromRef<S>,
	S: Send + Sync,
{
	type Rejection = FileHostError;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let auth = AuthContext::from_ref(state);
		// The desk is a program, never a page.
		if crate::auth::csrf::from_a_page(&parts.headers) {
			return Err(FileHostError::Forbidden);
		}
		// Before the session is looked up, as a `SubjectId`'s.
		let guard = auth.hold_against_deletion().await;
		let id = auth.desk_subject(&parts.headers).await?.ok_or(FileHostError::Unauthorized)?;
		Ok(Self { id, _guard: guard })
	}
}

#[cfg(test)]
mod tests {
	use super::new_account_subject;

	#[test]
	fn a_new_subject_is_random_and_names_nothing() {
		let a = new_account_subject();
		let b = new_account_subject();
		assert_ne!(a, b);
		assert_eq!(a.len(), "subject-".len() + 32);
		assert!(a.strip_prefix("subject-").unwrap().bytes().all(|byte| byte.is_ascii_hexdigit()));
	}
}
