//! The server contract's epoch: which clients this build serves, as one
//! ordered number a client can carry at build time (home's on-demand
//! deploy; README.md, "Deploying to home").
//!
//! Each APK and web build bundles the epoch of the route snapshot it was
//! built against (`dump-routes` emits [`CONTRACT_EPOCH`] in the snapshot
//! paulgsc/some-ui already copies). It asks `GET /compat?needs=<epoch>`;
//! home serves it when `OLDEST_SUPPORTED <= needs <= CONTRACT_EPOCH`, and
//! asks for a newer image when `needs` is above (`handlers::compat`).
//!
//! # When to bump
//!
//! - [`CONTRACT_EPOCH`] goes up by one with every change a client can depend
//!   on: a route added, removed, renamed or moved, which
//!   `the_fingerprint_is_this_route_surface` makes a failing test until the
//!   epoch and [`ROUTE_FINGERPRINT`] move together; and by hand for a payload
//!   change a client needs, which the snapshot cannot see. Never down:
//!   `scripts/check_contract_epoch.py` (Lint) fails a PR whose fingerprint
//!   changed without the epoch rising above the base branch's.
//! - [`OLDEST_SUPPORTED`] goes up to the new epoch when a change breaks
//!   older clients (a route removed or renamed: the PR is labelled
//!   `client-breaking-route`). A client below it is told it is behind home,
//!   and pulling cannot help it.
//!
//! Each number here is also an `io.paulgsc.provides` label in
//! `infra/docker/Dockerfile.server`, so home's release can check the set
//! (docs/release.md, "Constraints"); `the_image_labels_are_these_epochs`
//! fails until the Dockerfile says the same.

/// This build's contract epoch. See the module doc for when it moves.
///
/// 68 came with no route change: `PUT /jobs/events/:id` takes `grouped`, what
/// the owner says belongs together or apart, which it refused
/// (paulgsc/some-ui#4720). A phone sends again a word this home refused once
/// this number moves.
///
/// 64 came with no route change: `GET /jobs` serves a new kind of event,
/// `mail-ties` (paulgsc/some-ui#4720), from a file the mail check may put only
/// where this home, which reads it, is running and a phone build that reads
/// it is installed. While an older home runs, as after a rollback, the check
/// must put none: that home refuses the file for good.
///
/// 63 came with no route change: `PUT /readings/:name` takes `saved`, which it
/// refused, and `GET /readings` answers it (paulgsc/some-ui#4692).
///
/// 60 came with no route change: `GET /jobs` serves a new kind of event,
/// `going-on` (paulgsc/some-ui#4607), from a file the mail check may put only
/// where this home, which reads it, is running.
///
/// 59 came with no route change: `PUT /voice-notes/:id` takes a note said for
/// `jobs-answer`, which it refused (paulgsc/some-ui#4552). A phone sends again
/// a note this home refused once this number moves.
///
/// 58 came with no route change: `PUT /phone/running` takes `oldest`, which it
/// refused the whole report for (paulgsc/some-ui#4582). A phone asks for this
/// number before it sends one.
///
/// 57 came with no route change: `PUT /app-events/:id` takes a time with a
/// fraction of a millisecond, which it refused. A phone sends again what this
/// home refused once this number moves, not once home is released (paulgsc/some-ui
/// `apps/www/src/lib/home-link/sent.ts`, RFA1).
pub const CONTRACT_EPOCH: u32 = 68;

/// The lowest epoch this build still serves. Raised when a client-breaking
/// route change lands; at most [`CONTRACT_EPOCH`].
pub const OLDEST_SUPPORTED: u32 = 1;

/// The layout of the folders render reads, as home's release states it.
///
/// RELEASE R3, #790; docs/release.md, "Constraints". The folders are
/// `call-weeks`, `preview-requests`, `rust-essays`, `cards-essays`,
/// `interview-essays` and `report-weeks`, which `file_host` writes and the
/// render worker (paulgsc/some-ui) reads. `playoff-delta-episodes` went
/// without a raise when the owner retired Playoff Delta's legacy show
/// (2026-12-05, paulgsc/some-ui#3598): nothing writes it, and server's own
/// `render-calls.sh` no longer reads it, so no layout a render reads changed.
/// `cards-essays` (#854), `interview-essays` (#899) and `report-weeks`
/// (#821) came without a raise: each is a new folder, so no layout an older
/// render reads changed. That no longer suffices: a folder the tree binds is
/// a raise (5, below; [`BOUND_FOLDERS`]). A
/// call's part let go (`<key>.let-go`, paulgsc/some-ui#2918) came without
/// one too: only `render-calls.sh` reads it, never the image.
/// `file_host`'s image provides `render-folders=<this>` and render's requires the layout it reads, so a
/// release whose render reads a newer layout than its `file_host` writes is
/// refused.
///
/// Raise it by one whenever a folder, a file's name or a file's shape there
/// changes in a way render must know, and raise render's `requires` with
/// the render change that reads it.
///
/// 2 (RR24, paulgsc/some-ui#3248): a Rust Rounds essay's `takes/` may hold a
/// take of one speak-to point, `<ticket>.<n>.<ext>` (`rust_round_repo::essay::point_key`),
/// beside a ticket's `<ticket>.<ext>`.
///
/// 3 (paulgsc/some-ui#3269): a Rust Rounds essay's `takes/` may hold the
/// opening's takes, `opening.<n>.<ext>` and `opening.<n>.words.json`, for
/// each question n the essay names. A render that requires 2 still runs
/// against this (a provision meets any lower requirement); render raises
/// its `requires` with the change that reads them.
///
/// 4 (`renders_again`): `renders/asks/` may hold an ask for one asset of a
/// finished episode, `<asset>-<feed>-<key>` (today `thumbnail-…`), for the
/// worker's `asset` job; and a status folder may hold `<key>.again.log`, a
/// failed log the owner's Run again moved aside, which is no failure. A
/// render that requires 3 still runs against this.
///
/// 5 (#1433): `conversation-renders` (`conversation_renders::start`), which
/// the tree binds into render (`infra/compose/call-render.yml`). A new
/// folder changes no layout an older render reads, but a folder the tree
/// binds must exist before compose creates the container, and only an image
/// that makes it can: release 250 paired a tree that bound it with an image
/// that did not make it, and rolled back. Each folder the tree binds is in
/// [`BOUND_FOLDERS`], and the tree requires the highest epoch there
/// (`infra/compose/requires.txt`). A render that requires 4 still runs
/// against this.
pub const RENDER_FOLDERS_EPOCH: u32 = 5;

/// Each folder a compose file binds from `${STORAGE}`, and the epoch since
/// which `file_host`'s image makes it.
///
/// Every `file_host` image that provides that [`RENDER_FOLDERS_EPOCH`] makes
/// the folder before it answers its health check (`file-host`, or the
/// renders intake for `call-weeks` and `clip-walks`; both run this image).
///
/// Docker never makes a bind volume's folder, so a release whose image does
/// not make one cannot start what mounts it (#1433). A new bound folder joins
/// here at a raised epoch, and `infra/compose/requires.txt` rises to it;
/// `the_tree_requires_every_folder_it_binds` fails until both have.
pub const BOUND_FOLDERS: [(&str, u32); 8] = [
	("call-weeks", 4),
	("cards-essays", 4),
	("clip-walks", 4),
	("conversation-renders", 5),
	("interview-essays", 4),
	("preview-requests", 4),
	("report-weeks", 4),
	("rust-essays", 4),
];

/// The route surface [`CONTRACT_EPOCH`] was last set for.
///
/// FNV-1a over the sorted `METHOD full_path` lines of every route this build
/// serves, as [`route_fingerprint`] computes it. A route change fails `the_fingerprint_is_this_route_surface`,
/// whose message names the new value, until this and the epoch are updated.
pub const ROUTE_FINGERPRINT: &str = "321bddbd81045410";

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// The fingerprint of `routes`, `(method, full_path)` pairs in any order.
///
/// FNV-1a 64 over each `METHOD full_path\n`, sorted, as 16 hex digits.
/// Stable across platforms and builds, and needs no dependency.
#[must_use]
pub fn fingerprint_of(routes: &[(String, String)]) -> String {
	let mut lines: Vec<String> = routes
		.iter()
		.map(|(method, path)| {
			let mut line = String::with_capacity(method.len() + path.len() + 2);
			line.push_str(method);
			line.push(' ');
			line.push_str(path);
			line.push('\n');
			line
		})
		.collect();
	lines.sort_unstable();
	let mut hash = FNV_OFFSET;
	for byte in lines.iter().flat_map(|line| line.bytes()) {
		hash ^= u64::from(byte);
		hash = hash.wrapping_mul(FNV_PRIME);
	}
	let mut out = String::with_capacity(16);
	for shift in (0..16).rev() {
		let nibble = u8::try_from((hash >> (shift * 4)) & 0xf).unwrap_or(0);
		out.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
	}
	out
}

/// The fingerprint of the route surface this build serves.
#[must_use]
pub fn route_fingerprint() -> String {
	let routes: Vec<(String, String)> = crate::routes::inventory::routes()
		.iter()
		.map(|route| (route.method.to_owned(), route.full_path()))
		.collect();
	fingerprint_of(&routes)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// One `io.paulgsc.*` label as `infra/docker/Dockerfile.server` writes it.
	fn label(name: &str) -> String {
		let dockerfile = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../infra/docker/Dockerfile.server")).unwrap();
		let start = ["io.paulgsc.", name, "=\""].concat();
		let from = dockerfile.find(&start).unwrap() + start.len();
		dockerfile[from..].split('"').next().unwrap().to_owned()
	}

	/// What `file_host`'s image provides and requires is these numbers, and
	/// the ones the images it talks to define (docs/release.md, "Constraints").
	#[test]
	fn the_image_labels_are_these_epochs() {
		let provides = [
			"contract=",
			&CONTRACT_EPOCH.to_string(),
			",render-folders=",
			&RENDER_FOLDERS_EPOCH.to_string(),
			",file-host-jobs=",
			&crate::job::JOBS_EPOCH.to_string(),
		]
		.concat();
		let requires = [
			"nats-subjects=",
			&ws_events::events::NATS_SUBJECTS_EPOCH.to_string(),
			",rust-runner-protocol=",
			&rust_rounds_wire::protocol::EPOCH.to_string(),
		]
		.concat();
		assert_eq!(label("provides"), provides);
		assert_eq!(label("requires"), requires);
	}

	/// Every folder a compose file binds from `${STORAGE}` is one this image
	/// makes, at an epoch it provides, and the tree requires the highest
	/// such epoch, so no release pairs a tree with an image that does not
	/// make what it binds (#1433; docs/release.md, "Constraints").
	#[test]
	fn the_tree_requires_every_folder_it_binds() {
		let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
		let compose = [root, "/infra/compose"].concat();
		let mut files = vec![std::path::PathBuf::from([root, "/docker-compose.yml"].concat())];
		for entry in std::fs::read_dir(compose).unwrap() {
			let path = entry.unwrap().path();
			if path.extension().is_some_and(|extension| extension == "yml" || extension == "yaml") {
				files.push(path);
			}
		}
		let mut bound = Vec::new();
		for path in files {
			let text = std::fs::read_to_string(&path).unwrap();
			// A local volume's `device:` under STORAGE, quoted or not. (A
			// long-syntax bind's `source:` is made by Docker, so it is not one.)
			for line in text.lines().map(str::trim).filter(|line| !line.starts_with('#') && line.contains("STORAGE")) {
				let value = line.split_once(':').map_or("", |(_, value)| value).trim().trim_matches(|c| c == '"' || c == '\'');
				if line.starts_with("device:") && value.starts_with('$') {
					bound.push(value.rsplit('/').next().unwrap().to_owned());
				}
			}
		}
		assert!(bound.len() >= BOUND_FOLDERS.len(), "{bound:?}");
		let mut highest = 0;
		for folder in &bound {
			let Some((_, epoch)) = BOUND_FOLDERS.iter().find(|(name, _)| name == folder) else {
				panic!("infra/compose binds ${{STORAGE}}/{folder}, which contract::BOUND_FOLDERS does not name: add it at a raised RENDER_FOLDERS_EPOCH");
			};
			highest = highest.max(*epoch);
		}
		assert!(BOUND_FOLDERS.iter().all(|(_, epoch)| *epoch <= RENDER_FOLDERS_EPOCH));
		let tree = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../infra/compose/requires.txt")).unwrap();
		let stated: Vec<&str> = tree
			.lines()
			.map(|line| line.split_once('#').map_or(line, |(before, _)| before).trim())
			.filter(|line| line.starts_with("render-folders="))
			.collect();
		let expected = ["render-folders=", &highest.to_string()].concat();
		assert_eq!(
			stated,
			[expected.as_str()],
			"infra/compose/requires.txt must require render-folders={highest}, the epoch since which file_host makes every folder the tree binds"
		);
	}

	/// A route change is a contract change: this fails, naming the new
	/// fingerprint, until `ROUTE_FINGERPRINT` is set to it and
	/// `CONTRACT_EPOCH` raised by one (module doc, "When to bump").
	#[test]
	fn the_fingerprint_is_this_route_surface() {
		let now = route_fingerprint();
		assert_eq!(
			now, ROUTE_FINGERPRINT,
			"the route surface changed: set contract::ROUTE_FINGERPRINT to \"{now}\" and raise contract::CONTRACT_EPOCH by one \
			 (and OLDEST_SUPPORTED to it if this removes or renames a route a client calls)"
		);
	}

	#[test]
	fn the_oldest_supported_is_at_most_the_epoch() {
		const { assert!(OLDEST_SUPPORTED >= 1 && OLDEST_SUPPORTED <= CONTRACT_EPOCH) };
	}

	#[test]
	fn the_fingerprint_ignores_order_and_sees_every_change() {
		let pair = |m: &str, p: &str| (m.to_owned(), p.to_owned());
		let a = fingerprint_of(&[pair("GET", "/a"), pair("POST", "/b")]);
		assert_eq!(a, fingerprint_of(&[pair("POST", "/b"), pair("GET", "/a")]));
		assert_ne!(a, fingerprint_of(&[pair("GET", "/a"), pair("PUT", "/b")]));
		assert_ne!(a, fingerprint_of(&[pair("GET", "/a")]));
		assert_eq!(a.len(), 16);
	}
}
