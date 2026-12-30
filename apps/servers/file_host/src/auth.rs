//! Passkey auth: accounts, passkeys and the sessions a sign-in hands out.
//!
//! See docs/identity.md, "Passkey auth", for the design and the privacy
//! invariants this module holds. In one line each:
//!
//! - A passkey is the only way in. No email, password, recovery code or other
//!   credential exists, so there is nothing about a person to store.
//! - An account is a random subject id, the WebAuthn user handle (16 random
//!   bytes) its passkeys carry, and those passkeys' public keys.
//! - Registration asks for `attestation: "none"`, and anything a client sends
//!   anyway is stripped before storage ([`passkey::for_storage`]), so no
//!   authenticator model is kept (invariant 7).
//! - A session is a 32-byte random token in an `HttpOnly; Secure;
//!   SameSite=Strict` cookie. Only its SHA-256 is stored ([`cookie`]).
//! - A state-changing, cookie-authenticated request must come from a trusted
//!   origin ([`csrf`]): `SameSite=Strict` alone admits same-site siblings.
//! - A phone has no passkey for this site and cannot hold the cookie. A
//!   signed-in browser asks for a one-time code, the phone trades it for a
//!   session of its own, and sends that as `Authorization: Bearer`
//!   ([`pairing`]). Its session row says it is a phone's and the day it
//!   paired: it expires and slides like any session, ends with its own
//!   sign-out, sign-out everywhere, its owner signing it out from a browser,
//!   or the account, and is never ended by the browser-session cap.
//! - Account creation closes once an account exists, unless `AUTH_OPEN_SIGNUP`
//!   opens it for a product: the box is one person's, and that person's
//!   account is the only one ([`owner`]).
//! - [`crate::subject::SubjectId`]'s extractor is the one place a request's
//!   session becomes a subject. Everything downstream is unchanged by auth.
//! - An operator is the owner's account, or, with `OPERATOR_SUBJECTS` set, a
//!   subject listed there and nothing else ([`operator::Operator`]).
//!
//! [`AuthContext`] is its own state, bounded on `AuthContext: FromRef<S>` only,
//! per the convention docs/identity.md records: the auth routes and their tests
//! need a pool and this context, never the NATS connection `AppState` holds.

pub(crate) mod ceremony;
pub(crate) mod cookie;
pub(crate) mod csrf;
pub(crate) mod operator;
pub(crate) mod owner;
pub(crate) mod pairing;
pub(crate) mod passkey;

use crate::{write_order::WriteOrder, Config, FileHostError};
use auth_repo::{Accounts, Admission, AuthRepository, SessionRow};
use axum::http::{HeaderMap, Method};
use ceremony::CeremonyStore;
use cookie::{Carrier, SessionToken};
use pairing::PairingStore;
use sqlx::SqlitePool;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};
use webauthn_rs::prelude::{Url, Webauthn, WebauthnBuilder};

/// What the relying party calls itself in a passkey prompt.
///
/// Also the fixed `user.name` a passkey is saved under: a name a person typed
/// would travel to their authenticator and, from there, to anything that syncs
/// it.
pub(crate) const PRODUCT_NAME: &str = "Some UI";

/// Everything the auth routes and the [`crate::subject::SubjectId`] extractor
/// need, and nothing else.
#[derive(Clone)]
pub struct AuthContext {
	inner: Arc<Inner>,
}

struct Inner {
	pool: SqlitePool,
	/// `None` when `AUTH_ENABLED=false`: the ceremony routes answer
	/// `503 feature_not_configured`, and with no way to sign in, every
	/// subject-scoped route answers `401`.
	relying_party: Option<Webauthn>,
	ceremonies: CeremonyStore,
	pairings: PairingStore,
	settings: Settings,
	signups: SignupCap,
	deletion: DeletionLock,
	write_order: WriteOrder,
}

/// Orders account deletion against everything that writes subject-scoped
/// rows (`docs/identity.md` invariant 9).
///
/// The subject tables have no foreign key to `account` to refuse a write for
/// a deleted subject, so this lock is what refuses it. A deletion holds the
/// write guard for its one transaction. A writer holds a read guard across
/// its check that the subject still exists and its write:
/// - a request, from before its session is looked up until it finishes
///   (`subject::SubjectId`);
/// - the nudge waker, around each write plus a re-check of the subject's gate
///   row (`nudge::actuate::unless_deleted`), never across a push delivery.
///
/// Every hold is short, and the lock is fair, so nothing waits behind more
/// than one deletion, and a deletion never waits for more than the writes in
/// flight.
#[derive(Clone, Default, Debug)]
pub struct DeletionLock(Arc<RwLock<()>>);

impl DeletionLock {
	/// A writer's hold. See the type's docs.
	pub(crate) async fn hold(&self) -> OwnedRwLockReadGuard<()> {
		Arc::clone(&self.0).read_owned().await
	}

	/// A deletion's hold: waits for every writer in flight, and holds off
	/// new ones until it is dropped.
	pub(crate) async fn exclude(&self) -> OwnedRwLockWriteGuard<()> {
		Arc::clone(&self.0).write_owned().await
	}
}

/// What `from_config` reads, gathered so tests can build one directly.
struct Settings {
	session_ttl_seconds: i64,
	new_accounts_per_day: u32,
	/// Origins a state-changing, cookie-authenticated request may come from:
	/// `ALLOWED_ORIGINS` and `WEBAUTHN_ORIGINS` together. See [`csrf`].
	trusted_origins: Vec<String>,
	/// `AUTH_OPEN_SIGNUP`: whether an account may be created while one
	/// exists. Off, the first account closes sign-up.
	open_signup: bool,
	/// `OPERATOR_SUBJECTS`, trimmed, empties dropped. Empty means the owner's
	/// account is the operator. See [`operator`].
	operators: Vec<String>,
}

/// Whether a signed-in subject may use the operator routes, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OperatorVerdict {
	/// The owner's account, with `OPERATOR_SUBJECTS` unset.
	Owner,
	/// A subject `OPERATOR_SUBJECTS` lists.
	Listed,
	/// `OPERATOR_SUBJECTS` is set and does not list the subject.
	NotListed,
	/// `OPERATOR_SUBJECTS` is unset and the subject is not the only account.
	NotTheOwner,
}

/// A ceiling on accounts created per UTC day, across the whole server.
///
/// It matters with `AUTH_OPEN_SIGNUP` on, when anyone who can reach the
/// server may make an account; the per-client rate limiter on `/api/v1`
/// already bounds how fast one client can. This is the backstop for many
/// clients (or a forged `X-Forwarded-For`, which buys a new rate-limit
/// bucket): a flood of empty accounts stops at this many a day. Closed
/// sign-up stops at one.
/// Held in memory on purpose, so no column records when an account was made;
/// a restart resets the count, which only matters to someone already under
/// the cap.
struct SignupCap {
	per_day: u32,
	used: Mutex<(i64, u32)>,
}

impl SignupCap {
	const fn new(per_day: u32) -> Self {
		Self {
			per_day,
			used: Mutex::new((0, 0)),
		}
	}

	fn has_room(&self, day: i64) -> bool {
		let used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
		used.0 != day || used.1 < self.per_day
	}

	/// Take one slot for `day`, or say there is none left.
	fn take(&self, day: i64) -> bool {
		let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
		if used.0 != day {
			*used = (day, 0);
		}
		if used.1 >= self.per_day {
			return false;
		}
		used.1 += 1;
		true
	}
}

/// Why the relying party could not be built from the configuration.
#[derive(Debug, thiserror::Error)]
pub enum RelyingPartyError {
	#[error(
		"passkey sign-in is on (AUTH_ENABLED defaults to true) but WEBAUTHN_RP_ID is unset: set WEBAUTHN_RP_ID and WEBAUTHN_ORIGINS, or AUTH_ENABLED=false to run with nobody able to sign in"
	)]
	NotConfigured,
	#[error("AUTH_ENABLED=false but WEBAUTHN_RP_ID is set: unset one of them")]
	DisabledButConfigured,
	#[error("WEBAUTHN_RP_ID is set but WEBAUTHN_ORIGINS is empty")]
	NoOrigins,
	#[error("WEBAUTHN_ORIGINS has an entry that is not a URL")]
	BadOrigin,
	#[error("the WebAuthn relying party could not be built: {0}")]
	Webauthn(#[from] webauthn_rs::prelude::WebauthnError),
}

impl AuthContext {
	/// Build from configuration.
	///
	/// Like the study nudge with `NUDGE_ENABLED` on, auth that is on but not
	/// configured is a startup error, not a warning. It used to boot and log
	/// one: the server looked up while every sign-in failed with "Passkey
	/// sign-in isn't set up on this server yet", which is discovering a
	/// missing variable from a user's screen. Running without sign-in is an
	/// explicit `AUTH_ENABLED=false`, and is logged.
	///
	/// # Errors
	/// When auth is on and `WEBAUTHN_RP_ID` is unset, when it is off and
	/// `WEBAUTHN_RP_ID` is set anyway, and when the origins are missing or
	/// malformed.
	pub fn from_config(pool: SqlitePool, config: &Config) -> Result<Self, RelyingPartyError> {
		let relying_party = configured_relying_party(config.auth_enabled, config.webauthn_rp_id.as_deref(), &config.webauthn_origins)?;
		if relying_party.is_none() {
			tracing::warn!("AUTH_ENABLED=false: passkey sign-in is off; nobody can sign in, and subject-scoped routes will answer 401");
		}
		let operators = operator::parse_subjects(&config.operator_subjects);
		if operators.is_empty() {
			tracing::info!("OPERATOR_SUBJECTS is unset; the owner's account (the only one) runs the operator routes");
		} else {
			tracing::info!(
				operators = operators.len(),
				"operator routes are enabled for the subjects in OPERATOR_SUBJECTS, and for nobody else"
			);
		}
		if config.auth_open_signup {
			tracing::warn!("AUTH_OPEN_SIGNUP is on: anyone who can reach the server can make an account, and no account is the owner's by itself");
		}
		let trusted_origins = config
			.allowed_origins
			.iter()
			.chain(&config.webauthn_origins)
			.map(|origin| origin.trim().to_owned())
			.collect();
		Ok(Self::new(
			pool,
			relying_party,
			Settings {
				session_ttl_seconds: i64::from(config.auth_session_days) * 86_400,
				new_accounts_per_day: config.auth_new_accounts_per_day,
				trusted_origins,
				open_signup: config.auth_open_signup,
				operators,
			},
		))
	}

	fn new(pool: SqlitePool, relying_party: Option<Webauthn>, settings: Settings) -> Self {
		Self {
			inner: Arc::new(Inner {
				pool,
				relying_party,
				ceremonies: CeremonyStore::default(),
				pairings: PairingStore::default(),
				signups: SignupCap::new(settings.new_accounts_per_day),
				settings,
				deletion: DeletionLock::default(),
				write_order: WriteOrder::default(),
			}),
		}
	}

	#[cfg(test)]
	fn test_settings(new_accounts_per_day: u32, open_signup: bool) -> Settings {
		Settings {
			session_ttl_seconds: 30 * 86_400,
			new_accounts_per_day,
			trusted_origins: vec![String::from("https://app.test")],
			open_signup,
			operators: Vec::new(),
		}
	}

	/// A context for tests, configured for `https://app.test`, with sign-up
	/// open (`AUTH_OPEN_SIGNUP=true`): most tests want several accounts.
	/// The default, closed after the first, is [`Self::for_tests_closed`].
	#[cfg(test)]
	pub(crate) fn for_tests(pool: SqlitePool, new_accounts_per_day: u32) -> Self {
		let relying_party = relying_party("app.test", &[String::from("https://app.test")]).unwrap();
		Self::new(pool, Some(relying_party), Self::test_settings(new_accounts_per_day, true))
	}

	/// A context for tests as a deployment's default: sign-up closes once an
	/// account exists.
	#[cfg(test)]
	pub(crate) fn for_tests_closed(pool: SqlitePool) -> Self {
		let relying_party = relying_party("app.test", &[String::from("https://app.test")]).unwrap();
		Self::new(pool, Some(relying_party), Self::test_settings(100, false))
	}

	/// A context for tests whose `OPERATOR_SUBJECTS` is `operators`.
	#[cfg(test)]
	pub(crate) fn for_tests_with_operators(pool: SqlitePool, operators: &[&str]) -> Self {
		let relying_party = relying_party("app.test", &[String::from("https://app.test")]).unwrap();
		let mut settings = Self::test_settings(100, true);
		settings.operators = operators.iter().map(|&subject| subject.to_owned()).collect();
		Self::new(pool, Some(relying_party), settings)
	}

	/// A context for tests, with `WEBAUTHN_RP_ID` unset.
	#[cfg(test)]
	pub(crate) fn unconfigured_for_tests(pool: SqlitePool) -> Self {
		Self::new(pool, None, Self::test_settings(100, true))
	}

	pub(crate) fn repository(&self) -> AuthRepository {
		AuthRepository::new(self.inner.pool.clone())
	}

	pub(crate) fn pool(&self) -> &SqlitePool {
		&self.inner.pool
	}

	/// Whether a stored session may stand for anyone. Not with
	/// `AUTH_ENABLED=false`: a server that cannot sign anyone in must not keep
	/// letting in the sessions it issued while it could.
	pub(crate) fn sessions_enabled(&self) -> bool {
		self.inner.relying_party.is_some()
	}

	pub(crate) fn relying_party(&self) -> Result<&Webauthn, FileHostError> {
		self.inner.relying_party.as_ref().ok_or(FileHostError::FeatureNotConfigured("passkey auth"))
	}

	pub(crate) fn ceremonies(&self) -> &CeremonyStore {
		&self.inner.ceremonies
	}

	pub(crate) fn pairings(&self) -> &PairingStore {
		&self.inner.pairings
	}

	pub(crate) fn session_ttl_seconds(&self) -> i64 {
		self.inner.settings.session_ttl_seconds
	}

	/// The lock account deletion shares with every writer of subject-scoped
	/// rows; the nudge waker gets its copy from here.
	#[must_use]
	pub fn deletion_lock(&self) -> DeletionLock {
		self.inner.deletion.clone()
	}

	/// Each paired phone's highest write number (`crate::write_order`).
	pub(crate) fn write_order(&self) -> &WriteOrder {
		&self.inner.write_order
	}

	/// Held by a request acting for a subject, for as long as it runs. See
	/// [`DeletionLock`].
	pub(crate) async fn hold_against_deletion(&self) -> OwnedRwLockReadGuard<()> {
		self.inner.deletion.hold().await
	}

	/// Held by an account deletion. See [`DeletionLock::exclude`].
	pub(crate) async fn exclude_requests(&self) -> OwnedRwLockWriteGuard<()> {
		self.inner.deletion.exclude().await
	}

	/// Whether `GET /auth/session` may extend the session it reports.
	///
	/// Extending changes state, and a GET is exempt from [`Self::check_origin`].
	/// Without this check a sibling page could keep a session alive forever by
	/// embedding the URL as an image. So renewal is held to the same test a
	/// state-changing request passes.
	pub(crate) fn may_renew(&self, headers: &HeaderMap) -> bool {
		csrf::allowed(&Method::POST, headers, &self.inner.settings.trusted_origins)
	}

	/// Refuse a state-changing request a trusted origin did not make.
	///
	/// # Errors
	/// `403` for a cross-origin request from an untrusted origin; see [`csrf`].
	pub(crate) fn check_origin(&self, method: &Method, headers: &HeaderMap) -> Result<(), FileHostError> {
		if csrf::allowed(method, headers, &self.inner.settings.trusted_origins) {
			Ok(())
		} else {
			Err(FileHostError::Forbidden)
		}
	}

	/// The owner's account, read now (`owner`).
	///
	/// # Errors
	/// A storage failure.
	pub(crate) async fn owner(&self) -> Result<owner::Owner, FileHostError> {
		Ok(owner::owner(&self.inner.pool).await?)
	}

	/// Whether `subject` may use the operator routes: listed in
	/// `OPERATOR_SUBJECTS` when that is set, else the owner's account.
	///
	/// # Errors
	/// A storage failure, when the owner had to be read.
	pub(crate) async fn operator_verdict(&self, subject: &str) -> Result<OperatorVerdict, FileHostError> {
		let listed = &self.inner.settings.operators;
		if !listed.is_empty() {
			return Ok(if listed.iter().any(|operator| operator == subject) {
				OperatorVerdict::Listed
			} else {
				OperatorVerdict::NotListed
			});
		}
		Ok(if self.owner().await?.subject() == Some(subject) {
			OperatorVerdict::Owner
		} else {
			OperatorVerdict::NotTheOwner
		})
	}

	/// How a new account is admitted: whenever asked with `AUTH_OPEN_SIGNUP`,
	/// else only as the first.
	pub(crate) fn admission(&self) -> Admission {
		if self.inner.settings.open_signup {
			Admission::Open
		} else {
			Admission::FirstOnly
		}
	}

	/// Whether an account could be created now: sign-up is open, or no
	/// account exists yet. A cheap read for `register/start`; `finish`
	/// decides for real, in the statement that creates the account.
	///
	/// # Errors
	/// A storage failure.
	pub(crate) async fn signups_open(&self) -> Result<bool, FileHostError> {
		if self.inner.settings.open_signup {
			return Ok(true);
		}
		Ok(matches!(self.repository().accounts().await?, Accounts::None))
	}

	pub(crate) fn signups_have_room(&self, now: i64) -> bool {
		self.inner.signups.has_room(now.div_euclid(86_400))
	}

	pub(crate) fn take_signup(&self, now: i64) -> bool {
		self.inner.signups.take(now.div_euclid(86_400))
	}

	/// The subject of the live session this request's cookie, or a paired
	/// phone's bearer token, names, if any.
	///
	/// Only [`crate::subject`] turns this into a `SubjectId`.
	///
	/// # Errors
	/// A storage failure. A missing, malformed, unknown or expired token is
	/// `Ok(None)`, not an error, and so is every token while sessions are off
	/// ([`Self::sessions_enabled`]).
	pub(crate) async fn session_subject(&self, headers: &HeaderMap) -> Result<Option<String>, FileHostError> {
		if !self.sessions_enabled() {
			return Ok(None);
		}
		let Some((token, carrier)) = SessionToken::from_headers(headers) else {
			return Ok(None);
		};
		let hash = token.hash(carrier);
		let session = self.repository().live_session(&hash, now()).await?;
		if let Some(session) = &session {
			self.tag_if_unmarked_phone(&hash, carrier, session).await?;
		}
		Ok(session.map(|session| session.subject_id))
	}

	/// The subject whose desk this request's `Authorization: Desk` token is,
	/// if it is a live one, its expiry slid when a day of it has gone.
	///
	/// Only [`crate::subject::Desk`] asks.
	///
	/// # Errors
	/// A storage failure.
	pub(crate) async fn desk_subject(&self, headers: &HeaderMap) -> Result<Option<String>, FileHostError> {
		if !self.sessions_enabled() {
			return Ok(None);
		}
		let Some(token) = SessionToken::desk(headers) else {
			return Ok(None);
		};
		let now = now();
		let slid = now + self.session_ttl_seconds();
		Ok(self.repository().live_desk(&token.desk_hash(), now, slid).await?)
	}

	/// A session read through a phone's bearer token whose row does not yet
	/// say it is a phone's was paired before rows said so: mark it now, with a
	/// fresh pairing id and no day, so the browser cap spares it from here on
	/// and its owner can list it. Reads only otherwise; the write happens once
	/// per such phone (`AuthRepository::tag_phone`).
	///
	/// # Errors
	/// A storage failure.
	pub(crate) async fn tag_if_unmarked_phone(&self, hash: &[u8], carrier: Carrier, session: &SessionRow) -> Result<(), FileHostError> {
		if carrier == Carrier::Bearer && !session.is_phone {
			self.repository().tag_phone(hash, &pairing::new_pairing_id()).await?;
		}
		Ok(())
	}
}

/// What `from_config` builds from `AUTH_ENABLED` and `WEBAUTHN_RP_ID`, or why
/// the server must not start.
fn configured_relying_party(enabled: bool, rp_id: Option<&str>, origins: &[String]) -> Result<Option<Webauthn>, RelyingPartyError> {
	match (enabled, rp_id) {
		(true, Some(rp_id)) => relying_party(rp_id, origins).map(Some),
		(true, None) => Err(RelyingPartyError::NotConfigured),
		(false, Some(_)) => Err(RelyingPartyError::DisabledButConfigured),
		(false, None) => Ok(None),
	}
}

fn relying_party(rp_id: &str, origins: &[String]) -> Result<Webauthn, RelyingPartyError> {
	let mut origins = origins.iter().map(|origin| Url::parse(origin.trim()).map_err(|_| RelyingPartyError::BadOrigin));
	let first = origins.next().ok_or(RelyingPartyError::NoOrigins)??;
	let mut builder = WebauthnBuilder::new(rp_id, &first)?.rp_name(PRODUCT_NAME);
	for origin in origins {
		builder = builder.append_allowed_origin(&origin?);
	}
	Ok(builder.build()?)
}

/// Libraries whose own logging below `warn` is never written, whatever
/// `RUST_LOG` asks for.
///
/// - `webauthn_rs` instruments its ceremonies at debug and trace level,
///   recording its arguments: the browser's whole credential, its id and client
///   data included.
/// - `hyper_util::client` and `reqwest` log every outbound connection at
///   debug and trace level, naming its scheme, host and port. For a push
///   delivery that is the push endpoint's host, which `validate()` lets a
///   client choose (docs/identity.md, invariant 14).
const QUIET_BELOW_WARN: [&str; 3] = ["webauthn_rs", "hyper_util::client", "reqwest"];

/// Whether an event or span may reach the log, whatever `RUST_LOG` asks for.
///
/// Only the libraries in `QUIET_BELOW_WARN` are held back, and only their
/// warnings and errors pass. `main`'s subscriber applies this as a filter of
/// its own, so turning on debug logging to chase something else cannot put a
/// credential id or a push endpoint's host in a log line.
#[must_use]
pub(crate) fn loggable(metadata: &tracing::Metadata<'_>) -> bool {
	!QUIET_BELOW_WARN.iter().any(|quiet| metadata.target().starts_with(quiet)) || *metadata.level() <= tracing::Level::WARN
}

/// Unix seconds, now.
pub(crate) fn now() -> i64 {
	chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
	use super::{configured_relying_party, relying_party, RelyingPartyError, SignupCap};

	#[test]
	fn the_signup_cap_refills_at_the_day_boundary_and_not_before() {
		let cap = SignupCap::new(2);
		assert!(cap.take(10) && cap.take(10));
		assert!(!cap.has_room(10));
		assert!(!cap.take(10), "a third account on the same day is refused");
		assert!(cap.has_room(11));
		assert!(cap.take(11), "the next day starts from zero");
	}

	#[test]
	fn configured_auth_needs_an_origin_that_parses() {
		assert!(matches!(relying_party("app.test", &[]), Err(RelyingPartyError::NoOrigins)));
		assert!(matches!(relying_party("app.test", &[String::from("not a url")]), Err(RelyingPartyError::BadOrigin)));
		assert!(relying_party("app.test", &[String::from("https://app.test"), String::from(" https://app.test:5173")]).is_ok());
	}

	/// The screenshot this guards against: auth on, `WEBAUTHN_RP_ID` missing
	/// from the `.env`, and a server that booted anyway with nobody able to
	/// sign in. Now that is a startup error, and only an explicit
	/// `AUTH_ENABLED=false` runs without a relying party.
	#[test]
	fn auth_on_without_a_relying_party_id_does_not_start() {
		let origins = [String::from("https://app.test")];
		assert!(matches!(configured_relying_party(true, None, &origins), Err(RelyingPartyError::NotConfigured)));
		assert!(matches!(configured_relying_party(true, Some("app.test"), &origins), Ok(Some(_))));
		assert!(matches!(configured_relying_party(false, None, &[]), Ok(None)));
		assert!(matches!(
			configured_relying_party(false, Some("app.test"), &origins),
			Err(RelyingPartyError::DisabledButConfigured)
		));
	}
}
