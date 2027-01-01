# voice_repo

The owner's voice notes, kept on home with their audio: every note the phone
sends home, append-only and kept for good, per subject (`voice_note` describes
each note, `voice_note_audio` holds its bytes), and what home heard in each
(`voice_transcript`, one row per attempt, written by `file_host`'s
transcriber), with each heard word, when it was said, how sure the model
was of it and the language it was heard in beside a transcript that heard
something (`voice_transcript_word`, written with it;
`migrations/20261030000300_create_voice_transcript_word.up.sql`,
`20261031000200` for how sure and `20261031000300` for the language). A game bite is a voice note said for `game`, and what it was
said about and what the screen showed is `game_bite`'s row beside it, written
with the note
(`migrations/20261028000100_add_game_bite_to_voice_note.up.sql`; a bite said
first may keep the scenario picked after it since
`migrations/20261028000300_let_a_said_first_bite_keep_its_scenario.up.sql`). A
Studio take is a voice note said for `studio`, its `ref` the take
(`<project>:<shot>:<take>`), with nothing beside it; a redo is a new note
(`migrations/20261030000100_add_studio_to_voice_note.up.sql`). A soundbite, a
grammar-lens take and a LeetType spoken answer are voice notes said for
`soundbite`, `lens` and `leetype`, with nothing beside them; what the phone
wrote beside a soundbite or an answer is `study_note_repo`'s
(`migrations/20261101000500_add_takes_to_voice_note.up.sql`). A Rust Rounds
note is a voice note said for `rust-round`
(`migrations/20261102000100_add_rust_round_to_voice_note.up.sql`), and an
interview take one said for `interview`, its `ref` the week's question
(`<week>:<question>`) or the teleprompter card it reads
(`<week>:read:<card>`), each with nothing beside it
(`migrations/20261113002100_add_interview_to_voice_note.up.sql`). A Quickfire
reason is one said for `quickfire`, its `ref` the set and the card
(`2027-w02-react:q1`), with nothing beside it. A reason for letting an
employer's ask pass is one said for `jobs-answer`, its `ref` the ask's event
id, and its transcript stays at home. What the owner says a note said with
Speak is about, its screen or the app, is `voice_note_about`'s, append-only,
the one said last standing
(`migrations/20270101000100_create_voice_note_about.up.sql`, `src/spoken.rs`). A note the
owner let go of on the phone is set aside, never deleted: one mark per note
in `voice_note_set_aside`, the first standing. The transcriber's queue, the
transcripts home files for the mailbox and the reflections index skip it,
unless it is a Jobs note, which is still heard and filed because a decisions
or scouts file naming it is what puts it in front of the routine
(`migrations/20261101000900_create_voice_note_set_aside.up.sql`,
`src/set_aside.rs`). The one delete besides the account's is My data's, of a
kind the owner switched on (Studio takes and idea answers, and a note of any
kind home could not hear, its newest verdict garbled, failed or nothing said),
leaving a receipt in `voice_note_deletion`
(`migrations/20261103000100_create_voice_note_deletion.up.sql`,
`src/delete.rs`). Where each Studio take is on the conveyor (in the oven,
cooking, ready for pickup, picked up or canned) is `studio_take_move`'s: one
append-only row per move, the newest saying where the take is, going with the
take when My data deletes it
(`migrations/20261113000600_create_studio_take_move.up.sql`,
`src/conveyor.rs`). The take library (`src/takes.rs`, docs/take-library.md)
lists and searches the Studio takes, by meaning through the index in
`voice_note_meaning`: one vector per take and embedding model, derived from
the take's words, written only by `file_host`'s transcriber and read only by
the library's search
(`migrations/20261105000100_create_voice_note_meaning.up.sql`,
`src/meaning.rs`, docs/identity.md invariant 35). The rules are in `src/lib.rs` and `src/transcript.rs`, in
`migrations/20261025000100_create_voice_note.up.sql` and
`migrations/20261025000200_create_voice_transcript.up.sql` (and the word
table's migration above), and in
`docs/identity.md`, invariant 23.
