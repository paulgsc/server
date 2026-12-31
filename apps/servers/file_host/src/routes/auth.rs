use crate::auth::AuthContext;
use crate::handlers::auth as handlers;
use crate::routes::cors::allowlisted_cors_with_credentials;
use crate::routes::table::{Module, RouteTable};
use crate::Config;
use axum::{
	extract::FromRef,
	http::{header::CONTENT_TYPE, Method},
};
use tower_http::cors::CorsLayer;

/// Passkey auth (docs/identity.md, "Passkey auth"). Paths are relative:
/// `main.rs` nests this under `API_V1_BASE_PATH`.
///
/// Bounded on `AuthContext: FromRef<S>` alone, not `AppState`, so the whole
/// surface can be assembled and driven in a test with a pool and nothing else.
///
/// The session travels in a `SameSite=Strict` cookie. The app reaches these
/// routes through its own origin's `/api/file-host` proxy, or, in development,
/// on `file_host`'s published port: same-site, but cross-origin. That second
/// path needs the credentialed allowlist (the app's transport sends
/// `credentials: "include"`), as does every subject-scoped module it calls.
/// State-changing requests are also held to `auth::csrf`'s origin check.
pub fn auth<S>() -> Module<S>
where
	S: Clone + Send + Sync + 'static,
	AuthContext: FromRef<S>,
{
	let table = RouteTable::new()
		// A new account: create a passkey, and be signed in.
		.post("/auth/register/start", handlers::start_registration)
		.post("/auth/register/finish", handlers::finish_registration)
		// Sign in with any passkey the browser holds for this site.
		.post("/auth/sign-in/start", handlers::start_sign_in)
		.post("/auth/sign-in/finish", handlers::finish_sign_in)
		// Signed in: add a passkey on another device or ecosystem.
		.post("/auth/passkeys/start", handlers::start_adding_passkey)
		.post("/auth/passkeys/finish", handlers::finish_adding_passkey)
		// Signed in: a one-time code a phone trades for a session of its own,
		// sent as `Authorization: Bearer` (`auth::pairing`).
		.post("/auth/pairing/start", handlers::start_pairing)
		.post("/auth/pairing/finish", handlers::finish_pairing)
		// Signed in: the account's paired phones, naming one, and signing one out.
		.get("/auth/phones", handlers::phones)
		.patch("/auth/phones/:id", handlers::rename_phone)
		.delete("/auth/phones/:id", handlers::sign_out_phone)
		// The account's desk (paulgsc/some-ui#4659): it trades a code of its own
		// for a session that opens `routes::rust_desk` alone; a signed-in
		// browser sees whether one is paired, and unpairs it.
		.post("/auth/desk/start", handlers::start_desk)
		.post("/auth/desk/finish", handlers::finish_desk)
		.get("/auth/desk", handlers::desk)
		.delete("/auth/desk", handlers::unpair_desk)
		// Is this browser (or paired phone) signed in? Also where a session slides.
		.get("/auth/session", handlers::session)
		.post("/auth/sign-out", handlers::sign_out)
		.post("/auth/sign-out-everywhere", handlers::sign_out_everywhere)
		// Delete the account and every row stored for it.
		.delete("/auth/account", handlers::delete_account);

	Module::versioned("auth", table).with_cors(cors)
}

fn cors(config: &Config) -> CorsLayer {
	allowlisted_cors_with_credentials(config, vec![Method::GET, Method::POST, Method::PATCH, Method::DELETE, Method::OPTIONS], vec![CONTENT_TYPE])
}
