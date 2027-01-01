//! `/api/v1/voice-notes` — the owner's voice notes, audio included
//! (paulgsc/server#460): what the phone sends home so home can keep each note
//! and transcribe it.
//!
//! ```text
//! PUT /voice-notes/:id?of=&ref=&at=&aside=
//!                                    → { change, note }: the body is the
//!                                      audio itself, its container the
//!                                      request's `Content-Type`; `aside`,
//!                                      if said, is when the owner let the
//!                                      note go before it reached home,
//!                                      which comes set aside in one write
//!                                      (contract epoch 53)
//! GET /voice-notes/on-drive?ids=      → { onDrive: [{ note, listedAt }] }:
//!                                      which of the phone's Studio takes
//!                                      home knows Drive holds too
//! GET /voice-notes/:id/heard          → { heard: null | { text, language,
//!                                      model, heardAt } }: what home heard
//!                                      in the note, or null while it has
//!                                      not heard it yet
//! GET /voice-notes/:id/day?now=      → { state: waiting } | { state: heard,
//!                                      rows, unread } | { state: unheard,
//!                                      verdict, reasons }: a day note
//!                                      read into Clock rows (CLK9)
//! PUT /voice-notes/:id/set-aside?at=  → 204, no body: the owner let the
//!                                      note go; home sets it aside and
//!                                      keeps it (idempotent, the first
//!                                      mark stands)
//! PUT /voice-notes/:id/about?is=&at=  → 204, no body: what the owner
//!                                      said a note said with Speak is
//!                                      about, `this` or `app`
//!                                      (paulgsc/some-ui#4724)
//! GET /voice-notes/:id/station        → { id, station, seq, labels,
//!                                      history }:
//!                                      where the take is on the conveyor
//!                                      and every move, oldest first
//!                                      (paulgsc/some-ui epic #2872)
//! POST /voice-notes/:id/station       → { change, take }: moves the take
//!                                      if the body (`{ seq, from, to, at,
//!                                      labels?, comment?, issue? }`) names
//!                                      its newest move and station, else a
//!                                      409 naming them; moves are ordered
//!                                      by number, never by a clock
//! GET /voice-notes/conveyor?station=  → { station, takes, total }: the
//!                                      takes at a station, newest move
//!                                      first, at most 100
//! GET /voice-notes/:id/audio          → { id, contentType, sha256, audio }:
//!                                      a note's audio as base64, any kind
//!                                      (My data plays them), to a paired
//!                                      phone, with its SHA-256 as the ETag
//!                                      (`304` on `If-None-Match`), or a
//!                                      JSON 404
//! GET /voice-notes/takes?kind=&from=&to=&about=&q=&sort=&after=
//!                                   → { takes, total, unread, matched, by, next }:
//!                                      the take library, to a paired phone
//!                                      (paulgsc/some-ui#2590, ST32): without
//!                                      `kind`, every Studio take home keeps,
//!                                      as before TAKES20; with `kind` (a
//!                                      kind, or `all`), every take of those
//!                                      kinds, deleted ones by their receipts
//!                                      (paulgsc/some-ui#3219, TAKES20). Each
//!                                      with the words home heard, its
//!                                      `kind`, `status`, `kept`, conveyor
//!                                      `station` (null off it) and what it
//!                                      is `about`; newest first or `oldest`,
//!                                      at most 50 a page after `after`, or
//!                                      with `q` the takes nearest its
//!                                      meaning, else those whose words hold
//!                                      every term, `by` saying which;
//!                                      `unread` as in `kept`, below
//! GET /voice-notes/kept?of=           → { kinds, unread, weeks, notes }: how many
//!                                      notes of each kind home keeps,
//!                                      their bytes, how many were set
//!                                      aside and since when, what reached
//!                                      home each week, and with `of` that
//!                                      kind's newest notes, each saying
//!                                      whether My data may delete it, how
//!                                      long it ran and the first words
//!                                      home heard, to a paired phone
//!                                      (paulgsc/some-ui#2476); `unread` is
//!                                      how many notes are of a kind this
//!                                      build doesn't know, 0 but after a
//!                                      rollback
//! DELETE /voice-notes/:id             → { receipt }: deletes the note for
//!                                      good, from a paired phone's My
//!                                      data, only of a kind the owner
//!                                      switched on (Studio takes, idea
//!                                      answers, any note home could not
//!                                      hear), else a 409
//!                                      (paulgsc/some-ui#2477, #3076)
//! GET /voice-notes/deleted            → { receipts, total }: the receipts
//!                                      of the caller's notes deleted for
//!                                      good, newest first, at most 100,
//!                                      and how many in all, to a paired
//!                                      phone's My data (paulgsc/server#667)
//! GET /voice-notes/attention          → { takes: [{ id, of, ref,
//!                                      recordedAt, heard, verdict }],
//!                                      total }: every take home could not
//!                                      hear (its newest verdict garbled,
//!                                      failed or nothing_said) that no act
//!                                      answers yet, newest first, at most
//!                                      100, to a paired phone
//!                                      (paulgsc/server#912, HEARD3)
//! POST /voice-notes/:id/attention     → 201 { change: "recorded", act,
//!                                      verdict }, or 200 "unchanged" for
//!                                      a retry: body { act: "keep" |
//!                                      "again" }, the owner's act on that
//!                                      verdict, append-only; 409 when it
//!                                      asks for none
//! POST /voice-notes/:id/fast-track    → 201 { change: "recorded", fast },
//!                                      or 200 "unchanged" for a retry:
//!                                      body { fast: true | false }, the
//!                                      owner putting the take first in the
//!                                      transcriber's line, append-only;
//!                                      409 once home has heard it
//!                                      (paulgsc/server#1090)
//! ```
//!
//! The Drive read (paulgsc/some-ui#2401, HF11) answers from what the
//! build-journal session told home through the mailbox
//! (`voice_repo::on_drive`); home never reaches Drive. The heard read
//! (paulgsc/some-ui#2428, MIC10) answers from the transcribe worker's rows
//! (`voice_repo::transcript::heard`), so a screen that wants a take's words
//! gets them from home rather than from a recognizer on the phone. The
//! set-aside mark (paulgsc/some-ui#2372, MIC2; the owner's D3 on epic #2368:
//! Let go sets a take aside and keeps it) is `voice_repo::set_aside`'s, its
//! own table beside the note, so no note is rewritten. So is the conveyor
//! (paulgsc/some-ui epic #2872, CONVEYOR1): each move of a Studio take is a
//! row of `voice_repo::conveyor`'s, and the newest says where it is.
//!
//! The audio read is the one route that gives a note's bytes back, for a
//! note of any kind, to its own subject's paired phone (`voice_repo::PLAYED_BACK`
//! says why). The take library answers what each take is and its words,
//! never its audio (`voice_repo::takes`).
//!
//! A game bite is a note said for `game` (`ref` the game's id), whose
//! query also carries the bite's fields (`voice_repo::SaidBite` lists them),
//! and whose answer's `note` carries it as `bite`.
//! A Studio take is a note said for `studio`, its `ref` the take
//! (`<project>:<shot>:<take>`), and carries nothing more.
//!
//! **Trust model:** a subject route, as `routes::jobs`. The handler takes a
//! `SubjectId`, so a request without a session is `401` and a write from an
//! untrusted origin `403`. The phone reaches it with its pairing's bearer
//! token. The audio read, the delete, the receipts read and the attention
//! read and act take a `Paired`
//! phone, as `routes::rust_rounds` does, and so do the kept read and the
//! take library, so a browser's cookie session is a `403` there too.
//!
//! **Append-only, and kept unless deleted from My data.** A `PUT` adds a
//! note or leaves it as it is (`aside` may add its mark; `change` speaks of the
//! note alone), and other bytes or another description under a
//! held id are a `409` (`conflict`), and so is a note deleted for good, with
//! its own code (`deleted_for_good`) so the phone lets its copy go; setting a
//! note aside deletes nothing. The one `DELETE` is My
//! data's, for a kind the owner switched on, with a receipt
//! (`voice_repo::delete`): Studio takes, idea answers, and a note of any
//! kind home could not hear (paulgsc/some-ui#3076).
//! See `handlers::voice` and `voice_repo`.

use crate::auth::AuthContext;
use crate::handlers::voice as handlers;
use crate::meaning::MeaningContext;
use crate::routes::cors::allowlisted_cors_with_credentials;
use crate::routes::table::{Module, RouteTable};
use crate::Config;
use axum::{
	extract::FromRef,
	http::{
		header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, ETAG, IF_NONE_MATCH},
		Method,
	},
};
use sqlx::SqlitePool;
use tower_http::cors::CorsLayer;

pub fn voice<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	SqlitePool: FromRef<S>,
	AuthContext: FromRef<S>,
	Option<MeaningContext>: FromRef<S>,
	crate::mailbox::Outbox: FromRef<S>,
	crate::transcribe::Hears: FromRef<S>,
	crate::take_uses::UsesFrom: FromRef<S>,
{
	let table = RouteTable::new()
		.put("/voice-notes/:id", handlers::put_note)
		.get("/voice-notes/on-drive", handlers::get_on_drive)
		.get("/voice-notes/:id/heard", handlers::get_heard)
		.get("/voice-notes/:id/day", handlers::get_day)
		.put("/voice-notes/:id/set-aside", handlers::put_set_aside)
		.put("/voice-notes/:id/about", handlers::put_about)
		.get("/voice-notes/:id/station", handlers::get_station)
		.post("/voice-notes/:id/station", handlers::post_station)
		.get("/voice-notes/conveyor", handlers::get_conveyor)
		.get("/voice-notes/:id/audio", handlers::get_audio)
		.get("/voice-notes/kept", handlers::get_kept)
		.get("/voice-notes/takes", handlers::get_takes)
		.delete("/voice-notes/:id", handlers::delete_note)
		.get("/voice-notes/deleted", handlers::get_deleted)
		.get("/voice-notes/attention", handlers::get_attention)
		.post("/voice-notes/:id/attention", handlers::post_attention)
		.post("/voice-notes/:id/fast-track", handlers::post_fast_track);

	Module::versioned("voice", table).with_cors(cors)
}

fn cors(config: &Config) -> CorsLayer {
	allowlisted_cors_with_credentials(
		config,
		vec![Method::GET, Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS],
		vec![CONTENT_TYPE, ACCEPT, AUTHORIZATION, IF_NONE_MATCH],
	)
	.expose_headers([ETAG])
}
