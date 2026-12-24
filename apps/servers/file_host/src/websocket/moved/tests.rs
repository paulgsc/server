//! Through the real routes, put together as `main` does ([`served`]), with
//! real phone sessions.

use super::*;
use crate::{
	auth::now,
	routes::{inventory, table::RouteTable},
};
use axum::{
	body::Body,
	http::{
		header::{AUTHORIZATION, COOKIE, SEC_WEBSOCKET_PROTOCOL},
		HeaderName,
	},
};
use futures::channel::mpsc;
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
	connect_async,
	tungstenite::{client::IntoClientRequest, handshake::client::Response as WireResponse, Error as WireError, Message as WireMessage},
	MaybeTlsStream, WebSocketStream,
};
use tower::ServiceExt;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
const A: &str = "subject-a";
const B: &str = "subject-b";

#[derive(Clone)]
struct TestState {
	pool: SqlitePool,
	auth: AuthContext,
	moved: Moved,
}

impl FromRef<TestState> for Moved {
	fn from_ref(state: &TestState) -> Self {
		state.moved.clone()
	}
}

impl FromRef<TestState> for SqlitePool {
	fn from_ref(state: &TestState) -> Self {
		state.pool.clone()
	}
}

impl FromRef<TestState> for crate::mailbox::Outbox {
	fn from_ref(_: &TestState) -> Self {
		Self::default()
	}
}

impl FromRef<TestState> for AuthContext {
	fn from_ref(state: &TestState) -> Self {
		state.auth.clone()
	}
}

struct Home {
	state: TestState,
	app: Router,
}

/// One signed-in client: the header it sends, and its token.
struct Client {
	header: (HeaderName, String),
	token: SessionToken,
}

impl Home {
	async fn new() -> Self {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		let state = TestState {
			auth: AuthContext::for_tests(pool.clone(), 100),
			moved: Moved::new(ConnectionGuard::new(), CancellationToken::new()),
			pool,
		};
		let written = crate::routes::sync::sync()
			.into_table_router()
			.merge(crate::routes::clock::clock().into_table_router())
			.merge(crate::routes::jobs::jobs().into_table_router());
		let app = served(written, Router::new(), state.clone());
		Self { state, app }
	}

	async fn client(&self, account: &str, carrier: Carrier) -> Client {
		sqlx::query("INSERT OR IGNORE INTO account (subject_id, user_handle) VALUES (?1, ?2)")
			.bind(account)
			.bind(account.as_bytes())
			.execute(&self.state.pool)
			.await
			.unwrap();
		let token = SessionToken::mint();
		let at = now();
		assert!(self.state.auth.repository().create_session(&token.hash(carrier), account, at + 3_600, at).await.unwrap());
		let header = match carrier {
			Carrier::Bearer => (AUTHORIZATION, String::from("Bearer ") + &token.encoded()),
			Carrier::Cookie => (COOKIE, token.set_cookie(3_600).to_str().unwrap().split(';').next().unwrap().to_owned()),
		};
		Client { header, token }
	}

	fn listen(&self, account: &str, phone: &Client) -> Seat {
		self.state.moved.seat(account.to_owned(), phone.token.hash(Carrier::Bearer)).unwrap()
	}

	async fn send(&self, client: &Client, method: Method, path: &str, body: &Value) -> StatusCode {
		let request = Request::builder()
			.method(method)
			.uri(String::from(API_V1_BASE_PATH) + path)
			.header(&client.header.0, &client.header.1)
			.body(Body::from(body.to_string()))
			.unwrap();
		self.app.clone().oneshot(request).await.unwrap().status()
	}

	/// The route on a real listener, but for the `AppState` `upgrade` reads.
	async fn serve(&self) -> At {
		let moved = self.state.moved.clone();
		let open = move |phone: Listener, Peer { admission, .. }: Peer, ws: WebSocketUpgrade| connect(ws, moved.clone(), phone, admission);
		let app = crate::routes::table::Module::unversioned("moved", RouteTable::new().get("/ws/moved", open))
			.into_table_router()
			.with_state(self.state.clone());
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let at = At(listener.local_addr().unwrap());
		tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await });
		at
	}

	/// A socket open on `seat`, as `connect` serves it.
	fn open(&self, seat: Seat, phone: &Client) -> Socket {
		let (to_home, incoming) = mpsc::unbounded();
		let (outgoing, from_home) = mpsc::unbounded();
		let session = self.session(phone);
		let cancel = self.state.moved.inner.cancel.clone();
		let served = tokio::spawn(async move { serve(incoming, outgoing, &seat, &cancel, session).await });
		Socket { to_home, from_home, served }
	}

	fn session(&self, phone: &Client) -> Session {
		let mut headers = axum::http::HeaderMap::new();
		headers.insert(phone.header.0.clone(), phone.header.1.parse().unwrap());
		Session::for_tests(self.state.auth.clone(), headers)
	}
}

/// Where a home listens, and how a phone opens the socket there.
struct At(std::net::SocketAddr);

impl At {
	async fn open(&self, phone: &Client) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, WireResponse), WireError> {
		let mut request = (String::from("ws://") + &self.0.to_string() + "/ws/moved").into_client_request().unwrap();
		let offered = String::from(PROTOCOL) + ", bearer." + &phone.token.encoded();
		request.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, offered.parse().unwrap());
		timeout(Duration::from_secs(10), connect_async(request)).await.unwrap()
	}
}

struct Socket {
	to_home: mpsc::UnboundedSender<Result<Message, axum::Error>>,
	from_home: mpsc::UnboundedReceiver<Message>,
	served: tokio::task::JoinHandle<&'static str>,
}

impl Socket {
	fn say(&self, text: &str) {
		self.to_home.unbounded_send(Ok(Message::Text(text.to_owned()))).unwrap();
	}

	async fn hear(&mut self) -> Message {
		timeout(GATHER * 4, self.from_home.next()).await.unwrap().unwrap()
	}

	async fn hear_json(&mut self) -> Value {
		match self.hear().await {
			Message::Text(text) => serde_json::from_str(&text).unwrap(),
			other => panic!("{other:?}"),
		}
	}

	async fn closed(mut self) -> (u16, String) {
		let Message::Close(Some(frame)) = self.hear().await else { panic!("not closed") };
		assert_eq!(self.served.await.unwrap(), frame.reason.as_ref());
		(frame.code, frame.reason.into_owned())
	}
}

fn skip(id: &str) -> Value {
	json!({ "id": id, "kind": "skip", "day": 3, "recordedAt": "2026-12-07T09:00:00.000Z", "body": { "hour": 1140, "practice": "topik", "why": "tired" } })
}

fn taken(id: &str) -> Value {
	json!({
		"id": id, "at": "2026-10-19T08:00:00.000Z", "type": "taken",
		"day": "2026-10-19", "pickId": "blu-7f2a", "fingerprint": "bluesight|data analyst|remote"
	})
}

fn told(seat: &Seat) -> Vec<String> {
	seat.ear.take().into_iter().collect()
}

/// The other phone of the account is told the route, without its id; the
/// phone that wrote is not, nor another account's.
#[tokio::test]
async fn a_write_is_told_to_the_accounts_other_phones_alone() {
	let home = Home::new().await;
	let (one, two, other) = (
		home.client(A, Carrier::Bearer).await,
		home.client(A, Carrier::Bearer).await,
		home.client(B, Carrier::Bearer).await,
	);
	let seats = [home.listen(A, &one), home.listen(A, &two), home.listen(B, &other)];

	assert_eq!(home.send(&one, Method::PUT, "/clock/records/s1", &skip("s1")).await, StatusCode::OK);
	assert_eq!(seats.each_ref().map(told), [vec![], vec!["PUT /clock/records/:id".to_owned()], vec![]]);
}

/// A read, a write home refused, one it does not know who made, and a
/// browser's are told to no one.
#[tokio::test]
async fn only_a_phones_write_that_home_kept_is_told() {
	let home = Home::new().await;
	let (one, two, browser) = (
		home.client(A, Carrier::Bearer).await,
		home.client(A, Carrier::Bearer).await,
		home.client(A, Carrier::Cookie).await,
	);
	let seat = home.listen(A, &two);

	assert_eq!(home.send(&one, Method::GET, "/clock/records?from=3&until=4", &Value::Null).await, StatusCode::OK);
	assert_eq!(home.send(&one, Method::PUT, "/clock/records/other", &skip("s1")).await, StatusCode::UNPROCESSABLE_ENTITY);
	let stranger = Client {
		token: SessionToken::mint(),
		header: (AUTHORIZATION, String::from("Bearer ") + &SessionToken::mint().encoded()),
	};
	assert_eq!(home.send(&stranger, Method::PUT, "/clock/records/s1", &skip("s1")).await, StatusCode::UNAUTHORIZED);
	assert_eq!(home.send(&browser, Method::PUT, "/jobs/events/e1", &taken("e1")).await, StatusCode::OK);
	assert_eq!(told(&seat), Vec::<String>::new());
	assert_eq!(home.send(&one, Method::PUT, "/jobs/events/e2", &taken("e2")).await, StatusCode::OK);
	assert_eq!(told(&seat), ["PUT /jobs/events/:id"]);
}

/// A batch is told as the routes its items stand for, and only for the items
/// home kept. Each is a route home serves.
#[tokio::test]
async fn a_batch_is_told_as_its_items_own_routes() {
	let home = Home::new().await;
	let (one, two) = (home.client(A, Carrier::Bearer).await, home.client(A, Carrier::Bearer).await);
	let seat = home.listen(A, &two);
	let batch = |items: Value| json!({ "items": items });

	let mut wrong = taken("e1");
	wrong["day"] = json!("tomorrow");
	assert_eq!(
		home.send(&one, Method::POST, "/sync/jobs/batch", &batch(json!([{ "id": "e1", "body": wrong }]))).await,
		StatusCode::OK
	);
	assert_eq!(told(&seat), Vec::<String>::new(), "it kept none of them");
	let mut all = BTreeSet::new();
	for (collection, items) in [
		("jobs", json!([{ "id": "e1", "body": taken("e1") }, { "id": "e2", "body": taken("e2") }])),
		("korean", json!([{ "id": "lens/a", "body": null }])),
	] {
		let path = String::from("/sync/") + collection + "/batch";
		assert_eq!(home.send(&one, Method::POST, &path, &batch(items)).await, StatusCode::OK);
		all.extend(told(&seat));
	}
	assert_eq!(all, BTreeSet::from(["DELETE /korean/:kind/:key".to_owned(), "PUT /jobs/events/:id".to_owned()]));
	let served: BTreeSet<String> = inventory::routes().iter().map(|route| [route.method, " ", route.path].concat()).collect();
	for route in ["PUT /jobs/events/:id", "PUT /aph/entries/:id", "PUT /korean/:kind/:key", "DELETE /korean/:kind/:key"] {
		assert!(served.contains(route), "{route}");
	}
}

/// A burst is one message with each route once; what comes after it is the
/// next one; and each ping is answered meanwhile.
#[tokio::test]
async fn a_burst_is_one_message() {
	let home = Home::new().await;
	let (one, two) = (home.client(A, Carrier::Bearer).await, home.client(A, Carrier::Bearer).await);
	let mut socket = home.open(home.listen(A, &two), &two);
	for id in ["s1", "s2", "s3"] {
		assert_eq!(home.send(&one, Method::PUT, &(String::from("/clock/records/") + id), &skip(id)).await, StatusCode::OK);
	}
	assert_eq!(home.send(&one, Method::PUT, "/jobs/events/e1", &taken("e1")).await, StatusCode::OK);
	socket.say(r#"{"type":"ping","v":1,"later":true}"#);
	assert_eq!(socket.hear_json().await, json!({ "type": "pong", "v": 1 }));
	assert_eq!(
		socket.hear_json().await,
		json!({ "type": "moved", "v": 1, "routes": ["PUT /clock/records/:id", "PUT /jobs/events/:id"] })
	);
	assert!(timeout(GATHER * 2, socket.from_home.next()).await.is_err(), "nothing more was written");
	assert_eq!(home.send(&one, Method::PUT, "/jobs/events/e2", &taken("e2")).await, StatusCode::OK);
	assert_eq!(socket.hear_json().await, json!({ "type": "moved", "v": 1, "routes": ["PUT /jobs/events/:id"] }));
}

/// So many phones of an account may listen, another account's are its own,
/// and one that closes gives its place up and leaves nothing behind.
#[tokio::test]
async fn an_account_has_so_many_phones_listening_and_no_more() {
	let home = Home::new().await;
	let seat = |account: &str, phone: usize| home.state.moved.seat(account.to_owned(), [u8::try_from(phone).unwrap(); 32]);
	let mut seats: Vec<Seat> = (0..MOST).map(|phone| seat(A, phone).unwrap()).collect();
	assert!(seat(A, MOST).is_none());
	assert!(seat(B, MOST).is_some());
	seats.pop();
	assert!(seat(A, MOST).is_some());
	drop(seats);
	let same: Vec<Seat> = (0..2 * MOST).map(|_| seat(A, 0).unwrap()).collect();
	assert!(seat(A, 0).is_none(), "dead sockets of one phone are bounded too");
	drop(same);
	assert!(held(&home.state.moved.inner.open).is_empty());
}

/// Which of a phone's sockets closes which: a later one the earlier, once
/// heard from; never an earlier one the later, however late its ping comes,
/// and never one that is closed itself. Another phone's are its own.
#[tokio::test]
async fn a_socket_closes_only_those_its_phone_opened_before_it() {
	let home = Home::new().await;
	let seat = |phone: u8| home.state.moved.seat(A.to_owned(), [phone; 32]).unwrap();
	let still = |seats: &[&Seat]| -> Vec<bool> {
		let open = held(&home.state.moved.inner.open);
		seats.iter().map(|seat| open[A].iter().any(|ear| Arc::ptr_eq(ear, &seat.ear))).collect()
	};
	let (other, first, second, third) = (seat(2), seat(1), seat(1), seat(1));
	let all = [&other, &first, &second, &third];
	first.heard();
	assert_eq!(still(&all), [true; 4], "an old one's ping came late");
	second.heard();
	assert_eq!(still(&all), [true, false, true, true]);
	first.heard();
	assert_eq!(still(&all), [true, false, true, true], "it is closed itself");
	third.heard();
	assert_eq!(still(&all), [true, false, false, true]);
	timeout(GATHER, first.ear.replaced.notified()).await.unwrap();
	timeout(GATHER, second.ear.replaced.notified()).await.unwrap();
	assert!(timeout(GATHER / 10, third.ear.replaced.notified()).await.is_err(), "the live one is not told to close");
}

/// Through a real socket, as `upgrade` opens one: it answers its protocol and
/// tells; the same phone's next, once heard from, closes those before it,
/// which give their places back; and past the most phones it is refused.
#[tokio::test]
async fn a_phone_has_one_socket_and_its_second_closes_the_first() {
	let home = Home::new().await;
	let (one, two) = (home.client(A, Carrier::Bearer).await, home.client(A, Carrier::Bearer).await);
	let at = home.serve().await;
	let (mut first, answer) = at.open(&two).await.unwrap();
	assert_eq!(answer.headers()[SEC_WEBSOCKET_PROTOCOL], PROTOCOL);
	assert_eq!(home.send(&one, Method::PUT, "/clock/records/s1", &skip("s1")).await, StatusCode::OK);
	let told = first.next().await.unwrap().unwrap().into_text().unwrap();
	assert_eq!(
		serde_json::from_str::<Value>(&told).unwrap(),
		json!({ "type": "moved", "v": 1, "routes": ["PUT /clock/records/:id"] })
	);

	// One that is opened and never heard from, as one the phone gave up on.
	let (_given_up, _) = at.open(&two).await.unwrap();
	assert_eq!(home.send(&one, Method::PUT, "/clock/records/s2", &skip("s2")).await, StatusCode::OK);
	assert!(first.next().await.unwrap().unwrap().is_text(), "the live one is still told");

	let (mut second, _) = at.open(&two).await.unwrap();
	second.send(WireMessage::text(r#"{"type":"ping","v":1}"#)).await.unwrap();
	assert!(second.next().await.unwrap().unwrap().into_text().unwrap().contains("pong"));
	let Some(Ok(WireMessage::Close(Some(frame)))) = first.next().await else {
		panic!("the first was not closed")
	};
	assert_eq!((u16::from(frame.code), frame.reason.as_ref()), (4409, "replaced"));
	timeout(Duration::from_secs(5), async {
		while home.state.moved.inner.guard.active_global() != 1 {
			tokio::task::yield_now().await;
		}
	})
	.await
	.unwrap();
	assert_eq!(home.send(&one, Method::PUT, "/jobs/events/e1", &taken("e1")).await, StatusCode::OK);
	assert!(second.next().await.unwrap().unwrap().into_text().unwrap().contains("PUT /jobs/events/:id"));

	let others: Vec<Seat> = (1..MOST)
		.map(|phone| home.state.moved.seat(A.to_owned(), [u8::try_from(phone).unwrap(); 32]).unwrap())
		.collect();
	let WireError::Http(refused) = at.open(&one).await.unwrap_err() else {
		panic!("not refused")
	};
	assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
	drop(others);
	at.open(&one).await.unwrap();
}

/// A phone that reads nothing is not waited for.
#[tokio::test(start_paused = true)]
async fn a_phone_that_reads_nothing_has_left() {
	let (mut full, _never_read) = mpsc::channel::<Message>(1);
	assert!(send(&mut full, Message::Text("a".to_owned())).await);
	assert!(!send(&mut full, Message::Text("b".to_owned())).await);
}

#[tokio::test]
async fn it_closes_saying_why() {
	let home = Home::new().await;
	let phone = home.client(A, Carrier::Bearer).await;
	for (said, close) in [
		(r#"{"type":"ping","v":2}"#, (4426, "version")),
		(r#"{"type":"moved","v":1}"#, (4400, "unreadable")),
		("not json", (4400, "unreadable")),
	] {
		let socket = home.open(home.listen(A, &phone), &phone);
		socket.say(said);
		assert_eq!(socket.closed().await, (close.0, close.1.to_owned()), "{said}");
	}
	let socket = home.open(home.listen(A, &phone), &phone);
	home.state.moved.inner.cancel.cancel();
	assert_eq!(socket.closed().await, (1001, "going away".to_owned()));
}

/// A phone that says nothing for [`QUIET`], and one unpaired meanwhile, are
/// closed. The clock is tokio's own, moved by hand once the database is made.
#[tokio::test]
async fn a_quiet_phone_and_an_unpaired_one_are_closed() {
	let home = Home::new().await;
	let phone = home.client(A, Carrier::Bearer).await;
	let quiet = home.open(home.listen(A, &phone), &phone);
	tokio::task::yield_now().await;
	tokio::time::pause();
	tokio::time::advance(QUIET).await;
	tokio::time::resume();
	assert_eq!(quiet.closed().await, (4408, "quiet".to_owned()));

	let unpaired = home.open(home.listen(A, &phone), &phone);
	tokio::task::yield_now().await;
	sqlx::query("DELETE FROM auth_session").execute(&home.state.pool).await.unwrap();
	tokio::time::pause();
	tokio::time::advance(RECHECK).await;
	tokio::time::resume();
	assert_eq!(unpaired.closed().await, (4401, "unpaired".to_owned()));
}

/// Only a paired phone may open it: no session is `401`, a browser's `403`.
/// It holds the account by name, so an account deletion does not wait for it.
#[tokio::test]
async fn only_a_paired_phone_may_open_it() {
	let home = Home::new().await;
	let (phone, browser) = (home.client(A, Carrier::Bearer).await, home.client(A, Carrier::Cookie).await);
	let status = |header: Option<(HeaderName, String)>| {
		let app = Module::router(home.state.clone());
		async move {
			let mut request = Request::builder().uri("/ws/moved");
			if let Some((name, value)) = header {
				request = request.header(name, value);
			}
			app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap().status()
		}
	};
	assert_eq!(status(None).await, StatusCode::UNAUTHORIZED);
	assert_eq!(status(Some(browser.header)).await, StatusCode::FORBIDDEN);
	assert_eq!(status(Some(phone.header)).await, StatusCode::OK);
	let offered = String::from("moved.v1, bearer.") + &phone.token.encoded();
	assert_eq!(status(Some((SEC_WEBSOCKET_PROTOCOL, offered.clone()))).await, StatusCode::OK);

	let mut parts = Request::builder().header(SEC_WEBSOCKET_PROTOCOL, offered).body(Body::empty()).unwrap().into_parts().0;
	let listener = Listener::from_request_parts(&mut parts, &home.state).await.unwrap();
	assert_eq!((listener.account.as_str(), listener.phone), (A, phone.token.hash(Carrier::Bearer)));
	timeout(Duration::from_secs(1), home.state.auth.exclude_requests()).await.unwrap();
}

/// The route's extractor alone, on a throwaway router: the whole route needs
/// an `AppState`.
struct Module;

impl Module {
	fn router(state: TestState) -> Router {
		async fn open(_phone: Listener) -> &'static str {
			"paired"
		}
		crate::routes::table::Module::unversioned("moved", RouteTable::new().get("/ws/moved", open))
			.into_table_router()
			.with_state(state)
	}
}

/// The other tests write through [`served`]. Routes that `main` nested itself
/// would be served all the same, and no phone told of them.
#[test]
fn main_puts_its_routes_together_here() {
	let main = include_str!("../../main.rs");
	assert!(main.contains("moved::served(versioned_routes, "));
	assert!(!main.contains(".nest("), "main nests routes past `moved::served`");
}

/// What some-ui reads is what home sends, on routes home serves.
#[test]
fn the_examples_are_of_routes_home_serves() {
	let examples = examples();
	let served: BTreeSet<String> = inventory::routes().iter().map(|route| [route.method, " ", route.path].concat()).collect();
	assert!(served.contains("GET /ws/moved"));
	for route in examples["home"].as_array().unwrap().iter().filter_map(|message| message["routes"].as_array()).flatten() {
		assert!(served.contains(route.as_str().unwrap()), "{route}");
	}
	assert_eq!(read_ping(&examples["phone"][0].to_string()), Ok(()));
}
