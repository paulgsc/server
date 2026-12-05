use crate::error::FileHostError;
use axum::extract::FromRef;
use some_transport::{nats::JetStreamPublisher, NatsTransport};
use sqlx::SqlitePool;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use ws_conn_manager::ConnectionGuard;
use ws_events::{tabsched::JobEnvelope, UnifiedEvent};

pub mod admission;
pub(crate) mod auth;
pub(crate) mod cache;
pub mod call_weeks;
pub mod cards_essays;
pub(crate) mod clips;
pub(crate) mod config;
pub(crate) mod contention;
pub mod contract;
pub(crate) mod conversations;
pub mod db;
pub(crate) mod deploy;
pub(crate) mod error;
pub(crate) mod essay_media;
pub mod failure;
pub mod feeds;
pub mod game_feed;
pub(crate) mod handlers;
pub(crate) mod health;
pub mod job;
pub mod jobs_notice;
#[cfg(test)]
mod lifecycle;
pub mod listen;
pub mod mailbox;
pub mod meaning;
pub mod metrics;
pub mod migrate;
pub mod net;
pub mod phrases;
pub(crate) mod previews;
#[cfg(test)]
mod privacy;
pub mod rate_limiter;
pub(crate) mod reconcile;
pub mod redacted;
pub(crate) mod renders_again;
pub(crate) mod report_weeks;
pub mod routes;
pub(crate) mod routine_watch;
pub(crate) mod rust_essays;
pub(crate) mod rust_rounds;
pub mod schema;
pub mod settings;
pub mod snips;
pub mod stage;
pub mod storage;
pub mod strikes;
pub mod subject;
pub(crate) mod take_uses;
pub mod trace;
pub(crate) mod transcribe;
pub mod utils;
pub mod websocket;

/// Base path all versioned HTTP routers are nested under in `main.rs`.
/// `/health` is the deliberate exception: it stays unversioned so load
/// balancers and orchestrators don't need to track API version bumps.
pub const API_V1_BASE_PATH: &str = "/api/v1";

pub use crate::websocket::WebSocketFsm;
pub use config::*;
pub use handlers::utterance::UtteranceMetadata;
pub use health::perform_health_check;
pub use metrics::{ObservabilityError, OtelGuard};
pub use some_cache::{CacheConfig, CacheStore, DedupCache};

/// Core: defines the universe - stable, global, rarely changes
#[derive(Clone)]
pub struct CoreContext {
	pub config: Arc<Config>,
	pub cancel_token: CancellationToken,
	pub shared_db: SqlitePool,
	pub connection_guard: ConnectionGuard,
	// Wrap in Mutex<Option<>> so we can take ownership during shutdown
	pub otel_guard: Arc<Mutex<Option<OtelGuard>>>,
}

/// Realtime: websocket and ephemeral caching subsystem
#[derive(Clone)]
pub struct RealtimeContext {
	pub ws: WebSocketFsm,
	pub dedup_cache: Arc<DedupCache>,
	pub transport: NatsTransport<UnifiedEvent>,
	pub pipeline_publisher: Arc<JetStreamPublisher<JobEnvelope>>,
	/// The paired phone's live game day (`/ws/game-week`): told by the game
	/// feed each time a pass keeps something, and the source of every
	/// offer's `seq`.
	pub game_live: websocket::game_live::GameLive,
}

#[derive(Clone)]
pub struct AppState {
	pub core: CoreContext,
	pub realtime: RealtimeContext,
	/// `None` unless `MAILBOX_ENABLED`: no poller runs, and
	/// `GET /api/v1/jobs/digests` answers from whatever copy home holds.
	pub mailbox: Option<mailbox::MailboxContext>,
	/// `None` unless `TRANSCRIBE_ENABLED`: no voice note is heard, and home
	/// keeps notes as they arrive.
	pub transcribe: Option<transcribe::TranscribeContext>,
	/// `None` unless `MEANING_ENABLED`: the take library is searched by
	/// words, and no take is embedded.
	pub meaning: Option<meaning::MeaningContext>,
	/// Rust Rounds' recorder: always started, paused or on by the operator's
	/// lever (`settings::RustRounds`), each pass.
	pub rust_rounds: rust_rounds::RustRoundsContext,
	/// The game feed: always started, paused or following by the operator's
	/// lever (`settings::GameFeed`), each pass.
	pub game_feed: game_feed::GameFeedContext,
	pub cards_essays: cards_essays::CardsEssaysContext,
	/// Interactive work in progress (a note being heard, a program being
	/// recorded), held by those workers and read by the batch lane, which
	/// pauses a render for it (`call_weeks::lane`, LA1).
	pub interactive: call_weeks::lane::Interactive,
	/// Passkey auth: sessions, ceremonies, and the relying party. Always
	/// present; with `AUTH_ENABLED=false` it refuses every ceremony with `503`,
	/// and with auth on but unconfigured the server does not start (see
	/// `auth::AuthContext::from_config`).
	pub auth: auth::AuthContext,
}

impl AppState {
	/// Build the entire universe in one explicit place
	pub async fn build(config: Arc<Config>, pool: SqlitePool, cancel_token: CancellationToken) -> anyhow::Result<Self> {
		let otel_guard = Arc::new(Mutex::new(Some(OtelGuard::new(&config.otel, &config.log.rust_log)?)));

		// The first thing logged once there is a subscriber: a stale
		// deployment file, which is never silent.
		let retired = crate::config::retired_variables_set();
		if !retired.is_empty() {
			tracing::warn!(
				variables = ?retired,
				"set but read by nothing (#407, #617): remove these from deploy/<role>/file_host.sops.env"
			);
		}
		let core = CoreContext {
			config: config.clone(),
			cancel_token: cancel_token.clone(),
			shared_db: pool,
			connection_guard: ConnectionGuard::new(),
			otel_guard,
		};

		// Before anything touches the network: a configuration that cannot
		// serve anyone (auth on with no relying party) should fail first.
		let auth = auth::AuthContext::from_config(core.shared_db.clone(), &config)?;

		let cache_store = CacheStore::new(config.as_cache_config())?;
		let dedup_cache = Arc::new(DedupCache::new(cache_store.into(), crate::cache::MAX_IN_FLIGHT));

		// Initialize NATS transports
		let nats_url = config.nats.nats_url.as_str();
		let transport = NatsTransport::connect_pooled(nats_url).await?;

		// Reuse the Arc<Client> from the transport for JetStream
		let client = transport.client().clone();
		let pipeline_publisher = Arc::new(JetStreamPublisher::from_client(client));

		let ws = WebSocketFsm::new();
		let game_feed = game_feed::GameFeedContext::new()?;
		let game_live = websocket::game_live::GameLive::new(core.connection_guard.clone(), cancel_token.clone());

		let realtime = RealtimeContext {
			ws,
			dedup_cache,
			transport,
			pipeline_publisher,
			game_live,
		};

		let mailbox = mailbox::MailboxContext::from_config(&config, auth.deletion_lock())?;
		let meaning = meaning::MeaningContext::from_config(&config)?;
		let transcribe = transcribe::TranscribeContext::from_config(&config, auth.deletion_lock(), meaning.as_ref())?;
		let rust_rounds = rust_rounds::RustRoundsContext::new();
		let cards_essays = cards_essays::CardsEssaysContext::new(mailbox.as_ref(), auth.deletion_lock())?;

		Ok(Self {
			core,
			realtime,
			mailbox,
			transcribe,
			meaning,
			rust_rounds,
			game_feed,
			cards_essays,
			interactive: call_weeks::lane::Interactive::default(),
			auth,
		})
	}
}

/// Start the background polls the deployment turned on, each saying on its
/// metrics whether it runs:
///
/// - the Jobs mailbox (`mailbox`): home is LAN-only, so the mailbox cannot
///   tell it a digest arrived;
/// - the voice-note transcriber (`transcribe`), over home's own database;
/// - Rust Rounds' recorder (`rust_rounds`), which asks the rust-runner over
///   its socket to record each stored program; always started, and paused
///   or on by the operator's lever;
/// - the game feed (`game_feed`), of ESPN's public API, at a cadence set by
///   which games are live; always started, and paused or following by the
///   operator's lever;
/// - the bite reconciler (`reconcile`), every ten minutes, matching the
///   game bites of each game gone final to their plays; always started;
/// - the batch lane's decision (`call_weeks::lane`), every five seconds,
///   which reads the interactive work this process holds (LA1);
/// - each week's essays (`rust_essays`), Rust Rounds' and mock interview's, each
///   kind given to the render worker by its own worker from the mailbox once
///   its week is final; on with the mailbox;
/// - the cards essays (`cards_essays`), read hourly from `paulgsc/testing`'s
///   `cards/` index and given to the render worker; always on;
/// - each ended week's engagement report (`report_weeks`), read hourly from
///   home's own records and given to the render worker; always on;
/// - Run again's folders (`renders_again`): made, nothing polled.
///
/// Not here: the jobs that run alone ([`job::Job`], S15 #1280), each its own
/// compose service on this image. The renders intake (the call's weeks,
/// Playoff Delta's fills and the clips' frames, read hourly from
/// `paulgsc/testing`) is the first.
pub fn start_polls(state: &AppState) {
	mailbox::start(state);
	transcribe::start(state);
	rust_rounds::start(state);
	game_feed::start(state);
	reconcile::start(state);
	call_weeks::lane::spawn(state);
	previews::start(state);
	rust_essays::start(state);
	cards_essays::start(state);
	report_weeks::start(state);
	renders_again::start();
}

// TODO: Ask eh eye! do we need this?!
impl FromRef<AppState> for Arc<DedupCache> {
	fn from_ref(state: &AppState) -> Self {
		state.realtime.dedup_cache.clone()
	}
}

impl FromRef<AppState> for auth::AuthContext {
	fn from_ref(state: &AppState) -> Self {
		state.auth.clone()
	}
}

impl FromRef<AppState> for Arc<Config> {
	fn from_ref(state: &AppState) -> Self {
		state.core.config.clone()
	}
}

impl FromRef<AppState> for SqlitePool {
	fn from_ref(state: &AppState) -> Self {
		state.core.shared_db.clone()
	}
}

impl FromRef<AppState> for transcribe::Hears {
	fn from_ref(state: &AppState) -> Self {
		Self(state.transcribe.is_some())
	}
}

impl FromRef<AppState> for Option<meaning::MeaningContext> {
	fn from_ref(state: &AppState) -> Self {
		state.meaning.clone()
	}
}

impl FromRef<AppState> for WebSocketFsm {
	fn from_ref(state: &AppState) -> Self {
		state.realtime.ws.clone()
	}
}

impl FromRef<AppState> for CancellationToken {
	fn from_ref(state: &AppState) -> Self {
		state.core.cancel_token.clone()
	}
}

impl FromRef<AppState> for ConnectionGuard {
	fn from_ref(state: &AppState) -> Self {
		state.core.connection_guard.clone()
	}
}

impl FromRef<AppState> for Arc<Mutex<Option<OtelGuard>>> {
	fn from_ref(state: &AppState) -> Self {
		state.core.otel_guard.clone()
	}
}
