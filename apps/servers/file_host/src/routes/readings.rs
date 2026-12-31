//! `/api/v1/readings`: which readings the owner has read
//! (paulgsc/some-ui#4684), whose page they saved (#4692), and the readings
//! they asked for in Quickfire (#4697).
//!
//! ```text
//! GET /readings        → { read: [{ name, at }], saved: [{ name, at }] }: those that stand as each
//! PUT /readings/:name  → { change, read } or { change, saved }: the body is
//!                        { read: true | false } or { saved: true | false }
//! GET /readings/asked  → { asked: [{ note, ref, saidAt, answer: null | { at, outcome, … } }] }:
//!                        each reflection said in Quickfire, unless it was let go of with no
//!                        answer, and each reason with an answer, the last said first (`saidAt`
//!                        is when it was answered once its note is gone). `outcome` is `written`, with `about` and `page`
//!                        ({ title, covers }), `refused`, with `about` and `why`, or `none`;
//!                        a null answer is one the routine has yet to give
//! GET /readings/asked/:note → the answer's file (`some-ui.reading/1`), the reading whole, or a
//!                        JSON 404
//! ```
//!
//! **Trust model:** a subject route, as `routes::study_notes`: a request
//! without a session is `401`, a write from an untrusted origin `403`.
//!
//! No reading may be named `asked`: that path is the list.
//!
//! **Append-only.** A `PUT` adds a mark or changes nothing; `false`
//! undoes one by another. There is no `DELETE`. See `reading_mark_repo`.

use crate::auth::AuthContext;
use crate::handlers::{readings as handlers, readings_asked as asked};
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

pub fn readings<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	SqlitePool: FromRef<S>,
	AuthContext: FromRef<S>,
{
	let table = RouteTable::new()
		.get("/readings", handlers::get_read)
		.put("/readings/:name", handlers::put_mark)
		.get("/readings/asked", asked::list)
		.get("/readings/asked/:note", asked::get_one);

	Module::versioned("readings", table).with_cors(cors)
}

fn cors(config: &Config) -> CorsLayer {
	allowlisted_cors_with_credentials(config, vec![Method::GET, Method::PUT, Method::OPTIONS], vec![CONTENT_TYPE, ACCEPT, AUTHORIZATION])
}
