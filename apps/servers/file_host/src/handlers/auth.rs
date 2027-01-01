//! `/api/v1/auth/*`: create an account, sign in, add a passkey, keep a session
//! alive, sign out, and leave.
//!
//! Every ceremony is two calls. `…/start` returns `{ ceremony, options }`:
//! `options` is what the browser's `navigator.credentials.create` or `.get`
//! takes (as WebAuthn JSON), and `ceremony` is the handle `…/finish` sends back
//! beside the browser's `credential`. A finish that creates a session answers
//! `{ expiresAt }` (ms since the epoch) and sets the session cookie.
//!
//! Pairing a phone is two calls too: a signed-in browser asks
//! `/auth/pairing/start` for a one-time code, and the phone sends it to
//! `/auth/pairing/finish`, which answers `{ token, expiresAt }`: a session the
//! phone sends back as `Authorization: Bearer`. No cookie is set for it.
//! A signed-in browser lists the account's phones at `GET /auth/phones`,
//! names one with `PATCH /auth/phones/:id`, and signs one out with
//! `DELETE /auth/phones/:id`.
//!
//! No request or response carries anything about the person: not a name, not
//! an email, not the authenticator's model. See `crate::auth`.

use crate::auth::{
	ceremony::{Ceremony, CeremonyId},
	cookie::{clear_cookie, Carrier, SessionToken},
	now,
	pairing::{new_pairing_id, PairingCode, Pairs, PAIRING_TTL_SECONDS},
	passkey, AuthContext, PRODUCT_NAME,
};
use crate::subject::{new_account_subject, BrowserSubject, SubjectId, SUBJECT_SCOPED_TABLES};
use crate::FileHostError;
use auth_repo::{AddPasskey, NewPhone, PairPhone, MAX_PASSKEYS_PER_SUBJECT};
use axum::{
	extract::{Path, State},
	http::{
		header::{HeaderName, SET_COOKIE},
		HeaderMap, HeaderValue, Method,
	},
	response::{AppendHeaders, IntoResponse, Response},
	Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::time::Instant;
use tracing::instrument;
use webauthn_rs::prelude::{CredentialID, DiscoverableKey, Passkey, PublicKeyCredential, RegisterPublicKeyCredential, Uuid};

/// A ceremony has begun: hand `options` to the browser, keep `ceremony`.
#[derive(Debug, Serialize)]
pub(crate) struct CeremonyStarted {
	pub ceremony: String,
	pub options: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FinishRegistration {
	pub ceremony: String,
	pub credential: RegisterPublicKeyCredential,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FinishSignIn {
	pub ceremony: String,
	pub credential: PublicKeyCredential,
}

/// A live session, as the client may see it: only when it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionView {
	/// ms since the epoch.
	pub expires_at: i64,
}

/// A code to type on the phone, and when it stops working. No `Debug`: the
/// code is a secret while it is open.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairingStarted {
	pub code: String,
	/// ms since the epoch.
	pub expires_at: i64,
}

#[derive(Deserialize)]
pub(crate) struct FinishPairing {
	pub code: String,
	/// The name the owner typed for this phone while pairing it, if any
	/// ([`phone_label`]).
	#[serde(default)]
	pub label: Option<String>,
}

/// `PATCH /auth/phones/:id`'s body: the phone's new name, or `null` (or
/// blank) to clear it. `label` must be present: `{}` is refused rather than
/// read as a clear.
#[derive(Debug, Deserialize)]
pub(crate) struct RenamePhone {
	#[serde(default, deserialize_with = "present")]
	#[expect(clippy::option_option, reason = "three states on the wire: missing (refused), null (clear) and a name")]
	pub label: Option<Option<String>>,
}

/// A field that was sent, `null` included, as `Some`; a missing one stays
/// `None` through `#[serde(default)]`.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
	D: serde::Deserializer<'de>,
	T: Deserialize<'de>,
{
	T::deserialize(deserializer).map(Some)
}

/// The longest name a phone may have, in characters.
pub(crate) const MAX_PHONE_LABEL_CHARS: usize = 40;

/// A paired phone's session: the token it sends as `Authorization: Bearer`,
/// when the session ends unless it is used, and the id its owner sees it by
/// in `GET /auth/phones`. No `Debug`, for the token.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceSession {
	pub token: String,
	/// ms since the epoch.
	pub expires_at: i64,
	/// base64url of 16 random bytes; see [`PhoneView::phone_id`].
	pub phone_id: String,
	/// The account's pairing scope, base64url of 16 random bytes: the same
	/// for every phone the account pairs, another account's differs
	/// (paulgsc/some-ui#3197). Never derived from the subject id.
	pub account: String,
}

/// The account's paired phones, the earliest paired first.
#[derive(Debug, Serialize)]
pub(crate) struct PhonesView {
	pub phones: Vec<PhoneView>,
}

/// One paired phone as its owner sees it. Never its token or the token's
/// hash: what is here opens nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PhoneView {
	/// base64url of 16 random bytes, made when it paired (or when home first
	/// read a phone paired before it kept ids). `DELETE /auth/phones/:id`
	/// takes it.
	pub phone_id: String,
	/// The UTC day it paired, `YYYY-MM-DD`; `null` for a phone paired before
	/// home kept the day.
	pub paired_on: Option<String>,
	/// The name the owner typed for it, while pairing or since; `null` until
	/// they name it. Nothing is read off the device.
	pub label: Option<String>,
	/// How it is running, as it last told home (`PUT /phone/running`,
	/// `handlers::phone`), with `changedOn`, the UTC day that last changed;
	/// absent for a phone that never told. A phone with nothing new tells
	/// nothing, so an old day is no sign it went quiet.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub running: Option<Value>,
	/// ms since the epoch: when its session last started or slid to a full
	/// term, read off its expiry. The phone has been used since then at
	/// least; it may have been used later, since a session slides only past
	/// half its term. No last-seen time is stored.
	pub renewed_at: i64,
	/// ms since the epoch.
	pub expires_at: i64,
}

type WithCookie<T> = (AppendHeaders<[(HeaderName, HeaderValue); 1]>, Json<T>);

/// `POST /auth/register/start`: begin creating a new account.
///
/// # Errors
/// 403 (`signup_closed`) once the box has its owner's account, unless
/// `AUTH_OPEN_SIGNUP`; 503 when passkey auth is not configured, or when
/// today's new-account cap or the open-ceremony cap is reached.
#[instrument(name = "auth_register_start", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn start_registration(State(auth): State<AuthContext>) -> Result<Json<CeremonyStarted>, FileHostError> {
	let relying_party = auth.relying_party()?;
	if !auth.signups_open().await? {
		return Err(FileHostError::SignupClosed);
	}
	if !auth.signups_have_room(now()) {
		return Err(FileHostError::ServiceOverloaded);
	}
	let user_handle = random_user_handle();
	let (options, state) = relying_party
		.start_passkey_registration(user_handle, PRODUCT_NAME, PRODUCT_NAME, None)
		.map_err(FileHostError::upstream)?;
	open(
		&auth,
		Ceremony::Register {
			state,
			user_handle,
			subject: None,
		},
		passkey::registration_options(&options)?,
	)
}

/// `POST /auth/register/finish`: verify the new passkey, create the account,
/// and sign it in.
///
/// A new account gets a random subject, the owner's included: which account
/// is the owner's is read from the `account` table (`auth::owner`), never
/// from the id. Whether this one may be created is decided in the statement
/// that creates it (`auth_repo::Admission`), so two first registrations
/// racing cannot both land.
///
/// # Errors
/// 422 for an unknown or expired ceremony, or a passkey that does not
/// verify; 403 (`signup_closed`) once the box has its owner's account,
/// unless `AUTH_OPEN_SIGNUP`; 409 for a passkey already registered; 503 as
/// for `start`.
#[instrument(name = "auth_register_finish", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn finish_registration(State(auth): State<AuthContext>, Json(request): Json<FinishRegistration>) -> Result<WithCookie<SessionView>, FileHostError> {
	let relying_party = auth.relying_party()?;
	let Ceremony::Register {
		state,
		user_handle,
		subject: None,
	} = take(&auth, &request.ceremony)?
	else {
		return Err(stale_ceremony());
	};
	let verified = relying_party.finish_passkey_registration(&request.credential, &state).map_err(|_| unverified())?;

	let subject = new_account_subject();
	let now = now();
	if !auth.take_signup(now) {
		return Err(FileHostError::ServiceOverloaded);
	}
	let created = auth
		.repository()
		.create_account(&subject, user_handle.as_bytes(), &passkey::for_storage(verified)?, auth.admission())
		.await
		.map_err(already_registered)?;
	if !created {
		return Err(FileHostError::SignupClosed);
	}
	start_session(&auth, &subject, now).await
}

/// `POST /auth/sign-in/start`: begin a username-less sign-in.
///
/// # Errors
/// 503 when passkey auth is not configured or the open-ceremony cap is
/// reached.
#[instrument(name = "auth_sign_in_start", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn start_sign_in(State(auth): State<AuthContext>) -> Result<Json<CeremonyStarted>, FileHostError> {
	let (options, state) = auth.relying_party()?.start_discoverable_authentication().map_err(FileHostError::upstream)?;
	open(&auth, Ceremony::SignIn { state }, passkey::sign_in_options(options)?)
}

/// `POST /auth/sign-in/finish`: verify the passkey's signature and sign in.
///
/// # Errors
/// 401 when the passkey belongs to no account or does not verify; 422 for an
/// unknown or expired ceremony.
#[instrument(name = "auth_sign_in_finish", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn finish_sign_in(State(auth): State<AuthContext>, Json(request): Json<FinishSignIn>) -> Result<WithCookie<SessionView>, FileHostError> {
	let relying_party = auth.relying_party()?;
	let Ceremony::SignIn { state } = take(&auth, &request.ceremony)? else {
		return Err(stale_ceremony());
	};
	let (user_handle, _) = relying_party
		.identify_discoverable_authentication(&request.credential)
		.map_err(|_| FileHostError::Unauthorized)?;

	let repository = auth.repository();
	let subject = repository.subject_for_user_handle(user_handle.as_bytes()).await?.ok_or(FileHostError::Unauthorized)?;
	let mut passkeys = repository
		.passkeys(&subject)
		.await?
		.iter()
		.map(passkey::from_storage)
		.collect::<Result<Vec<Passkey>, _>>()?;
	let keys: Vec<DiscoverableKey> = passkeys.iter().map(DiscoverableKey::from).collect();
	let result = relying_party
		.finish_discoverable_authentication(&request.credential, state, &keys)
		.map_err(|_| FileHostError::Unauthorized)?;

	if result.needs_update() {
		for key in &mut passkeys {
			if key.update_credential(&result) == Some(true) {
				repository.update_passkey(&subject, &passkey::for_storage(key.clone())?).await?;
			}
		}
	}
	start_session(&auth, &subject, now()).await
}

/// `POST /auth/passkeys/start`: begin adding another passkey to the signed-in
/// account, e.g. on a device outside the first passkey's sync ecosystem.
///
/// # Errors
/// 401 without a session; 409 when the account already holds the most
/// passkeys it may; 503 as for sign-in.
#[instrument(name = "auth_add_passkey_start", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn start_adding_passkey(State(auth): State<AuthContext>, BrowserSubject(subject): BrowserSubject) -> Result<Json<CeremonyStarted>, FileHostError> {
	let relying_party = auth.relying_party()?;
	let repository = auth.repository();
	let user_handle = repository.user_handle(subject.as_str()).await?.ok_or(FileHostError::Unauthorized)?;
	let user_handle = Uuid::from_slice(&user_handle).map_err(FileHostError::upstream)?;
	let held: Vec<CredentialID> = repository
		.passkeys(subject.as_str())
		.await?
		.into_iter()
		.map(|stored| CredentialID::from(stored.credential_id))
		.collect();
	if i64::try_from(held.len())? >= MAX_PASSKEYS_PER_SUBJECT {
		return Err(too_many_passkeys());
	}
	let (options, state) = relying_party
		.start_passkey_registration(user_handle, PRODUCT_NAME, PRODUCT_NAME, Some(held))
		.map_err(FileHostError::upstream)?;
	open(
		&auth,
		Ceremony::Register {
			state,
			user_handle,
			subject: Some(subject.as_str().to_owned()),
		},
		passkey::registration_options(&options)?,
	)
}

/// `POST /auth/passkeys/finish`: verify and store the added passkey.
///
/// # Errors
/// 401 without a session; 422 for an unknown, expired or someone else's
/// ceremony, or a passkey that does not verify; 409 for a passkey already
/// registered or an account at its passkey cap.
#[instrument(name = "auth_add_passkey_finish", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn finish_adding_passkey(
	State(auth): State<AuthContext>,
	BrowserSubject(subject): BrowserSubject,
	Json(request): Json<FinishRegistration>,
) -> Result<Json<Value>, FileHostError> {
	let relying_party = auth.relying_party()?;
	let Ceremony::Register { state, subject: Some(owner), .. } = take(&auth, &request.ceremony)? else {
		return Err(stale_ceremony());
	};
	if owner != subject.as_str() {
		return Err(stale_ceremony());
	}
	let verified = relying_party.finish_passkey_registration(&request.credential, &state).map_err(|_| unverified())?;
	match auth
		.repository()
		.add_passkey(subject.as_str(), &passkey::for_storage(verified)?)
		.await
		.map_err(already_registered)?
	{
		AddPasskey::Added => Ok(Json(Value::Object(Map::new()))),
		AddPasskey::AtCapacity => Err(too_many_passkeys()),
		AddPasskey::NoAccount => Err(FileHostError::Unauthorized),
	}
}

/// `GET /auth/session`: is this browser signed in, and until when?
///
/// Also where a session slides: past the half of its lifetime, it is
/// extended to a full one and the cookie is re-issued, when the request
/// comes from a trusted origin (`AuthContext::may_renew`). The app calls this
/// when it opens, so a session lasts as long as the app keeps being used.
///
/// # Errors
/// 401 (clearing the cookie) without a live session, and for every session
/// while sessions are off (`AuthContext::sessions_enabled`).
#[instrument(name = "auth_session", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn session(State(auth): State<AuthContext>, headers: HeaderMap) -> Result<Response, FileHostError> {
	let Some((token, carrier)) = SessionToken::from_headers(&headers).filter(|_| auth.sessions_enabled()) else {
		return Ok(signed_out(FileHostError::Unauthorized));
	};
	let repository = auth.repository();
	let now = now();
	let Some(live) = repository.live_session(&token.hash(carrier), now).await? else {
		return Ok(signed_out(FileHostError::Unauthorized));
	};
	auth.tag_if_unmarked_phone(&token.hash(carrier), carrier, &live).await?;

	let ttl = auth.session_ttl_seconds();
	// Reporting is open to any GET; extending is not (`AuthContext::may_renew`).
	if live.expires_at - now < ttl / 2 && auth.may_renew(&headers) {
		let expires_at = now + ttl;
		repository.extend_session(&token.hash(carrier), expires_at).await?;
		if carrier == Carrier::Cookie {
			return Ok(with_cookie(token.set_cookie(ttl), expires_at).into_response());
		}
		return Ok(Json(SessionView { expires_at: expires_at * 1_000 }).into_response());
	}
	Ok(
		Json(SessionView {
			expires_at: live.expires_at * 1_000,
		})
		.into_response(),
	)
}

/// `POST /auth/sign-out`: end this browser's session, or a paired phone's
/// (unpairing it). Succeeds without one, so a client can always call it.
///
/// # Errors
/// 403 from an untrusted origin (`auth::csrf`); 500 for a storage failure.
#[instrument(name = "auth_sign_out", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn sign_out(State(auth): State<AuthContext>, method: Method, headers: HeaderMap) -> Result<Response, FileHostError> {
	// No `SubjectId` here, so the origin check its extractor makes is made
	// directly: a sibling page must not be able to sign this browser out.
	auth.check_origin(&method, &headers)?;
	if let Some((token, carrier)) = SessionToken::from_headers(&headers) {
		auth.repository().end_session(&token.hash(carrier)).await?;
	}
	Ok(signed_out(Json(Value::Object(Map::new()))))
}

/// `POST /auth/pairing/start`: a one-time code that pairs a phone.
///
/// The code pairs to this account and is open for [`PAIRING_TTL_SECONDS`];
/// asking again replaces it. A browser's passkey session only: a phone
/// cannot pair another.
///
/// # Errors
/// 401 without a session; 403 for a phone's token; 503 when too many codes
/// are open.
#[instrument(name = "auth_pairing_start", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn start_pairing(State(auth): State<AuthContext>, BrowserSubject(subject): BrowserSubject) -> Result<Json<PairingStarted>, FileHostError> {
	show_code(&auth, &subject, Pairs::Phone)
}

/// `POST /auth/desk/start`: a one-time code that pairs the account's desk, and
/// no phone. A browser's passkey session only.
///
/// # Errors
/// As [`start_pairing`]'s.
#[instrument(name = "auth_desk_start", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn start_desk(State(auth): State<AuthContext>, BrowserSubject(subject): BrowserSubject) -> Result<Json<PairingStarted>, FileHostError> {
	show_code(&auth, &subject, Pairs::Desk)
}

fn show_code(auth: &AuthContext, subject: &SubjectId, pairs: Pairs) -> Result<Json<PairingStarted>, FileHostError> {
	let code = auth.pairings().open(subject.as_str(), pairs, Instant::now()).ok_or(FileHostError::ServiceOverloaded)?;
	Ok(Json(PairingStarted {
		code: code.expose().to_owned(),
		expires_at: (now() + PAIRING_TTL_SECONDS) * 1_000,
	}))
}

/// The subject an open code pairs `pairs` to, taking it.
///
/// # Errors
/// 422 for a code that is malformed, unknown, expired, already used or for
/// something else.
fn redeem(auth: &AuthContext, typed: &str, pairs: Pairs) -> Result<String, FileHostError> {
	PairingCode::typed(typed)
		.and_then(|code| auth.pairings().take(&code, pairs, Instant::now()))
		.ok_or_else(|| FileHostError::unprocessable_entity([("code", "unknown or expired; ask for a new one")]))
}

/// `POST /auth/pairing/finish`: trade an open code for a phone's own session.
///
/// From a native client only: a request a browser page sent is refused
/// before the code is read (`auth::csrf::from_a_page`). The code is taken and
/// its session made under one hold against deletion, so a sign-out
/// everywhere or an account deletion lands wholly before or after it.
///
/// The phone's session says it is a phone's and the UTC day it paired. No
/// browser sign-in ever ends it (`auth_repo::MAX_PHONES_PER_SUBJECT`).
///
/// # Errors
/// 403 from a browser page; 422 for a code that is malformed, unknown,
/// expired or already used; 401 when the account was deleted while the code
/// was open; 409 when the account already has the most paired phones it may
/// (the code is used up: sign a phone out and ask for another); 503 while
/// passkey auth is off, since no session could be used.
#[instrument(name = "auth_pairing_finish", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn finish_pairing(State(auth): State<AuthContext>, headers: HeaderMap, Json(request): Json<FinishPairing>) -> Result<Json<DeviceSession>, FileHostError> {
	auth.relying_party()?;
	if crate::auth::csrf::from_a_page(&headers) {
		return Err(FileHostError::Forbidden);
	}
	// Checked before the code is taken, so a name that is refused leaves the
	// code open to try again.
	let label = phone_label(request.label.as_deref())?;
	let _hold = auth.hold_against_deletion().await;
	let subject = redeem(&auth, &request.code, Pairs::Phone)?;
	let now = now();
	let token = SessionToken::mint();
	let expires_at = now + auth.session_ttl_seconds();
	let pairing_id = new_pairing_id();
	match auth
		.repository()
		.pair_phone(
			&subject,
			&NewPhone {
				token_hash: &token.hash(Carrier::Bearer),
				pairing_id: &pairing_id,
				paired_on: &utc_day(now),
				label: label.as_deref(),
				scope: &new_pairing_id(),
			},
			expires_at,
			now,
		)
		.await?
	{
		PairPhone::Paired { scope } => Ok(Json(DeviceSession {
			token: token.encoded(),
			expires_at: expires_at * 1_000,
			phone_id: URL_SAFE_NO_PAD.encode(pairing_id),
			account: URL_SAFE_NO_PAD.encode(scope),
		})),
		PairPhone::AtCapacity => Err(FileHostError::Conflict("this account already has the most paired phones it may; sign one out first")),
		PairPhone::NoAccount => Err(FileHostError::Unauthorized),
	}
}

/// What the desk sends to pair: the code a signed-in browser shows.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FinishDesk {
	pub code: String,
}

/// The desk's session, handed over once.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeskSession {
	pub token: String,
	pub expires_at: i64,
}

/// The account's desk, as its owner sees it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeskView {
	/// When its session ends (ms since the epoch), or null with none paired.
	pub expires_at: Option<i64>,
}

/// `POST /auth/desk/finish`: trade an open code from `/auth/desk/start` for
/// the desk's own session, in place of any desk the account had
/// (paulgsc/some-ui#4659). Taken as `finish_pairing` takes a phone's.
///
/// # Errors
/// 403 from a browser page; 422 for a code that is malformed, unknown,
/// expired, already used or a phone's; 401 when the account was deleted while
/// the code was open; 503 while passkey auth is off.
#[instrument(name = "auth_desk_finish", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn finish_desk(State(auth): State<AuthContext>, headers: HeaderMap, Json(request): Json<FinishDesk>) -> Result<Json<DeskSession>, FileHostError> {
	auth.relying_party()?;
	if crate::auth::csrf::from_a_page(&headers) {
		return Err(FileHostError::Forbidden);
	}
	let _hold = auth.hold_against_deletion().await;
	let subject = redeem(&auth, &request.code, Pairs::Desk)?;
	let token = SessionToken::mint();
	let expires_at = now() + auth.session_ttl_seconds();
	if !auth.repository().pair_desk(&subject, &token.desk_hash(), expires_at).await? {
		return Err(FileHostError::Unauthorized);
	}
	Ok(Json(DeskSession {
		token: token.encoded(),
		expires_at: expires_at * 1_000,
	}))
}

/// `GET /auth/desk`: whether the account has a desk paired, and until when. A
/// browser's passkey session only.
///
/// # Errors
/// 401 without a session; 403 for a phone's token.
#[instrument(name = "auth_desk", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn desk(State(auth): State<AuthContext>, BrowserSubject(subject): BrowserSubject) -> Result<Json<DeskView>, FileHostError> {
	let expires_at = auth.repository().desk_expiry(subject.as_str(), now()).await?;
	Ok(Json(DeskView {
		expires_at: expires_at.map(|at| at * 1_000),
	}))
}

/// `DELETE /auth/desk`: unpair the account's desk. Its next request is `401`.
/// A browser's passkey session only.
///
/// # Errors
/// 401 without a session; 403 for a phone's token or from an untrusted
/// origin; 404 with none paired.
#[instrument(name = "auth_unpair_desk", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn unpair_desk(State(auth): State<AuthContext>, BrowserSubject(subject): BrowserSubject) -> Result<Json<Value>, FileHostError> {
	if !auth.repository().end_desk(subject.as_str()).await? {
		return Err(FileHostError::NotFound);
	}
	Ok(Json(Value::Object(Map::new())))
}

/// `GET /auth/phones`: the phones paired with this account, each with the
/// day it paired, when its session last renewed and how it is running. A
/// browser's passkey session only.
///
/// # Errors
/// 401 without a session; 403 for a phone's token.
#[instrument(name = "auth_phones", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn phones(State(auth): State<AuthContext>, BrowserSubject(subject): BrowserSubject) -> Result<Json<PhonesView>, FileHostError> {
	let ttl = auth.session_ttl_seconds();
	let now = now();
	let phones = auth
		.repository()
		.phones(subject.as_str(), now)
		.await?
		.into_iter()
		.map(|phone| {
			let running = phone.running.map(|running| -> Result<Value, FileHostError> {
				let mut body: Value = serde_json::from_str(&running.body)?;
				body["changedOn"] = Value::String(running.changed_on);
				if let Some(left) = running.left {
					body["oldest"] = serde_json::from_str(&left.oldest)?;
					body["openedOn"] = Value::String(left.opened_on);
				}
				Ok(body)
			});
			Ok(PhoneView {
				phone_id: URL_SAFE_NO_PAD.encode(phone.pairing_id),
				paired_on: phone.paired_on,
				label: phone.label,
				running: running.transpose()?,
				// Never later than now: a term shortened since the phone renewed
				// would otherwise put its renewal in the future.
				renewed_at: (phone.expires_at - ttl).min(now) * 1_000,
				expires_at: phone.expires_at * 1_000,
			})
		})
		.collect::<Result<_, FileHostError>>()?;
	Ok(Json(PhonesView { phones }))
}

/// `DELETE /auth/phones/:id`: sign one paired phone out. Its next request is
/// `401`, as after its own sign-out. A browser's passkey session only.
///
/// # Errors
/// 401 without a session; 403 for a phone's token or from an untrusted
/// origin; 404 for an id that names none of this account's phones.
#[instrument(name = "auth_sign_out_phone", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn sign_out_phone(
	State(auth): State<AuthContext>,
	BrowserSubject(subject): BrowserSubject,
	Path(phone_id): Path<String>,
) -> Result<Json<Value>, FileHostError> {
	let Ok(pairing_id) = URL_SAFE_NO_PAD.decode(phone_id) else {
		return Err(FileHostError::NotFound);
	};
	if !auth.repository().end_phone(subject.as_str(), &pairing_id, now()).await? {
		return Err(FileHostError::NotFound);
	}
	Ok(Json(Value::Object(Map::new())))
}

/// `PATCH /auth/phones/:id`: name one paired phone, or clear its name. A
/// browser's passkey session only.
///
/// # Errors
/// 401 without a session; 403 for a phone's token or from an untrusted
/// origin; 404 for an id that names none of this account's phones; 422 for
/// a name that is too long or holds a character [`unseen`] refuses.
#[instrument(name = "auth_rename_phone", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn rename_phone(
	State(auth): State<AuthContext>,
	BrowserSubject(subject): BrowserSubject,
	Path(phone_id): Path<String>,
	Json(request): Json<RenamePhone>,
) -> Result<Json<Value>, FileHostError> {
	let Some(label) = request.label else {
		return Err(FileHostError::unprocessable_entity([("label", "required; send null to clear it")]));
	};
	let label = phone_label(label.as_deref())?;
	let Ok(pairing_id) = URL_SAFE_NO_PAD.decode(phone_id) else {
		return Err(FileHostError::NotFound);
	};
	if !auth.repository().rename_phone(subject.as_str(), &pairing_id, label.as_deref(), now()).await? {
		return Err(FileHostError::NotFound);
	}
	Ok(Json(Value::Object(Map::new())))
}

/// A phone's name as the owner typed it, bounded: trimmed, `None` when
/// blank, at most [`MAX_PHONE_LABEL_CHARS`] characters, and nothing
/// invisible that changes how it reads ([`unseen`]): a newline, an escape, a
/// bidi override or a zero-width character would reach every screen that
/// lists it, and could make one name pass for another.
///
/// # Errors
/// 422 for a name that is too long or holds a character [`unseen`] refuses.
fn phone_label(typed: Option<&str>) -> Result<Option<String>, FileHostError> {
	let Some(label) = typed.map(str::trim).filter(|label| !label.is_empty()) else {
		return Ok(None);
	};
	if label.chars().count() > MAX_PHONE_LABEL_CHARS {
		return Err(FileHostError::unprocessable_entity([("label", "at most 40 characters")]));
	}
	if label.chars().any(unseen) {
		return Err(FileHostError::unprocessable_entity([(
			"label",
			"no control, bidi, zero-width space or line-separator characters",
		)]));
	}
	Ok(Some(label.to_owned()))
}

/// Characters a name may not hold: control characters (Cc), line and
/// paragraph separators (Zl, Zp), and the format characters (Cf) a name
/// could hide in or turn around: soft hyphen, Arabic letter mark, Mongolian
/// vowel separator, zero-width space, directional marks, embeddings,
/// overrides and isolates, word joiner and invisible operators, the
/// byte-order mark and the interlinear annotation characters.
///
/// Not every Cf character. The zero-width joiner and non-joiner (U+200D,
/// U+200C) stay allowed: emoji sequences ("👩‍💻") and scripts such as Persian
/// and the Indic ones need them in ordinary words. So do emoji tag sequences
/// (U+E0020–E007F, the flags of England, Scotland and Wales). Only the owner
/// writes a name and only the owner reads it, so the list stops at what
/// could make a name read as another.
fn unseen(c: char) -> bool {
	c.is_control()
		|| matches!(
			c,
			'\u{AD}'
				| '\u{61C}' | '\u{180E}'
				| '\u{200B}' | '\u{200E}'
				| '\u{200F}' | '\u{2028}'..='\u{202E}'
				| '\u{2060}'..='\u{206F}'
				| '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
		)
}

/// The UTC day `unix_seconds` falls on, `YYYY-MM-DD`: all a phone keeps of
/// when it paired.
pub(crate) fn utc_day(unix_seconds: i64) -> String {
	chrono::DateTime::from_timestamp(unix_seconds, 0).unwrap_or_default().format("%Y-%m-%d").to_string()
}

/// `POST /auth/sign-out-everywhere`: end every session this account holds,
/// paired phones' and its desk's included, and close its open pairing code.
///
/// Under the exclusive hold account deletion takes, so a pairing being
/// started or redeemed lands wholly before it (and is ended) or after it
/// (and finds no session, or no code).
///
/// # Errors
/// 401 without a session.
#[instrument(name = "auth_sign_out_everywhere", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn sign_out_everywhere(State(auth): State<AuthContext>, subject: SubjectId) -> Result<Response, FileHostError> {
	// This request's own hold goes first, or the exclusive hold below would
	// wait for it forever.
	let subject = subject.release();
	let _exclusive = auth.exclude_requests().await;
	auth.pairings().forget(&subject);
	auth.repository().end_all_sessions(&subject).await?;
	Ok(signed_out(Json(Value::Object(Map::new()))))
}

/// `DELETE /auth/account`: delete the account and everything stored for it.
///
/// One transaction over every table in [`SUBJECT_SCOPED_TABLES`], the same
/// list the privacy schema test holds every per-person table to, so nothing
/// the account owned outlives it. The passkeys go with it: they no longer
/// open anything.
///
/// # Errors
/// 401 without a session.
#[instrument(name = "auth_delete_account", skip_all, fields(otel.kind = "server"))]
pub(crate) async fn delete_account(State(auth): State<AuthContext>, BrowserSubject(subject): BrowserSubject) -> Result<Response, FileHostError> {
	// This request's own hold goes first, or the exclusive hold below would
	// wait for it forever.
	let subject = subject.release();
	delete_subject(&auth, &subject).await?;
	Ok(signed_out(Json(Value::Object(Map::new()))))
}

/// Delete every row `subject` owns, once no request acting for a subject is
/// still running (`AuthContext::exclude_requests`), then write the ring
/// marker afresh without its asks. A write such a request
/// makes either lands first and is deleted here, or comes after a session
/// lookup that finds nothing.
pub(crate) async fn delete_subject(auth: &AuthContext, subject: &str) -> Result<(), FileHostError> {
	let _exclusive = auth.exclude_requests().await;
	auth.pairings().forget(subject);
	let mut tx = auth.pool().begin().await?;
	for (table, _) in SUBJECT_SCOPED_TABLES {
		// Table names come from a constant list, never from a request.
		let statement = String::from("DELETE FROM ") + table + " WHERE subject_id = ?1";
		sqlx::query(sqlx::AssertSqlSafe(statement)).bind(subject).execute(&mut *tx).await?;
	}
	tx.commit().await?;
	// The ring marker named the subject's Rust Rounds asks by stamp; written
	// afresh, it names none of them (paulgsc/server#1584).
	crate::routine_ring::ring(auth.pool()).await;
	Ok(())
}

/// A new browser session for `subject`, set as the session cookie. A phone's
/// session is made by `finish_pairing` instead (`AuthRepository::pair_phone`).
///
/// # Errors
/// 401 when the account was deleted while the sign-in was in flight; 500 for
/// a storage failure.
async fn start_session(auth: &AuthContext, subject: &str, now: i64) -> Result<WithCookie<SessionView>, FileHostError> {
	let token = SessionToken::mint();
	let ttl = auth.session_ttl_seconds();
	let expires_at = now + ttl;
	if !auth.repository().create_session(&token.hash(Carrier::Cookie), subject, expires_at, now).await? {
		return Err(FileHostError::Unauthorized);
	}
	Ok(with_cookie(token.set_cookie(ttl), expires_at))
}

const fn with_cookie(set_cookie: HeaderValue, expires_at: i64) -> WithCookie<SessionView> {
	(AppendHeaders([(SET_COOKIE, set_cookie)]), Json(SessionView { expires_at: expires_at * 1_000 }))
}

fn signed_out(body: impl IntoResponse) -> Response {
	(AppendHeaders([(SET_COOKIE, clear_cookie())]), body).into_response()
}

fn open(auth: &AuthContext, ceremony: Ceremony, options: Value) -> Result<Json<CeremonyStarted>, FileHostError> {
	let id = auth.ceremonies().open(ceremony, Instant::now()).ok_or(FileHostError::ServiceOverloaded)?;
	Ok(Json(CeremonyStarted {
		ceremony: URL_SAFE_NO_PAD.encode(id),
		options,
	}))
}

fn take(auth: &AuthContext, ceremony: &str) -> Result<Ceremony, FileHostError> {
	URL_SAFE_NO_PAD
		.decode(ceremony)
		.ok()
		.and_then(|bytes| CeremonyId::try_from(bytes).ok())
		.and_then(|id| auth.ceremonies().take(&id, Instant::now()))
		.ok_or_else(stale_ceremony)
}

/// The WebAuthn `user.id` for a new account: 16 random bytes. The library
/// types it as a UUID; nothing reads it as one.
fn random_user_handle() -> Uuid {
	let mut bytes = [0_u8; 16];
	rand::rng().fill_bytes(&mut bytes);
	Uuid::from_bytes(bytes)
}

fn stale_ceremony() -> FileHostError {
	FileHostError::unprocessable_entity([("ceremony", "unknown or expired; start again")])
}

fn unverified() -> FileHostError {
	FileHostError::unprocessable_entity([("credential", "the passkey could not be verified")])
}

const fn too_many_passkeys() -> FileHostError {
	FileHostError::Conflict("this account already holds the most passkeys it may")
}

fn already_registered(err: sqlx::Error) -> FileHostError {
	if err.as_database_error().is_some_and(sqlx::error::DatabaseError::is_unique_violation) {
		FileHostError::Conflict("this passkey is already registered")
	} else {
		FileHostError::Sqlite(err)
	}
}

#[cfg(test)]
mod tests {
	//! Real passkey ceremonies against the real routes: a software
	//! authenticator signs what the server challenges, over the router the
	//! server serves. Nothing here fakes a verification.

	use crate::auth::{
		cookie::{Carrier, SessionToken, SESSION_COOKIE},
		AuthContext,
	};
	use crate::subject::{SubjectId, SUBJECT_SCOPED_TABLES};
	use axum::{
		body::Body,
		http::{header::COOKIE, header::SET_COOKIE, Method, Request, StatusCode},
		routing::get,
		Router,
	};
	use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
	use serde_json::{json, Value};
	use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
	use tower::ServiceExt;
	use webauthn_authenticator_rs::{softpasskey::SoftPasskey, WebauthnAuthenticator};
	use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse, Url};

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

	type Authenticator = WebauthnAuthenticator<SoftPasskey>;

	/// A signed-in browser: its session cookie, and the passkey it holds.
	struct Browser {
		cookie: String,
		user_handle: Vec<u8>,
		credential_id: String,
	}

	/// How many rows `table` holds for `subject`.
	async fn rows_of(pool: &SqlitePool, table: &'static str, subject: &str) -> i64 {
		// Safe: `'static`, so `table` is a name this file writes.
		sqlx::query_scalar(sqlx::AssertSqlSafe(String::from("SELECT COUNT(*) FROM ") + table + " WHERE subject_id = ?1"))
			.bind(subject)
			.fetch_one(pool)
			.await
			.unwrap()
	}

	async fn pool() -> SqlitePool {
		let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		MIGRATOR.run(&pool).await.unwrap();
		pool
	}

	/// The auth routes, plus one subject-scoped probe that answers with the
	/// subject the extractor resolved.
	fn app(auth: AuthContext) -> Router {
		// A throwaway probe, not a served route, so it is not on a RouteTable.
		#[allow(clippy::disallowed_methods)]
		let probe = Router::new().route("/whoami", get(|subject: SubjectId| async move { subject.as_str().to_owned() }));
		crate::routes::auth::auth::<AuthContext>().into_table_router().merge(probe).with_state(auth)
	}

	fn authenticator() -> Authenticator {
		WebauthnAuthenticator::new(SoftPasskey::new(true))
	}

	fn origin() -> Url {
		Url::parse("https://app.test").unwrap()
	}

	async fn call(app: &Router, method: Method, path: &str, cookie: Option<&str>, body: Option<Value>) -> (StatusCode, Option<String>, Value) {
		call_with(app, method, path, cookie, body, &[]).await
	}

	async fn call_with(app: &Router, method: Method, path: &str, cookie: Option<&str>, body: Option<Value>, headers: &[(&str, &str)]) -> (StatusCode, Option<String>, Value) {
		let mut request = Request::builder().method(method).uri(path);
		for (name, value) in headers {
			request = request.header(*name, *value);
		}
		if let Some(cookie) = cookie {
			request = request.header(COOKIE, cookie);
		}
		let request = match body {
			Some(body) => request.header("content-type", "application/json").body(Body::from(body.to_string())),
			None => request.body(Body::empty()),
		}
		.unwrap();
		let response = app.clone().oneshot(request).await.unwrap();
		let status = response.status();
		let set_cookie = response.headers().get(SET_COOKIE).map(|value| value.to_str().unwrap().to_owned());
		let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
		let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
		(status, set_cookie, body)
	}

	/// `name=value` from a `Set-Cookie`, ready to send back.
	fn cookie_pair(set_cookie: &str) -> String {
		set_cookie.split(';').next().unwrap().to_owned()
	}

	/// The software authenticator cannot store a discoverable credential, so
	/// it is asked for an ordinary one. What the server verifies is the same.
	fn for_soft_authenticator(mut options: Value) -> CreationChallengeResponse {
		let selection = options.pointer_mut("/publicKey/authenticatorSelection").unwrap().as_object_mut().unwrap();
		selection.insert(String::from("requireResidentKey"), json!(false));
		selection.insert(String::from("residentKey"), json!("discouraged"));
		serde_json::from_value(options).unwrap()
	}

	async fn create_passkey(app: &Router, authenticator: &mut Authenticator, path: &str, cookie: Option<&str>) -> (StatusCode, Option<String>, Value, Vec<u8>, String) {
		let (status, _, started) = call(app, Method::POST, &(String::from(path) + "/start"), cookie, None).await;
		assert_eq!(status, StatusCode::OK, "{started}");
		let user_handle = URL_SAFE_NO_PAD.decode(started["options"]["publicKey"]["user"]["id"].as_str().unwrap()).unwrap();
		let credential = authenticator.do_registration(origin(), for_soft_authenticator(started["options"].clone())).unwrap();
		let credential = serde_json::to_value(&credential).unwrap();
		let credential_id = credential["id"].as_str().unwrap().to_owned();
		let body = json!({ "ceremony": started["ceremony"], "credential": credential });
		let (status, set_cookie, finished) = call(app, Method::POST, &(String::from(path) + "/finish"), cookie, Some(body)).await;
		(status, set_cookie, finished, user_handle, credential_id)
	}

	async fn register(app: &Router, authenticator: &mut Authenticator) -> Browser {
		let (status, set_cookie, body, user_handle, credential_id) = create_passkey(app, authenticator, "/auth/register", None).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert!(body["expiresAt"].as_i64().unwrap() > 0);
		Browser {
			cookie: cookie_pair(&set_cookie.unwrap()),
			user_handle,
			credential_id,
		}
	}

	/// A username-less sign-in. A real authenticator finds its own
	/// credential and returns its user handle; the software one needs the
	/// credential named, and the test supplies the user handle, which is
	/// not part of what the authenticator signs.
	async fn sign_in(app: &Router, authenticator: &mut Authenticator, credential_id: &str, user_handle: &[u8]) -> (StatusCode, Option<String>, Value) {
		let (status, _, started) = call(app, Method::POST, "/auth/sign-in/start", None, None).await;
		assert_eq!(status, StatusCode::OK);
		assert!(
			started["options"]["publicKey"]["allowCredentials"].as_array().unwrap().is_empty(),
			"sign-in names no account"
		);
		let mut options = started["options"].clone();
		options["publicKey"]["allowCredentials"] = json!([{ "type": "public-key", "id": credential_id }]);
		let options: RequestChallengeResponse = serde_json::from_value(options).unwrap();
		let credential = authenticator.do_authentication(origin(), options).unwrap();
		let mut credential = serde_json::to_value(&credential).unwrap();
		credential["response"]["userHandle"] = json!(URL_SAFE_NO_PAD.encode(user_handle));
		call(
			app,
			Method::POST,
			"/auth/sign-in/finish",
			None,
			Some(json!({ "ceremony": started["ceremony"], "credential": credential })),
		)
		.await
	}

	async fn whoami(app: &Router, cookie: &str) -> (StatusCode, Value) {
		let (status, _, body) = call(app, Method::GET, "/whoami", Some(cookie), None).await;
		(status, body)
	}

	/// The `Authorization` header a paired phone sends.
	fn bearer(token: &str) -> String {
		String::from("Bearer ") + token
	}

	async fn whoami_as_phone(app: &Router, token: &str) -> (StatusCode, Value) {
		let (status, _, body) = call_with(app, Method::GET, "/whoami", None, None, &[("authorization", &bearer(token))]).await;
		(status, body)
	}

	/// Pair a phone from a signed-in browser: the code it was shown, and the
	/// token the phone got for it.
	async fn pair(app: &Router, cookie: &str) -> (String, String) {
		let (status, _, started) = call(app, Method::POST, "/auth/pairing/start", Some(cookie), None).await;
		assert_eq!(status, StatusCode::OK, "{started}");
		let code = started["code"].as_str().unwrap().to_owned();
		let (status, set_cookie, finished) = call(app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": code }))).await;
		assert_eq!(status, StatusCode::OK, "{finished}");
		assert!(set_cookie.is_none(), "a phone is handed its token, never a cookie");
		assert!(finished["expiresAt"].as_i64().unwrap() > 0);
		(code, finished["token"].as_str().unwrap().to_owned())
	}

	#[tokio::test]
	async fn registration_options_ask_for_nothing_identifying() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let (_, _, first) = call(&app, Method::POST, "/auth/register/start", None, None).await;
		let (_, _, second) = call(&app, Method::POST, "/auth/register/start", None, None).await;
		let options = &first["options"]["publicKey"];

		assert_eq!(options["attestation"], "none", "invariant 7: no authenticator model");
		assert_eq!(options["authenticatorSelection"]["residentKey"], "required", "sign-in names no account");
		assert_eq!(options["authenticatorSelection"]["requireResidentKey"], true);
		assert_eq!(options["authenticatorSelection"]["userVerification"], "required");
		assert_eq!(options["user"]["name"], "Some UI");
		assert_eq!(options["user"]["displayName"], "Some UI");
		let user_handle = URL_SAFE_NO_PAD.decode(options["user"]["id"].as_str().unwrap()).unwrap();
		assert_eq!(user_handle.len(), 16, "invariant 7: user.id is random bytes");
		assert_ne!(options["user"]["id"], second["options"]["publicKey"]["user"]["id"]);
		assert_eq!(options["rp"]["id"], "app.test");
	}

	/// The owner's box: the first account is the only one, with a random
	/// subject like any other (the pre-auth `subject-local` rows are nobody's
	/// now that the claim is retired, #510), and once it exists sign-up is
	/// closed: `start` refuses before a ceremony opens, and a `finish` whose
	/// ceremony was opened before the first account landed refuses in the
	/// statement that would create the second, so no half-made account and no
	/// session is left. Sign-in stays open, and a `legacyClaim` an older app
	/// still sends is ignored.
	#[tokio::test]
	async fn the_first_account_closes_sign_up() {
		let pool = pool().await;
		let app = app(AuthContext::for_tests_closed(pool.clone()));
		let mut phone = authenticator();

		// A ceremony opened while the box was still unowned.
		let (status, _, raced) = call(&app, Method::POST, "/auth/register/start", None, None).await;
		assert_eq!(status, StatusCode::OK);
		let raced_credential = authenticator().do_registration(origin(), for_soft_authenticator(raced["options"].clone())).unwrap();

		let owner = register(&app, &mut phone).await;
		let (status, subject) = whoami(&app, &owner.cookie).await;
		assert_eq!(status, StatusCode::OK);
		assert!(subject.as_str().unwrap().starts_with("subject-") && subject != "subject-local", "{subject}");
		assert_eq!(
			crate::auth::owner::owner(&pool).await.unwrap().subject(),
			subject.as_str(),
			"the only account is the owner's"
		);

		let (status, _, body) = call(&app, Method::POST, "/auth/register/start", None, None).await;
		assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
		assert_eq!(body["error"]["code"], "signup_closed");

		let body = json!({ "ceremony": raced["ceremony"], "credential": serde_json::to_value(&raced_credential).unwrap(), "legacyClaim": "ignored" });
		let (status, set_cookie, body) = call(&app, Method::POST, "/auth/register/finish", None, Some(body)).await;
		assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
		assert_eq!(body["error"]["code"], "signup_closed");
		assert!(set_cookie.is_none());
		let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM account").fetch_one(&pool).await.unwrap();
		let passkeys: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM passkey").fetch_one(&pool).await.unwrap();
		assert_eq!((accounts, passkeys), (1, 1), "the refused registration wrote nothing");

		let (status, _, _) = sign_in(&app, &mut phone, &owner.credential_id, &owner.user_handle).await;
		assert_eq!(status, StatusCode::OK, "the owner's passkey still signs in");
		let (status, _, _) = call(&app, Method::POST, "/auth/sign-in/start", None, None).await;
		assert_eq!(status, StatusCode::OK);
	}

	/// Deleting the only account reopens sign-up: the next account is the
	/// owner's.
	#[tokio::test]
	async fn deleting_the_only_account_reopens_sign_up() {
		let pool = pool().await;
		let app = app(AuthContext::for_tests_closed(pool.clone()));
		let first = register(&app, &mut authenticator()).await;
		assert_eq!(call(&app, Method::DELETE, "/auth/account", Some(&first.cookie), None).await.0, StatusCode::OK);
		assert_eq!(crate::auth::owner::owner(&pool).await.unwrap(), crate::auth::owner::Owner::NoAccount);

		let second = register(&app, &mut authenticator()).await;
		let (_, subject) = whoami(&app, &second.cookie).await;
		assert_eq!(crate::auth::owner::owner(&pool).await.unwrap().subject(), subject.as_str());
	}

	#[tokio::test]
	async fn a_sibling_origin_cannot_sign_a_browser_out() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let sibling = [("origin", "https://evil.app.test"), ("sec-fetch-site", "same-site")];

		for path in ["/auth/sign-out-everywhere", "/auth/sign-out"] {
			let (status, set_cookie, _) = call_with(&app, Method::POST, path, Some(&browser.cookie), None, &sibling).await;
			assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
			assert!(set_cookie.is_none(), "{path}");
		}
		assert_eq!(whoami(&app, &browser.cookie).await.0, StatusCode::OK, "still signed in");

		let own = [("origin", "https://app.test"), ("sec-fetch-site", "same-site")];
		let (status, _, _) = call_with(&app, Method::POST, "/auth/sign-out-everywhere", Some(&browser.cookie), None, &own).await;
		assert_eq!(status, StatusCode::OK, "the app's own origin may");
	}

	#[tokio::test]
	async fn a_stored_passkey_keeps_no_attestation_and_no_transports() {
		let pool = pool().await;
		let app = app(AuthContext::for_tests(pool.clone(), 100));
		register(&app, &mut authenticator()).await;

		let stored: String = sqlx::query_scalar("SELECT passkey FROM passkey").fetch_one(&pool).await.unwrap();
		let stored: Value = serde_json::from_str(&stored).unwrap();
		assert_eq!(stored["cred"]["attestation_format"], "none");
		assert_eq!(stored["cred"]["attestation"], json!({ "data": "None", "metadata": "None" }));
		assert_eq!(stored["cred"]["transports"], Value::Null);
	}

	#[tokio::test]
	async fn signing_out_ends_the_session_and_the_passkey_signs_back_in_to_the_same_account() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let mut authenticator = authenticator();
		let browser = register(&app, &mut authenticator).await;
		let (_, subject) = whoami(&app, &browser.cookie).await;

		let (status, set_cookie, _) = call(&app, Method::POST, "/auth/sign-out", Some(&browser.cookie), None).await;
		assert_eq!(status, StatusCode::OK);
		assert!(set_cookie.unwrap().contains("Max-Age=0"), "the browser is told to drop the cookie");
		assert_eq!(whoami(&app, &browser.cookie).await.0, StatusCode::UNAUTHORIZED, "the old cookie opens nothing");

		let (status, set_cookie, body) = sign_in(&app, &mut authenticator, &browser.credential_id, &browser.user_handle).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		let cookie = cookie_pair(&set_cookie.unwrap());
		assert_ne!(cookie, browser.cookie, "a new session, not the old one back");
		assert_eq!(whoami(&app, &cookie).await, (StatusCode::OK, subject));
	}

	#[tokio::test]
	async fn a_passkey_cannot_sign_in_to_an_account_it_does_not_belong_to() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let mut mine = authenticator();
		let me = register(&app, &mut mine).await;
		let other = register(&app, &mut authenticator()).await;

		// My passkey's signature, presented under the other account's handle.
		let (status, set_cookie, _) = sign_in(&app, &mut mine, &me.credential_id, &other.user_handle).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert!(set_cookie.is_none());

		let (status, _, _) = sign_in(&app, &mut mine, &me.credential_id, &[9; 16]).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED, "an unknown user handle opens nothing");
	}

	#[tokio::test]
	async fn a_ceremony_is_finished_once() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let (_, _, started) = call(&app, Method::POST, "/auth/register/start", None, None).await;
		let credential = authenticator().do_registration(origin(), for_soft_authenticator(started["options"].clone())).unwrap();
		let body = json!({ "ceremony": started["ceremony"], "credential": serde_json::to_value(&credential).unwrap() });

		assert_eq!(call(&app, Method::POST, "/auth/register/finish", None, Some(body.clone())).await.0, StatusCode::OK);
		let (status, set_cookie, _) = call(&app, Method::POST, "/auth/register/finish", None, Some(body)).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "a replay finds no ceremony");
		assert!(set_cookie.is_none());
	}

	#[tokio::test]
	async fn without_a_live_session_every_subject_scoped_route_answers_401() {
		let app = app(AuthContext::for_tests(pool().await, 100));

		let (status, _, _) = call(&app, Method::GET, "/whoami", None, None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED, "no fallback subject");
		let forged = String::from(SESSION_COOKIE) + "=" + &URL_SAFE_NO_PAD.encode([0_u8; 32]);
		assert_eq!(whoami(&app, &forged).await.0, StatusCode::UNAUTHORIZED);

		let (status, set_cookie, _) = call(&app, Method::GET, "/auth/session", Some(&forged), None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert!(set_cookie.unwrap().contains("Max-Age=0"), "a dead cookie is cleared");
		for path in ["/auth/passkeys/start", "/auth/sign-out-everywhere"] {
			assert_eq!(call(&app, Method::POST, path, None, None).await.0, StatusCode::UNAUTHORIZED, "{path}");
		}
		assert_eq!(call(&app, Method::DELETE, "/auth/account", None, None).await.0, StatusCode::UNAUTHORIZED);
	}

	/// A server restarted with `AUTH_ENABLED=false` keeps the `auth_session`
	/// rows it issued while auth was on. None of them may open anything: not a
	/// subject-scoped route, and not `/auth/session`, which would renew it.
	#[tokio::test]
	async fn with_auth_off_a_session_issued_while_it_was_on_opens_nothing() {
		let pool = pool().await;
		let browser = register(&app(AuthContext::for_tests(pool.clone(), 100)), &mut authenticator()).await;
		let off = app(AuthContext::unconfigured_for_tests(pool));

		assert_eq!(whoami(&off, &browser.cookie).await.0, StatusCode::UNAUTHORIZED);
		let (status, set_cookie, _) = call(&off, Method::GET, "/auth/session", Some(&browser.cookie), None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert!(set_cookie.unwrap().contains("Max-Age=0"), "and the cookie is cleared");
	}

	#[tokio::test]
	async fn a_session_reports_when_it_ends_and_slides_past_its_halfway_point() {
		let pool = pool().await;
		let app = app(AuthContext::for_tests(pool.clone(), 100));
		let browser = register(&app, &mut authenticator()).await;

		let (status, set_cookie, body) = call(&app, Method::GET, "/auth/session", Some(&browser.cookie), None).await;
		assert_eq!(status, StatusCode::OK);
		assert!(set_cookie.is_none(), "a fresh session is not re-issued");
		let expires_at = body["expiresAt"].as_i64().unwrap();

		// Age the session to a week left of thirty days.
		let week_left = crate::auth::now() + 7 * 86_400;
		sqlx::query("UPDATE auth_session SET expires_at = ?1").bind(week_left).execute(&pool).await.unwrap();
		let (status, set_cookie, body) = call(&app, Method::GET, "/auth/session", Some(&browser.cookie), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(cookie_pair(&set_cookie.unwrap()), browser.cookie, "the same session, re-issued for a full term");
		assert!(body["expiresAt"].as_i64().unwrap() >= expires_at);
	}

	#[tokio::test]
	async fn an_added_passkey_opens_the_same_account() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let (_, subject) = whoami(&app, &browser.cookie).await;
		let mut laptop = authenticator();

		let (status, set_cookie, body, user_handle, credential_id) = create_passkey(&app, &mut laptop, "/auth/passkeys", Some(&browser.cookie)).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		assert!(set_cookie.is_none(), "adding a passkey does not start a session");
		assert_eq!(user_handle, browser.user_handle, "the new passkey carries the account's user handle");

		let (status, set_cookie, _) = sign_in(&app, &mut laptop, &credential_id, &user_handle).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(whoami(&app, &cookie_pair(&set_cookie.unwrap())).await, (StatusCode::OK, subject));
	}

	#[tokio::test]
	async fn adding_a_passkey_needs_the_session_that_started_it() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let me = register(&app, &mut authenticator()).await;
		let other = register(&app, &mut authenticator()).await;

		let (_, _, started) = call(&app, Method::POST, "/auth/passkeys/start", Some(&me.cookie), None).await;
		let credential = authenticator().do_registration(origin(), for_soft_authenticator(started["options"].clone())).unwrap();
		let body = json!({ "ceremony": started["ceremony"], "credential": serde_json::to_value(&credential).unwrap() });
		let (status, _, _) = call(&app, Method::POST, "/auth/passkeys/finish", Some(&other.cookie), Some(body)).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "another account cannot finish my ceremony");
	}

	#[tokio::test]
	async fn signing_out_everywhere_ends_every_session_of_that_account_only() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let mut phone = authenticator();
		let first = register(&app, &mut phone).await;
		let (_, set_cookie, _) = sign_in(&app, &mut phone, &first.credential_id, &first.user_handle).await;
		let second = cookie_pair(&set_cookie.unwrap());
		let stranger = register(&app, &mut authenticator()).await;

		assert_eq!(call(&app, Method::POST, "/auth/sign-out-everywhere", Some(&first.cookie), None).await.0, StatusCode::OK);
		assert_eq!(whoami(&app, &first.cookie).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(whoami(&app, &second).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(whoami(&app, &stranger.cookie).await.0, StatusCode::OK);
	}

	#[tokio::test]
	async fn a_paired_phone_acts_for_the_account_that_asked_with_a_code_used_once() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let (_, subject) = whoami(&app, &browser.cookie).await;

		// A page cannot redeem a code itself: refused, and the code is kept
		// for the native client it is meant for.
		let (_, _, started) = call(&app, Method::POST, "/auth/pairing/start", Some(&browser.cookie), None).await;
		for page in [[("origin", "https://app.test")], [("sec-fetch-site", "same-origin")]] {
			let (status, _, _) = call_with(&app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": started["code"] })), &page).await;
			assert_eq!(status, StatusCode::FORBIDDEN);
		}
		let (status, _, _) = call(&app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": started["code"] }))).await;
		assert_eq!(status, StatusCode::OK, "the refused code still pairs a native client");

		let (code, token) = pair(&app, &browser.cookie).await;
		assert_eq!(whoami_as_phone(&app, &token).await, (StatusCode::OK, subject));

		let (status, _, _) = call(&app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": code }))).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "a used code pairs nothing");
		let (status, _, _) = call(&app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": "00000000" }))).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		let (status, _, _) = call(&app, Method::POST, "/auth/pairing/start", None, None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED, "only a signed-in account can ask for a code");
	}

	#[tokio::test]
	async fn unpairing_or_signing_out_everywhere_ends_a_phones_session() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;

		let (_, token) = pair(&app, &browser.cookie).await;
		let phone = bearer(&token);
		assert_eq!(
			call_with(&app, Method::POST, "/auth/sign-out", None, None, &[("authorization", &phone)]).await.0,
			StatusCode::OK
		);
		assert_eq!(whoami_as_phone(&app, &token).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(whoami(&app, &browser.cookie).await.0, StatusCode::OK, "unpairing leaves the browser signed in");

		let (_, token) = pair(&app, &browser.cookie).await;
		assert_eq!(call(&app, Method::POST, "/auth/sign-out-everywhere", Some(&browser.cookie), None).await.0, StatusCode::OK);
		assert_eq!(whoami_as_phone(&app, &token).await.0, StatusCode::UNAUTHORIZED);
	}

	/// Pair a phone and return its token and the id `GET /auth/phones`
	/// lists it by.
	async fn pair_with_id(app: &Router, cookie: &str) -> (String, String) {
		let (_, _, started) = call(app, Method::POST, "/auth/pairing/start", Some(cookie), None).await;
		let (status, _, finished) = call(app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": started["code"] }))).await;
		assert_eq!(status, StatusCode::OK, "{finished}");
		(finished["token"].as_str().unwrap().to_owned(), finished["phoneId"].as_str().unwrap().to_owned())
	}

	/// some-ui#3197: every phone an account pairs learns the same `account`,
	/// so a phone paired again (after a reinstall) keeps what it knows home
	/// holds; it is neither a phone's id nor anything a session carries.
	#[tokio::test]
	async fn every_pairing_of_an_account_answers_the_same_account() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let finish = |code: Value| {
			let app = app.clone();
			async move { call(&app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": code }))).await.2 }
		};
		let (_, _, first) = call(&app, Method::POST, "/auth/pairing/start", Some(&browser.cookie), None).await;
		let first = finish(first["code"].clone()).await;
		let (_, _, second) = call(&app, Method::POST, "/auth/pairing/start", Some(&browser.cookie), None).await;
		let second = finish(second["code"].clone()).await;

		let account = first["account"].as_str().unwrap();
		assert_eq!(URL_SAFE_NO_PAD.decode(account).unwrap().len(), 16, "16 random bytes");
		assert_eq!(second["account"].as_str(), Some(account));
		assert_ne!(first["phoneId"], second["phoneId"], "each phone its own id");
		assert_ne!(first["phoneId"].as_str(), Some(account));
		assert_eq!(first.as_object().unwrap().len(), 4, "token, expiresAt, phoneId and account: {first}");
	}

	async fn listed_phones(app: &Router, cookie: &str) -> Vec<Value> {
		let (status, _, body) = call(app, Method::GET, "/auth/phones", Some(cookie), None).await;
		assert_eq!(status, StatusCode::OK, "{body}");
		body["phones"].as_array().unwrap().clone()
	}

	/// some-ui#3092: the owner lists their phones, by an id that is no token
	/// and no token hash, with the day each paired.
	#[tokio::test]
	async fn a_browser_lists_its_paired_phones_and_never_their_tokens() {
		let pool = pool().await;
		let app = app(AuthContext::for_tests(pool.clone(), 100));
		let browser = register(&app, &mut authenticator()).await;
		assert!(listed_phones(&app, &browser.cookie).await.is_empty());

		let (first_token, first_id) = pair_with_id(&app, &browser.cookie).await;
		let (second_token, second_id) = pair_with_id(&app, &browser.cookie).await;
		let today = chrono::Utc::now().format("%Y-%m-%d").to_string();

		let phones = listed_phones(&app, &browser.cookie).await;
		let ids: Vec<&str> = phones.iter().map(|phone| phone["phoneId"].as_str().unwrap()).collect();
		assert_eq!(ids.len(), 2);
		assert!(ids.contains(&first_id.as_str()) && ids.contains(&second_id.as_str()));
		for phone in &phones {
			assert_eq!(phone["pairedOn"], json!(today));
			assert!(phone["renewedAt"].as_i64().unwrap() < phone["expiresAt"].as_i64().unwrap());
			assert_eq!(phone["label"], Value::Null, "unnamed until the owner names it");
			assert_eq!(phone.as_object().unwrap().len(), 5, "only phoneId, pairedOn, label, renewedAt and expiresAt: {phone}");
		}

		// Nothing listed is, or contains, a token or a stored token hash.
		let listed = Value::Array(phones).to_string();
		let hashes: Vec<Vec<u8>> = sqlx::query_scalar("SELECT token_hash FROM auth_session").fetch_all(&pool).await.unwrap();
		for secret in [first_token, second_token].into_iter().chain(hashes.iter().map(|hash| URL_SAFE_NO_PAD.encode(hash))) {
			assert!(!listed.contains(&secret), "the list leaks a token or its hash");
		}
	}

	#[tokio::test]
	async fn only_a_browser_session_lists_or_signs_out_phones() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let (token, id) = pair_with_id(&app, &browser.cookie).await;
		let phone = [("authorization", bearer(&token))];
		let phone: Vec<(&str, &str)> = phone.iter().map(|(name, value)| (*name, value.as_str())).collect();

		assert_eq!(call(&app, Method::GET, "/auth/phones", None, None).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(call_with(&app, Method::GET, "/auth/phones", None, None, &phone).await.0, StatusCode::FORBIDDEN);
		let path = String::from("/auth/phones/") + &id;
		assert_eq!(call_with(&app, Method::DELETE, &path, None, None, &phone).await.0, StatusCode::FORBIDDEN);
		let sibling = [("origin", "https://evil.app.test")];
		assert_eq!(
			call_with(&app, Method::DELETE, &path, Some(&browser.cookie), None, &sibling).await.0,
			StatusCode::FORBIDDEN,
			"a sibling page cannot sign a phone out"
		);
		assert_eq!(whoami_as_phone(&app, &token).await.0, StatusCode::OK, "the phone is still paired");
	}

	#[tokio::test]
	async fn a_browser_signs_one_phone_out_and_leaves_the_others() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let other = register(&app, &mut authenticator()).await;
		let (gone, gone_id) = pair_with_id(&app, &browser.cookie).await;
		let (kept, kept_id) = pair_with_id(&app, &browser.cookie).await;

		let path = String::from("/auth/phones/") + &gone_id;
		assert_eq!(
			call(&app, Method::DELETE, &path, Some(&other.cookie), None).await.0,
			StatusCode::NOT_FOUND,
			"not another account's phone"
		);
		assert_eq!(call(&app, Method::DELETE, &path, Some(&browser.cookie), None).await.0, StatusCode::OK);
		assert_eq!(whoami_as_phone(&app, &gone).await.0, StatusCode::UNAUTHORIZED);
		assert_eq!(whoami_as_phone(&app, &kept).await.0, StatusCode::OK);
		assert_eq!(
			call(&app, Method::DELETE, &path, Some(&browser.cookie), None).await.0,
			StatusCode::NOT_FOUND,
			"already signed out"
		);
		assert_eq!(
			call(&app, Method::DELETE, "/auth/phones/not-base64!", Some(&browser.cookie), None).await.0,
			StatusCode::NOT_FOUND
		);
		let listed: Vec<Value> = listed_phones(&app, &browser.cookie).await;
		assert_eq!(listed.len(), 1);
		assert_eq!(listed[0]["phoneId"], json!(kept_id));
	}

	/// The owner, 2026-11-17: "yes, let me name each phone too". A name is
	/// set while pairing or from the list, and is only what they typed.
	#[tokio::test]
	async fn the_owner_names_a_phone_while_pairing_and_renames_it_from_the_list() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let other = register(&app, &mut authenticator()).await;

		// A refused name leaves the code open.
		let (_, _, started) = call(&app, Method::POST, "/auth/pairing/start", Some(&browser.cookie), None).await;
		for refused in [json!("x".repeat(41)), json!("line\nbreak"), json!("bell\u{7}")] {
			let body = json!({ "code": started["code"], "label": refused });
			assert_eq!(call(&app, Method::POST, "/auth/pairing/finish", None, Some(body)).await.0, StatusCode::UNPROCESSABLE_ENTITY);
		}
		let body = json!({ "code": started["code"], "label": "  Kitchen Pixel  " });
		let (status, _, finished) = call(&app, Method::POST, "/auth/pairing/finish", None, Some(body)).await;
		assert_eq!(status, StatusCode::OK, "{finished}");
		let id = finished["phoneId"].as_str().unwrap().to_owned();
		assert_eq!(listed_phones(&app, &browser.cookie).await[0]["label"], json!("Kitchen Pixel"), "trimmed");

		let path = String::from("/auth/phones/") + &id;
		let rename = |label: Value| Some(json!({ "label": label }));
		assert_eq!(
			call(&app, Method::PATCH, &path, Some(&browser.cookie), rename(json!("é".repeat(40)))).await.0,
			StatusCode::OK,
			"40 characters, not bytes"
		);
		assert_eq!(listed_phones(&app, &browser.cookie).await[0]["label"], json!("é".repeat(40)));
		assert_eq!(
			call(&app, Method::PATCH, &path, Some(&browser.cookie), rename(json!("tab\there"))).await.0,
			StatusCode::UNPROCESSABLE_ENTITY
		);
		for hidden in ["evil\u{202E}gnp", "zero\u{200B}width", "\u{200B}", "para\u{2029}graph", "soft\u{AD}hyphen"] {
			assert_eq!(
				call(&app, Method::PATCH, &path, Some(&browser.cookie), rename(json!(hidden))).await.0,
				StatusCode::UNPROCESSABLE_ENTITY,
				"{hidden:?}"
			);
		}
		assert_eq!(
			call(&app, Method::PATCH, &path, Some(&browser.cookie), Some(json!({}))).await.0,
			StatusCode::UNPROCESSABLE_ENTITY,
			"an empty body is no clear"
		);
		let (_, _, refused) = call(&app, Method::PATCH, &path, Some(&browser.cookie), Some(json!({}))).await;
		assert!(refused.to_string().contains("label"), "the refusal names the missing field: {refused}");
		for joined in ["👩\u{200D}💻 work", "می\u{200C}خواهم"] {
			assert_eq!(
				call(&app, Method::PATCH, &path, Some(&browser.cookie), rename(json!(joined))).await.0,
				StatusCode::OK,
				"a joiner is part of ordinary text: {joined:?}"
			);
			assert_eq!(listed_phones(&app, &browser.cookie).await[0]["label"], json!(joined));
		}
		assert_eq!(
			call(&app, Method::PATCH, &path, Some(&other.cookie), rename(json!("Mine"))).await.0,
			StatusCode::NOT_FOUND,
			"not another account's phone"
		);
		assert_eq!(call(&app, Method::PATCH, &path, Some(&browser.cookie), rename(json!("   "))).await.0, StatusCode::OK);
		assert_eq!(listed_phones(&app, &browser.cookie).await[0]["label"], Value::Null, "a blank name clears it");
		assert_eq!(call(&app, Method::PATCH, &path, Some(&browser.cookie), rename(json!("Desk"))).await.0, StatusCode::OK);
		assert_eq!(call(&app, Method::PATCH, &path, Some(&browser.cookie), rename(Value::Null)).await.0, StatusCode::OK);
		assert_eq!(listed_phones(&app, &browser.cookie).await[0]["label"], Value::Null, "null clears it");

		let token = finished["token"].as_str().unwrap();
		let phone = [("authorization", bearer(token))];
		let phone: Vec<(&str, &str)> = phone.iter().map(|(name, value)| (*name, value.as_str())).collect();
		assert_eq!(
			call_with(&app, Method::PATCH, &path, None, rename(json!("Phone")), &phone).await.0,
			StatusCode::FORBIDDEN,
			"a phone cannot rename itself"
		);
	}

	/// some-ui#3092: "keep phone pairings past 32". Browser sign-ins past the
	/// browser cap end browsers, never a phone.
	#[tokio::test]
	async fn a_phone_stays_paired_past_the_browser_session_cap() {
		let auth = AuthContext::for_tests(pool().await, 100);
		let app = app(auth.clone());
		let browser = register(&app, &mut authenticator()).await;
		let (_, subject) = whoami(&app, &browser.cookie).await;
		let (token, _) = pair_with_id(&app, &browser.cookie).await;

		// Every new browser session expires after the phone's, so the old cap
		// would have ended the phone first.
		let now = crate::auth::now();
		for n in 0..=auth_repo::MAX_SESSIONS_PER_SUBJECT {
			let hash = SessionToken::mint().hash(Carrier::Cookie);
			assert!(auth
				.repository()
				.create_session(&hash, subject.as_str().unwrap(), now + 10 * 86_400 * 365 + n, now)
				.await
				.unwrap());
		}
		assert_eq!(whoami_as_phone(&app, &token).await.0, StatusCode::OK, "the phone outlived 33 browser sign-ins");
		assert_eq!(whoami(&app, &browser.cookie).await.0, StatusCode::UNAUTHORIZED, "the browser closest to expiring ended");
	}

	#[tokio::test]
	async fn a_pairing_past_the_phone_cap_is_refused_and_ends_no_phone() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let mut tokens = Vec::new();
		for _ in 0..auth_repo::MAX_PHONES_PER_SUBJECT {
			tokens.push(pair_with_id(&app, &browser.cookie).await.0);
		}
		let (_, _, started) = call(&app, Method::POST, "/auth/pairing/start", Some(&browser.cookie), None).await;
		let (status, _, _) = call(&app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": started["code"] }))).await;
		assert_eq!(status, StatusCode::CONFLICT);
		for token in &tokens {
			assert_eq!(whoami_as_phone(&app, token).await.0, StatusCode::OK);
		}
	}

	/// A phone paired before rows said what they are is a plain session row.
	/// The first time its bearer token is read, it is marked a phone, with no
	/// day, and from then on listed and spared by the browser cap.
	#[tokio::test]
	async fn a_phone_paired_before_rows_said_so_is_found_out_on_its_next_request() {
		let auth = AuthContext::for_tests(pool().await, 100);
		let app = app(auth.clone());
		let browser = register(&app, &mut authenticator()).await;
		let (_, subject) = whoami(&app, &browser.cookie).await;

		let token = SessionToken::mint();
		let now = crate::auth::now();
		assert!(auth
			.repository()
			.create_session(&token.hash(Carrier::Bearer), subject.as_str().unwrap(), now + 3_600, now)
			.await
			.unwrap());
		assert!(listed_phones(&app, &browser.cookie).await.is_empty(), "not known to be a phone yet");

		assert_eq!(whoami_as_phone(&app, &token.encoded()).await.0, StatusCode::OK);
		let listed = listed_phones(&app, &browser.cookie).await;
		assert_eq!(listed.len(), 1);
		assert_eq!(listed[0]["pairedOn"], Value::Null, "the day it paired was never kept");
	}

	#[tokio::test]
	async fn a_phones_token_cannot_add_a_passkey_pair_another_phone_or_delete_the_account() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let (_, token) = pair(&app, &browser.cookie).await;
		let phone = bearer(&token);

		for (method, path) in [
			(Method::POST, "/auth/passkeys/start"),
			(Method::POST, "/auth/pairing/start"),
			(Method::DELETE, "/auth/account"),
		] {
			let (status, _, _) = call_with(&app, method.clone(), path, None, None, &[("authorization", &phone)]).await;
			assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
			// Nor by passing it off as a browser's cookie: it opens no session there.
			let as_cookie = String::from(SESSION_COOKIE) + "=" + &token;
			let (status, _, _) = call(&app, method, path, Some(&as_cookie), None).await;
			assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}, as a cookie");
		}
		assert_eq!(whoami(&app, &browser.cookie).await.0, StatusCode::OK, "the account is still there");
		let browser_token = browser.cookie.split_once('=').unwrap().1;
		assert_eq!(
			whoami_as_phone(&app, browser_token).await.0,
			StatusCode::UNAUTHORIZED,
			"and a browser's token is no phone's"
		);
	}

	#[tokio::test]
	async fn signing_out_everywhere_closes_a_code_not_yet_used() {
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		let (_, _, started) = call(&app, Method::POST, "/auth/pairing/start", Some(&browser.cookie), None).await;

		assert_eq!(call(&app, Method::POST, "/auth/sign-out-everywhere", Some(&browser.cookie), None).await.0, StatusCode::OK);
		let (status, _, _) = call(&app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": started["code"] }))).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "no session appears after the account ended them all");
	}

	#[tokio::test]
	async fn a_phones_session_slides_without_a_cookie() {
		let pool = pool().await;
		let app = app(AuthContext::for_tests(pool.clone(), 100));
		let browser = register(&app, &mut authenticator()).await;
		let (_, token) = pair(&app, &browser.cookie).await;
		let week_left = crate::auth::now() + 7 * 86_400;
		sqlx::query("UPDATE auth_session SET expires_at = ?1").bind(week_left).execute(&pool).await.unwrap();

		let (status, set_cookie, body) = call_with(&app, Method::GET, "/auth/session", None, None, &[("authorization", &bearer(&token))]).await;
		assert_eq!(status, StatusCode::OK);
		assert!(set_cookie.is_none(), "nothing is set in a cookie for a phone");
		assert!(body["expiresAt"].as_i64().unwrap() > week_left * 1_000, "but its session is extended");
	}

	#[tokio::test]
	async fn a_sibling_page_cannot_keep_a_session_alive() {
		let pool = pool().await;
		let app = app(AuthContext::for_tests(pool.clone(), 100));
		let browser = register(&app, &mut authenticator()).await;
		let week_left = crate::auth::now() + 7 * 86_400;
		sqlx::query("UPDATE auth_session SET expires_at = ?1").bind(week_left).execute(&pool).await.unwrap();

		// What an `<img src=…/auth/session>` on a sibling origin sends: the
		// cookie, `Sec-Fetch-Site: same-site`, and no `Origin`.
		let image = [("sec-fetch-site", "same-site")];
		let (status, set_cookie, _) = call_with(&app, Method::GET, "/auth/session", Some(&browser.cookie), None, &image).await;
		assert_eq!(status, StatusCode::OK, "it may still read that the session is live");
		assert!(set_cookie.is_none(), "but not re-issue it");
		let stored: i64 = sqlx::query_scalar("SELECT expires_at FROM auth_session").fetch_one(&pool).await.unwrap();
		assert_eq!(stored, week_left, "or extend it");

		let own = [("sec-fetch-site", "same-origin")];
		let (_, set_cookie, _) = call_with(&app, Method::GET, "/auth/session", Some(&browser.cookie), None, &own).await;
		assert!(set_cookie.is_some(), "the app itself still slides it");
	}

	#[tokio::test]
	async fn a_write_already_in_flight_does_not_outlive_the_account_it_was_for() {
		use std::sync::Arc;
		use tokio::sync::Notify;

		let pool = pool().await;
		let resolved = Arc::new(Notify::new());
		let go = Arc::new(Notify::new());
		// A subject-scoped write that stalls between resolving its subject
		// and writing, which is where a deletion could otherwise slip in.
		let write = {
			let (pool, resolved, go) = (pool.clone(), Arc::clone(&resolved), Arc::clone(&go));
			move |subject: SubjectId| async move {
				resolved.notify_one();
				go.notified().await;
				sqlx::query("INSERT INTO presence_leases (subject_id, context_key, observed_at) VALUES (?1, 'k', 'now')")
					.bind(subject.as_str())
					.execute(&pool)
					.await
					.unwrap();
			}
		};
		// A throwaway probe, not a served route, so it is not on a RouteTable.
		#[allow(clippy::disallowed_methods)]
		let probe = Router::new().route("/write", axum::routing::post(write));
		let app = crate::routes::auth::auth::<AuthContext>()
			.into_table_router()
			.merge(probe)
			.with_state(AuthContext::for_tests(pool.clone(), 100));
		let browser = register(&app, &mut authenticator()).await;

		let in_flight = tokio::spawn({
			let (app, cookie) = (app.clone(), browser.cookie.clone());
			async move { call(&app, Method::POST, "/write", Some(&cookie), None).await }
		});
		resolved.notified().await;
		let deletion = tokio::spawn({
			let (app, cookie) = (app.clone(), browser.cookie.clone());
			async move { call(&app, Method::DELETE, "/auth/account", Some(&cookie), None).await }
		});
		tokio::time::sleep(std::time::Duration::from_millis(50)).await;
		assert!(!deletion.is_finished(), "the deletion waits for the write it would otherwise race");

		go.notify_one();
		assert_eq!(in_flight.await.unwrap().0, StatusCode::OK);
		assert_eq!(deletion.await.unwrap().0, StatusCode::OK);
		let leftover: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM presence_leases").fetch_one(&pool).await.unwrap();
		assert_eq!(leftover, 0, "the write landed first, so the deletion took it too");
		let (status, _, _) = call(&app, Method::POST, "/write", Some(&browser.cookie), None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED, "and a write after it finds no session");
	}

	// A row in every other scoped table, each binding the subject as `?1`.
	// The test below seeds them so that "deleted mine, kept theirs" is a
	// claim about all of them, and not only about the ones it happened to
	// fill: an empty table passes both halves.
	const OTHER_SCOPED_ROWS: &[&str] = &[
		"INSERT INTO engagement_charge (subject_id, class, level, as_of) VALUES (?1, 0, 0.5, 'now')",
		"INSERT INTO engagement_gate (subject_id, eligible_at) VALUES (?1, 'now')",
		"INSERT INTO intervention_log (subject_id, action_kind, action, decided_at) VALUES (?1, 'k', '{}', 'now')",
		"INSERT INTO activity_outcome (subject_id, session_id, activity_id, block_index, started_at, ended_at, planned_ms, elapsed_ms, outcome)
		 VALUES (?1, 's-' || ?1, 'a', 0, 't0', 't1', 1000, 900, 'completed')",
		"INSERT INTO push_subscriptions (endpoint, subject_id, p256dh, auth, consented_at, created_at)
		 VALUES ('https://push.example.test/' || ?1, ?1, 'p', 'a', 'now', 'now')",
		"INSERT INTO aph_entry (subject_id, entry_id, revision, day, checkpoint, plain, body, written_at) VALUES (?1, 'e', 1, 'd', NULL, 0, '{}', 'now')",
		"INSERT INTO aph_settings (subject_id, revision, body, written_at) VALUES (?1, 1, '{}', 'now')",
		"INSERT INTO jobs_event (subject_id, event_id, at, body, written_at) VALUES (?1, 'e', 'now', '{}', 'now')",
		"INSERT INTO session_note (subject_id, kind, note_key, revision, body, sha256, written_at) VALUES (?1, 'paths', 'k', 1, '{}', 's', 'now')",
		"INSERT INTO korean_entry (subject_id, kind, entry_key, revision, body, sha256, written_at) VALUES (?1, 'set', 'k', 1, '{}', 's', 'now')",
		"INSERT INTO leetype_session_event (subject_id, session_id, event_id, at, type, body, written_at) VALUES (?1, 's', 'e', 'now', 'parked', '{}', 'now')",
		"INSERT INTO studio_sitting_event (subject_id, sitting_id, event_id, at, type, kind, body, written_at) VALUES (?1, 's', 'e', 'now', 'page_hidden', 'record', '{}', 'now')",
		"INSERT INTO studio_friction (subject_id, report_id, sitting_id, at, how, body, written_at) VALUES (?1, 'f', 's', 'now', 'smooth', '{}', 'now')",
		"INSERT INTO app_event (subject_id, event_id, family, at, body, written_at) VALUES (?1, 'e', 'outcome', 'now', '{}', 'now')",
		"INSERT INTO study_note (subject_id, kind, note_id, body, sha256, stored_at) VALUES (?1, 'leetype', 'n', '{}', 's', 'now')",
		"INSERT INTO mailbox_item (subject_id, folder, name, seq, sha256, size, body, pulled_at) VALUES (?1, 'brief', 'n', 1, 's', 2, x'7b7d', 'now')",
		"INSERT INTO mailbox_outgoing (subject_id, folder, name, sha256, body, filed_at) VALUES (?1, 'decisions', 'n', 's', x'7b7d', 'now')",
		"INSERT INTO mailbox_handed (subject_id, folder, name, answer, handed_at) VALUES (?1, 'decisions', 'n', 'added', 'now')",
		"INSERT INTO mailbox_archive (subject_id, folder, name, seq, sha256, size, put_at, body, kept_at) VALUES (?1, 'brief', 'n', 1, 's', 2, 'then', x'7b7d', 'now')",
		"INSERT INTO mailbox_archive_answer (subject_id, folder, name, answer, answered_at) VALUES (?1, 'reflection', 'n', 'archived', 'now')",
		"INSERT INTO mailbox_transcript (subject_id, note_id, model, n, filed_at) VALUES (?1, 'n', 'm', 1, 'now')",
		"INSERT INTO mailbox_leetype_log (subject_id, session_id, through, n, decided_at) VALUES (?1, 's', 1, 1, 'now')",
		"INSERT INTO voice_note (subject_id, note_id, of_kind, of_ref, recorded_at, content_type, size, sha256, stored_at) VALUES (?1, 'n', 'reflection', 'r', 'then', 'audio/webm', 1, 's', 'now')",
		"INSERT INTO voice_note_audio (subject_id, note_id, body) VALUES (?1, 'n', x'00')",
		"INSERT INTO game_bite (subject_id, note_id, how, live_strip, watching, started_at, mode, catalog_version) VALUES (?1, 'n', 'said-first', '', 1, 'then', 'light', 1)",
		"INSERT INTO bite_match (subject_id, note_id, scenario_id, method, engine_version, matched_at) VALUES (?1, 'n', NULL, 'no-scenario', 2, 'now')",
		"INSERT INTO bite_mapping (subject_id, note_id, scenario_id, proposed_by, catalog_version, engine_version, mapped_at) VALUES (?1, 'n', 'in.sack', 'shot-writer', 1, 2, 'now')",
		"INSERT INTO voice_transcript (subject_id, note_id, model, engine, attempt, outcome, duration_ms, took_ms, heard_at)
		 VALUES (?1, 'n', 'm', 'e', 1, 'silent', 1, 1, 'now')",
		"INSERT INTO voice_transcript_word (subject_id, note_id, model, word_index, text, start_ms, end_ms) VALUES (?1, 'n', 'm', 0, 'w', 0, 1)",
		"INSERT INTO voice_transcript_verdict (subject_id, note_id, model, attempt, rule, verdict, reasons, judged_at) VALUES (?1, 'n', 'm', 1, 'r', 'nothing_said', '', 'now')",
		"INSERT INTO voice_note_attention (subject_id, note_id, n, act, model, attempt, rule, acted_at) VALUES (?1, 'n', 1, 'kept', 'm', 1, 'r', 'now')",
		"INSERT INTO voice_note_hear_again_supersedes (subject_id, note_id, model, n) VALUES (?1, 'n', 'm', 1)",
		"INSERT INTO voice_note_fast_track (subject_id, note_id, n, act, acted_at) VALUES (?1, 'n', 1, 'fast', 'now')",
		"INSERT INTO stage_want (waiter, waiter_key, stage, subject_id, item_key) VALUES ('cards_essays', 'e', 'transcriber', ?1, 'n')",
		"INSERT INTO jobs_notice_device (subject_id, token, registered_at, runs_since) VALUES (?1, 't', 'now', 'now')",
		"INSERT INTO jobs_notice_sent (subject_id, kind, name, said, devices, at) VALUES (?1, 'run', 'r', 'picks', 1, 'now')",
		"INSERT INTO rust_round (subject_id, id, body, content_hash, received_at) VALUES (?1, 'r', '{}', 'h', 'now')",
		"INSERT INTO rust_week_sent (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w46', 'now', '{}', 'now')",
		"INSERT INTO rust_week_draft (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w47', 'now', '{}', 'now')",
		"INSERT INTO rust_week_final (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w46', 'now', '{}', 'now')",
		"INSERT INTO interview_week_draft (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w48', 'now', '{}', 'now')",
		"INSERT INTO interview_week_final (subject_id, week_id, sent_at, body, received_at) VALUES (?1, '2026-w47', 'now', '{}', 'now')",
		"INSERT INTO rust_week_paste (subject_id, week_id, at, text, note_id, received_at) VALUES (?1, '2026-w46', 'now', 'e', NULL, 'now')",
		"INSERT INTO rust_essay_video_link (subject_id, week_id, youtube_id, recorded_at) VALUES (?1, '2026-w46', 'dQw4w9WgXcQ', 'now')",
		// A cards essay is no one's; its withdrawal for a deleted take is the
		// take's subject's. One essay each, keyed plain by the subject's hex.
		"INSERT INTO cards_essay (essay_key, day, sha256, size, body, taken_at) VALUES (lower(hex(?1)) || '-2026-11-21', '2026-11-21', printf('%064d', 0), 2, x'7b7d', 'now')",
		"INSERT INTO cards_essay_video_deletion (essay_key, step, cause, subject_id, youtube_id, note_id, size, deleted_at) VALUES (lower(hex(?1)) || '-2026-11-21', 'video', 'take-deleted', ?1, NULL, 'n', 1, 'now')",
		"INSERT INTO cards_essay_own_link (subject_id, essay_key, youtube_id, recorded_at) VALUES (?1, 'quickfire-2027-w02-2027-01-18', 'dQw4w9WgXcQ', 'now')",
		"INSERT INTO cards_essay_own_deletion (subject_id, essay_key, cause, youtube_id, note_id, size, deleted_at) VALUES (?1, 'quickfire-2027-w02-2027-01-18', 'take-deleted', NULL, 'n', 1, 'now')",
		"INSERT INTO rust_essay_video_deletion (subject_id, week_id, step, cause, youtube_id, note_id, size, deleted_at) VALUES (?1, '2026-w46', 'video', 'let-go', 'dQw4w9WgXcQ', NULL, 1, 'now')",
		"INSERT INTO interview_essay_video_link (subject_id, week_id, youtube_id, recorded_at) VALUES (?1, '2026-w47', 'dQw4w9WgXcQ', 'now')",
		"INSERT INTO interview_essay_video_deletion (subject_id, week_id, step, cause, youtube_id, note_id, size, deleted_at) VALUES (?1, '2026-w47', 'video', 'let-go', 'dQw4w9WgXcQ', NULL, 1, 'now')",
		"INSERT INTO rust_round_log (subject_id, session_id, revision, started_at, body, sha256, written_at) VALUES (?1, 's', 1, 'now', '{}', 'h', 'now')",
		"INSERT INTO rust_desk_stretch (subject_id, stretch_id, week_id, ticket, exercise, at, seconds, runs, done, kept_at) VALUES (?1, 's', '2027-w02', 'TB-101', 1, 'now', 60, 1, 0, 'now')",
		"INSERT INTO reading_mark (subject_id, name, is_on, marked_at) VALUES (?1, 'quickfire', 1, 'now')",
		"INSERT INTO desk_session (subject_id, token_hash, expires_at) VALUES (?1, CAST(?1 AS BLOB), 1)",
		"INSERT INTO rust_work_span_event (subject_id, span_id, kind, at, week_id, ticket, step, exercise, points, device, kept_at) VALUES (?1, 's', 'started', 'now', '2026-w47', 'TB-101', 'read', NULL, '[1]', 'd', 'now')",
		"INSERT INTO quickfire_pick (subject_id, set_id, card, at, choice, received_at) VALUES (?1, '2027-w02-react', 'q1', 'then', 'A', 'now')",
		"INSERT INTO report_week (subject_id, week, body, written_at) VALUES (?1, '2026-W46', '{}', 'now')",
		"INSERT INTO report_video_link (subject_id, week, youtube_id, recorded_at) VALUES (?1, '2026-W46', 'dQw4w9WgXcQ', 'now')",
		"INSERT INTO report_video_deletion (subject_id, week, step, youtube_id, size, deleted_at) VALUES (?1, '2026-W46', 'video', 'dQw4w9WgXcQ', 1, 'now')",
		"INSERT INTO written_reflection (subject_id, reflection_id, session_id, at, at_ms, text, written_at) VALUES (?1, 'r', 's', 'then', NULL, 't', 'now')",
		"INSERT INTO clock_record (subject_id, record_id, kind, day, recorded_at, body, written_at) VALUES (?1, 'c', 'skip', 0, 'then', '{}', 'now')",
		"INSERT INTO drama_prompt (subject_id, stamp, text, written_at) VALUES (?1, 'drama-20261101T000000000Z', 't', 'now')",
		"INSERT INTO conversation_event (subject_id, conversation_id, seq, event, at, body, stored_at) VALUES (?1, 'c', 1, 'topic', 'then', '{\"event\":\"topic\",\"at\":\"then\"}', 'now')",
		"INSERT INTO conversation_render (subject_id, conversation_id, version, stage, key, feed, voice, given_at) VALUES (?1, 'c', 1, 'video', 'c-2026-12-06', 'playoff-delta', 'kokoro', 'now')",
		"INSERT INTO conversation_render_withdrawal (subject_id, conversation_id, version, cause, note_id, withdrawn_at) VALUES (?1, 'c', 1, 'take-deleted', 'n', 'now')",
		"INSERT INTO conversation_render_link (subject_id, episode_key, youtube_id, recorded_at) VALUES (?1, 'c-2026-12-06', 'dQw4w9WgXcQ', 'now')",
		"INSERT INTO conversation_render_deletion (subject_id, episode_key, step, youtube_id, size, deleted_at) VALUES (?1, 'c-2026-12-06', 'video', 'dQw4w9WgXcQ', 1, 'now')",
		"INSERT INTO phone_running (subject_id, pairing_id, body, changed_on) VALUES (?1, x'01', '{}', '2026-12-24')",
		"INSERT INTO phrase_hunch (subject_id, hunch, words, asked_at) VALUES (?1, 'h-1', 'w', 'now')",
		"INSERT INTO episode_note (subject_id, note_id, feed, episode_key, at_ms, categories, take_id, written_at, stored_at) VALUES (?1, 'n', 'call', '2026-10-30', 0, '[\"shallow\"]', NULL, 'then', 'now')",
		"INSERT INTO studio_take_on_drive (subject_id, note_id, listed_at, list_name, kept_at) VALUES (?1, 't', 'then', 'drive-takes-20261101T000000Z.json', 'now')",
		"INSERT INTO voice_note_about (subject_id, note_id, about, said_at, stored_at) VALUES (?1, 'n', 'app', 'then', 'now')",
		"INSERT INTO mailbox_spoken (subject_id, note_id, n, about_seq, worded, filed_at) VALUES (?1, 'n', 1, 1, 1, 'now')",
		"INSERT INTO voice_note_set_aside (subject_id, note_id, set_aside_at, stored_at) VALUES (?1, 'n', 'then', 'now')",
		"INSERT INTO voice_note_meaning (subject_id, note_id, model, vector) VALUES (?1, 'n', 'm', zeroblob(1024))",
		"INSERT INTO studio_take_move (subject_id, note_id, seq, from_station, to_station, moved_at, labels, comment, issue, stored_at) VALUES (?1, 'n', 1, 'in-the-oven', 'cooking', 'then', '[\"hook\"]', 'c', NULL, 'now')",
		"INSERT INTO voice_note_deletion (subject_id, note_id, of_kind, recorded_at, size, stored_at, deleted_at, went, stayed) VALUES (?1, 'gone', 'studio', 'then', 1, 'then', 'now', '[]', '[]')",
		"INSERT INTO session_deletion (subject_id, session_id, deleted_at) VALUES (?1, 'gone', 'now')",
		"INSERT INTO idea_revision (subject_id, idea_id, revision, created_at, sent_at, title, topic, format, keywords, questions, stored_at) VALUES (?1, 'i', 1, 'then', 'then', 't', 'Studio', 'short', '[]', 1, 'now')",
		"INSERT INTO idea_answer (subject_id, idea_id, revision, question, note_id, typed) VALUES (?1, 'i', 1, 'what', 'n', NULL)",
		"INSERT INTO idea_furnishing (subject_id, idea_id, seq, furnishing, stored_at) VALUES (?1, 'i', 1, 1, 'now')",
		"INSERT INTO idea_set_aside (subject_id, idea_id, stored_at) VALUES (?1, 'i', 'now')",
		"INSERT INTO idea_list_mark (subject_id, list, entry, seq, listed, stored_at) VALUES (?1, 'topic', 'Cooking', 1, 1, 'now')",
		"INSERT INTO studio_video_queued (subject_id, video_id, rev, title, queued_at, template_kind, template_id, template_version, dna, dna_sha256, stored_at) VALUES (?1, 'v', 1, 't', 'then', 'k', 'i', 1, '{}', 's', 'now')",
	];

	#[tokio::test]
	async fn deleting_an_account_removes_its_rows_from_every_subject_scoped_table_and_nobody_elses() {
		let pool = pool().await;
		let app = app(AuthContext::for_tests(pool.clone(), 100));
		let mut phone = authenticator();
		let me = register(&app, &mut phone).await;
		let (_, my_subject) = whoami(&app, &me.cookie).await;
		let stranger = register(&app, &mut authenticator()).await;
		let (_, stranger_subject) = whoami(&app, &stranger.cookie).await;

		for subject in [my_subject.as_str().unwrap(), stranger_subject.as_str().unwrap()] {
			sqlx::query(
				"INSERT INTO sessions (id, subject_id, name, status, origin, layout_mode, total_duration_ms, created_at, updated_at, activities, scenes)
				 VALUES (?1, ?2, 'n', 'draft', 'authored', 'basic', 0, 'now', 'now', '[]', '[]')",
			)
			.bind(String::from("s-") + subject)
			.bind(subject)
			.execute(&pool)
			.await
			.unwrap();
			sqlx::query("INSERT INTO presence_leases (subject_id, context_key, observed_at) VALUES (?1, 'k', 'now')")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
			sqlx::query("INSERT INTO learner_shelf (subject_id, activity_id, key, content_hash, saved_at, body) VALUES (?1, 'topik', 'k', 'h', 'now', '{}')")
				.bind(subject)
				.execute(&pool)
				.await
				.unwrap();
			for statement in OTHER_SCOPED_ROWS {
				sqlx::query(*statement).bind(subject).execute(&pool).await.unwrap();
			}
		}

		for (table, _) in SUBJECT_SCOPED_TABLES {
			for subject in [&my_subject, &stranger_subject] {
				assert_eq!(
					rows_of(&pool, table, subject.as_str().unwrap()).await,
					1,
					"{table} was not seeded: the checks below would pass vacuously"
				);
			}
		}

		let (status, set_cookie, _) = call(&app, Method::DELETE, "/auth/account", Some(&me.cookie), None).await;
		assert_eq!(status, StatusCode::OK);
		assert!(set_cookie.unwrap().contains("Max-Age=0"));

		for (table, _) in SUBJECT_SCOPED_TABLES {
			// Safe: `table` is from the constant list.
			let mine: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(String::from("SELECT COUNT(*) FROM ") + table + " WHERE subject_id = ?1"))
				.bind(my_subject.as_str().unwrap())
				.fetch_one(&pool)
				.await
				.unwrap();
			assert_eq!(mine, 0, "{table} kept a deleted account's row");
		}
		for (table, _) in SUBJECT_SCOPED_TABLES {
			assert_eq!(rows_of(&pool, table, stranger_subject.as_str().unwrap()).await, 1, "{table} lost another account's row");
		}
		assert_eq!(whoami(&app, &me.cookie).await.0, StatusCode::UNAUTHORIZED);
		let (status, _, _) = sign_in(&app, &mut phone, &me.credential_id, &me.user_handle).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED, "a deleted account's passkey opens nothing");
	}

	/// docs/identity.md, "Secrets are wrapped when they exist": a whole
	/// sign-up, sign-in, refused sign-in and phone pairing, captured field by
	/// field at every level the production subscriber lets through, names no
	/// session token, pairing code, credential id or user handle.
	#[tokio::test]
	async fn no_secret_reaches_a_log_line() {
		let (captured, _guard) = crate::privacy::capture_where(|metadata| crate::auth::loggable(metadata) && !metadata.target().starts_with("webauthn_authenticator_rs"));
		let app = app(AuthContext::for_tests(pool().await, 100));
		let mut phone = authenticator();

		let browser = register(&app, &mut phone).await;
		let (_, set_cookie, _) = sign_in(&app, &mut phone, &browser.credential_id, &browser.user_handle).await;
		let (status, _, _) = sign_in(&app, &mut phone, &browser.credential_id, &[9; 16]).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED, "sanity check: the refusal path ran");
		assert_eq!(whoami(&app, "__Host-session=garbage").await.0, StatusCode::UNAUTHORIZED);
		let (code, token) = pair(&app, &browser.cookie).await;
		assert_eq!(whoami_as_phone(&app, &token).await.0, StatusCode::OK);

		let lines = captured.lines();
		assert!(
			lines.iter().any(|line| line.contains("request rejected")),
			"nothing on the refusal path was captured: {lines:#?}"
		);
		let secrets = [
			browser.cookie.split_once('=').unwrap().1.to_owned(),
			cookie_pair(&set_cookie.unwrap()).split_once('=').unwrap().1.to_owned(),
			browser.credential_id.clone(),
			URL_SAFE_NO_PAD.encode(&browser.user_handle),
			code,
			token,
		];
		for line in &lines {
			for secret in &secrets {
				assert!(!line.contains(secret.as_str()), "a secret reached a log line: {line}");
			}
		}
	}

	/// The filter above is doing real work: without it, the library's own
	/// debug span records the credential.
	#[tokio::test]
	async fn without_the_filter_the_library_would_log_the_credential() {
		let (captured, _guard) = crate::privacy::capture_where(|metadata| !metadata.target().starts_with("webauthn_authenticator_rs"));
		let app = app(AuthContext::for_tests(pool().await, 100));
		let browser = register(&app, &mut authenticator()).await;
		assert!(
			captured.lines().iter().any(|line| line.contains(browser.credential_id.as_str())),
			"if this fails, the library stopped logging credentials and `auth::loggable` may no longer be needed"
		);
	}

	#[tokio::test]
	async fn account_creation_stops_at_the_daily_cap() {
		let app = app(AuthContext::for_tests(pool().await, 1));
		register(&app, &mut authenticator()).await;
		let (status, _, _) = call(&app, Method::POST, "/auth/register/start", None, None).await;
		assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
	}

	#[tokio::test]
	async fn unconfigured_auth_refuses_every_ceremony_with_503() {
		let app = app(AuthContext::unconfigured_for_tests(pool().await));
		for path in ["/auth/register/start", "/auth/sign-in/start"] {
			let (status, _, body) = call(&app, Method::POST, path, None, None).await;
			assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
			assert_eq!(body["error"]["code"], "feature_not_configured");
		}
		let (status, _, body) = call(&app, Method::POST, "/auth/pairing/finish", None, Some(json!({ "code": "00000000" }))).await;
		assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
		assert_eq!(body["error"]["code"], "feature_not_configured");
	}
}
