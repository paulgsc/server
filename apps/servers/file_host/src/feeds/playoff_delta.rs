//! Playoff Delta's episodes as home keeps them, now that nothing new comes.
//!
//! The owner retired the legacy show on 2026-12-05 (paulgsc/some-ui#3598):
//! Playoff Delta goes on as a series of conversation essays, and home no
//! longer takes the narration fills from `paulgsc/testing` or renders them.
//! What was made stays, and so does the record: `pd_fill`, `pd_video_link`
//! and `pd_video_deletion` keep every row (`pd_fill_repo`), and each episode
//! rendered before is listed, brought, linked and let go as any feed's
//! (`feeds::videos`).
//!
//! What is left here is where those episodes lie on the drive, and which of
//! them Studio › Renders shows ([`rendered`]): only those with a video, since
//! none is waiting any more.

use crate::call_weeks::render::Held;
use sqlx::SqlitePool;
use std::path::Path;

/// Where each rendered episode's folder is, as this server sees it:
/// `${STORAGE}/renders/playoff-delta/<season>-<team>-<NN>/`.
pub(crate) const RENDERS_FOLDER: &str = "/app/dbs/renders/playoff-delta";

/// Where the render worker said how each episode's attempts went, until the
/// lane was retired: `${STORAGE}/renders/playoff-delta-worker/`. Studio ›
/// Renders still reads it, as any shelf's status folder (`feeds::renders`).
pub(crate) const STATUS_FOLDER: &str = "/app/dbs/renders/playoff-delta-worker";

/// The retired lane's scratch: `${STORAGE}/renders/playoff-delta-work/`.
/// Nothing writes it now, but what was left there still takes the drive.
pub(crate) const WORK_FOLDER: &str = "/app/dbs/renders/playoff-delta-work";

/// What the retired lane left on the drive: its videos, its scratch, and its
/// newest cache warning.
pub(crate) async fn disk() -> crate::call_weeks::render::Disk {
	crate::call_weeks::render::disk(Path::new(RENDERS_FOLDER), Path::new(WORK_FOLDER), Path::new(STATUS_FOLDER)).await
}

/// Where each voiced fill was written for the render worker until the lane
/// was retired: `${STORAGE}/playoff-delta-episodes/<key>/`. Nothing writes it
/// now; letting an episode's rest go still removes what is left of it there
/// (`feeds::videos::let_go`).
pub(crate) const EPISODES_FOLDER: &str = "/app/dbs/playoff-delta-episodes";

/// The video's file in an episode's folder.
pub(crate) const VIDEO: &str = "episode.mp4";

/// The episodes home holds a fill of whose video is in `renders`, and those
/// the owner let go, for Studio › Renders: an episode that was never
/// rendered is not shown, since nothing will render it. A video that can't
/// be read counts as missing, as the call's does.
///
/// Cost: one read of `pd_fill`'s keys and of its let-go receipts, and a
/// `stat` per fill held; the table no longer grows.
///
/// # Errors
/// A storage failure reading `pd_fill`.
pub(crate) async fn rendered(db: &SqlitePool, renders: &Path) -> Result<(Vec<Held>, Vec<String>), sqlx::Error> {
	let (held, let_go) = {
		let mut conn = db.acquire().await?;
		(pd_fill_repo::held(&mut conn).await?, pd_fill_repo::video::let_go(&mut conn).await?)
	};
	let mut shown = Vec::new();
	for fill in held {
		let key = fill.key();
		if let_go.contains(&key) || crate::call_weeks::render::exists(&renders.join(&key).join(VIDEO)).await {
			shown.push(Held { key, taken_at: fill.taken_at });
		}
	}
	Ok((shown, let_go))
}

#[cfg(test)]
mod tests {
	use super::*;
	use pd_fill_repo::Fill;
	use sqlx::sqlite::SqlitePoolOptions;

	#[tokio::test]
	async fn only_an_episode_rendered_or_let_go_is_shown() {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		crate::schema::MIGRATOR.run(&pool).await.unwrap();
		{
			let mut conn = pool.acquire().await.unwrap();
			for week in [8, 9, 10] {
				let fill = Fill {
					season: "2026",
					team: "SF",
					week,
					version: 2,
					body: b"fill",
					season_body: b"season",
					taken_at: "2026-11-10T20:00:00.000Z",
				};
				pd_fill_repo::keep(&mut conn, &fill).await.unwrap();
			}
		}
		let dir = tempfile::tempdir().unwrap();
		std::fs::create_dir_all(dir.path().join("2026-SF-09")).unwrap();
		std::fs::write(dir.path().join("2026-SF-09").join(VIDEO), b"v").unwrap();
		// A folder with no video is a render that never finished: not shown.
		std::fs::create_dir_all(dir.path().join("2026-SF-10")).unwrap();

		let (shown, let_go) = rendered(&pool, dir.path()).await.unwrap();
		assert_eq!(shown.iter().map(|held| held.key.as_str()).collect::<Vec<_>>(), ["2026-SF-09"]);
		assert!(let_go.is_empty());
	}
}
