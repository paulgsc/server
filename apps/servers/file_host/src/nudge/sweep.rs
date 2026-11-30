//! What a pass does before it considers anyone: catch a subject up on corpus it has not
//! seen (`catch_up`). Split out of `waker` (S9, #489). The pass deletes no history: the
//! retention sweep that lived here is gone (S12 call 1, #492; the owner, 2026-11-29: "Stop
//! deleting, keep all").

use super::observe::fold_signal;
use chrono::{DateTime, Utc};
use engagement_repo::{CatchUpWrite, EngagementRepository};
use publication_repo::{Publication, PublicationRepository};
use sqlx::SqlitePool;
use study_domain::StudySignal;
use tracing::debug;

/// What [`catch_up`] did for a subject behind the curriculum epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CatchUp {
	/// Something they missed applies to them: drained once, watermark moved to
	/// the epoch; the re-solved `eligible_at`.
	Drained(DateTime<Utc>),
	/// Nothing they missed applies to them (#277: only lessons for activities
	/// they have not played): watermark moved, no drain.
	NothingApplies,
	/// Caught up in the meantime; nothing written.
	AlreadyCaughtUp,
}

/// Catch a subject behind the curriculum epoch up to it (#273, CAT5; #277,
/// CUR4).
///
/// Finds the newest publication since their `watermark` that applies to them
/// (`PublicationRepository::relevant_since` — where `CURRICULUM_AUDIENCE` and
/// `LESSON_AUDIENCE` are applied). If there is one, folds **one**
/// `CurriculumUpdated` naming it and advances the watermark to the epoch in
/// the same transaction (`EngagementRepository::catch_up`); if not, advances
/// the watermark alone.
///
/// One drain however many publications the subject missed: the signal means
/// "there is new material", and a drain per publication would let a burst of
/// catalogue edits empty someone's freshness in a single pass.
///
/// # Errors
/// Propagates any storage failure; nothing is written if any step fails.
pub(super) async fn catch_up(db: &SqlitePool, subject_id: &str, watermark: i64, newest: &Publication) -> Result<CatchUp, sqlx::Error> {
	let engagement = EngagementRepository::new(db.clone());
	let Some(relevant) = PublicationRepository::new(db.clone()).relevant_since(subject_id, watermark, newest.id).await? else {
		let moved = engagement.advance_watermark(subject_id, newest.id).await?;
		debug!(subject = %subject_id, epoch = newest.id, "nothing new applies; watermark advanced");
		return Ok(if moved { CatchUp::NothingApplies } else { CatchUp::AlreadyCaughtUp });
	};
	let now = Utc::now();
	let signal = StudySignal::CurriculumUpdated {
		curriculum_id: relevant.curriculum_id.clone(),
	};
	Ok(
		match engagement.catch_up(subject_id, relevant.id, newest.id, |stored| fold_signal(stored, &signal, now)).await? {
			CatchUpWrite::Drained(eligible_at) => {
				debug!(subject = %subject_id, epoch = newest.id, curriculum_id = %relevant.curriculum_id, eligible_at = %eligible_at, "caught up to the curriculum epoch");
				CatchUp::Drained(eligible_at)
			}
			// Another pass consumed `relevant` since this one read the
			// watermark: advanced without draining it again.
			CatchUpWrite::Advanced => CatchUp::NothingApplies,
			CatchUpWrite::NotBehind => CatchUp::AlreadyCaughtUp,
		},
	)
}
