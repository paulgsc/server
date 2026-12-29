//! The reasons the owner spoke for a Quickfire set's cards
//! (paulgsc/some-ui#4472): each a [`Of::Quickfire`] note whose `ref` names
//! the set and the card, held and heard as every note is.

use crate::Of;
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

/// Every reason `subject` holds said for `set`'s cards.
///
/// In the order they were recorded (as instants, then by id for a tie). A
/// note deleted from My data is no longer held, so it is not listed, and
/// neither is one the owner set aside: no routine is given its words
/// (`mailbox_repo::unfiled_transcripts`), so none is told to wait for them.
/// One range of `voice_note_by_ref`, filtered on the subject.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn reasons(conn: &mut SqliteConnection, subject: &str, set: &str) -> Result<Vec<Reason>, sqlx::Error> {
	let of = Of::Quickfire.as_str();
	// Every ref of the set, and no other: `:` sorts just before `;`.
	let from = String::from(set) + ":";
	let to = String::from(set) + ";";
	let notes = sqlx::query!(
		r#"SELECT note.note_id AS "note_id!", note.of_ref AS "of_ref!", note.recorded_at AS "recorded_at!"
		   FROM voice_note AS note
		   WHERE note.of_kind = ?1 AND note.of_ref >= ?2 AND note.of_ref < ?3 AND note.subject_id = ?4
		     AND NOT EXISTS (SELECT 1 FROM voice_note_set_aside AS aside
		                     WHERE aside.subject_id = note.subject_id AND aside.note_id = note.note_id)"#,
		of,
		from,
		to,
		subject
	)
	.fetch_all(&mut *conn)
	.await?;
	let mut reasons: Vec<Reason> = notes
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
