//! `/api/v1/readings`: which readings the owner has read
//! (paulgsc/some-ui#4684), and whose page they saved (#4692).
//!
//! ```text
//! GET /readings        → { read: [{ name, at }], saved: [{ name, at }] }: those that stand as each
//! PUT /readings/:name  → { change, read } or { change, saved }: the body is
//!                        { read: true | false } or { saved: true | false }
//! ```
//!
//! **Trust model:** a subject route, as `routes::study_notes`: a request
//! without a session is `401`, a write from an untrusted origin `403`.
//!
//! **Append-only.** A `PUT` adds a mark or changes nothing; `false`
//! undoes one by another. There is no `DELETE`. See `reading_mark_repo`.

use crate::auth::AuthContext;
use crate::handlers::readings as handlers;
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
	let table = RouteTable::new().get("/readings", handlers::get_read).put("/readings/:name", handlers::put_mark);

	Module::versioned("readings", table).with_cors(cors)
}

fn cors(config: &Config) -> CorsLayer {
	allowlisted_cors_with_credentials(config, vec![Method::GET, Method::PUT, Method::OPTIONS], vec![CONTENT_TYPE, ACCEPT, AUTHORIZATION])
}
