//! `/api/v1/quickfire-sets` — Quickfire on home (paulgsc/some-ui#4472, epic
//! #4469): each week's sets of multiple-choice cards, and what the owner
//! picked.
//!
//! A set is the routine's: it arrives through the mailbox (`mailbox::pass`
//! keeps it from `brief`, `quickfire-set-<id>.json`), so there is no `PUT`
//! for one. A pick is the owner's, one row each, and none is deleted.
//!
//! ```text
//! GET /quickfire-sets          → { sets: [{ id, sha256, receivedAt }] }: the caller's, newest week
//!                                first, then by topic
//! GET /quickfire-sets/:id      → { id, sha256, receivedAt, set }, with an ETag, `304` on
//!                                `If-None-Match`, or a JSON 404
//! PUT /quickfire-sets/:id/picks/:card/:at
//!                              → { change }: the body is `{ choice }`; 201 added, 200 unchanged
//!                                (the same choice at the same instant), 409 another choice at it,
//!                                422 why (a card the set lacks or a decision, a choice the card
//!                                does not offer, an `at` ahead of home's clock), 404 no set; a pick
//!                                after the set's `due` is kept
//! GET /quickfire-sets/:id/record → { set, opens, due, closed, cards: [{ card, kind, pick,
//!                                picks: [{ choice, at, receivedAt }],
//!                                takes: [{ take, recordedAt }] }] }: `pick` is the latest of
//!                                `picks`, or null; each take is a `quickfire` voice note
//! ```
//!
//! **No answer here says whether a pick was right.** Home never reads the
//! key, so no field, count or status can; the reasons are voice notes
//! (`PUT /voice-notes/:id?of=quickfire`).

use crate::auth::AuthContext;
use crate::handlers::quickfire_sets as handlers;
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

pub fn quickfire_sets<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	SqlitePool: FromRef<S>,
	AuthContext: FromRef<S>,
{
	let table = RouteTable::new()
		.get("/quickfire-sets", handlers::list_sets)
		.get("/quickfire-sets/:id", handlers::get_set)
		.put("/quickfire-sets/:id/picks/:card/:at", handlers::put_pick)
		.get("/quickfire-sets/:id/record", handlers::get_record);

	Module::versioned("quickfire_sets", table).with_cors(cors)
}

fn cors(config: &Config) -> CorsLayer {
	allowlisted_cors_with_credentials(
		config,
		vec![Method::GET, Method::PUT, Method::OPTIONS],
		vec![CONTENT_TYPE, ACCEPT, AUTHORIZATION, IF_NONE_MATCH],
	)
	.expose_headers([ETAG])
}
