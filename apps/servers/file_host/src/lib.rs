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
pub mod backup_watch;
pub(crate) mod cache;
pub mod call_weeks;
pub mod cards_essays;
pub(crate) mod clips;
pub(crate) mod config;
pub(crate) mod contention;
pub mod contract;
pub mod conversation_renders;
pub(crate) mod conversations;
pub mod crash_note;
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
pub(crate) mod mail_watch;
pub mod mailbox;
pub mod meaning;
pub mod metrics;
pub mod migrate;
pub mod net;
pub mod nudge;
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
pub(crate) mod routine_ring;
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
pub(crate) mod unanswered;
pub mod utils;
pub mod websocket;
pub(crate) mod write_order;

/// Base path all versioned HTTP routers are nested under in `main.rs`.
///
/// `/health` is the deliberate exception: it stays unversioned so load
/// balancers and orchestrators don't need to track API version bumps.
pub const API_V1_BASE_PATH: &str = "/api/v1";

pub use crate::websocket::WebSocketFsm;
pub use config::*;
pub use handlers::phone::names as phone_names;
pub use handlers::utterance::UtteranceMetadata;
pub use health::perform_health_check;
pub use metrics::{ObservabilityError, OtelGuard};
pub use reconcile::prune::{plan_at as prune_plan, GameLine, Plan as PrunePlan, Weight};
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
	/// What the owner's phones wrote, told to their other phones
	/// (`/ws/moved`).
	pub moved: websocket::moved::Moved,
}

/// Everything the study nudge needs, or `None` when the deployment has not
/// configured it.
///
/// An `Option` rather than a set of `Option` fields inside `CoreContext`,
/// because "push is configured" is a single fact: without a VAPID keypair
/// there is no identity to sign with, and every part of the feature is
/// downstream of that. Callers check once.
#[derive(Clone)]
pub struct NudgeContext {
	pub clock: nudge::clock::NudgeClock,
	pub vapid: push_kit::VapidIdentity,
	pub sender: Arc<push_kit::Sender<push_kit::ReqwestTransport>>,
	pub enabled: bool,
	pub quiet_hours_start: u32,
	pub quiet_hours_end: u32,
	pub presence_lease_ttl: std::time::Duration,
	pub base_url: String,
	/// #264 (SLI3): the bound on one `Sender::deliver` — see
	/// `Config::push_delivery_timeout_ms`.
	pub delivery_timeout: std::time::Duration,
	/// #264 (SLI3): the bound on one waker pass — see
	/// `Config::waker_pass_deadline_ms`.
	pub pass_deadline: std::time::Duration,
	/// #289 (TEL4): whether provisioning ranks with this subject's outcome
	/// history — see `Config::recommender_uses_outcomes`.
	pub recommender_uses_outcomes: bool,
	/// Account deletion's lock, shared with `AppState::auth`, which the waker
	/// holds around its writes (`docs/identity.md` invariant 9).
	pub deletion: auth::DeletionLock,
}

#[derive(Clone)]
pub struct AppState {
	pub core: CoreContext,
	pub realtime: RealtimeContext,
	/// `None` when `VAPID_*` is unset. The `/push` routes answer `503` in that
	/// case and the tick never starts, which is deliberately different from
	/// failing: a deployment that does not want notifications should not have
	/// to configure them to boot.
	pub nudge: Option<NudgeContext>,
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

		let moved = websocket::moved::Moved::new(core.connection_guard.clone(), cancel_token.clone());

		let realtime = RealtimeContext {
			ws,
			dedup_cache,
			transport,
			pipeline_publisher,
			game_live,
			moved,
		};

		let nudge = Self::build_nudge(&config, auth.deletion_lock())?;
		let mailbox = mailbox::MailboxContext::from_config(&config, auth.deletion_lock())?;
		let meaning = meaning::MeaningContext::from_config(&config)?;
		let transcribe = transcribe::TranscribeContext::from_config(&config, auth.deletion_lock(), meaning.as_ref())?;
		let rust_rounds = rust_rounds::RustRoundsContext::new();
		let cards_essays = cards_essays::CardsEssaysContext::new(mailbox.as_ref(), auth.deletion_lock())?;

		Ok(Self {
			core,
			realtime,
			nudge,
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

	/// Validate the nudge's configuration once, at startup.
	///
	/// Two rules, and both are about failing at a moment someone is watching:
	///
	/// - Keys absent and `NUDGE_ENABLED` off — fine, the feature is simply not
	///   deployed here. Logged so nobody wonders why nothing arrives.
	/// - Keys absent and `NUDGE_ENABLED` on — a hard error. Discovering a
	///   missing `VAPID_PRIVATE_KEY` at the first send is discovering it hours
	///   later, in a log nobody is reading, from a feature whose only symptom
	///   is silence.
	///
	/// A mismatched keypair fails here too. It is the failure with the longest
	/// fuse: every subscription is made with one public key, and signing with
	/// the other returns `403` on all of them, forever, until every browser
	/// re-subscribes.
	fn build_nudge(config: &Config, deletion: auth::DeletionLock) -> anyhow::Result<Option<NudgeContext>> {
		use push_kit::VapidIdentity;

		let identity = VapidIdentity::from_config(config.vapid_private_key.as_deref(), config.vapid_public_key.as_deref(), nudge::VAPID_SUBJECT);

		let identity = match identity {
			Ok(identity) => identity,
			Err(err) if config.nudge_enabled => {
				anyhow::bail!("NUDGE_ENABLED is set but the VAPID identity is unusable: {err}");
			}
			Err(err) => {
				tracing::warn!(reason = %err, "study nudge is not configured; /api/v1/push will answer 503 and no tick will run");
				return Ok(None);
			}
		};

		let (clock, zone_source) = nudge::clock::NudgeClock::resolve(config.nudge_timezone.as_deref());
		match &zone_source {
			nudge::clock::ZoneSource::Configured(name) => {
				tracing::info!(zone = %name, "study nudge is using the configured timezone");
			}
			nudge::clock::ZoneSource::Unset => {
				// Not an error, but never silent: a container is UTC by default,
				// and a UTC day boundary is how an evening reminder arrives at 3am.
				tracing::warn!("NUDGE_TIMEZONE is unset; the day boundary and quiet hours will be evaluated in UTC");
			}
			// `Config` refuses such a name before anything starts (#407); this
			// is that rule again, for a clock resolved some other way.
			nudge::clock::ZoneSource::Unparseable(name) => {
				anyhow::bail!("NUDGE_TIMEZONE is not an IANA zone name: {name}");
			}
		}

		Ok(Some(NudgeContext {
			clock,
			sender: Arc::new(push_kit::Sender::new(
				identity.clone(),
				push_kit::ReqwestTransport::new(outbound::client(outbound::Caller::Nudge).build()?),
			)),
			vapid: identity,
			enabled: config.nudge_enabled,
			quiet_hours_start: config.nudge_quiet_hours_start,
			quiet_hours_end: config.nudge_quiet_hours_end,
			presence_lease_ttl: nudge::PRESENCE_LEASE_TTL,
			base_url: config.app_base_url.clone(),
			delivery_timeout: nudge::DELIVERY_TIMEOUT,
			pass_deadline: nudge::PASS_DEADLINE,
			recommender_uses_outcomes: config.recommender_uses_outcomes,
			deletion,
		}))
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
/// - the conversation essays (`conversation_renders`), each minute from
///   home's own records: each version's podcast, then the green-lit one's
///   video, given to the render worker, and the podcast's length written
///   back as the record's `heard`; always on;
/// - each ended week's engagement report (`report_weeks`), read hourly from
///   home's own records and given to the render worker; always on;
/// - Run again's folders (`renders_again`): made, nothing polled;
/// - the ring marker (`routine_ring::ring`, paulgsc/server#1584): written
///   once, awaited, so a write a disk error lost after an ask's commit is
///   made good by the next start; nothing polled.
///
/// Not here: the jobs that run alone ([`job::Job`], S15 #1280), each its own
/// compose service on this image. The renders intake (the call's weeks,
/// Playoff Delta's fills and the clips' frames, read hourly from
/// `paulgsc/testing`) is the first.
pub async fn start_polls(state: &AppState) {
	mailbox::start(state);
	transcribe::start(state);
	rust_rounds::start(state);
	game_feed::start(state);
	reconcile::start(state);
	call_weeks::lane::spawn(state);
	previews::start(state);
	rust_essays::start(state);
	cards_essays::start(state);
	conversation_renders::start(state);
	report_weeks::start(state);
	renders_again::start();
	routine_ring::ring(&state.core.shared_db).await;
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

impl FromRef<AppState> for websocket::moved::Moved {
	fn from_ref(state: &AppState) -> Self {
		state.realtime.moved.clone()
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
