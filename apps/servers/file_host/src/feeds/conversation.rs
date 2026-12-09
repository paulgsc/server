//! A conversation episode in a feed (PDG2 d2b, paulgsc/server#1343;
//! paulgsc/some-ui#3599 §5).
//!
//! A conversation essay's green-lit version, rendered in both cuts
//! (`conversation_renders`, stage `video`), is an episode of the feed its
//! topic names: `playoff-delta` beside the legacy weeks, or `cards-essay`
//! beside the cut-list essays. It is its subject's own, as an essay is,
//! since it plays the owner's takes, so every read here takes the caller's
//! subject and answers only theirs.
//!
//! **Where its files are.** The render worker keeps a conversation's steps
//! in its own folder (`renders/conversation-essay/<subject>.<conversation>.v<n>.video/`,
//! `conversation_renders::pass::worker_key`), with one file per cut
//! (`portrait.mp4`, `landscape.mp4`), and its input in
//! `conversation-renders/`. Both are the feeds' folders' siblings on home's
//! drive (`renders/playoff-delta`, `renders/cards-essay`; `playoff-delta-episodes`,
//! `cards-essays`), so they are found from the folders a feed is handed
//! ([`renders_of`], [`inputs_of`]), and a test's temporary folders hold
//! them the same way.
//!
//! **Its key** is `conversation_render.key`, `<conversation>-<YYYY-MM-DD>`,
//! the green light's day by home's clock: lower case, so never the legacy
//! Playoff Delta shape (`pd_fill_repo::parse_key`). In the cards-essay feed
//! a cut-list essay's key has the same shape; home gives a conversation no
//! key a cards essay holds (`conversation_renders::pass`), so a key names
//! one episode there.
//!
//! **Its link and receipts** are `conversation_render_link` and
//! `conversation_render_deletion`, subject-scoped; a link or a receipt is
//! written only for an episode the subject holds.

use crate::conversation_renders::pass::{worker_key, Stage};
use call_week_repo::video::{Link, Receipt, Recorded, Step};
use sqlx::SqliteConnection;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The worker's folder for a conversation's steps, beside a feed's own.
const RENDERS: &str = "conversation-essay";

/// The folder of the steps home gives the worker, beside a feed's input.
const INPUTS: &str = "conversation-renders";

/// The conversation worker's renders folder, beside `renders` (a feed's).
#[must_use]
pub(crate) fn renders_of(renders: &Path) -> PathBuf {
	renders.with_file_name(RENDERS)
}

/// The conversation pass's inputs folder, beside `input` (a feed's).
#[must_use]
pub(crate) fn inputs_of(input: &Path) -> PathBuf {
	input.with_file_name(INPUTS)
}

/// A conversation episode the subject holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Episode {
	/// `conversation_render.key`.
	pub key: String,
	pub conversation: String,
	pub version: u64,
}

impl Episode {
	/// Its date, `YYYY-MM-DD`: the green light's day its key ends with.
	#[must_use]
	pub(crate) fn date(&self) -> Option<String> {
		let day = self.key.get(self.key.len().checked_sub(10)?..)?;
		chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok().then(|| day.to_owned())
	}

	/// The worker's key of its video step.
	#[must_use]
	pub(crate) fn worker_key(&self, subject: &str) -> Option<String> {
		worker_key(subject, &self.conversation, self.version, Stage::Video)
	}

	/// Its folder in `renders` (a feed's), if every name is an id.
	#[must_use]
	pub(crate) fn folder(&self, subject: &str, renders: &Path) -> Option<PathBuf> {
		Some(renders_of(renders).join(self.worker_key(subject)?))
	}
}

/// Every conversation episode of `feed` the subject holds, newest first: a
/// version's video given and not withdrawn.
///
/// # Errors
/// A storage failure.
pub(crate) async fn held(conn: &mut SqliteConnection, subject: &str, feed: &str) -> Result<Vec<Episode>, sqlx::Error> {
	let rows = sqlx::query!(
		r#"SELECT r.key AS "key!: String", r.conversation_id AS "conversation!: String", r.version AS "version!: i64"
		FROM conversation_render r
		WHERE r.subject_id = ?1 AND r.stage = 'video' AND r.feed = ?2 AND r.key IS NOT NULL
		  AND NOT EXISTS (SELECT 1 FROM conversation_render_withdrawal w
		      WHERE w.subject_id = r.subject_id AND w.conversation_id = r.conversation_id AND w.version = r.version)
		ORDER BY r.given_at DESC, r.key DESC"#,
		subject,
		feed
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(
		rows
			.into_iter()
			// `version` is at least 1 by the table's own CHECK.
			.map(|row| Episode {
				version: row.version.unsigned_abs(),
				key: row.key,
				conversation: row.conversation,
			})
			.collect(),
	)
}

/// Every key a conversation episode of `feed` holds, whoever's: what the
/// cards pass refuses an essay for (`key-taken`), so no subject lists one.
///
/// # Errors
/// A storage failure.
pub(crate) async fn taken(conn: &mut SqliteConnection, feed: &str) -> Result<Vec<String>, sqlx::Error> {
	sqlx::query_scalar!(
		r#"SELECT r.key AS "key!: String"
		FROM conversation_render r
		WHERE r.stage = 'video' AND r.feed = ?1 AND r.key IS NOT NULL
		  AND NOT EXISTS (SELECT 1 FROM conversation_render_withdrawal w
		      WHERE w.subject_id = r.subject_id AND w.conversation_id = r.conversation_id AND w.version = r.version)"#,
		feed
	)
	.fetch_all(&mut *conn)
	.await
}

/// The episode `key` names, if the subject holds it in `feed`.
///
/// # Errors
/// A storage failure.
pub(crate) async fn find(conn: &mut SqliteConnection, subject: &str, feed: &str, key: &str) -> Result<Option<Episode>, sqlx::Error> {
	Ok(held(conn, subject, feed).await?.into_iter().find(|episode| episode.key == key))
}

/// Every episode's link in `feed`: the newest recorded of each, by key.
///
/// # Errors
/// A storage failure.
pub(crate) async fn links(conn: &mut SqliteConnection, subject: &str, feed: &str) -> Result<BTreeMap<String, Link>, sqlx::Error> {
	let rows = sqlx::query!(
		r#"SELECT l.episode_key AS "key!: String", l.youtube_id AS "youtube_id!: String", l.recorded_at AS "recorded_at!: String"
		FROM conversation_render_link l
		WHERE l.subject_id = ?1
		  AND EXISTS (SELECT 1 FROM conversation_render r WHERE r.subject_id = l.subject_id AND r.key = l.episode_key AND r.feed = ?2)
		ORDER BY l.episode_key, l.recorded_at, l.youtube_id"#,
		subject,
		feed
	)
	.fetch_all(&mut *conn)
	.await?;
	Ok(
		rows
			.into_iter()
			.map(|row| {
				(
					row.key,
					Link {
						youtube_id: row.youtube_id,
						recorded_at: row.recorded_at,
					},
				)
			})
			.collect(),
	)
}

/// Records `youtube_id` as the episode's link, once; an episode the subject
/// doesn't hold in `feed` has none.
///
/// # Errors
/// A storage failure, or an id the table's checks refuse.
pub(crate) async fn record_link(conn: &mut SqliteConnection, subject: &str, feed: &str, key: &str, youtube_id: &str, now: &str) -> Result<Recorded, sqlx::Error> {
	if find(conn, subject, feed, key).await?.is_none() {
		return Ok(Recorded::NoWeek);
	}
	let done = sqlx::query!(
		"INSERT INTO conversation_render_link (subject_id, episode_key, youtube_id, recorded_at) VALUES (?1, ?2, ?3, ?4)
		 ON CONFLICT (subject_id, episode_key, youtube_id) DO NOTHING",
		subject,
		key,
		youtube_id,
		now
	)
	.execute(&mut *conn)
	.await?;
	Ok(if done.rows_affected() == 1 { Recorded::Added } else { Recorded::Held })
}

/// Every receipt of `feed`'s episodes, by key and step, video first.
///
/// # Errors
/// A storage failure, or a step the table holds that this does not know.
pub(crate) async fn receipts(conn: &mut SqliteConnection, subject: &str, feed: &str) -> Result<Vec<Receipt>, sqlx::Error> {
	let rows = sqlx::query!(
		r#"SELECT d.episode_key AS "key!: String", d.step AS "step!: String", d.youtube_id AS "youtube_id!: String",
		          d.size AS "size!: i64", d.deleted_at AS "deleted_at!: String"
		FROM conversation_render_deletion d
		WHERE d.subject_id = ?1
		  AND EXISTS (SELECT 1 FROM conversation_render r WHERE r.subject_id = d.subject_id AND r.key = d.episode_key AND r.feed = ?2)
		ORDER BY d.episode_key, d.step DESC"#,
		subject,
		feed
	)
	.fetch_all(&mut *conn)
	.await?;
	rows
		.into_iter()
		.map(|row| {
			let step = Step::parse(&row.step).ok_or_else(|| sqlx::Error::Decode((String::from("unknown step ") + &row.step).into()))?;
			Ok(Receipt {
				from: row.key,
				step,
				youtube_id: row.youtube_id,
				size: row.size,
				deleted_at: row.deleted_at,
			})
		})
		.collect()
}

/// The receipt of an episode's step, if it was let go.
///
/// # Errors
/// A storage failure.
pub(crate) async fn receipt(conn: &mut SqliteConnection, subject: &str, key: &str, step: Step) -> Result<Option<Receipt>, sqlx::Error> {
	let name = step.as_str();
	let row = sqlx::query!(
		r#"SELECT youtube_id AS "youtube_id!: String", size AS "size!: i64", deleted_at AS "deleted_at!: String"
		FROM conversation_render_deletion WHERE subject_id = ?1 AND episode_key = ?2 AND step = ?3"#,
		subject,
		key,
		name
	)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(row.map(|row| Receipt {
		from: key.to_owned(),
		step,
		youtube_id: row.youtube_id,
		size: row.size,
		deleted_at: row.deleted_at,
	}))
}

/// Writes a step's receipt; its [`Receipt::from`] is the episode's key.
///
/// # Errors
/// A storage failure, or what the table refuses (the rest before the video).
pub(crate) async fn write_receipt(conn: &mut SqliteConnection, subject: &str, receipt: &Receipt) -> Result<(), sqlx::Error> {
	let step = receipt.step.as_str();
	sqlx::query!(
		"INSERT INTO conversation_render_deletion (subject_id, episode_key, step, youtube_id, size, deleted_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
		subject,
		receipt.from,
		step,
		receipt.youtube_id,
		receipt.size,
		receipt.deleted_at
	)
	.execute(&mut *conn)
	.await?;
	Ok(())
}

#[cfg(test)]
mod tests;
