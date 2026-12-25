use crate::{
	auth::AuthContext,
	net::{Peer, PeerKey},
	routes::table::{Module, RouteTable},
	AppState,
};
use axum::{
	extract::{
		ws::{WebSocket, WebSocketUpgrade},
		FromRef, State,
	},
	http::{HeaderMap, StatusCode},
	response::IntoResponse,
};
use futures::stream::StreamExt;
use std::sync::Arc;
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration, Instant};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use ws_conn_manager::{AcquireErrorKind, ConnectionPermit};
use ws_connection::ConnectionStore;
use ws_events::events::EventType;

pub mod broadcast;
pub mod connection;
pub mod game_live;
pub mod heartbeat;
pub mod message;
pub mod moved;
pub mod shutdown;

use broadcast::spawn_event_forwarder;
use connection::{clear_connection, client_type_label, establish_connection, instrument, send_initial_handshake};
use message::spawn_process_incoming_messages;

/// How long a connection's message-processing loop will let it sit without
/// inbound activity before treating it as stale — see
/// `message::handlers::process_incoming_messages`. Also the "freshness"
/// window `connection_gauges` uses for `live`, read by the periodic gauge
/// sweep for the CLIENTS dashboard row (#214/#227). `nudge::presence` no
/// longer shares this window: presence moved to a client-written lease with
/// its own TTL (`NUDGE_PRESENCE_LEASE_TTL_SECONDS`), because a WebSocket
/// connection's staleness was never actually the same question as "does this
/// subject have a fresh presence lease" — the old code sharing one constant
/// for both was a coincidence of implementation, not a real invariant.
pub const STALE_TIMEOUT: Duration = Duration::from_secs(120);

/// `GET /ws`, the upgrade, `GET /ws/game-week`, the phone's game day, and
/// `GET /ws/moved`, what the owner's other phones wrote.
///
/// The last two are [`game_live`] and [`moved`]. Unversioned: clients hold the
/// socket across API versions, and their messages carry their own version.
///
/// A free function rather than a method on [`WebSocketFsm`]: the
/// handler reaches the FSM through `State<AppState>`, so building the route
/// needs no instance, and `dump-routes` has none to give it.
pub fn routes<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	AppState: FromRef<S>,
	AuthContext: FromRef<S>,
{
	let table = RouteTable::new()
		.get("/ws", websocket_handler)
		.get("/ws/game-week", game_live::upgrade)
		.get("/ws/moved", moved::upgrade);
	Module::unversioned("websocket", table)
}

// Enhanced WebSocket FSM with comprehensive observability
#[derive(Clone)]
pub struct WebSocketFsm {
	/// Domain layer: Connection actor handles
	store: Arc<ConnectionStore<EventType>>,
}

impl WebSocketFsm {
	/// Creates a new WebSocketFsm instance - only responsible for initialization
	pub fn new() -> Self {
		let store = Arc::new(ConnectionStore::<EventType>::new());
		Self { store }
	}

	/// `connected` / `live` / `subscribed` — see #227. Awaits every
	/// connection actor, so this belongs on a periodic background sweep
	/// (`metrics::periodic`), never on the request or scrape path; `connected`
	/// alone is cheap and is also refreshed synchronously from
	/// `add_connection`/`remove_connection`.
	pub async fn connection_gauges(&self, freshness: Duration) -> ConnectionGaugeSnapshot {
		let keys = self.store.keys();
		let connected = keys.len();
		let mut live = 0;
		let mut subscribed = 0;

		for key in keys {
			let Some(handle) = self.store.get(&key) else { continue };

			// An actor that cannot answer is not evidence of anyone being
			// present, so a failed query counts as absence rather than
			// propagating — presence must never be able to fail *closed*.
			if let Ok(state) = handle.get_state().await {
				if state.is_active && !state.is_stale && state.last_activity.elapsed() <= freshness {
					live += 1;
				}
			}

			if let Ok(subs) = handle.get_subscriptions().await {
				if !subs.is_empty() {
					subscribed += 1;
				}
			}
		}

		ConnectionGaugeSnapshot { connected, live, subscribed }
	}
}

/// See [`WebSocketFsm::connection_gauges`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ConnectionGaugeSnapshot {
	pub connected: usize,
	pub live: usize,
	pub subscribed: usize,
}

struct ConnectionCleanup {
	forward_task: Option<JoinHandle<()>>,
	message_task: Option<JoinHandle<(u64, &'static str)>>,

	forward_cancel: CancellationToken,
	process_cancel: CancellationToken,

	permit: Option<ConnectionPermit>,

	/// This socket's `ConnectionStore` entry, removed on drop if it is still
	/// there. A close frame, the stale reaper and the forwarder ending each
	/// remove it themselves, but a peer that drops TCP without a close frame,
	/// a stream error, or an actor that stops answering all end the message
	/// loop without doing so — and before this, nothing else ever did: the
	/// entry and its actor outlived the socket until process exit, counted in
	/// `ws_connections{state="connected"}` (and `subscribed`) the whole time
	/// while `ws_client_connections` had already been decremented.
	store_entry: Option<(WebSocketFsm, String)>,

	/// The single choke point every socket's teardown passes through exactly
	/// once — see #226/#227 and this module's `instrument` doc comment.
	/// `client_type`/`started_at` are fixed at construction; `end_reason` is
	/// set by `handle_socket` right before this drops, from whichever
	/// `tokio::select!` branch actually explains the teardown.
	client_type: &'static str,
	started_at: Instant,
	end_reason: &'static str,
}

impl Drop for ConnectionCleanup {
	fn drop(&mut self) {
		self.forward_cancel.cancel();
		self.process_cancel.cancel();

		if let Some(task) = self.forward_task.take() {
			task.abort();
		}

		if let Some(task) = self.message_task.take() {
			task.abort();
		}

		if let Some(permit) = self.permit.take() {
			permit.release();
		}

		// `remove_connection` is async (it awaits the actor's shutdown), so it
		// is handed to the runtime rather than awaited here. Checked first so
		// the common case — some exit path above already removed it — neither
		// spawns nor logs `remove_connection`'s "not found" warning.
		if let Some((ws, key)) = self.store_entry.take() {
			if ws.store.get(&key).is_some() {
				if let Ok(runtime) = tokio::runtime::Handle::try_current() {
					let reason = String::from("socket ended: ") + self.end_reason;
					runtime.spawn(async move {
						ws.remove_connection(&key, reason).await;
					});
				}
			}
		}

		instrument::record_removed(self.client_type, self.end_reason, self.started_at.elapsed().as_secs_f64());
	}
}

async fn websocket_handler(ws: WebSocketUpgrade, State(state): State<AppState>, Peer { key: peer, admission }: Peer, headers: HeaderMap) -> impl IntoResponse {
	// Never the raw address (#372). Admission is counted under the
	// process-stable `AdmissionKey`, so a connection held across midnight
	// still counts against the same client's allowance; the daily `PeerKey`
	// is what these log lines name. `ConnectionGuard` logs no client key.
	let client_id = peer.to_string();
	let cancel_token = state.core.cancel_token.clone();
	info!("Incoming WS request from {client_id}");

	match admit(&state.core.connection_guard, admission).await {
		Ok(permit) => ws.on_upgrade(move |socket| handle_socket(socket, state, headers, peer, permit, cancel_token)),
		Err(refusal) => {
			error!("Rejecting WS for {client_id}: {}", refusal.reason);
			refusal.into_response()
		}
	}
}

/// Why a socket was not admitted: the status it is answered, and the words.
pub(crate) struct Refused {
	status: StatusCode,
	pub(crate) reason: &'static str,
}

impl IntoResponse for Refused {
	fn into_response(self) -> axum::response::Response {
		(self.status, self.reason).into_response()
	}
}

/// Admit one socket under the process-wide [`ws_conn_manager::ConnectionGuard`]:
/// every socket home serves (`/ws`, `/ws/game-week` and `/ws/moved`) counts against the
/// same global and per-client limits, and each refusal is counted under
/// `refusals_total{stage="ws"}` by why.
pub(crate) async fn admit(guard: &ws_conn_manager::ConnectionGuard, admission: crate::net::AdmissionKey) -> Result<ConnectionPermit, Refused> {
	if !guard.try_acquire_permit_hint() {
		warn!("Global limit exceeded — rejecting early");
		crate::metrics::refusals::record_ws("global_capacity");
		return Err(Refused {
			status: StatusCode::SERVICE_UNAVAILABLE,
			reason: "Too many connections",
		});
	}

	// Wrap acquire in a timeout (e.g., 5 seconds)
	match timeout(Duration::from_secs(5), guard.acquire(admission.into_string())).await {
		Ok(Ok(permit)) => Ok(permit),
		Ok(Err(err)) => {
			let (reason, metric_reason) = match err.kind {
				AcquireErrorKind::QueueFull => ("Too many pending connections for this client", "queue_full"),
				// A second, near-unreachable path to the same fast-path
				// hint's conclusion — it only fires if the global semaphore
				// is closed, which nothing in this codebase does today —
				// so it shares that reason rather than inventing a fourth.
				AcquireErrorKind::GlobalLimit => ("Server is at capacity", "global_capacity"),
			};
			crate::metrics::refusals::record_ws(metric_reason);
			Err(Refused {
				status: StatusCode::SERVICE_UNAVAILABLE,
				reason,
			})
		}
		Err(_timeout_elapsed) => {
			crate::metrics::refusals::record_ws("permit_timeout");
			Err(Refused {
				status: StatusCode::REQUEST_TIMEOUT,
				reason: "Connection acquisition timed out",
			})
		}
	}
}

/// Orchestrates the WebSocket connection lifecycle
async fn handle_socket(socket: WebSocket, state: AppState, headers: HeaderMap, peer: PeerKey, permit: ConnectionPermit, cancel_token: CancellationToken) {
	let (mut sender, receiver) = socket.split();

	// Direct WS client channel (mpsc)
	let (ws_tx, ws_rx) = tokio::sync::mpsc::unbounded_channel();

	let transport = state.realtime.transport;
	let ws_fsm = state.realtime.ws;

	// Establish connection through FSM
	let Ok(conn_key) = establish_connection(&ws_fsm, &headers, &peer, &cancel_token).await else {
		return;
	};

	let client_type = client_type_label(&ws_fsm.client_id_from_request(&headers, &peer));

	if send_initial_handshake(&mut sender).await.is_err() {
		clear_connection(&ws_fsm, &conn_key, client_type).await;
		return;
	}

	// Pass cancel token to both tasks
	let forward_cancel = cancel_token.child_token().clone();
	let process_cancel = cancel_token.child_token().clone();

	let forward_task = spawn_event_forwarder(sender, ws_rx, ws_fsm.clone(), transport.clone(), conn_key.clone(), forward_cancel.clone());

	let message_task = spawn_process_incoming_messages(receiver, ws_fsm.clone(), transport.clone(), ws_tx.clone(), conn_key.clone(), process_cancel.clone());

	let mut cleanup = ConnectionCleanup {
		permit: Some(permit),
		forward_task: Some(forward_task),
		message_task: Some(message_task),
		forward_cancel,
		process_cancel,
		store_entry: Some((ws_fsm.clone(), conn_key.clone())),
		client_type,
		started_at: Instant::now(),
		end_reason: "cleanup",
	};

	// Which branch resolves first is *how* the connection ended; the actual
	// `end_reason` label comes from there, except cancellation always wins —
	// see below. `message_task`'s own reason (set by
	// `process_incoming_messages`) is the informative case; `forward_task`
	// ending on its own means the outbound side hit a send failure (the peer
	// is gone) or ran out of channels, both of which read as the client
	// having left.
	let resolved_reason: &'static str = tokio::select! {
		_ = cleanup.forward_task.as_mut().unwrap() => "client_disconnect",
		result = cleanup.message_task.as_mut().unwrap() => match result {
			Ok((_, reason)) => reason,
			Err(_) => "error", // task panicked or was aborted
		},
		_ = cancel_token.cancelled() => "cleanup",
	};

	// A server-shutdown cancellation racing one of the other two branches can
	// make either of them resolve "first" even though shutdown is why the
	// connection is really ending — `is_cancelled()` overrides whatever the
	// select above picked so that race can't mislabel a shutdown as a client
	// disconnect or an error.
	cleanup.end_reason = if cancel_token.is_cancelled() { "cleanup" } else { resolved_reason };
}

// Re-export for compatibility
pub use WebSocketFsm as WebSocketState;

#[cfg(test)]
mod tests {
	use super::*;
	use metrics_util::debugging::{DebugValue, DebuggingRecorder};
	use metrics_util::CompositeKey;

	type Snapshot = Vec<(CompositeKey, Option<metrics::Unit>, Option<metrics::SharedString>, DebugValue)>;

	fn find<'a>(snapshot: &'a Snapshot, name: &str, labels: &[(&str, &str)]) -> Option<&'a DebugValue> {
		snapshot.iter().find_map(|(key, _, _, value)| {
			let k = key.key();
			if k.name() != name {
				return None;
			}
			let matches = labels.iter().all(|(want_k, want_v)| k.labels().any(|l| l.key() == *want_k && l.value() == *want_v));
			matches.then_some(value)
		})
	}

	fn counter(snapshot: &Snapshot, name: &str, labels: &[(&str, &str)]) -> Option<u64> {
		match find(snapshot, name, labels) {
			Some(DebugValue::Counter(n)) => Some(*n),
			_ => None,
		}
	}

	fn gauge(snapshot: &Snapshot, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
		match find(snapshot, name, labels) {
			Some(DebugValue::Gauge(n)) => Some(n.into_inner()),
			_ => None,
		}
	}

	/// #226 (C1)'s acceptance criterion: "opening a WebSocket and closing it
	/// moves `ws_connection_lifecycle_total{event="created"}` and
	/// `{event="removed"}`, and records a duration under a real
	/// `end_reason`." Exercised through `WebSocketFsm` and `ConnectionCleanup`
	/// directly rather than a real socket — those are the two seams that
	/// actually record the metrics (`add_connection` for `created`,
	/// `ConnectionCleanup::drop` for `removed`/duration — see this module's
	/// header comment on `instrument` for why they're split), and a live
	/// axum/tokio-tungstenite round trip would exercise a lot of unrelated
	/// machinery to reach the same two call sites.
	#[test]
	fn opening_and_closing_a_connection_moves_the_lifecycle_counters() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();

		metrics::with_local_recorder(&recorder, || {
			let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("build a current-thread runtime");

			rt.block_on(async {
				let fsm = WebSocketFsm::new();
				let headers = HeaderMap::new();
				let peer = crate::net::peer_key("127.0.0.1:9999".parse().unwrap());
				let cancel = CancellationToken::new();

				// "Opening a WebSocket": the store-level half of connection
				// setup — the half that doesn't need a real TCP socket. Not
				// snapshotting here: `Snapshotter::snapshot()` swaps counter
				// and gauge storage back to zero as it reads it, so an
				// intermediate check here would consume the very count the
				// assertions below are looking for.
				let key = fsm.add_connection(&headers, &peer, &cancel).await.unwrap();

				// "Closing it": the store entry goes first, the way every
				// real removal path in `message`/`broadcast` handlers calls
				// it before `ConnectionCleanup` ever drops.
				fsm.remove_connection(&key, "test teardown".to_string()).await;

				// The socket-level half — built directly rather than through
				// `handle_socket`'s full upgrade dance, since `Drop` is the
				// only part of it this test needs.
				let cleanup = ConnectionCleanup {
					forward_task: Some(tokio::spawn(async {})),
					message_task: Some(tokio::spawn(async { (0u64, "client_disconnect") })),
					forward_cancel: CancellationToken::new(),
					process_cancel: CancellationToken::new(),
					permit: None,
					store_entry: Some((fsm.clone(), key.clone())),
					client_type: "direct",
					started_at: Instant::now(),
					end_reason: "client_disconnect",
				};
				drop(cleanup);
			});
		});

		let snapshot = snapshotter.snapshot().into_vec();

		assert_eq!(counter(&snapshot, "ws_connection_lifecycle_total", &[("event", "created")]), Some(1));
		assert_eq!(counter(&snapshot, "ws_connection_lifecycle_total", &[("event", "removed")]), Some(1));
		assert_eq!(gauge(&snapshot, "ws_connections", &[("state", "connected")]), Some(0.0));

		let DebugValue::Histogram(samples) =
			find(&snapshot, "ws_connection_duration_seconds", &[("end_reason", "client_disconnect")]).expect("duration recorded under a real end_reason")
		else {
			panic!("ws_connection_duration_seconds should be a histogram");
		};
		assert_eq!(samples.len(), 1);
	}

	/// The leak this guard's `store_entry` closes: a peer that drops TCP
	/// without a close frame ends `process_incoming_messages` on `None`,
	/// which — unlike a close frame, the stale reaper, or the forwarder
	/// ending — never calls `remove_connection`. Nothing removes the entry
	/// here before `ConnectionCleanup` drops, exactly as on that path, so the
	/// drop alone has to. Before the fix, the entry stayed in the store until
	/// process exit, and `ws_connections{state="connected"}` counted it.
	#[test]
	fn a_socket_that_ends_without_a_close_frame_leaves_no_store_entry() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();

		metrics::with_local_recorder(&recorder, || {
			let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

			rt.block_on(async {
				let fsm = WebSocketFsm::new();
				let peer = crate::net::peer_key("127.0.0.1:9999".parse().unwrap());
				let key = fsm.add_connection(&HeaderMap::new(), &peer, &CancellationToken::new()).await.unwrap();
				assert_eq!(fsm.store.len(), 1);

				drop(ConnectionCleanup {
					forward_task: Some(tokio::spawn(async {})),
					message_task: Some(tokio::spawn(async { (0u64, "client_disconnect") })),
					forward_cancel: CancellationToken::new(),
					process_cancel: CancellationToken::new(),
					permit: None,
					store_entry: Some((fsm.clone(), key)),
					client_type: "direct",
					started_at: Instant::now(),
					end_reason: "client_disconnect",
				});

				// The removal runs on a spawned task; give it the runtime.
				let drained = timeout(Duration::from_secs(1), async {
					while !fsm.store.is_empty() {
						tokio::task::yield_now().await;
					}
				})
				.await;
				assert!(drained.is_ok(), "store entry outlived its socket");
			});
		});

		let snapshot = snapshotter.snapshot().into_vec();
		assert_eq!(gauge(&snapshot, "ws_connections", &[("state", "connected")]), Some(0.0));
		assert_eq!(gauge(&snapshot, "ws_client_connections", &[("client_type", "direct")]), Some(0.0));
	}

	/// #488: a client's OBS command that cannot be broadcast (NATS down) is
	/// counted under `ws_connection_errors_total{error_type="broadcast_failed"}`
	/// and answered to that client with an `Event::Error`. Before, both
	/// `process_message` arms dropped the result, and the client heard nothing.
	#[test]
	fn a_command_that_cannot_be_broadcast_is_counted_and_answered() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();

		let answer = metrics::with_local_recorder(&recorder, || {
			let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

			rt.block_on(async {
				let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel();
				let transport = broadcast::disconnected_transport().await;
				let command = String::from(r#"{"type":"obsCmd","cmd":{"type":"startStream"}}"#);
				WebSocketFsm::new().process_message(transport, ws_tx, "conn", command).await;
				ws_rx.try_recv()
			})
		});

		assert!(matches!(answer, Ok(ws_events::events::Event::Error { .. })), "{answer:?}");
		let snapshot = snapshotter.snapshot().into_vec();
		assert_eq!(
			counter(&snapshot, "ws_connection_errors_total", &[("error_type", "broadcast_failed"), ("phase", "operation")]),
			Some(1)
		);
	}
}
