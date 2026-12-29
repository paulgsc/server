//! The order one phone made its writes in, told by the phone and held here.
//!
//! **WO1: home never puts an older write a phone numbered over a newer one it
//! has already taken in** (paulgsc/some-ui#4431). A phone that hears no answer in
//! time sends what its record holds now; without this, the request it gave up
//! on could reach home after that one and stand as the latest, while the phone
//! believes home holds the newer.
//!
//! - _Claim:_ on the numbered modules (`routes::table::Module::numbered`: aph,
//!   ideas, korean, session notes and the shelf), a write that carries
//!   [`HEADER`] from a paired phone runs only if its number is above every one
//!   already taken in from that phone for that module. Otherwise it is
//!   answered `412`, code `late_write`, with the highest beside it, and writes
//!   nothing. Two writes of one phone and module never run at once.
//! - _Family:_ the older arriving after the newer, or still running as the
//!   newer arrives; a number sent twice; a handler that fails or is cut off;
//!   two phones; a request with no number, or a browser's.
//! - _Proof:_ this module's tests, each kind through its own routes.
//! - _Tolerance:_ the numbers are in memory. After a restart, or once
//!   [`MOST_HELD`] others pushed it out, a phone's first write of a module is
//!   taken whatever its number, so a late one that lands before the phone's
//!   next is taken as new. Two phones' writes are not ordered against each
//!   other. A write with no number is taken as before. So is one through
//!   `POST /sync/:collection/batch`, which writes the aph and Korean rows too:
//!   a number on it is not read. A batch holds many writes and one number
//!   would order it as a whole; nothing on paulgsc/some-ui's `main` calls it,
//!   and the phone that numbers its writes sends none (paulgsc/server#1797).
//!
//! **Counts, never clocks.** The phone numbers its writes as it sends them, and
//! no time is compared.
//!
//! **The number moves before the handler runs,** so a write that fails still
//! outranks the ones made before it.
//!
//! **How a cut-off handler can't write late.** Each numbered handler does its
//! writing in one `BEGIN IMMEDIATE` transaction. Dropped before its `COMMIT`
//! is handed to `SQLite`, it rolls back; after, the commit ends before the next
//! write's transaction can begin. A statement of its own, outside a
//! transaction, would still run once the handler is gone, and `SQLite` lets
//! waiting writers in in no order. So a numbered handler has none.
//!
//! **What it says of a person:** roughly how much one phone writes, and how
//! often its app was opened. It is never logged and never stored, and the phone
//! is the session its token opens, never something it says of itself
//! (docs/identity.md, invariant 46).

use crate::{
	auth::cookie::{Carrier, SessionToken},
	FileHostError,
};
use axum::{
	body::{Body, Bytes},
	extract::{FromRequest, Request},
	http::{request::Parts, HeaderMap, HeaderName, Method},
	middleware::Next,
	response::{IntoResponse, Response},
};
use std::{
	collections::HashMap,
	fmt,
	sync::{Arc, Mutex},
};
use tokio::sync::{Mutex as Turn, OwnedMutexGuard};

/// The number a phone gives a write, in the order it sends them.
pub(crate) const HEADER: HeaderName = HeaderName::from_static("x-write-order");

/// The largest number taken: the largest a JavaScript number holds exactly.
const MOST: u64 = (1 << 53) - 1;

/// How many phones and modules are held at once. An account may pair 16
/// phones (`auth_repo::MAX_PHONES_PER_SUBJECT`), so this is a dozen accounts'
/// worth; past it the one unused longest goes. One of a session that ended
/// is matched by no request again, and goes the same way.
const MOST_HELD: usize = 1_024;

/// A phone's highest number, which a refusal tells it and nothing else reads:
/// its `Debug`, which a refusal's log line prints, leaves it out.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Highest(pub(crate) u64);

impl fmt::Debug for Highest {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("Highest(..)")
	}
}

/// A phone's session, by its token's digest, and the module it writes to.
type Who = ([u8; 32], &'static str);

struct Held {
	highest: Arc<Turn<Option<u64>>>,
	/// When it was last asked for, in requests.
	used: u64,
}

#[derive(Default)]
struct Phones {
	held: HashMap<Who, Held>,
	asked: u64,
}

/// Each phone's highest number for each module.
#[derive(Default)]
pub(crate) struct WriteOrder {
	phones: Mutex<Phones>,
}

/// One phone's turn to write to one module, kept until its handler returns.
///
/// A `subject::SubjectId` carries it, so its `Debug` leaves the number out: the
/// guard's own prints what it guards.
pub(crate) struct Its {
	_highest: OwnedMutexGuard<Option<u64>>,
}

impl fmt::Debug for Its {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("Its(..)")
	}
}

impl WriteOrder {
	/// The number `who` is held by. Nobody whose turn it is, or who waits for
	/// one, is let go: each holds the `Arc` beside this map's.
	fn of(&self, who: Who) -> Arc<Turn<Option<u64>>> {
		let mut guard = match self.phones.lock() {
			Ok(guard) => guard,
			// Whole all the same: nothing below panics between two changes to it.
			Err(poisoned) => poisoned.into_inner(),
		};
		let phones = &mut *guard;
		phones.asked += 1;
		if phones.held.len() >= MOST_HELD && !phones.held.contains_key(&who) {
			let idle = phones.held.iter().filter(|(_, held)| Arc::strong_count(&held.highest) == 1);
			if let Some(oldest) = idle.min_by_key(|(_, held)| held.used).map(|(who, _)| *who) {
				phones.held.remove(&oldest);
			}
		}
		let held = phones.held.entry(who).or_insert_with(|| Held { highest: Arc::default(), used: 0 });
		held.used = phones.asked;
		let highest = Arc::clone(&held.highest);
		drop(guard);
		highest
	}

	/// The turn of the write `parts` heads, once its session is known to be
	/// live: `None` for a request that isn't numbered ([`ready`]).
	///
	/// # Errors
	/// 422 for a number that isn't one, 412 for a late write.
	pub(crate) async fn turn(&self, parts: &mut Parts) -> Result<Option<Its>, FileHostError> {
		// Taken out, so that a second look at the subject waits for no turn
		// the first one holds.
		let Some(Numbered { module, phone }) = parts.extensions.remove::<Numbered>() else {
			return Ok(None);
		};
		let number = number(&parts.headers)?;
		let mut highest = self.of((phone, module)).lock_owned().await;
		if let Some(highest) = highest.filter(|&highest| number <= highest) {
			return Err(FileHostError::LateWrite(Highest(highest)));
		}
		*highest = Some(number);
		Ok(Some(Its { _highest: highest }))
	}
}

fn number(headers: &HeaderMap) -> Result<u64, FileHostError> {
	let mut told = headers.get_all(HEADER).iter();
	let number = match (told.next(), told.next()) {
		(Some(value), None) => whole(value.as_bytes()),
		_ => None,
	};
	number.ok_or_else(|| FileHostError::unprocessable_entity([(HEADER.as_str().to_owned(), "must be one whole number from 0 to 9007199254740991")]))
}

/// `text` as a whole number of at most [`MOST`], if it is digits alone.
fn whole(text: &[u8]) -> Option<u64> {
	if text.is_empty() {
		return None;
	}
	text.iter().try_fold(0, |number, &byte| {
		let digit = byte.is_ascii_digit().then(|| u64::from(byte - b'0'))?;
		// Within `u64`: `number` is at most `MOST`.
		Some(number * 10 + digit).filter(|&number| number <= MOST)
	})
}

/// A write that carries a number: what `subject::SubjectId`'s extractor asks
/// [`WriteOrder::turn`] with.
#[derive(Clone, Copy)]
struct Numbered {
	module: &'static str,
	/// The digest of the token it came with, which opens nothing yet.
	phone: [u8; 32],
}

/// Around a numbered module's routes: marks a phone's write that carries a
/// number, and reads its body first.
///
/// First, so that a body still arriving over a bad connection is waited for
/// before the phone's turn is taken: the newer write behind it would wait too.
///
/// So it is read before the session is looked up. A request with a token that
/// opens nothing has up to `axum`'s 2 MB of body read before its `401`, inside
/// the rate limit, the concurrency limit and the deadline of `crate::admission`,
/// where a write with no number is refused with its body unread.
pub(crate) async fn ready(module: &'static str, request: Request, next: Next) -> Response {
	let writes = [Method::PUT, Method::POST, Method::PATCH, Method::DELETE].contains(request.method());
	let phone = match SessionToken::from_headers(request.headers()) {
		Some((token, Carrier::Bearer)) if writes && request.headers().contains_key(HEADER) => token.hash(Carrier::Bearer),
		_ => return next.run(request).await,
	};
	let (mut parts, body) = request.into_parts();
	// As the handler would read it, so its limit and its refusals are the same.
	let body = match Bytes::from_request(Request::from_parts(parts.clone(), body), &()).await {
		Ok(body) => body,
		Err(refused) => return refused.into_response(),
	};
	parts.extensions.insert(Numbered { module, phone });
	next.run(Request::from_parts(parts, Body::from(body))).await
}

#[cfg(test)]
mod tests;
