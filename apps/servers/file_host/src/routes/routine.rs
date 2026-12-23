//! `/api/v1/routine` — what the owner's cloud routines left for the phone
//! through the Jobs mailbox, other than the Jobs digests (`routes::jobs`).
//!
//! ```text
//! GET /routine/files  → { files, runs, opened, asked, at }: the reflections
//!                       routine's newest word sets and dramas home holds,
//!                       newest first, at most 20, and its newest runs, at
//!                       most 31; which of `files` any of the caller's phones
//!                       opened, each `<folder>/<name>`; and the stamp of
//!                       their newest ask for a next scene, or null
//! PUT /routine/opened → { change }: which of its lessons the phone opened,
//!                       names only, filed for the mailbox
//! GET /routine/reflections → { reflections }: the caller's written
//!                       reflections, newest first, at most 1,000, each as
//!                       the phone sent it; a paired phone's only
//! PUT /routine/reflections/:id → { change, reflection }: a written
//!                       reflection, kept on home and filed for the mailbox
//! PUT /routine/prompts/:stamp → { change, prompt }: the next scene's
//!                       prompt, kept on home and filed for the mailbox
//! ```
//!
//! **Trust model:** a subject route, as `routes::jobs`: a request without a
//! session is `401`, and a write from an untrusted origin `403`. The
//! `mailbox` poller is the files' one writer. The reflections read back only
//! to a paired phone (`Paired`): a browser's session is `403` there. The writes here are a filing
//! for home's outbox (docs/identity.md invariant 19) and the owner's written
//! reflections, append-only (invariant 29), and drama prompts, append-only
//! (invariant 31), each filed for the outbox too.

use crate::auth::AuthContext;
use crate::handlers::routine as handlers;
use crate::routes::cors::allowlisted_cors_with_credentials;
use crate::routes::table::{Module, RouteTable};
use crate::Config;
use axum::{
	extract::FromRef,
	http::{
		header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
		Method,
	},
};
use sqlx::SqlitePool;
use tower_http::cors::CorsLayer;

pub fn routine<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	SqlitePool: FromRef<S>,
	AuthContext: FromRef<S>,
	crate::mailbox::Outbox: FromRef<S>,
{
	let table = RouteTable::new()
		.get("/routine/files", handlers::get_files)
		.put("/routine/opened", handlers::put_opened)
		.get("/routine/reflections", handlers::get_reflections)
		.put("/routine/reflections/:id", handlers::put_reflection)
		.put("/routine/prompts/:stamp", handlers::put_prompt);
	Module::versioned("routine", table).with_cors(cors)
}

fn cors(config: &Config) -> CorsLayer {
	allowlisted_cors_with_credentials(config, vec![Method::GET, Method::PUT, Method::OPTIONS], vec![CONTENT_TYPE, ACCEPT, AUTHORIZATION])
}
