//! `/api/v1/phone` — how a paired phone is running (paulgsc/some-ui#4345).
//!
//! ```text
//! PUT /phone/running → 204: the phone's report of itself, written over the
//!                      one before; 422 { problems } for a report that holds
//!                      anything but its fields
//! ```
//!
//! The owner reads it in `GET /auth/phones` (`routes::auth`), beside the
//! phone it is about.
//!
//! **Trust model:** a paired phone's only, and only about itself: which phone
//! is read off the token, never the body. A request without a session is
//! `401`, a browser's session `403`. See `handlers::phone` and
//! docs/identity.md invariant 44.

use crate::auth::AuthContext;
use crate::handlers::phone as handlers;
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
use tower_http::cors::CorsLayer;

pub fn phone<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	AuthContext: FromRef<S>,
{
	let table = RouteTable::new().put("/phone/running", handlers::put_running);
	Module::versioned("phone", table).with_cors(cors)
}

fn cors(config: &Config) -> CorsLayer {
	allowlisted_cors_with_credentials(config, vec![Method::PUT, Method::OPTIONS], vec![CONTENT_TYPE, ACCEPT, AUTHORIZATION])
}
