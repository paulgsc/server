//! What the owner said in Quickfire.
//!
//! A reason for a set's card (paulgsc/some-ui#4472), or a reflection on the
//! set (paulgsc/some-ui#4697). Each is a [`Of::Quickfire`] note, held and
//! heard as every note is, whose `ref` names the set and the card, or the
//! set and `reflection`.

use crate::Of;
use rust_round_repo::{
	quickfire::{is_set_id, parse_ref},
	time_order_key,
};
use sqlx::SqliteConnection;

/// The set a reflection's `ref` names, `<set>:reflection`
/// (`2027-w02-react:reflection`), if it reads as one. No card has that id, so
/// no reason's `ref` does.
#[must_use]
pub fn reflected_on(of_ref: &str) -> Option<&str> {
	of_ref.strip_suffix(":reflection").filter(|set| is_set_id(set))
}

/// Whether `of_ref` names something a Quickfire note may be said for.
pub(crate) fn is_ref(of_ref: &str) -> bool {
	parse_ref(of_ref).is_some() || reflected_on(of_ref).is_some()
}

/// A note said in Quickfire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
	/// The note's id.
	pub note: String,
	/// What it was said for.
	pub of_ref: String,
	/// When the phone recorded it.
	pub recorded_at: String,
	/// The owner let go of it on the phone.
	pub is_set_aside: bool,
}

/// Every note `subject` holds said in Quickfire, reasons and reflections
/// alike, in no order. The kind's range of `voice_note_by_ref`, filtered on
/// the subject.
///
/// # Errors
/// Any `sqlx` failure.
pub async fn said(conn: &mut SqliteConnection, subject: &str) -> Result<Vec<Said>, sqlx::Error> {
	let of = Of::Quickfire.as_str();
	sqlx::query_as!(
		Said,
		r#"SELECT note.note_id AS "note!", note.of_ref AS "of_ref!", note.recorded_at AS "recorded_at!",
		          EXISTS (SELECT 1 FROM voice_note_set_aside AS aside
		                  WHERE aside.subject_id = note.subject_id AND aside.note_id = note.note_id) AS "is_set_aside!: bool"
		   FROM voice_note AS note
		   WHERE note.of_kind = ?1 AND note.subject_id = ?2"#,
		of,
		subject
	)
	.fetch_all(&mut *conn)
	.await
}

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
