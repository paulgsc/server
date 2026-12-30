//! `/api/v1/rust-desk`: what the owner's desk reads and adds.
//!
//! ```text
//! GET  /rust-desk/weeks      → { weeks: [id] }, newest first
//! GET  /rust-desk/weeks/:id  → the week as the desk may read it (`some-ui.rust-desk-week/1`),
//!                              with an ETag, `304` on `If-None-Match`, or a JSON 404
//! POST /rust-desk/stretches  → { change, stretch }: the body is a stretch of work,
//!                              `{ id, week, ticket, exercise, at, seconds, runs, done }`;
//!                              201 added, 200 the same again, 409 another under its id or a week
//!                              that holds its most, 404 no such week, 422 why
//! ```
//!
//! No CORS: the desk is a program, and `subject::Desk` refuses a page.

use crate::auth::AuthContext;
use crate::handlers::rust_desk as handlers;
use crate::routes::table::{Module, RouteTable};
use axum::{
	extract::{DefaultBodyLimit, FromRef},
	handler::Handler,
};
use rust_round_repo::desk::STRETCH_CEILING;
use sqlx::SqlitePool;

pub fn rust_desk<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	SqlitePool: FromRef<S>,
	AuthContext: FromRef<S>,
{
	let table = RouteTable::new()
		.get("/rust-desk/weeks", handlers::list_weeks)
		.get("/rust-desk/weeks/:id", handlers::get_week)
		// One past the ceiling: the 422 names it, longer is a 413.
		.post("/rust-desk/stretches", handlers::post_stretch.layer(DefaultBodyLimit::max(STRETCH_CEILING + 1)));

	Module::versioned("rust_desk", table)
}
