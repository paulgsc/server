//! `/api/v1/session-notes`: what the phone notes around a study session
//! (paulgsc/some-ui#4281), one kind per store the phone keeps
//! (`session_note_repo::Kind`): `stop`, `paths` and `answers`.
//!
//! ```text
//! PUT /session-notes/:kind/:key   → { change, entry }: the body is the note
//!                                   itself; 409 once it has 200 revisions,
//!                                   422 naming each refused field
//! GET /session-notes/:kind?after= → { entries, next, more }: the latest
//!                                   revision of each note written after the
//!                                   cursor, at most 200, oldest write first
//! ```
//!
//! A `:key` is the phone's id for the session, and for a stop `.` and when it
//! stopped in Unix milliseconds. `next` is the `after` to go on from, always.
//!
//! No route rewrites or deletes a note: rows leave only with the account.
//!
//! **Trust model:** a paired phone's only, as `routes::clock`. A request
//! without a session is `401`, a browser's session `403`. Each subject reads
//! and writes only its own. See `handlers::session_notes` and
//! docs/identity.md invariant 43.

use crate::auth::AuthContext;
use crate::handlers::session_notes as handlers;
use crate::routes::cors::allowlisted_cors_with_credentials;
use crate::routes::table::{Module, RouteTable};
use crate::{write_order, Config};
use axum::{
	extract::FromRef,
	http::{
		header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
		Method,
	},
};
use sqlx::SqlitePool;
use tower_http::cors::CorsLayer;

pub fn session_notes<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	SqlitePool: FromRef<S>,
	AuthContext: FromRef<S>,
{
	let table = RouteTable::new()
		.get("/session-notes/:kind", handlers::get_notes)
		.put("/session-notes/:kind/:key", handlers::put_note);
	Module::versioned("session_notes", table).with_cors(cors).numbered()
}

fn cors(config: &Config) -> CorsLayer {
	allowlisted_cors_with_credentials(
		config,
		vec![Method::GET, Method::PUT, Method::OPTIONS],
		vec![CONTENT_TYPE, ACCEPT, AUTHORIZATION, write_order::HEADER],
	)
}
