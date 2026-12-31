//! What the owner said in Quickfire and what the routine made of it: the
//! readings they asked for there, and the ones that can't be made
//! (paulgsc/some-ui#4697).
//!
//! **Nothing said is passed over.** The routine answers each reflection with
//! one file in the mailbox's `brief`, `reading-<note>.json`, whatever came of
//! it, so a reflection with no answer is one still waiting, and is listed so
//! ([`list`]). A reason said for a card is listed only once it has an answer:
//! the routine answers one only when a reading was asked for in it.
//!
//! **The file is home's record,** kept as every file of `brief` is, so no
//! table is here. One that doesn't read as an answer is left out, and its
//! reflection still waits. That a file's name is its `note`'s is the mailbox's
//! to hold, which refuses any other.
//!
//! **What was said is in neither route,** and nothing of a reading reaches a
//! log line: the spans skip every argument.

use crate::handlers::rust_rounds::mailbox_failure;
use crate::subject::SubjectId;
use crate::FileHostError;
use axum::{
	extract::{Path, State},
	Json,
};
use rust_round_repo::time_order_key;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sqlx::SqlitePool;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use tracing::instrument;
use voice_repo::quickfire::{reflected_on, said};

const SCHEMA: &str = "some-ui.reading/1";

/// `GET /readings/asked`
#[derive(Debug, Serialize)]
pub(crate) struct AskedList {
	/// Every reflection, answered or not, and every reason with an answer,
	/// the last said first.
	pub asked: Vec<Asked>,
}

/// One thing said, and what came of it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Asked {
	/// The voice note's id, which names its reading.
	pub note: String,
	/// What it was said for: `<set>:reflection`, or `<set>:<card>`.
	#[serde(rename = "ref")]
	pub of_ref: String,
	/// When the phone recorded it; when it was answered, for a note home no
	/// longer holds.
	pub said_at: String,
	/// Null while it waits.
	pub answer: Option<Came>,
}

/// What came of it.
#[derive(Debug, Serialize)]
pub(crate) struct Came {
	/// When the routine answered.
	pub at: String,
	#[serde(flatten)]
	pub outcome: Outcome<Head>,
}

/// Whether a reading was asked for, and what came of that.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
pub(crate) enum Outcome<Page> {
	/// A few words on what was asked for, and the reading.
	Written { about: String, page: Page },
	/// One was asked for, and why it can't be made.
	Refused { about: String, why: String },
	/// None was asked for.
	None,
}

/// A reading as the list names it.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Head {
	pub title: String,
	pub covers: String,
}

/// An answer's file.
#[derive(Deserialize)]
struct File<Page> {
	schema: String,
	note: String,
	#[serde(rename = "ref")]
	of_ref: String,
	at: String,
	#[serde(flatten)]
	outcome: Outcome<Page>,
}

/// Each file that reads as an answer, by its note.
fn answers(bodies: &[Vec<u8>]) -> BTreeMap<String, File<Head>> {
	let mut read = BTreeMap::new();
	for body in bodies {
		match serde_json::from_slice::<File<Head>>(body) {
			Ok(file) if file.schema == SCHEMA => {
				read.insert(file.note.clone(), file);
			}
			// Kept, so it would say so on every read of it.
			_ => tracing::warn!("a file held under a reading's name is no reading; left out"),
		}
	}
	read
}

/// `GET /readings/asked`: what was said, and what came of it.
///
/// # Errors
/// 401 without a session, 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "readings_asked", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn list(subject: SubjectId, State(db): State<SqlitePool>) -> Result<Json<AskedList>, FileHostError> {
	let mut conn = db.acquire().await?;
	let mut answered = answers(&mailbox_repo::reading_answers(&mut conn, subject.as_str()).await.map_err(mailbox_failure)?);
	let notes = said(&mut conn, subject.as_str()).await?;
	let came = |file: File<Head>| Came {
		at: file.at,
		outcome: file.outcome,
	};
	let mut asked = Vec::new();
	for note in notes {
		let answer = answered.remove(&note.note);
		let waits = reflected_on(&note.of_ref).is_some() && !note.is_set_aside;
		if answer.is_some() || waits {
			asked.push(Asked {
				note: note.note,
				of_ref: note.of_ref,
				said_at: note.recorded_at,
				answer: answer.map(came),
			});
		}
	}
	// Those whose note is gone: the reading stays.
	asked.extend(answered.into_values().map(|file| Asked {
		note: file.note.clone(),
		of_ref: file.of_ref.clone(),
		said_at: file.at.clone(),
		answer: Some(came(file)),
	}));
	asked.sort_by_cached_key(|one| Reverse((time_order_key(&one.said_at), one.note.clone())));
	Ok(Json(AskedList { asked }))
}

/// `GET /readings/asked/:note`: the answer to one thing said, as the routine
/// put it, the reading whole.
///
/// # Errors
/// 401 without a session, 404 for a note with no answer, 500 for a storage
/// failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "reading_asked", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_one(subject: SubjectId, State(db): State<SqlitePool>, Path(note): Path<String>) -> Result<Json<Box<RawValue>>, FileHostError> {
	let mut conn = db.acquire().await?;
	let body = mailbox_repo::reading_answer(&mut conn, subject.as_str(), &note)
		.await
		.map_err(mailbox_failure)?
		.ok_or(FileHostError::NotFound)?;
	// The list's own reading of it, so what it leaves out isn't served here.
	if !answers(std::slice::from_ref(&body)).contains_key(&note) {
		return Err(FileHostError::NotFound);
	}
	Ok(Json(serde_json::from_slice(&body)?))
}

#[cfg(test)]
mod tests {
	use crate::auth::cookie::Carrier;
	use crate::handlers::readings::tests::{call, session, state, A, B};
	use axum::http::{Method, StatusCode};
	use serde_json::{json, Value};
	use sqlx::SqlitePool;

	const LIST: &str = "/readings/asked";

	async fn say(pool: &SqlitePool, subject: &str, note: &str, of_ref: &str, at: &str) {
		sqlx::query(
			"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at)
			 VALUES (?1, ?2, 'quickfire', ?3, ?4, 'audio/webm', 1, 's', 'now')",
		)
		.bind(subject)
		.bind(note)
		.bind(of_ref)
		.bind(at)
		.execute(pool)
		.await
		.unwrap();
	}

	async fn put(pool: &SqlitePool, subject: &str, seq: i64, note: &str, body: &Value) {
		let body = body.to_string();
		let item = mailbox_repo::ItemIn {
			folder: "brief",
			name: &["reading-", note, ".json"].concat(),
			seq,
			sha256: &rust_round_repo::content_hash(body.as_bytes()),
			body: body.as_bytes(),
		};
		mailbox_repo::keep_item(&mut pool.acquire().await.unwrap(), subject, item, "now").await.unwrap();
	}

	fn answer(note: &str, of_ref: &str, came: &Value) -> Value {
		let mut body = json!({ "schema": "some-ui.reading/1", "note": note, "ref": of_ref, "at": "2027-01-06T10:20:00Z" });
		body.as_object_mut().unwrap().extend(came.as_object().unwrap().clone());
		body
	}

	/// Every reflection is there from when home holds it, waiting until it is
	/// answered; a reason is there once it is; and one let go of only then. A
	/// file of a schema this home doesn't know is no answer.
	#[tokio::test]
	async fn nothing_said_is_passed_over() {
		let (state, app) = state().await;
		let who = [session(&state, A, Carrier::Cookie).await];
		session(&state, B, Carrier::Cookie).await;
		let page = json!({ "title": "Closures", "covers": "What one holds.", "blocks": [{ "kind": "text", "text": "A value." }] });
		let wrote = answer("n1", "2027-w01-rust:reflection", &json!({ "outcome": "written", "about": "Closures", "page": page }));
		for (note, of_ref, at) in [
			("n1", "2027-w01-rust:reflection", "2027-01-05T10:00:00-08:00"),
			("n2", "2027-w01-react:reflection", "2027-01-05T17:00:00Z"),
			("n3", "2027-w01-rust:q1", "2027-01-04T10:00:00Z"),
			("n4", "2027-w01-rust:q2", "2027-01-04T11:00:00Z"),
			("n5", "2027-w01-nextjs:reflection", "2027-01-04T12:00:00Z"),
			("n6", "2027-w01-typescript:reflection", "2027-01-03T12:00:00Z"),
		] {
			say(&state.pool, A, note, of_ref, at).await;
		}
		say(&state.pool, B, "theirs", "2027-w01-rust:reflection", "2027-01-05T10:00:00Z").await;
		// Another person's note may have the same id, and be the one let go of.
		say(&state.pool, B, "n2", "2027-w01-rust:q1", "2027-01-05T10:00:00Z").await;
		for (subject, note) in [(A, "n3"), (A, "n5"), (B, "n2")] {
			sqlx::query("INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, ?2, 'now', 'now')")
				.bind(subject)
				.bind(note)
				.execute(&state.pool)
				.await
				.unwrap();
		}
		put(&state.pool, A, 1, "n1", &wrote).await;
		put(
			&state.pool,
			A,
			2,
			"n3",
			&answer("n3", "2027-w01-rust:q1", &json!({ "outcome": "refused", "about": "C++", "why": "Not one of the four." })),
		)
		.await;
		put(&state.pool, A, 3, "n6", &answer("n6", "2027-w01-typescript:reflection", &json!({ "outcome": "none" }))).await;
		// One whose note home no longer holds, and one that is no answer.
		put(&state.pool, A, 4, "gone", &answer("gone", "2027-w01-rust:q3", &json!({ "outcome": "none" }))).await;
		put(&state.pool, A, 5, "n2", &json!({ "schema": "some-ui.reading/1", "note": "n2" })).await;
		let mut later = answer("n5", "2027-w01-nextjs:reflection", &json!({ "outcome": "none" }));
		later["schema"] = json!("some-ui.reading/2");
		put(&state.pool, A, 6, "n5", &later).await;

		let (status, list) = call(&app, Method::GET, LIST, &who, "").await;
		assert_eq!(status, StatusCode::OK, "{list}");
		let at = "2027-01-06T10:20:00Z";
		assert_eq!(
			list["asked"],
			json!([
				{ "note": "gone", "ref": "2027-w01-rust:q3", "saidAt": at, "answer": { "at": at, "outcome": "none" } },
				{ "note": "n1", "ref": "2027-w01-rust:reflection", "saidAt": "2027-01-05T10:00:00-08:00",
					"answer": { "at": at, "outcome": "written", "about": "Closures", "page": { "title": "Closures", "covers": "What one holds." } } },
				{ "note": "n2", "ref": "2027-w01-react:reflection", "saidAt": "2027-01-05T17:00:00Z", "answer": null },
				{ "note": "n3", "ref": "2027-w01-rust:q1", "saidAt": "2027-01-04T10:00:00Z",
					"answer": { "at": at, "outcome": "refused", "about": "C++", "why": "Not one of the four." } },
				{ "note": "n6", "ref": "2027-w01-typescript:reflection", "saidAt": "2027-01-03T12:00:00Z", "answer": { "at": at, "outcome": "none" } },
			])
		);

		assert_eq!(call(&app, Method::GET, "/readings/asked/n1", &who, "").await, (StatusCode::OK, wrote));
		for missing in ["n2", "n4", "n5", "theirs", "nope"] {
			let (status, _) = call(&app, Method::GET, &[LIST, "/", missing].concat(), &who, "").await;
			assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
		}
	}

	#[tokio::test]
	async fn only_a_session_of_their_own_reads_one() {
		let (state, app) = state().await;
		session(&state, A, Carrier::Cookie).await;
		put(&state.pool, A, 1, "n1", &answer("n1", "2027-w01-rust:reflection", &json!({ "outcome": "none" }))).await;
		for path in [LIST, "/readings/asked/n1"] {
			assert_eq!(call(&app, Method::GET, path, &[], "").await.0, StatusCode::UNAUTHORIZED, "{path}");
		}
		let theirs = [session(&state, B, Carrier::Bearer).await];
		assert_eq!(call(&app, Method::GET, LIST, &theirs, "").await, (StatusCode::OK, json!({ "asked": [] })));
		assert_eq!(call(&app, Method::GET, "/readings/asked/n1", &theirs, "").await.0, StatusCode::NOT_FOUND);
	}
}
