//! Pairing codes in flight: how a phone gets a session without a passkey.
//!
//! The Android app cannot hold the session cookie (its pages are served from
//! `https://localhost`, another site) and cannot run a passkey ceremony for
//! this relying party. So a browser that is already signed in asks for a
//! short code (`start`), the person types it on the phone, and the phone
//! trades it for a session token of its own (`finish`), which it sends as
//! `Authorization: Bearer` ([`super::cookie::SessionToken::from_headers`]).
//!
//! A code is a secret while it is open. It lives here, in memory, for at most
//! [`PAIRING_TTL`], is found by its digest, and is taken out exactly once: the
//! same shape as `ceremony`, for the same reasons. One subject holds at most
//! one open code; asking again replaces it. [`MAX_OPEN_PAIRINGS`] bounds the
//! store across every subject.
//!
//! 8 characters of Crockford base32 is 40 bits. At the default per-client
//! limit on `/api/v1` (`RATE_LIMIT`, 60 a minute), one client guessing one
//! open code inside its ten minutes has about one chance in 1.8 billion; N
//! clients, or N open codes, multiply that by N. Sign-out everywhere and
//! account deletion close the account's open code ([`PairingStore::forget`]).
//!
//! A code pairs what it was asked for, a phone or the owner's desk
//! ([`Pairs`]), and nothing else: the desk runs programs its owner didn't
//! write, so a code typed there must not be worth a phone.
//!
//! The phone calls these routes, and everything after, over native HTTP: a
//! request with no `Origin` or `Sec-Fetch-Site` passes `auth::csrf`, which a
//! `WebView` `fetch` from `https://localhost` would not.

use crate::redacted::Redacted;
use rand::Rng;
use sha2::{Digest, Sha256};
use std::{
	collections::HashMap,
	sync::{Mutex, MutexGuard},
	time::{Duration, Instant},
};

/// How long a code stays open: time to read it off one screen and type it on
/// another.
pub(crate) const PAIRING_TTL: Duration = Duration::from_secs(600);

/// [`PAIRING_TTL`] in the seconds a response's `expiresAt` is counted in.
pub(crate) const PAIRING_TTL_SECONDS: i64 = 600;

/// How many codes may be open at once, across every subject.
pub(crate) const MAX_OPEN_PAIRINGS: usize = 10_000;

/// A paired phone's id, as its owner sees it in the list of phones: 16
/// random bytes, never derived from the phone's token or its hash, so it
/// opens nothing and says nothing about the token.
pub(crate) fn new_pairing_id() -> [u8; 16] {
	let mut id = [0_u8; 16];
	rand::RngCore::fill_bytes(&mut rand::rng(), &mut id);
	id
}

/// Crockford base32: no I, L, O or U, so nothing typed reads two ways.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Characters in a code.
pub(crate) const CODE_LENGTH: usize = 8;

/// A code as the person reads and types it. Never logged, never stored.
pub(crate) struct PairingCode(Redacted<String>);

impl PairingCode {
	fn mint() -> Self {
		let mut rng = rand::rng();
		let code = (0..CODE_LENGTH).map(|_| char::from(ALPHABET[rng.random_range(0..ALPHABET.len())])).collect();
		Self(Redacted::new(code))
	}

	/// What a person typed, read the way Crockford base32 reads it: case,
	/// spaces and hyphens ignored, `I`/`L` as `1` and `O` as `0`. `None` when
	/// it cannot be a code.
	pub(crate) fn typed(text: &str) -> Option<Self> {
		let code: String = text
			.chars()
			.filter(|c| !c.is_whitespace() && *c != '-')
			.map(|c| match c.to_ascii_uppercase() {
				'I' | 'L' => '1',
				'O' => '0',
				other => other,
			})
			.collect();
		(code.len() == CODE_LENGTH && code.bytes().all(|byte| ALPHABET.contains(&byte))).then(|| Self(Redacted::new(code)))
	}

	/// The code to show the person who asked for it.
	pub(crate) fn expose(&self) -> &str {
		self.0.expose()
	}

	fn digest(&self) -> [u8; 32] {
		Sha256::digest(self.0.expose().as_bytes()).into()
	}
}

/// What a code pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pairs {
	Phone,
	/// The machine Rust Rounds' exercises are worked on (docs/identity.md,
	/// "Pairing the desk").
	Desk,
}

/// A code in flight.
struct Open {
	expires: Instant,
	subject: String,
	pairs: Pairs,
}

#[derive(Default)]
pub(crate) struct PairingStore {
	/// By the code's digest.
	open: Mutex<HashMap<[u8; 32], Open>>,
}

impl PairingStore {
	/// The codes in flight. A panic while they were held leaves whole codes
	/// behind, so they are used on, and it is said.
	fn held(&self) -> MutexGuard<'_, HashMap<[u8; 32], Open>> {
		let poisoned = match self.open.lock() {
			Ok(held) => return held,
			Err(poisoned) => poisoned,
		};
		tracing::error!("a request panicked while it held the pairing codes");
		self.open.clear_poison(); // said once
		poisoned.into_inner()
	}

	/// A new code to pair `pairs` with `subject`, replacing any it already holds. `None` when
	/// [`MAX_OPEN_PAIRINGS`] are open and unexpired.
	pub(crate) fn open(&self, subject: &str, pairs: Pairs, now: Instant) -> Option<PairingCode> {
		let code = PairingCode::mint();
		let mut open = self.held();
		open.retain(|_, held| held.expires > now && held.subject != subject);
		if open.len() >= MAX_OPEN_PAIRINGS {
			return None;
		}
		let held = Open {
			expires: now + PAIRING_TTL,
			subject: subject.to_owned(),
			pairs,
		};
		open.insert(code.digest(), held);
		drop(open);
		Some(code)
	}

	/// Close `subject`'s open code, if it has one: a sign-out everywhere or an
	/// account deletion must not leave a session to be had after it.
	pub(crate) fn forget(&self, subject: &str) {
		self.held().retain(|_, held| held.subject != subject);
	}

	/// The subject `code` pairs `pairs` to, once. An expired code is dropped
	/// and reads as absent; one that pairs something else reads as absent too,
	/// and stays for what it is for.
	pub(crate) fn take(&self, code: &PairingCode, pairs: Pairs, now: Instant) -> Option<String> {
		let mut open = self.held();
		let digest = code.digest();
		if open.get(&digest)?.pairs != pairs {
			return None;
		}
		let held = open.remove(&digest)?;
		drop(open);
		(held.expires > now).then_some(held.subject)
	}
}

#[cfg(test)]
mod tests {
	use super::{Open, PairingCode, PairingStore, Pairs, CODE_LENGTH, MAX_OPEN_PAIRINGS, PAIRING_TTL, PAIRING_TTL_SECONDS};
	use std::time::Instant;

	#[test]
	fn both_spellings_of_the_lifetime_agree() {
		assert_eq!(i64::try_from(PAIRING_TTL.as_secs()).unwrap(), PAIRING_TTL_SECONDS);
	}

	#[test]
	fn a_code_is_taken_once_and_not_after_it_expires() {
		let store = PairingStore::default();
		let now = Instant::now();

		let code = store.open("subject-a", Pairs::Phone, now).unwrap();
		assert_eq!(code.expose().len(), CODE_LENGTH);
		assert_eq!(store.take(&code, Pairs::Phone, now).as_deref(), Some("subject-a"));
		assert!(store.take(&code, Pairs::Phone, now).is_none(), "a redeemed code cannot be replayed");

		let code = store.open("subject-a", Pairs::Phone, now).unwrap();
		assert!(store.take(&code, Pairs::Phone, now + PAIRING_TTL).is_none(), "an expired code reads as absent");
	}

	#[test]
	fn a_code_pairs_only_what_it_was_asked_for() {
		let store = PairingStore::default();
		let now = Instant::now();
		for (asked, other) in [(Pairs::Phone, Pairs::Desk), (Pairs::Desk, Pairs::Phone)] {
			let code = store.open("subject-a", asked, now).unwrap();
			assert!(store.take(&code, other, now).is_none(), "{asked:?} as {other:?}");
			assert_eq!(store.take(&code, asked, now).as_deref(), Some("subject-a"), "and it is still there for {asked:?}");
		}
	}

	#[test]
	fn asking_again_replaces_the_subjects_open_code_only() {
		let store = PairingStore::default();
		let now = Instant::now();
		let first = store.open("subject-a", Pairs::Phone, now).unwrap();
		let other = store.open("subject-b", Pairs::Phone, now).unwrap();
		let second = store.open("subject-a", Pairs::Phone, now).unwrap();

		assert!(store.take(&first, Pairs::Phone, now).is_none(), "the older code no longer pairs");
		assert_eq!(store.take(&second, Pairs::Phone, now).as_deref(), Some("subject-a"));
		assert_eq!(store.take(&other, Pairs::Phone, now).as_deref(), Some("subject-b"));
	}

	#[test]
	fn forgetting_a_subject_closes_its_code_only() {
		let store = PairingStore::default();
		let now = Instant::now();
		let mine = store.open("subject-a", Pairs::Phone, now).unwrap();
		let theirs = store.open("subject-b", Pairs::Phone, now).unwrap();
		store.forget("subject-a");
		assert!(store.take(&mine, Pairs::Phone, now).is_none());
		assert_eq!(store.take(&theirs, Pairs::Phone, now).as_deref(), Some("subject-b"));
	}

	#[test]
	fn a_typed_code_reads_the_way_crockford_base32_does() {
		let store = PairingStore::default();
		let now = Instant::now();
		let code = store.open("subject-a", Pairs::Phone, now).unwrap();
		let shown = code.expose().to_owned();
		let typed = shown.to_ascii_lowercase().chars().enumerate().fold(String::new(), |mut out, (n, c)| {
			if n == 4 {
				out.push('-');
			}
			out.push(c);
			out
		});
		assert_eq!(store.take(&PairingCode::typed(&typed).unwrap(), Pairs::Phone, now).as_deref(), Some("subject-a"));

		assert_eq!(PairingCode::typed(" o1il-OOOO\n").unwrap().expose(), "01110000");
		for wrong in ["", "1234567", "123456789", "1234567U", "12345678!"] {
			assert!(PairingCode::typed(wrong).is_none(), "{wrong}");
		}
	}

	#[test]
	fn a_full_store_refuses_until_something_expires() {
		let store = PairingStore::default();
		let now = Instant::now();
		{
			let mut open = store.open.lock().unwrap();
			for n in 0..MAX_OPEN_PAIRINGS {
				let mut digest = [0_u8; 32];
				digest[..8].copy_from_slice(&n.to_le_bytes());
				let held = Open {
					expires: now + PAIRING_TTL,
					subject: String::from("subject-") + &n.to_string(),
					pairs: Pairs::Phone,
				};
				open.insert(digest, held);
			}
		}
		assert!(store.open("subject-new", Pairs::Phone, now).is_none(), "full, and nothing has expired");
		assert!(store.open("subject-new", Pairs::Phone, now + PAIRING_TTL).is_some(), "expired codes make room");
	}
}
