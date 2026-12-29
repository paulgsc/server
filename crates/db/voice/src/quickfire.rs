//! The reasons the owner spoke for a Quickfire set's cards
//! (paulgsc/some-ui#4472): each a [`Of::Quickfire`] note whose `ref` names
//! the set and the card, held and heard as every note is.

use crate::{said_under, Of};
use rust_round_repo::{quickfire::parse_ref, time_order_key};
use sqlx::SqliteConnection;

/// A reason said for a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
	/// The card's id, `q1`.
	pub card: String,
	/// The note's id.
	pub take: String,
	/// When the phone recorded it.
	pub recorded_at: String,
}

/// Every reason `subject` holds said for `set`'s cards, in the order they
/// were recorded (as instants, then by id for a tie). A note deleted from My
/// data is no longer held, so it is not listed.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn reasons(conn: &mut SqliteConnection, subject: &str, set: &str) -> Result<Vec<Reason>, sqlx::Error> {
	let mut reasons: Vec<Reason> = said_under(conn, subject, Of::Quickfire, set)
		.await?
		.into_iter()
		.filter_map(|note| {
			let (_, card) = parse_ref(&note.of_ref)?;
			Some(Reason {
				card: card.to_owned(),
				take: note.note_id,
				recorded_at: note.recorded_at,
			})
		})
		.collect();
	reasons.sort_by(|a, b| (time_order_key(&a.recorded_at), &a.take).cmp(&(time_order_key(&b.recorded_at), &b.take)));
	Ok(reasons)
}
