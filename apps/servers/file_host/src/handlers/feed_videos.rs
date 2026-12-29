//! Handlers for `routes::feed_videos`: each feed's videos on the phone.
//!
//! The call's and Playoff Delta's alike (FEED4, paulgsc/some-ui#2647). What each
//! does is `feeds::videos`'s; these validate and answer.
//!
//! **A paired phone's only.** Every handler takes [`Paired`], so a request
//! without a session is `401` and a browser's session `403`.
//!
//! **Nothing pasted reaches a log.** Every handler is
//! `#[instrument(skip_all)]`, and a link that names no `YouTube` video is
//! refused in fixed words, never echoed. A feed the routes don't know is
//! `404`, as an episode home doesn't hold is.

use crate::feeds::{
	videos::{self, Description, DescriptionError, EpisodeVideo, Folders, LetGo, LetGoError, LinkRecorded},
	Feed,
};
use crate::renders_again::{self, Again, Code};
use crate::subject::Paired;
use crate::FileHostError;
use axum::{
	body::Body,
	extract::{Path, Query, Request, State},
	http::{
		header::{CONTENT_DISPOSITION, CONTENT_TYPE},
		HeaderValue, StatusCode,
	},
	response::{IntoResponse, Response},
	Json,
};
use call_week_repo::video::{link_of, Receipt, Step};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tower::ServiceExt;
use tower_http::services::ServeFile;
use tracing::instrument;

/// The 409 when an episode's video is let go before its link is recorded.
/// The three say "week" for every feed, as the phone shows them.
const NO_LINK: &str = "record the week's YouTube link before its video goes";
/// The 409 when the rest of an episode is let go before its video.
const VIDEO_FIRST: &str = "the rest of a week goes only after its video";
/// The 409 when an episode with no video is let go.
const NOT_RENDERED: &str = "the week has no video yet";

fn now() -> String {
	// Fixed width, as `handlers::jobs`'s.
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// An episode's link as the phone reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkView {
	/// `https://youtu.be/<id>`.
	pub url: String,
	pub recorded_at: String,
}

/// `PUT /feeds/:feed/videos/:key/link`'s body.
#[derive(Debug, Deserialize)]
pub(crate) struct LinkBody {
	/// The link as pasted: `youtube.com/watch?v=…`, `youtu.be/…` or
	/// `youtube.com/shorts/…`.
	pub link: String,
}

/// `PUT /feeds/:feed/videos/:key/link`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct LinkKept {
	/// `https://youtu.be/<id>`: the episode's link now.
	pub url: String,
}

/// One step of letting an episode of `feed` go, as the routes answer it.
///
/// # Errors
/// 404 for an episode home doesn't hold, 409 for one with no link, no video,
/// or the rest before the video, and 500 for a storage failure or a file the
/// drive would not remove.
async fn let_go_answer(db: &SqlitePool, feed: Feed, subject: &str, key: &str, step: Step) -> Result<Receipt, FileHostError> {
	let folders = Folders {
		renders: feed.renders(),
		input: feed.input(),
	};
	match videos::let_go(db, feed, subject, folders, key, step, &now()).await {
		Ok(LetGo::Gone(receipt)) => Ok(receipt),
		Ok(LetGo::NoEpisode) => Err(FileHostError::NotFound),
		Ok(LetGo::NoLink) => Err(FileHostError::Conflict(NO_LINK)),
		Ok(LetGo::VideoFirst) => Err(FileHostError::Conflict(VIDEO_FIRST)),
		Ok(LetGo::NotRendered) => Err(FileHostError::Conflict(NOT_RENDERED)),
		Err(LetGoError::Storage(error)) => Err(FileHostError::Sqlite(error)),
		Err(LetGoError::Drive(error)) => Err(FileHostError::IoError(error)),
	}
}

fn feed_of(name: &str) -> Result<Feed, FileHostError> {
	Feed::parse(name).ok_or(FileHostError::NotFound)
}

/// A step's receipt as the phone reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReceiptView {
	/// The episode's key.
	pub key: String,
	/// `video` or `rest`.
	pub step: &'static str,
	/// The episode's link when it was let go.
	pub url: String,
	/// How many bytes went.
	pub size: i64,
	pub deleted_at: String,
}

impl From<Receipt> for ReceiptView {
	fn from(receipt: Receipt) -> Self {
		Self {
			step: receipt.step.as_str(),
			url: link_of(&receipt.youtube_id),
			key: receipt.from,
			size: receipt.size,
			deleted_at: receipt.deleted_at,
		}
	}
}

/// An episode as the phone reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EpisodeView {
	/// The call's week by its first day (`2026-10-30`), or a later part of a
	/// week that is a series by `<day>-p<k>` (`2026-11-06-p2`); Playoff
	/// Delta's episode by `<season>-<team>-<NN>` (`2026-SF-08`). Every route
	/// under `/feeds/:feed/videos/:key` takes it as it is.
	pub key: String,
	/// What it is a part of: the call's week by its first day; every other
	/// episode's own key (paulgsc/some-ui#2918). The phone shows a week's
	/// parts together by it.
	pub week: String,
	/// Which part, from 1, of how many: 1 of 1 for a week of one video and
	/// every other feed's episode. Each part has its own video, link and
	/// receipts.
	pub part: u32,
	pub of: u32,
	/// Bytes of its video, while home has it.
	pub video_bytes: Option<u64>,
	/// Bytes of the rest of its folder, while home has it.
	pub rest_bytes: Option<u64>,
	pub link: Option<LinkView>,
	/// Each step let go, video first.
	pub receipts: Vec<ReceiptView>,
	/// Its title, where the feed keeps one: a cards essay's, from its cut
	/// list (EXPLAIN6, #878), as one line of at most `videos::TITLE_CHARS` characters;
	/// `null` for every other feed's episode.
	pub title: Option<String>,
	/// Its date, `YYYY-MM-DD` (server#906), by what its feed knows: the
	/// call's week's first day (every part has the week's); Playoff Delta's,
	/// the day home took its fill, by home's clock, since its key names the
	/// game's week by number alone; an essay's, the Monday of the ISO week it
	/// is of; a cards essay's own day. `null` only for a stamp or an essay's
	/// week that doesn't read.
	pub date: Option<String>,
	/// Its video's length in milliseconds, as the mp4's own header says it,
	/// while home has the video; `null` once it is let go or when the file
	/// says none. Never guessed.
	pub duration_ms: Option<u64>,
	/// Where each of its assets is, video, thumbnail and description, each a
	/// Step (`renders_again`): what Generate and Run again offer.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub assets: Option<renders_again::Assets>,
	/// The length of all of `week`, every part together, in milliseconds,
	/// while home has every part's video: the same as `durationMs` for an
	/// episode of one part; otherwise `null`.
	pub week_duration_ms: Option<u64>,
	/// What made it (`weekly-legacy`, `cut-list` or `conversation`), on the
	/// feeds that list more than one kind (`playoff-delta`, `cards-essay`);
	/// absent on every other feed (paulgsc/some-ui#3599 §5).
	#[serde(skip_serializing_if = "Option::is_none")]
	pub origin: Option<crate::feeds::Origin>,
	/// Each cut's file, in `CUTS` order (`portrait`, `landscape`), on those
	/// two feeds; absent on every other. `videoBytes` and `durationMs` above
	/// are the first cut's, so an older phone still plays the episode.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub cuts: Vec<CutView>,
}

/// One cut's file of an episode, as the phone reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CutView {
	pub cut: crate::feeds::Cut,
	/// Bytes of its file, while home has it.
	pub video_bytes: Option<u64>,
	/// Its length in milliseconds, as the mp4's own header says it, while
	/// home has it.
	pub duration_ms: Option<u64>,
}

impl From<EpisodeVideo> for EpisodeView {
	fn from(episode: EpisodeVideo) -> Self {
		Self {
			link: episode.link.map(|link| LinkView {
				url: link_of(&link.youtube_id),
				recorded_at: link.recorded_at,
			}),
			receipts: episode.receipts.into_iter().map(ReceiptView::from).collect(),
			key: episode.key,
			week: episode.week,
			part: episode.part,
			of: episode.of,
			video_bytes: episode.video_bytes,
			rest_bytes: episode.rest_bytes,
			title: episode.title,
			date: episode.date,
			duration_ms: episode.duration_ms,
			week_duration_ms: episode.week_duration_ms,
			assets: None,
			origin: episode.origin,
			cuts: episode
				.cuts
				.into_iter()
				.map(|cut| CutView {
					cut: cut.cut,
					video_bytes: cut.video_bytes,
					duration_ms: cut.duration_ms,
				})
				.collect(),
		}
	}
}

/// `GET /feeds/:feed/videos`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Episodes {
	/// Each episode home holds, newest first.
	pub episodes: Vec<EpisodeView>,
}

/// `GET /feeds/:feed/videos`: each episode of the feed home holds.
///
/// Newest first, with the bytes of its video and of the rest of its folder while
/// home has them, its `YouTube` link once recorded, and a receipt for each
/// step let go.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a feed home doesn't
/// render, and 500 for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "feed_videos_get", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_episodes(paired: Paired, State(db): State<SqlitePool>, State(again): State<Again>, Path(feed): Path<String>) -> Result<Json<Episodes>, FileHostError> {
	let feed = feed_of(&feed)?;
	let episodes = videos::list(&db, feed, paired.subject.as_str(), feed.renders()).await?;
	let mut assets = renders_again::assets_of(&db, &again, paired.subject.as_str(), feed, Utc::now().timestamp()).await?;
	Ok(Json(Episodes {
		episodes: episodes
			.into_iter()
			.map(|episode| {
				let steps = assets.remove(&episode.key);
				EpisodeView {
					assets: steps,
					..EpisodeView::from(episode)
				}
			})
			.collect(),
	}))
}

/// `POST /feeds/:feed/videos/:key/produce`'s body: the asset asked for.
#[derive(Debug, Deserialize)]
pub(crate) struct ProduceBody {
	/// `video`, `thumbnail` or `description` (`renders_again::Asset`).
	pub asset: String,
}

/// `POST /feeds/:feed/videos/:key/produce`: make one asset of an episode
/// again (`renders_again`), answered with its Step.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a feed, episode or
/// asset home doesn't make, and 500 for a storage or drive failure. A step
/// that still stops it is a `409` or `422` that says why, not an error.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "feed_videos_produce", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn post_produce(
	paired: Paired,
	State(db): State<SqlitePool>,
	State(again): State<Again>,
	Path((feed, key)): Path<(String, String)>,
	Json(body): Json<ProduceBody>,
) -> Result<(StatusCode, Json<renders_again::Step>), FileHostError> {
	let feed = feed_of(&feed)?;
	let asset = renders_again::Asset::parse(&body.asset).ok_or(FileHostError::NotFound)?;
	match renders_again::produce(&db, &again, paired.subject.as_str(), feed, &key, asset, Utc::now().timestamp()).await {
		Ok(Some((code, step))) => {
			let status = match code {
				Code::Accepted => StatusCode::ACCEPTED,
				Code::Made => StatusCode::OK,
				Code::Conflict => StatusCode::CONFLICT,
				Code::Unprocessable => StatusCode::UNPROCESSABLE_ENTITY,
			};
			Ok((status, Json(step)))
		}
		Ok(None) => Err(FileHostError::NotFound),
		Err(err) => Err(again_failed(err)),
	}
}

/// `GET /feeds/:feed/videos/:key/thumbnail`: the episode's thumbnail,
/// `image/png`, whole (it is small: no ranges).
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a feed or an episode
/// home doesn't hold or one with no thumbnail, and 500 for a storage
/// failure or a drive that refuses the read.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "feed_videos_thumbnail", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_thumbnail(
	paired: Paired,
	State(db): State<SqlitePool>,
	State(again): State<Again>,
	Path((feed, key)): Path<(String, String)>,
) -> Result<Response, FileHostError> {
	let feed = feed_of(&feed)?;
	match renders_again::thumbnail(&db, &again, paired.subject.as_str(), feed, &key).await {
		Ok(Some(bytes)) => Ok(([(CONTENT_TYPE, HeaderValue::from_static("image/png"))], bytes).into_response()),
		Ok(None) => Err(FileHostError::NotFound),
		Err(err) => Err(again_failed(err)),
	}
}

/// What a `renders_again` failure answers: its kind only, never a path.
fn again_failed(err: renders_again::Failed) -> FileHostError {
	match err {
		renders_again::Failed::Storage(err) => FileHostError::Sqlite(err),
		renders_again::Failed::Drive(err) => {
			tracing::warn!(kind = ?err.kind(), "the drive refused an episode's asset");
			FileHostError::OperationError("the drive refused an episode's asset".to_owned())
		}
	}
}

/// The `?cut=` of a video's route: `portrait` or `landscape`, or none for
/// the episode's first cut (paulgsc/some-ui#3599 §5).
#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
pub(crate) struct WhichCut {
	pub cut: Option<crate::feeds::Cut>,
}

/// `GET /feeds/:feed/videos/:key/video`: the episode's video, streamed from
/// the drive (never held in memory), with ranges, as `<feed>-<key>.mp4`.
///
/// `?cut=portrait|landscape` picks the file of that cut, on the feeds whose
/// episodes have cuts (`playoff-delta`, `cards-essay`); without it, the
/// episode's first. A cut the episode lacks is a `404`, a name that is none
/// a `400`.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a feed or an episode
/// home doesn't hold or hasn't rendered (or whose video was let go), and 500
/// for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "feed_videos_video", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_video(
	paired: Paired,
	State(db): State<SqlitePool>,
	Path((feed, key)): Path<(String, String)>,
	Query(which): Query<WhichCut>,
	request: Request,
) -> Result<Response, FileHostError> {
	let feed = feed_of(&feed)?;
	let Some(file) = videos::video_file(&db, feed, paired.subject.as_str(), feed.renders(), &key, which.cut).await? else {
		return Err(FileHostError::NotFound);
	};
	let served = match ServeFile::new(file).oneshot(request).await {
		Ok(served) => served,
		Err(never) => match never {},
	};
	let mut response = served.map(Body::new).into_response();
	// The key is one a feed's table holds: digits, capitals and dashes.
	let disposition = String::from("attachment; filename=\"") + feed.as_str() + "-" + &key + ".mp4\"";
	if let Ok(disposition) = HeaderValue::from_str(&disposition) {
		response.headers_mut().insert(CONTENT_DISPOSITION, disposition);
	}
	Ok(response)
}

/// `GET /feeds/:feed/videos/:key/description`: the episode's chapter lines.
///
/// As the recorder wrote them beside its video (`text/plain; charset=utf-8`),
/// for the phone to show and copy into `YouTube`'s upload screen (SFEED4,
/// paulgsc/some-ui#2763).
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a feed or an episode
/// home doesn't hold, or one with no description (fewer than three
/// chapters, rendered before the recorder wrote one, or let go with the rest
/// of its folder), and 500 for a storage failure, a drive that refuses the
/// read, or a file over `YouTube`'s 5,000 bytes, which the recorder never
/// writes.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "feed_videos_description", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn get_description(paired: Paired, State(db): State<SqlitePool>, Path((feed, key)): Path<(String, String)>) -> Result<Response, FileHostError> {
	let feed = feed_of(&feed)?;
	described(videos::description(&db, feed, paired.subject.as_str(), feed.renders(), &key).await)
}

/// The answer to what [`videos::description`] found: the text as
/// `text/plain; charset=utf-8`, which it must be, or the refusal.
fn described(found: Result<Description, DescriptionError>) -> Result<Response, FileHostError> {
	let text = match found {
		Ok(Description::Text(bytes)) => String::from_utf8(bytes).map_err(|_| FileHostError::OperationError("an episode's description is not UTF-8 text".to_owned()))?,
		Ok(Description::Absent) => return Err(FileHostError::NotFound),
		Ok(Description::OverCeiling) => return Err(FileHostError::OperationError("an episode's description is over YouTube's 5,000 bytes".to_owned())),
		Err(DescriptionError::Storage(err)) => return Err(FileHostError::Sqlite(err)),
		Err(DescriptionError::Drive(err)) => {
			// Its kind only: never the path or the text.
			tracing::warn!(kind = ?err.kind(), "the drive refused to read an episode's description");
			return Err(FileHostError::OperationError("the drive refused to read an episode's description".to_owned()));
		}
	};
	let mut response = text.into_response();
	response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
	Ok(response)
}

/// `PUT /feeds/:feed/videos/:key/link`: records the episode's `YouTube`
/// link. Kept once per video, append-only; the newest recorded is the
/// episode's.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a feed or an episode
/// home doesn't hold, 422 for a link that names no `YouTube` video, and 500
/// for a storage failure.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "feed_videos_link_put", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn put_link(
	paired: Paired,
	State(db): State<SqlitePool>,
	Path((feed, key)): Path<(String, String)>,
	Json(body): Json<LinkBody>,
) -> Result<Json<LinkKept>, FileHostError> {
	let feed = feed_of(&feed)?;
	match videos::record_link(&db, feed, paired.subject.as_str(), feed.renders(), &key, &body.link, &now()).await? {
		LinkRecorded::Kept(id) => Ok(Json(LinkKept { url: link_of(&id) })),
		LinkRecorded::NotAVideo => Err(FileHostError::unprocessable_entity([("link", "names no YouTube video")])),
		LinkRecorded::NoEpisode => Err(FileHostError::NotFound),
	}
}

/// `DELETE /feeds/:feed/videos/:key/video` and `/rest`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct LetGoAnswer {
	pub receipt: ReceiptView,
}

/// `DELETE /feeds/:feed/videos/:key/video`: lets the episode's video go.
///
/// From My data, once its `YouTube` link is recorded; the answer is the
/// receipt. A repeat answers with the same receipt and deletes nothing more.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a feed or an episode
/// home doesn't hold, 409 for an episode with no link or no video, and 500
/// for a storage failure or a file the drive would not remove.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "feed_videos_let_go_video", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn delete_video(paired: Paired, State(db): State<SqlitePool>, Path((feed, key)): Path<(String, String)>) -> Result<Json<LetGoAnswer>, FileHostError> {
	let receipt = let_go_answer(&db, feed_of(&feed)?, paired.subject.as_str(), &key, Step::Video).await?;
	Ok(Json(LetGoAnswer { receipt: receipt.into() }))
}

/// `DELETE /feeds/:feed/videos/:key/rest`: lets the rest of the episode's
/// folder go, once its video has, and answers with the receipt. A repeat
/// answers with the same receipt.
///
/// # Errors
/// 401 without a session, 403 for a browser's, 404 for a feed or an episode
/// home doesn't hold, 409 before the video has gone, and 500 for a storage
/// failure or a folder the drive would not remove.
#[axum::debug_handler(state = crate::AppState)]
#[instrument(name = "feed_videos_let_go_rest", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn delete_rest(paired: Paired, State(db): State<SqlitePool>, Path((feed, key)): Path<(String, String)>) -> Result<Json<LetGoAnswer>, FileHostError> {
	let receipt = let_go_answer(&db, feed_of(&feed)?, paired.subject.as_str(), &key, Step::Rest).await?;
	Ok(Json(LetGoAnswer { receipt: receipt.into() }))
}

#[cfg(test)]
mod tests {
	//! Through the real router, with a paired phone's session and a browser's;
	//! `feeds::videos`' tests hold what goes on the drive.

	use crate::auth::{
		cookie::{Carrier, SessionToken},
		now, AuthContext,
	};
	use crate::routes::table::Module;
	use axum::{
		body::Body,
		extract::FromRef,
		http::{
			header::{AUTHORIZATION, CONTENT_TYPE, COOKIE},
			HeaderName, Method, Request, StatusCode,
		},
		Router,
	};
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use tower::ServiceExt;

	#[derive(Clone)]
	struct TestState {
		pool: SqlitePool,
		auth: AuthContext,
		again: crate::renders_again::Again,
		dir: std::sync::Arc<tempfile::TempDir>,
	}

	impl FromRef<TestState> for crate::renders_again::Again {
		fn from_ref(state: &TestState) -> Self {
			state.again.clone()
		}
	}

	impl FromRef<TestState> for SqlitePool {
		fn from_ref(state: &TestState) -> Self {
			state.pool.clone()
		}
	}

	impl FromRef<TestState> for AuthContext {
		fn from_ref(state: &TestState) -> Self {
			state.auth.clone()
		}
	}

	fn module() -> Module<TestState> {
		crate::routes::feed_videos::feed_videos()
	}

	async fn state() -> TestState {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		crate::schema::MIGRATOR.run(&pool).await.unwrap();
		let mut conn = pool.acquire().await.unwrap();
		let fill = pd_fill_repo::Fill {
			season: "2026",
			team: "SF",
			week: 9,
			version: 2,
			body: b"{}",
			season_body: b"{}",
			taken_at: "2026-11-10T20:00:00.000Z",
		};
		pd_fill_repo::keep(&mut conn, &fill).await.unwrap();
		let essay = cards_essay_repo::Essay {
			key: "zfs-2026-11-02",
			day: "2026-11-02",
			body: br#"{"title":"Snapshots, not backups"}"#,
			taken_at: "2026-11-14T08:00:00.000Z",
		};
		cards_essay_repo::keep(&mut conn, &essay).await.unwrap();
		drop(conn);
		// Run again over a cards essays shelf in a folder of its own.
		let dir = tempfile::tempdir().unwrap();
		let again = crate::renders_again::Again {
			folders: crate::feeds::renders::Folders {
				feeds: Vec::new(),
				clip_walks: None,
				previews: None,
				cards_essays: Some((dir.path().join("renders"), dir.path().join("status"))),
				lane: dir.path().join("lane"),
			},
			asks: dir.path().join("asks"),
			asset_status: dir.path().join("asset-worker"),
			cards_given: dir.path().join("given"),
			cards: crate::cards_essays::Recheck::for_tests(None),
		};
		TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			pool,
			again,
			dir: std::sync::Arc::new(dir),
		}
	}

	async fn session(state: &TestState, carrier: Carrier) -> (HeaderName, String) {
		sqlx::query("INSERT OR IGNORE INTO account (subject_id, user_handle) VALUES ('subject-a', x'61')")
			.execute(&state.pool)
			.await
			.unwrap();
		let token = SessionToken::mint();
		let now = now();
		assert!(state.auth.repository().create_session(&token.hash(carrier), "subject-a", now + 3_600, now).await.unwrap());
		match carrier {
			Carrier::Bearer => (AUTHORIZATION, String::from("Bearer ") + &token.encoded()),
			Carrier::Cookie => (COOKIE, token.set_cookie(3_600).to_str().unwrap().split(';').next().unwrap().to_owned()),
		}
	}

	async fn send(app: &Router, method: Method, path: &str, auth: Option<&(HeaderName, String)>, body: Option<Value>) -> (StatusCode, Value) {
		let mut request = Request::builder().method(method).uri(path);
		if let Some((name, value)) = auth {
			request = request.header(name, value);
		}
		if body.is_some() {
			request = request.header(CONTENT_TYPE, "application/json");
		}
		let body = body.map_or_else(Body::empty, |json| Body::from(json.to_string()));
		let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
		let status = response.status();
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		(status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
	}

	#[tokio::test]
	async fn a_description_is_answered_as_utf8_text_and_anything_else_refused() {
		use axum::response::IntoResponse as _;
		let chapters = "0:00 Opening\n0:20 The board\n";
		let answered = super::described(Ok(super::Description::Text(chapters.as_bytes().to_vec()))).unwrap();
		assert_eq!(answered.status(), StatusCode::OK);
		assert_eq!(answered.headers()[axum::http::header::CONTENT_TYPE], "text/plain; charset=utf-8");
		let bytes = axum::body::to_bytes(answered.into_body(), usize::MAX).await.unwrap();
		assert_eq!(&bytes[..], chapters.as_bytes());
		let status = |found| super::described(found).map_or_else(|err| err.into_response().status(), |answer| answer.status());
		assert_eq!(status(Ok(super::Description::Absent)), StatusCode::NOT_FOUND);
		assert_eq!(status(Ok(super::Description::OverCeiling)), StatusCode::INTERNAL_SERVER_ERROR);
		assert_eq!(status(Ok(super::Description::Text(vec![0xff, 0xfe]))), StatusCode::INTERNAL_SERVER_ERROR, "not UTF-8");
	}

	#[tokio::test]
	async fn only_a_paired_phone_reaches_a_feeds_videos_and_an_unknown_feed_is_not_found() {
		let state = state().await;
		let (phone, browser) = (session(&state, Carrier::Bearer).await, session(&state, Carrier::Cookie).await);
		let app = module().into_table_router().with_state(state);
		assert_eq!(module().descriptors().count(), 8);

		let list = "/feeds/playoff-delta/videos";
		assert_eq!(send(&app, Method::GET, list, None, None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(send(&app, Method::GET, list, Some(&browser), None).await.0, StatusCode::FORBIDDEN);
		let (status, listed) = send(&app, Method::GET, list, Some(&phone), None).await;
		assert_eq!(status, StatusCode::OK);
		// The fill held here was never rendered, and nothing renders one now
		// (`videos::list`), so it is not listed.
		assert_eq!(listed, json!({ "episodes": [] }));
		let (status, calls) = send(&app, Method::GET, "/feeds/call/videos", Some(&phone), None).await;
		assert_eq!((status, calls), (StatusCode::OK, json!({ "episodes": [] })));
		assert_eq!(send(&app, Method::GET, "/feeds/drama/videos", Some(&phone), None).await.0, StatusCode::NOT_FOUND);

		// A cards essay is an episode too (EXPLAIN6, #878), with its title,
		// its origin and its one landscape cut (#1343), and is linked as every
		// feed's (paulgsc/some-ui#2999); it is never let go, link or not, so
		// the DELETE routes don't know it.
		let (status, cards) = send(&app, Method::GET, "/feeds/cards-essay/videos", Some(&phone), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(
			cards,
			json!({ "episodes": [{ "key": "zfs-2026-11-02", "week": "zfs-2026-11-02", "part": 1, "of": 1, "videoBytes": null, "restBytes": null, "link": null, "receipts": [], "title": "Snapshots, not backups", "date": "2026-11-02", "durationMs": null, "weekDurationMs": null, "origin": "cut-list", "cuts": [{ "cut": "landscape", "videoBytes": null, "durationMs": null }], "assets": { "video": { "asset": "video", "state": "waiting" }, "thumbnail": { "asset": "thumbnail", "state": "blocked", "reason": "no-video" }, "description": { "asset": "description", "state": "waiting" } } }] })
		);
		let essay = "/feeds/cards-essay/videos/zfs-2026-11-02";
		let pasted = Some(json!({ "link": "https://youtu.be/dQw4w9WgXcQ" }));
		let (status, kept) = send(&app, Method::PUT, &(String::from(essay) + "/link"), Some(&phone), pasted).await;
		assert_eq!((status, kept), (StatusCode::OK, json!({ "url": "https://youtu.be/dQw4w9WgXcQ" })));
		let link = &send(&app, Method::GET, "/feeds/cards-essay/videos", Some(&phone), None).await.1["episodes"][0]["link"];
		assert_eq!(link["url"], "https://youtu.be/dQw4w9WgXcQ", "GET carries it as every feed's link");
		assert!(link["recordedAt"].is_string());
		let unheld = Some(json!({ "link": "https://youtu.be/dQw4w9WgXcQ" }));
		assert_eq!(
			send(&app, Method::PUT, "/feeds/cards-essay/videos/ext4-2026-11-03/link", Some(&phone), unheld).await.0,
			StatusCode::NOT_FOUND,
			"an essay home doesn't hold takes no link"
		);
		// Let go is a later story: refused even with a link recorded.
		for step in ["/video", "/rest"] {
			assert_eq!(send(&app, Method::DELETE, &(String::from(essay) + step), Some(&phone), None).await.0, StatusCode::NOT_FOUND);
		}
		assert_eq!(
			send(&app, Method::GET, &(String::from(essay) + "/video"), Some(&phone), None).await.0,
			StatusCode::NOT_FOUND,
			"not made yet"
		);

		let link = "/feeds/playoff-delta/videos/2026-SF-09/link";
		let (status, refused) = send(&app, Method::PUT, link, Some(&phone), Some(json!({ "link": "https://www.youtube.com/@me" }))).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert!(!refused.to_string().contains("@me"), "a pasted link is never echoed");
		let video = "/feeds/playoff-delta/videos/2026-SF-09/video";
		let rest = "/feeds/playoff-delta/videos/2026-SF-09/rest";
		let refused = |answer: (StatusCode, Value), words: &str| answer.0 == StatusCode::CONFLICT && answer.1.to_string().contains(words);
		assert!(
			refused(send(&app, Method::DELETE, video, Some(&phone), None).await, super::NO_LINK),
			"no link, nothing goes"
		);
		assert!(
			refused(send(&app, Method::DELETE, rest, Some(&phone), None).await, super::NO_LINK),
			"no link, not the rest either"
		);
		let (status, kept) = send(&app, Method::PUT, link, Some(&phone), Some(json!({ "link": "https://youtu.be/dQw4w9WgXcQ" }))).await;
		assert_eq!((status, kept), (StatusCode::OK, json!({ "url": "https://youtu.be/dQw4w9WgXcQ" })));
		// Kept (the video's step below is now refused for the video, not the
		// link), though the episode stays unlisted with no video.
		assert_eq!(send(&app, Method::GET, list, Some(&phone), None).await.1, json!({ "episodes": [] }));
		assert_eq!(send(&app, Method::GET, video, Some(&phone), None).await.0, StatusCode::NOT_FOUND, "not rendered here");
		assert!(
			refused(send(&app, Method::DELETE, video, Some(&phone), None).await, super::NOT_RENDERED),
			"no video, nothing goes"
		);
		let unheld_video = "/feeds/playoff-delta/videos/2026-SF-10/video";
		assert_eq!(send(&app, Method::DELETE, unheld_video, Some(&phone), None).await.0, StatusCode::NOT_FOUND);
		let description = "/feeds/playoff-delta/videos/2026-SF-09/description";
		assert_eq!(send(&app, Method::GET, description, None, None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(send(&app, Method::GET, description, Some(&browser), None).await.0, StatusCode::FORBIDDEN);
		assert_eq!(
			send(&app, Method::GET, description, Some(&phone), None).await.0,
			StatusCode::NOT_FOUND,
			"none rendered here"
		);
		assert_eq!(
			send(&app, Method::GET, "/feeds/drama/videos/2026-SF-09/description", Some(&phone), None).await.0,
			StatusCode::NOT_FOUND
		);
		assert_eq!(send(&app, Method::DELETE, video, Some(&browser), None).await.0, StatusCode::FORBIDDEN);
		let unheld = send(
			&app,
			Method::PUT,
			"/feeds/playoff-delta/videos/2026-SF-10/link",
			Some(&phone),
			Some(json!({ "link": "https://youtu.be/dQw4w9WgXcQ" })),
		);
		assert_eq!(unheld.await.0, StatusCode::NOT_FOUND);
	}

	/// Make part of an episode again through the router: a paired phone's
	/// only; each answer a Step with its status (`renders_again`'s tests hold
	/// every branch); the thumbnail served whole as `image/png`.
	#[tokio::test]
	async fn only_a_paired_phone_asks_home_to_produce_an_asset() {
		let state = state().await;
		let (phone, browser) = (session(&state, Carrier::Bearer).await, session(&state, Carrier::Cookie).await);
		let key = cards_essay_repo::held(&mut state.pool.acquire().await.unwrap(), cards_essay_repo::Reader::Home)
			.await
			.unwrap()[0]
			.key
			.clone();
		let dir = state.dir.path().to_path_buf();
		let app = module().into_table_router().with_state(state);
		let produce = |key: &str| ["/feeds/cards-essay/videos/", key, "/produce"].concat();
		let thumbnail = ["/feeds/cards-essay/videos/", &key, "/thumbnail"].concat();
		let video = Some(json!({ "asset": "video" }));
		let thumb = Some(json!({ "asset": "thumbnail" }));

		assert_eq!(send(&app, Method::POST, &produce(&key), None, video.clone()).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(send(&app, Method::POST, &produce(&key), Some(&browser), video.clone()).await.0, StatusCode::FORBIDDEN);
		assert_eq!(
			send(&app, Method::POST, "/feeds/nope/videos/x/produce", Some(&phone), video.clone()).await.0,
			StatusCode::NOT_FOUND
		);
		assert_eq!(
			send(&app, Method::POST, &produce(&key), Some(&phone), Some(json!({ "asset": "chapters" }))).await.0,
			StatusCode::NOT_FOUND
		);
		assert_eq!(
			send(&app, Method::POST, &produce("never-2026-11-01"), Some(&phone), video.clone()).await.0,
			StatusCode::NOT_FOUND
		);
		// In line, never rendered: already asked of home.
		assert_eq!(
			send(&app, Method::POST, &produce(&key), Some(&phone), video.clone()).await,
			(StatusCode::ACCEPTED, json!({ "asset": "video", "state": "waiting" }))
		);
		assert_eq!(
			send(&app, Method::POST, &produce(&key), Some(&phone), thumb.clone()).await,
			(StatusCode::CONFLICT, json!({ "asset": "thumbnail", "state": "blocked", "reason": "no-video" }))
		);
		let episode = dir.join("renders").join(&key);
		std::fs::create_dir_all(&episode).unwrap();
		std::fs::write(episode.join("cards.mp4"), "mp4").unwrap();
		assert_eq!(
			send(&app, Method::POST, &produce(&key), Some(&phone), Some(json!({ "asset": "description" }))).await,
			(
				StatusCode::UNPROCESSABLE_ENTITY,
				json!({ "asset": "description", "state": "blocked", "reason": "made-with-video" })
			)
		);
		let (status, step) = send(&app, Method::POST, &produce(&key), Some(&phone), thumb.clone()).await;
		assert_eq!((status, step["state"].clone()), (StatusCode::ACCEPTED, json!("asked")));
		let (_, listed) = send(&app, Method::GET, "/feeds/cards-essay/videos", Some(&phone), None).await;
		assert_eq!(listed["episodes"][0]["assets"]["thumbnail"]["state"], json!("asked"));
		assert_eq!(listed["episodes"][0]["assets"]["video"]["state"], json!("done"));

		let request = |auth: Option<&(HeaderName, String)>| {
			let mut request = Request::builder().uri(&thumbnail);
			if let Some((name, value)) = auth {
				request = request.header(name, value);
			}
			request.body(Body::empty()).unwrap()
		};
		assert_eq!(app.clone().oneshot(request(Some(&browser))).await.unwrap().status(), StatusCode::FORBIDDEN);
		assert_eq!(app.clone().oneshot(request(Some(&phone))).await.unwrap().status(), StatusCode::NOT_FOUND);
		std::fs::write(episode.join("thumbnail.png"), b"\x89PNG").unwrap();
		let response = app.clone().oneshot(request(Some(&phone))).await.unwrap();
		assert_eq!((response.status(), response.headers()[CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "image/png"));
		assert_eq!(axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap().as_ref(), b"\x89PNG");
		assert_eq!(send(&app, Method::POST, &produce(&key), Some(&phone), thumb).await.0, StatusCode::OK);
	}
}
