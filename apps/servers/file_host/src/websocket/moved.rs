//! `GET /ws/moved`: what one of the owner's phones wrote, told to the others.
//!
//! paulgsc/some-ui#4277 (HS8): an open screen follows what the owner does on
//! another phone. After a paired phone's write is answered 2xx, home sends
//! the account's other phones that have this socket open the route it was:
//!
//! ```text
//! phone → home  ping   {}                every 15 s
//! home → phone  moved  { routes }        ["PUT /clock/records/:id"]
//!               pong   {}
//! ```
//!
//! Each frame is a JSON object with a `type` and a `v`. `routes` are spelled
//! as the route snapshot spells them (`docs/route-inventory.md`), never with
//! an id, a query or contents, so a screen knows what to read again and home
//! has said nothing of what is in it. A write here is any `POST`, `PUT`,
//! `PATCH` or `DELETE` whose handler takes its caller as `SubjectId`, whether
//! or not home keeps anything of it (a phrase looked up is one). [`examples`] is the contract, and
//! paulgsc/some-ui keeps a copy (`dump-moved-messages`).
//!
//! **One hook.** [`tell`] is a layer over the whole router ([`served`]). No handler knows
//! of it, so a new route that takes its caller as `SubjectId` (or `Paired`,
//! which does) is told of from the day it is served. A phone passes over a
//! route it has nothing to read again for. The one exception is `POST /sync/:collection/batch`, which stands for its items'
//! own routes and names those ([`Wrote`]).
//!
//! **A burst is one message.** What is written is gathered for [`GATHER`]
//! and each route said once, so a phone that sends home a day's record costs
//! the others one read. A socket holds no more than the routes home serves.
//!
//! **What it costs:** per write, a look at the account's open sockets, at most
//! twice [`MOST`]; per socket, one session lookup a [`RECHECK`]. No query, no
//! table, no task of its own.
//!
//! **What it does not promise.** Nothing is kept for a socket that is not
//! open: a phone that opens one, or opens it again, reads everything again.
//! Only a paired phone's writes are told, not a browser's, nor what home
//! makes by itself. A phone whose write is answered to no one (it went away
//! meanwhile) sends it again, and that is told.
//!
//! **Who may open it, and what ends it:** as the game day socket
//! ([`super::game_live`]): a paired phone, its token offered as a
//! subprotocol, looked up again every [`RECHECK`]; the same admission, quiet
//! window and closes. A phone has one: the first ping home hears on one it
//! opened later closes it ([`Close::Replaced`]), so a phone that lost its
//! network and came back leaves nothing behind. An opening it gave up on
//! never pings, and goes with its connection or after the quiet window. An
//! account may have [`MOST`] phones listening at once, under
//! what [`super::admit`] allows all of one address's sockets, and
//! one more is `503`, counted as
//! `refusals_total{stage="ws",reason="account_full"}`.
//!
//! **What it holds of the person** (docs/identity.md): the account's subject
//! id and the phone's token while its socket is open, in memory alone. Its
//! log lines say a socket opened and why it closed, never which routes.

use super::game_live::{open_session, wire::Close, Session, QUIET, RECHECK};
use crate::{
	auth::{
		cookie::{Carrier, SessionToken},
		AuthContext,
	},
	net::{AdmissionKey, Peer},
	subject::Asked,
	AppState, FileHostError, API_V1_BASE_PATH,
};
use axum::{
	extract::{
		ws::{CloseFrame, Message, WebSocketUpgrade},
		FromRef, FromRequestParts, MatchedPath, Request, State,
	},
	http::{request::Parts, Method, StatusCode},
	middleware::{from_fn_with_state, Next},
	response::{IntoResponse, Response},
	Router,
};
use futures::{Sink, SinkExt, Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
	collections::{BTreeSet, HashMap},
	mem,
	sync::{Arc, Mutex, MutexGuard},
};
use tokio::{
	sync::Notify,
	time::{timeout, Duration},
};
use tokio_util::sync::CancellationToken;
use tracing::{error, info};
use ws_conn_manager::ConnectionGuard;

/// The subprotocol home answers: version 1 of these messages.
pub const PROTOCOL: &str = "moved.v1";

/// The one version this build speaks.
const VERSION: u32 = 1;

/// How long what was written is gathered before it is told.
pub const GATHER: Duration = Duration::from_millis(750);

/// The most phones of one account that may listen at once: more than anyone
/// carries.
pub const MOST: usize = 8;

/// How long a phone may take to read what it is sent.
const SEND: Duration = Duration::from_secs(10);

/// The largest frame the phone may send: a ping is under 30 bytes.
const MAX_MESSAGE: usize = 1024;

/// The digest of a phone's token, which tells the phone that wrote from the
/// others. A phone is one session for as long as it is paired.
type Phone = [u8; 32];

/// What a handler wrote through other routes than its own, for [`tell`]:
/// each as the snapshot spells it. Put among the response's extensions.
#[derive(Debug, Clone, Default)]
pub(crate) struct Wrote(pub(crate) BTreeSet<&'static str>);

/// Every open socket, by account. Cheap to clone.
#[derive(Clone)]
pub struct Moved {
	inner: Arc<Inner>,
}

struct Inner {
	open: Mutex<HashMap<String, Vec<Arc<Ear>>>>,
	guard: ConnectionGuard,
	cancel: CancellationToken,
}

/// One open socket: whose phone it is, and what it is still to be told.
struct Ear {
	phone: Phone,
	untold: Mutex<BTreeSet<String>>,
	news: Notify,
	/// The same phone opened another.
	replaced: Notify,
}

impl Ear {
	fn take(&self) -> BTreeSet<String> {
		mem::take(&mut *held(&self.untold))
	}
}

/// A lock whose holder panicked is still good: every change under these is
/// one insert or removal.
fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
	match lock.lock() {
		Ok(held) => held,
		Err(poisoned) => poisoned.into_inner(),
	}
}

/// A socket's place among its account's, given up when it is dropped.
struct Seat {
	moved: Moved,
	account: String,
	ear: Arc<Ear>,
}

impl Seat {
	/// Home heard from this socket: the ones the phone opened before it are
	/// closed. Not as it opens: an opening the phone gave up on can be answered
	/// after the one it made next, and would close the only one it has. And
	/// only those before it, by one that is not closed itself: an old socket's
	/// ping can come late.
	fn heard(&self) {
		let mut open = held(&self.moved.inner.open);
		let Some(ears) = open.get_mut(&self.account) else { return };
		let Some(own) = ears.iter().position(|ear| Arc::ptr_eq(ear, &self.ear)) else { return };
		let mut at = 0;
		ears.retain(|ear| {
			let before = at < own && ear.phone == self.ear.phone;
			at += 1;
			if before {
				ear.replaced.notify_one();
			}
			!before
		});
		drop(open);
	}
}

impl Drop for Seat {
	fn drop(&mut self) {
		let mut open = held(&self.moved.inner.open);
		if let Some(ears) = open.get_mut(&self.account) {
			ears.retain(|ear| !Arc::ptr_eq(ear, &self.ear));
			if ears.is_empty() {
				open.remove(&self.account);
			}
		}
	}
}

impl Moved {
	#[must_use]
	pub fn new(guard: ConnectionGuard, cancel: CancellationToken) -> Self {
		Self {
			inner: Arc::new(Inner {
				open: Mutex::default(),
				guard,
				cancel,
			}),
		}
	}

	/// A seat for `phone`, or `None` with [`MOST`] others of `account`'s
	/// listening, or with twice that many sockets of the account open, dead
	/// ones included. What is written from here on is told to it.
	fn seat(&self, account: String, phone: Phone) -> Option<Seat> {
		let ear = Arc::new(Ear {
			phone,
			untold: Mutex::default(),
			news: Notify::new(),
			replaced: Notify::new(),
		});
		let mut open = held(&self.inner.open);
		let ears = open.entry(account.clone()).or_default();
		let others: BTreeSet<&Phone> = ears.iter().map(|ear| &ear.phone).filter(|other| **other != phone).collect();
		if others.len() >= MOST || ears.len() >= 2 * MOST {
			return None;
		}
		ears.push(Arc::clone(&ear));
		drop(open);
		Some(Seat {
			moved: self.clone(),
			account,
			ear,
		})
	}

	/// `by` wrote through `routes`: every other phone of `account`'s with a
	/// socket open is to be told.
	fn wrote(&self, account: &str, by: &Phone, routes: &BTreeSet<String>) {
		for ear in held(&self.inner.open).get(account).into_iter().flatten().filter(|ear| ear.phone != *by) {
			held(&ear.untold).extend(routes.iter().cloned());
			ear.news.notify_one();
		}
	}
}

/// What home answers, on its `state`, with [`tell`] over all of it.
///
/// `main` puts its routes together here and nowhere else
/// (`main_puts_its_routes_together_here`), and this module's tests write
/// through the same function, so they fail without the layer.
pub fn served<S>(versioned: Router<S>, unversioned: Router<S>, state: S) -> Router
where
	S: Clone + Send + Sync + 'static,
	Moved: FromRef<S>,
{
	let telling = from_fn_with_state(Moved::from_ref(&state), tell);
	Router::new().nest(API_V1_BASE_PATH, versioned).merge(unversioned).with_state(state).layer(telling)
}

/// The layer over the whole router: a paired phone's write, once it has been
/// answered 2xx, is told to the account's other phones.
async fn tell(State(moved): State<Moved>, mut request: Request, next: Next) -> Response {
	let method = request.method().clone();
	let written = matches!(method, Method::POST | Method::PUT | Method::PATCH | Method::DELETE);
	let (true, Some((token, Carrier::Bearer))) = (written, SessionToken::from_headers(request.headers())) else {
		return next.run(request).await;
	};
	let route = request
		.extensions()
		.get::<MatchedPath>()
		.map(|path| [method.as_str(), " ", path.as_str().strip_prefix(API_V1_BASE_PATH).unwrap_or(path.as_str())].concat());
	let asked = Asked::default();
	request.extensions_mut().insert(asked.clone());
	let response = next.run(request).await;
	if response.status().is_success() {
		if let Some(account) = asked.subject() {
			let routes = response.extensions().get::<Wrote>().map_or_else(
				|| route.into_iter().collect(),
				|Wrote(routes)| routes.iter().map(|&route| route.to_owned()).collect::<BTreeSet<_>>(),
			);
			if !routes.is_empty() {
				moved.wrote(account, &token.hash(Carrier::Bearer), &routes);
			}
		}
	}
	response
}

/// A paired phone opening the socket: its account by name alone (a
/// `SubjectId` would hold off account deletion while the socket is open), its
/// token's digest, and how to ask whether it is still paired.
pub struct Listener {
	account: String,
	phone: Phone,
	session: Session,
}

#[axum::async_trait]
impl<S> FromRequestParts<S> for Listener
where
	AuthContext: FromRef<S>,
	S: Send + Sync,
{
	type Rejection = FileHostError;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let (subject, session) = open_session(parts, state).await?;
		let (token, _) = SessionToken::from_headers(&session.headers).ok_or(FileHostError::Unauthorized)?;
		Ok(Self {
			account: subject.release(),
			phone: token.hash(Carrier::Bearer),
			session,
		})
	}
}

/// The route's handler. The phone is checked first, so a request with no
/// session is `401` whether or not it asks to upgrade.
pub async fn upgrade(phone: Listener, Peer { admission, .. }: Peer, State(app): State<AppState>, ws: WebSocketUpgrade) -> Response {
	connect(ws, Moved::from_ref(&app), phone, admission).await
}

/// Seat the socket and admit it under the shared guard, then serve it.
async fn connect(ws: WebSocketUpgrade, moved: Moved, phone: Listener, admission: AdmissionKey) -> Response {
	let Listener { account, phone, session } = phone;
	let Some(seat) = moved.seat(account, phone) else {
		error!("refusing a moved socket: its account has as many as it may");
		crate::metrics::refusals::record_ws("account_full");
		return (StatusCode::SERVICE_UNAVAILABLE, "Too many open sockets for this account").into_response();
	};
	let permit = match super::admit(&moved.inner.guard, admission).await {
		Ok(permit) => permit,
		Err(refusal) => {
			error!("refusing a moved socket: {}", refusal.reason);
			return refusal.into_response();
		}
	};
	ws.protocols([PROTOCOL])
		.max_message_size(MAX_MESSAGE)
		.max_frame_size(MAX_MESSAGE)
		.on_upgrade(move |socket| async move {
			info!("moved socket opened");
			let (outgoing, incoming) = socket.split();
			let ended = serve(incoming, outgoing, &seat, &moved.inner.cancel, session).await;
			info!(reason = ended, "moved socket closed");
			drop(seat);
			permit.release();
		})
}

/// One socket, from its first frame to its close. Returns why it ended, in a
/// word for the log.
async fn serve<I, O>(mut incoming: I, mut outgoing: O, seat: &Seat, cancel: &CancellationToken, session: Session) -> &'static str
where
	I: Stream<Item = Result<Message, axum::Error>> + Unpin,
	O: Sink<Message> + Unpin,
{
	let mut recheck = tokio::time::interval_at(tokio::time::Instant::now() + RECHECK, RECHECK);
	let quiet = tokio::time::sleep(QUIET);
	let gathered = tokio::time::sleep(GATHER);
	tokio::pin!(quiet, gathered);
	let mut gathering = false;
	let ear = &seat.ear;
	let mut heard = false;

	let close = loop {
		let say = tokio::select! {
			frame = incoming.next() => {
				quiet.as_mut().reset(tokio::time::Instant::now() + QUIET);
				match frame {
					None | Some(Err(_) | Ok(Message::Close(_))) => return "the phone left",
					Some(Ok(Message::Text(text))) => match read_ping(&text) {
						Ok(()) => {
							if !mem::replace(&mut heard, true) {
								seat.heard();
							}
							pong()
						}
						Err(close) => break close,
					},
					Some(Ok(Message::Binary(_))) => break Close::Unreadable,
					Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
				}
			}
			() = ear.news.notified(), if !gathering => {
				gathering = true;
				gathered.as_mut().reset(tokio::time::Instant::now() + GATHER);
				continue;
			}
			() = &mut gathered, if gathering => {
				gathering = false;
				let routes = ear.take();
				if routes.is_empty() {
					continue;
				}
				said(&routes)
			}
			_ = recheck.tick() => {
				if session.ended().await {
					break Close::Unpaired;
				}
				continue;
			}
			() = &mut quiet => break Close::Quiet,
			() = ear.replaced.notified() => break Close::Replaced,
			() = cancel.cancelled() => break Close::GoingAway,
		};
		if !send(&mut outgoing, Message::Text(say.to_string())).await {
			return "the phone left";
		}
	};
	let frame = CloseFrame {
		code: close.code(),
		reason: close.reason().into(),
	};
	if !send(&mut outgoing, Message::Close(Some(frame))).await {
		return "the phone left";
	}
	close.reason()
}

/// Whether the phone took `message`. One that reads nothing for [`SEND`] has
/// left: waiting on it, home would look at neither its pairing nor the clock.
async fn send<O: Sink<Message> + Unpin>(outgoing: &mut O, message: Message) -> bool {
	matches!(timeout(SEND, outgoing.send(message)).await, Ok(Ok(())))
}

#[derive(Deserialize)]
struct Envelope {
	#[serde(rename = "type")]
	kind: String,
	v: u32,
}

/// The one message a phone sends, read strictly; fields it does not know are
/// ignored, so a later phone may add one without a new version.
fn read_ping(text: &str) -> Result<(), Close> {
	match serde_json::from_str::<Envelope>(text) {
		Ok(Envelope { v, .. }) if v != VERSION => Err(Close::Version),
		Ok(Envelope { kind, .. }) if kind == "ping" => Ok(()),
		_ => Err(Close::Unreadable),
	}
}

fn pong() -> Value {
	json!({ "type": "pong", "v": VERSION })
}

fn said(routes: &BTreeSet<String>) -> Value {
	json!({ "type": "moved", "v": VERSION, "routes": routes })
}

/// One of every message, and every close: the contract paulgsc/some-ui keeps
/// a copy of (`dump-moved-messages`).
#[must_use]
pub fn examples() -> Value {
	let one = BTreeSet::from(["PUT /clock/records/:id".to_owned()]);
	let burst = BTreeSet::from([
		"PUT /jobs/events/:id".to_owned(),
		"PUT /korean/:kind/:key".to_owned(),
		"DELETE /korean/:kind/:key".to_owned(),
	]);
	let closes = [Close::Unreadable, Close::Version, Close::Unpaired, Close::Quiet, Close::Replaced, Close::GoingAway]
		.map(|close| json!({ "code": close.code(), "reason": close.reason() }));
	json!({
		"v": VERSION,
		"protocol": PROTOCOL,
		"path": "/ws/moved",
		"phone": [{ "type": "ping", "v": VERSION }],
		"home": [said(&one), said(&burst), pong()],
		"closes": closes,
	})
}

#[cfg(test)]
mod tests;
