//! `/api/v1/clock` — Clock's records (paulgsc/some-ui#3705, CLK2; epic
//! paulgsc/some-ui#3703).
//!
//! ```text
//! PUT /clock/records/:id        → { record, change }: one record the phone
//!                                 kept, `{ id, kind, day, recordedAt, body }`,
//!                                 kept once, echoed exactly as stored;
//!                                 409 for a different record under the id,
//!                                 422 { problems } for one the phone would
//!                                 refuse to read back
//! GET /clock/records?from=&until= → { records }: the records about days
//!                                 `from` to `until` (exclusive), at most 62,
//!                                 in day, `recordedAt` and id order
//! ```
//!
//! No route rewrites or deletes a record: rows leave only with the account.
//!
//! **Trust model:** a paired phone's only, as `routes::games`: Clock lives in
//! the APK. A request without a session is `401`, a browser's session `403`.
//! Each subject reads and writes only its own. See `handlers::clock` and
//! docs/identity.md invariant 42.

use crate::auth::AuthContext;
use crate::handlers::clock as handlers;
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

pub fn clock<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	SqlitePool: FromRef<S>,
	AuthContext: FromRef<S>,
{
	let table = RouteTable::new()
		.get("/clock/records", handlers::get_records)
		.put("/clock/records/:id", handlers::put_record);
	Module::versioned("clock", table).with_cors(cors)
}

fn cors(config: &Config) -> CorsLayer {
	allowlisted_cors_with_credentials(config, vec![Method::GET, Method::PUT, Method::OPTIONS], vec![CONTENT_TYPE, ACCEPT, AUTHORIZATION])
}
