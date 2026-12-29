//! Home fetches the snips bundle an essay names (SNIPS2, paulgsc/some-ui#3116;
//! epic paulgsc/some-ui#3114).
//!
//! some-ui's `Snips Capture` workflow photographs every screen of the app on
//! sample data into one bundle per run, the artifact `snips-bundle-<commit>`,
//! kept one day on GitHub (some-ui's `docs/snips.md` is the contract). A cards
//! essay shows a snip by its id and the commit its bundle was captured at
//! (`{"kind": "screen", "of": {"from": "snips", "id", "commit", …}}`, C868).
//!
//! - **No picture library** (the owner, 2026-11-21: nothing a CI run can make
//!   again is kept twice on home). Home fetches a commit's bundle only while
//!   an essay not yet given names it, into `<FOLDER>/<commit>/` ([`FOLDER`]), a cache the
//!   hand-off reads (`essay_media::snips`) and copies into `<key>.snips/`. A
//!   commit no waiting essay names leaves the cache at the next pass, and the
//!   copies go with the video. Home keeps no table of snips: which snip and
//!   commit each essay used is its cut list, which `cards_essay` keeps.
//! - **It rides the mailbox pass** (the coordinator for the owner, 2026-11-17;
//!   home-compute invariant 6): no timer of its own. [`run_once`] runs after
//!   the mailbox's own work.
//! - **Bounded.** A pass looks up at most [`COMMITS_LOOKED`] commits (one list
//!   call each), commits never looked at first and those marked gone last,
//!   and downloads at most one bundle, of at most [`MAX_BUNDLE`] bytes,
//!   streamed to the drive and never held in memory whole, each file in it at
//!   most [`MAX_FILE`] and all of them [`MAX_UNPACKED`]; the whole pass ends
//!   at [`PASS_DEADLINE`] (the mailbox's caller holds it to that). A commit
//!   whose fetch failed goes to the back (`<commit>.retry`), so none holds
//!   another back.
//! - **Checked whole, or refused whole.** The manifest must be
//!   `some-ui.snips/1` of the run's own commit; `SHA256SUMS` must name the
//!   manifest and every file its records name, and nothing else, and the
//!   bundle hold exactly those and `SHA256SUMS`; every file must be its sum,
//!   and every record its file (bytes, sum, the id's hash and app version).
//!   One mismatch refuses the bundle.
//! - **Gone is said, not retried** (C875, `docs/snips.md`). A commit with no successful run,
//!   whose newest run's artifact has expired, or whose bundle was refused,
//!   gets `<commit>.gone`, naming that run: the essay is refused
//!   `snip-gone`, and the owner re-runs `Snips Capture` at that commit. Home
//!   never dispatches a run itself: its token is Actions: read only. A newer
//!   run, or a newer attempt of the same run, of that commit clears the mark
//!   and is fetched.
//! - **A failure that may clear** (a timeout, the drive) gets no `.gone`
//!   mark: only its `.retry` one, and it is asked again next pass.
//! - **Off without its token.** `SNIPS_GITHUB_TOKEN`, a fine-grained token
//!   with Actions: read on paulgsc/some-ui only. Unset, nothing is fetched,
//!   and an essay that shows a snip is refused `snip-missing`.
//! - **Counts and kinds, never bytes.** No token, URL or record reaches a log.
//! - **No network in tests.** GitHub is the [`Capture`] port.
//!
//! **Public pages are the family's second member** (paulgsc/some-ui#3395,
//! C1420, C1440): [`Family::Pages`]. A scene names a page by the run of
//! some-ui's dispatch-only `Public Pages Capture` that took it, and that
//! run's `pages-bundle-<run>` is fetched, checked ([`pages`]) and cached in
//! `<PAGES_FOLDER>/<run>/` by every rule above, the run in the commit's
//! place. What differs is said by [`Family`] alone: what names a bundle,
//! how its run is found (a run of another workflow, or one that did not
//! succeed, is no run), the artifact's name, its check and its folder. One
//! queue holds both families' keys, so the bounds and the deadline above are
//! the whole pickup's, never one per family; pages go first among keys of
//! the same standing, since their bundle can't be made again (C1443). A page can't be taken again the
//! same, so a page gone is the owner's to capture anew and name in a new cut
//! list; a newer attempt of the same run still clears its mark.
//!
//! **Walks are its third** (paulgsc/some-ui#3476, C1470): [`Family::Walks`].
//! A scene names a walk by the run of `Snips Capture` that walked it and the
//! app, and that run's `walks-bundle-<run>` is fetched, checked ([`walks`])
//! and cached in `<WALKS_FOLDER>/<run>/` by the same rules as a page's run,
//! the run found as a page's is (one of [`WORKFLOW`] that succeeded). It
//! shares the one queue, its bounds and its deadline; among keys of the same
//! standing it comes after pages and before snips, since a walk is named by
//! its run and a new run is a new cut list.
//!
//! **Each capture's list goes to the mailbox** (SNIPS2's fourth step,
//! paulgsc/server#1082, C2540): so the routine can name a snip by its `id`
//! and `commit` before any essay does. A snips bundle checked whole gives its
//! `manifest.json`, without whitespace, as a [`List`]: one fetched for a
//! waiting essay, and, when the pass downloaded nothing else, the newest of
//! [`NEWEST`] successful `Snips Capture` runs not listed yet ([`run_pass`]),
//! downloaded and checked whole for its list alone, then dropped (no picture
//! is kept for it), or read from the cache when an essay already fetched its
//! commit and its manifest names that run. [`crate::mailbox`] puts each in
//! the `snips` folder, and holds a list it could not put to put again, never
//! fetching its bundle again for it. Which runs were listed is kept in
//! memory only, so a restart lists the newest again, at most one download a
//! pass, and the mailbox answers a list it holds as unchanged. The one GitHub list call a pass adds is the whole idle cost.

pub mod pages;
pub mod walks;

use crate::failure::{Failure, Step};
use regex::Regex;
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Where home keeps the bundles waiting essays name, as this server sees it:
/// `<commit>/` (its `manifest.json` and pictures) or `<commit>.gone`.
pub const FOLDER: &str = "/app/dbs/renders/snips";

/// Where home keeps the bundles of the public pages waiting essays name:
/// `<run>/` (its `pages.json` and pictures), `<run>.gone` or `<run>.retry`.
pub const PAGES_FOLDER: &str = "/app/dbs/renders/pages";

/// Where home keeps the bundles of the walks waiting essays name: `<run>/`
/// (its `walks.json` and pictures), `<run>.gone` or `<run>.retry`.
pub const WALKS_FOLDER: &str = "/app/dbs/renders/walks";

/// The one workflow whose runs home takes walks from, as a run's `path`
/// says it: [`WORKFLOW`]'s (C1470).
pub const WALKS_WORKFLOW: &str = ".github/workflows/snips-capture.yml";

/// The one workflow whose runs home takes public pages from: a run of any
/// other is no run of the pages (C1440).
pub const PAGES_WORKFLOW: &str = ".github/workflows/public-pages-capture.yml";

/// The failure of a run still under way: only retried (C1442).
///
/// A page's or walk's run not concluded. A newer attempt under way clears
/// its key's gone mark, so its essay waits rather than being refused.
pub const UNFINISHED: &str = "unfinished";

/// The capture's repository on GitHub's API.
pub const REPOSITORY: &str = "https://api.github.com/repos/paulgsc/some-ui";

/// The capture's workflow file.
pub const WORKFLOW: &str = "snips-capture.yml";

/// What the manifest must be (`docs/snips.md`); home refuses any other.
pub const MANIFEST_SCHEMA: &str = "some-ui.snips/1";

/// The most commits a pass looks up.
pub const COMMITS_LOOKED: usize = 5;

/// The newest successful `Snips Capture` runs a pass looks at for a list the
/// mailbox lacks (C2540): one list call, and at most one download, a pass.
pub const NEWEST: usize = 5;

/// The most bytes home downloads of one bundle. The first green run's 101
/// snips were well under this.
pub const MAX_BUNDLE: u64 = 256 * 1024 * 1024;

/// The most bytes of one file in a bundle.
pub const MAX_FILE: u64 = 16 * 1024 * 1024;

/// The most bytes a bundle's files may come to, unpacked.
pub const MAX_UNPACKED: u64 = 512 * 1024 * 1024;

/// How long one pickup pass may take, all its requests together: so long at
/// most it holds up the mailbox pass it rides.
pub const PASS_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

/// How long a download may take, below [`PASS_DEADLINE`].
pub const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(240);

/// How long one list call (runs, artifacts) may take.
pub const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The most files a bundle may hold.
pub const MAX_FILES: usize = 4096;

/// A snip's id, as the capture names it (`@some-ui/video-render`'s
/// `SNIP_ID`, the same pattern): `<surface>:<path>:<viewport>:<appVersion>:<hash12>`.
static SNIP_ID: LazyLock<Regex> = LazyLock::new(|| {
	#[allow(clippy::unwrap_used)]
	Regex::new(r"^(apk|web):(/\S*|@[a-z0-9-]+(?:/[a-z0-9-]+)?):([a-z][a-z0-9-]*):([0-9A-Za-z.+-]+):([0-9a-f]{12})$").unwrap()
});

/// A file a record names (`SnipFileSchema`'s `name`).
static SNIP_FILE: LazyLock<Regex> = LazyLock::new(|| {
	#[allow(clippy::unwrap_used)]
	Regex::new(r"^(apk|web)/[a-z0-9-]+/[A-Za-z0-9._~-]+\.(png|webm|mp4)$").unwrap()
});

/// Whether `id` is a snip's id.
#[must_use]
pub fn is_snip_id(id: &str) -> bool {
	SNIP_ID.is_match(id)
}

/// Whether `run` is a capture run's id as a scene names it (some-ui's
/// `RUN_ID`, `^[1-9][0-9]{0,19}$`) that a run on GitHub can have.
#[must_use]
pub fn is_run(run: &str) -> bool {
	(1..=20).contains(&run.len()) && !run.starts_with('0') && run.bytes().all(|b| b.is_ascii_digit()) && run.parse::<i64>().is_ok()
}

/// Whether `commit` is a commit's 40 lowercase hex digits.
#[must_use]
pub fn is_commit(commit: &str) -> bool {
	commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A snip's id's app version and picture hash, when it is one.
fn id_parts(id: &str) -> Option<(&str, &str)> {
	let parts = SNIP_ID.captures(id)?;
	Some((parts.get(4)?.as_str(), parts.get(5)?.as_str()))
}

/// `<key>/`, a fetched bundle in `folder`: a commit's, or a run's.
#[must_use]
pub fn bundle_of(folder: &Path, key: &str) -> PathBuf {
	folder.join(key)
}

/// `<key>.gone`, the mark of a bundle home cannot fetch.
#[must_use]
pub fn gone_of(folder: &Path, key: &str) -> PathBuf {
	folder.join(String::from(key) + ".gone")
}

/// One kind of bundle home fetches for waiting essays: a closed set, as
/// [`crate::essay_media::Kind`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Family {
	/// `snips-bundle-<commit>`, of `Snips Capture`, named by its commit.
	Snips,
	/// `pages-bundle-<run>`, of `Public Pages Capture`, named by its run.
	Pages,
	/// `walks-bundle-<run>`, of `Snips Capture`, named by its run.
	Walks,
}

impl Family {
	/// Every family.
	pub const ALL: [Self; 3] = [Self::Snips, Self::Pages, Self::Walks];

	/// Its place in a pass's queue among keys of the same standing and retry
	/// time: pages first, then walks, then snips. A pages bundle lives one day and can't be made again, while a
	/// snips bundle is a re-run away; and at one bundle a pass, hourly, a
	/// day's worth of snips commits ahead of a run would outlive it (C1443).
	/// A walks bundle lives one day too, and a new run of it is a new cut
	/// list, so it comes before snips; after pages, since its walk can be
	/// walked again on sample data and a page can't be taken again (C1470).
	const fn first(self) -> u8 {
		match self {
			Self::Pages => 0,
			Self::Walks => 1,
			Self::Snips => 2,
		}
	}

	/// Its name in a log line.
	#[must_use]
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Snips => "snips",
			Self::Pages => "pages",
			Self::Walks => "walks",
		}
	}

	/// The essay media kind whose items name its bundles.
	#[must_use]
	pub const fn kind(self) -> crate::essay_media::Kind {
		match self {
			Self::Snips => crate::essay_media::Kind::Snips,
			Self::Pages => crate::essay_media::Kind::Pages,
			Self::Walks => crate::essay_media::Kind::Walks,
		}
	}

	/// Whether `key` names one of its bundles: a commit, or a run.
	#[must_use]
	pub fn is_key(self, key: &str) -> bool {
		match self {
			Self::Snips => is_commit(key),
			Self::Pages | Self::Walks => is_run(key),
		}
	}

	/// Whether `run` is the run that made `key`'s bundle.
	fn owns(self, run: &Run, key: &str) -> bool {
		match self {
			Self::Snips => run.head_sha == key,
			Self::Pages | Self::Walks => run.id.to_string() == key,
		}
	}

	/// The name of `run`'s artifact.
	#[must_use]
	pub fn artifact(self, run: &Run) -> String {
		match self {
			Self::Snips => String::from("snips-bundle-") + &run.head_sha,
			Self::Pages => String::from("pages-bundle-") + &run.id.to_string(),
			Self::Walks => String::from("walks-bundle-") + &run.id.to_string(),
		}
	}

	/// Checks the bundle at `zip` against `run`, as the family's contract
	/// says, and stages what is handed in `stage`.
	fn open(self, zip: &Path, stage: &Path, run: &Run) -> Result<(), Why> {
		match self {
			Self::Snips => open(zip, stage, run),
			Self::Pages => pages::open(zip, stage),
			Self::Walks => walks::open(zip, stage, run),
		}
	}
}

/// Where each family's bundles are cached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folders {
	pub snips: PathBuf,
	pub pages: PathBuf,
	pub walks: PathBuf,
}

impl Folders {
	/// The server's: [`FOLDER`], [`PAGES_FOLDER`] and [`WALKS_FOLDER`].
	#[must_use]
	pub fn server() -> Self {
		Self {
			snips: PathBuf::from(FOLDER),
			pages: PathBuf::from(PAGES_FOLDER),
			walks: PathBuf::from(WALKS_FOLDER),
		}
	}

	/// `family`'s.
	#[must_use]
	pub fn of(&self, family: Family) -> &Path {
		match family {
			Family::Snips => &self.snips,
			Family::Pages => &self.pages,
			Family::Walks => &self.walks,
		}
	}
}

/// One successful run of the capture.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Run {
	pub id: i64,
	/// The commit it captured (a page's run's is not its key).
	pub head_sha: String,
	/// Which attempt: a re-run keeps its id and makes a new attempt.
	pub run_attempt: i64,
}

impl Run {
	/// How a `.gone` mark names it.
	fn mark(&self) -> String {
		self.id.to_string() + "." + &self.run_attempt.to_string()
	}
}

/// What became of a bundle asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bundle {
	/// Saved whole to the path asked.
	Saved,
	/// Its artifact is gone: expired, or the run made none.
	Gone,
	/// Past [`MAX_BUNDLE`].
	TooBig,
}

/// GitHub, as the pickup sees it. A failure is a kind, never a URL or body.
pub trait Capture: Send + Sync {
	/// `family`'s capture's successful runs that made `key`'s bundle, in
	/// any order: none when there is no such run, or it is of another
	/// workflow, or did not succeed.
	fn runs(&self, family: Family, key: &str) -> impl Future<Output = Result<Vec<Run>, &'static str>> + Send;

	/// `run`'s bundle of `family`, saved to `into`, at most [`MAX_BUNDLE`]
	/// bytes.
	fn bundle(&self, family: Family, run: &Run, into: &Path) -> impl Future<Output = Result<Bundle, &'static str>> + Send;

	/// `Snips Capture`'s newest successful runs, at most [`NEWEST`], in any
	/// order (C2540).
	fn newest(&self) -> impl Future<Output = Result<Vec<Run>, &'static str>> + Send;
}

/// [`Capture`] over GitHub's REST API with `SNIPS_GITHUB_TOKEN`.
#[derive(Clone)]
pub struct GitHub {
	client: outbound::Client,
	token: String,
}

impl std::fmt::Debug for GitHub {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("GitHub").finish_non_exhaustive()
	}
}

/// A request's failure, by kind.
fn kind_of(err: &reqwest::Error) -> &'static str {
	if err.is_timeout() {
		"timeout"
	} else if err.is_connect() {
		"connect"
	} else {
		"transport"
	}
}

impl GitHub {
	/// The pickup with `token`, or `None` when it is unset or empty.
	///
	/// # Errors
	/// A client that cannot be built.
	pub fn new(token: Option<&str>) -> anyhow::Result<Option<Self>> {
		let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) else {
			return Ok(None);
		};
		// A download is bounded in time as in bytes, so the mailbox pass it
		// rides waits at most that ([`PASS_DEADLINE`] bounds the whole pass).
		// Under the pass's deadline, so a stalled download usually fails on
		// its own clock and is said, rather than being cut off unrecorded.
		let client = outbound::client(outbound::Caller::Snips).timeout(DOWNLOAD_TIMEOUT).build()?;
		Ok(Some(Self { client, token: token.to_owned() }))
	}

	fn get(&self, url: &str) -> outbound::Request {
		// GitHub's API refuses a request with no user agent. A generic name:
		// nothing of the owner goes to GitHub.
		self
			.client
			.get(url)
			.bearer_auth(&self.token)
			.header(reqwest::header::USER_AGENT, "home-file-host")
			.header(reqwest::header::ACCEPT, "application/vnd.github+json")
			.header("X-GitHub-Api-Version", "2022-11-28")
	}

	async fn json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, &'static str> {
		self.json_or_none(url).await?.ok_or("refused")
	}

	/// As [`Self::json`], with `None` for a 404: what GitHub answers for a
	/// run it has no such id of.
	async fn json_or_none<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<Option<T>, &'static str> {
		// A list is small: a stalled one fails here, well inside the pass's
		// deadline, and is said on OUTBOUND as any request's failure.
		let answer = self.get(url).timeout(LIST_TIMEOUT).send().await.map_err(|err| kind_of(&err))?;
		if answer.status() == reqwest::StatusCode::NOT_FOUND {
			return Ok(None);
		}
		if !answer.status().is_success() {
			return Err("refused");
		}
		let body = answer.bytes().await.map_err(|err| kind_of(&err))?;
		serde_json::from_slice(&body).map(Some).map_err(|_| "unreadable")
	}
}

#[derive(Deserialize)]
struct Runs {
	workflow_runs: Vec<Run>,
}

/// One run, as `GET /actions/runs/<run>` answers: its latest attempt (a
/// page's run, or a walk's).
#[derive(Deserialize)]
struct OneRun {
	#[serde(flatten)]
	run: Run,
	path: String,
	conclusion: Option<String>,
}

impl OneRun {
	/// The run, when it is a successful run of `workflow`: a run of
	/// another workflow, or one that concluded otherwise, is no run of its
	/// family. One not concluded yet (queued, or in progress) is the failure
	/// `unfinished`: only retried, so its essay waits rather than being
	/// refused for a capture about to succeed (C1442).
	fn of(self, workflow: &str) -> Result<Option<Run>, &'static str> {
		if self.path != workflow {
			return Ok(None);
		}
		match self.conclusion.as_deref() {
			None => Err(UNFINISHED),
			Some("success") => Ok(Some(self.run)),
			Some(_) => Ok(None),
		}
	}
}

#[derive(Deserialize)]
struct Artifacts {
	artifacts: Vec<Artifact>,
}

#[derive(Deserialize)]
struct Artifact {
	id: i64,
	name: String,
	expired: bool,
	size_in_bytes: u64,
	archive_download_url: String,
}

impl Capture for GitHub {
	async fn runs(&self, family: Family, key: &str) -> Result<Vec<Run>, &'static str> {
		// Only a key of its family reaches a URL: digits, or hex.
		if !family.is_key(key) {
			return Ok(Vec::new());
		}
		match family {
			Family::Snips => {
				let url = String::from(REPOSITORY) + "/actions/workflows/" + WORKFLOW + "/runs?status=success&per_page=20&head_sha=" + key;
				Ok(self.json::<Runs>(&url).await?.workflow_runs)
			}
			Family::Pages | Family::Walks => {
				let workflow = if family == Family::Pages { PAGES_WORKFLOW } else { WALKS_WORKFLOW };
				let url = String::from(REPOSITORY) + "/actions/runs/" + key;
				match self.json_or_none::<OneRun>(&url).await? {
					Some(one) => Ok(one.of(workflow)?.into_iter().collect()),
					None => Ok(Vec::new()),
				}
			}
		}
	}

	async fn newest(&self) -> Result<Vec<Run>, &'static str> {
		let url = String::from(REPOSITORY) + "/actions/workflows/" + WORKFLOW + "/runs?status=success&per_page=" + &NEWEST.to_string();
		Ok(self.json::<Runs>(&url).await?.workflow_runs)
	}

	async fn bundle(&self, family: Family, run: &Run, into: &Path) -> Result<Bundle, &'static str> {
		let wanted = family.artifact(run);
		let url = String::from(REPOSITORY) + "/actions/runs/" + &run.id.to_string() + "/artifacts?per_page=100&name=" + &wanted;
		// An earlier attempt's copy may be listed beside the newest: the
		// newest that has not expired is the run's.
		let artifacts = self.json::<Artifacts>(&url).await?.artifacts;
		let Some(artifact) = artifacts
			.into_iter()
			.filter(|artifact| artifact.name == wanted && !artifact.expired)
			.max_by_key(|artifact| artifact.id)
		else {
			return Ok(Bundle::Gone);
		};
		if artifact.size_in_bytes > MAX_BUNDLE {
			return Ok(Bundle::TooBig);
		}
		// GitHub answers with a redirect to storage, which reqwest follows
		// without the token.
		let mut answer = self.get(&artifact.archive_download_url).send().await.map_err(|err| kind_of(&err))?;
		match answer.status().as_u16() {
			200 => {}
			404 | 410 => return Ok(Bundle::Gone),
			_ => return Err("refused"),
		}
		let mut file = tokio::fs::File::create(into).await.map_err(|_| "drive")?;
		let mut written: u64 = 0;
		while let Some(chunk) = answer.chunk().await.map_err(|err| kind_of(&err))? {
			written += chunk.len() as u64;
			if written > MAX_BUNDLE {
				return Ok(Bundle::TooBig);
			}
			tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await.map_err(|_| "drive")?;
		}
		tokio::io::AsyncWriteExt::flush(&mut file).await.map_err(|_| "drive")?;
		Ok(Bundle::Saved)
	}
}

/// What a pass of the pickup did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Picked {
	/// Bundles fetched, checked and put in the cache.
	pub fetched: usize,
	/// Commits marked gone: no run, an expired artifact, or a refused bundle.
	pub gone: usize,
	/// Cached bundles and marks no waiting essay names, removed.
	pub dropped: usize,
	/// Each key the pass fetched, marked gone, dropped or will ask for again,
	/// for the log line: what became of it, its family and its key, a commit or
	/// a run of a public repository (#1191). A dropped key is one no waiting
	/// essay names, once for its bundle and once for each mark, as `dropped`
	/// counts them. A fetch for a list alone that failed is `list_failed`'s.
	pub took: Vec<String>,
	/// Each failure, by kind (`timeout`, `connect`, `transport`, `refused`,
	/// `unreadable`, `drive`, or `unfinished`, a run not concluded
	/// yet): asked again next pass.
	pub failures: Vec<&'static str>,
	/// Whether the pass asked GitHub for a bundle: at most one a pass, for an
	/// essay or for a list.
	pub downloaded: bool,
	/// The capture lists this pass made for the mailbox's `snips` folder.
	pub lists: Vec<List>,
	/// The marks of the newest runs ([`NEWEST`]) when the pass looked them
	/// up: what the caller's memory of listed runs is pruned to.
	pub newest: Option<Vec<String>>,
	/// The run whose list the pass fetched and could not get, by mark: tried
	/// again behind the other runs, and the pass is failing.
	pub list_failed: Option<String>,
}

impl Picked {
	/// Names a bundle in [`Picked::took`].
	fn took(&mut self, what: &str, family: Family, key: &str) {
		self.took.push(String::from(what) + " " + family.as_str() + " " + key);
	}

	/// A bundle whose fetch may clear, asked for again next pass, and why.
	fn retry(&mut self, family: Family, key: &str, kind: &'static str) {
		self.failures.push(kind);
		self.took("retry", family, key);
	}
}

/// A capture's list of snips for the mailbox's `snips` folder (C2540).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
	/// The run it is of, as a `.gone` mark names it (`<run>.<attempt>`).
	pub run: String,
	/// Its name there, `snips-<commit>-<run>.json`.
	pub name: String,
	/// Its manifest without whitespace, or `None` for a run that has no list
	/// to give (its bundle expired or was refused, or its manifest names
	/// another run): settled, never put.
	pub body: Option<Vec<u8>>,
	/// Its manifest names another run than the one it was fetched as: the
	/// mailbox holds a list's name to its body, so it is refused here.
	pub mismatched: bool,
	/// Fetched for a waiting essay, not for the newest captures: held to
	/// put again whether or not its run is among the newest.
	pub essay: bool,
}

impl List {
	/// `run`'s list, its manifest `manifest`, as checked, or `None`. A
	/// manifest whose `run` is not `run` gives none.
	fn of(run: &Run, manifest: Option<&[u8]>, essay: bool) -> Self {
		let id = run.id.to_string();
		let mismatched = manifest.is_some_and(|manifest| run_of(manifest).as_deref() != Some(id.as_str()));
		Self {
			run: run.mark(),
			name: String::from("snips-") + &run.head_sha + "-" + &id + ".json",
			body: manifest.filter(|_| !mismatched).map(without_whitespace),
			mismatched,
			essay,
		}
	}
}

/// `json` without the whitespace between its tokens: the bytes the mailbox
/// holds a list as (the bundle writes it indented). Whitespace inside a
/// string is kept.
#[must_use]
pub fn without_whitespace(json: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(json.len());
	let (mut in_string, mut escaped) = (false, false);
	for &byte in json {
		if in_string {
			out.push(byte);
			if escaped {
				escaped = false;
			} else if byte == b'\\' {
				escaped = true;
			} else if byte == b'"' {
				in_string = false;
			}
		} else if byte == b'"' {
			in_string = true;
			out.push(byte);
		} else if !matches!(byte, b' ' | b'\n' | b'\r' | b'\t') {
			out.push(byte);
		}
	}
	out
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest<'a> {
	schema: String,
	app_version: String,
	commit: String,
	#[serde(borrow)]
	snips: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
	id: String,
	app_version: String,
	image: FileOf,
	recording: Option<FileOf>,
}

#[derive(Deserialize)]
struct FileOf {
	name: String,
	kind: String,
	bytes: u64,
	sha256: String,
}

/// Each line of `SHA256SUMS` (`<sum>  <name>`), by name; `None` when one is
/// not such a line, or a name is listed twice.
fn sums(text: &str) -> Option<BTreeMap<String, String>> {
	let mut sums = BTreeMap::new();
	for line in text.lines() {
		let (sum, name) = line.split_once("  ")?;
		let plain = sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
		if !plain || sums.insert(name.to_owned(), sum.to_owned()).is_some() {
			return None;
		}
	}
	Some(sums)
}

/// `name`'s bytes in `archive`, at most [`MAX_FILE`].
fn read(archive: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Result<Vec<u8>, Why> {
	let entry = archive.by_name(name).map_err(zip_error)?;
	let mut bytes = Vec::new();
	// A corrupt entry reads as an I/O error too, and the zip itself is on
	// the drive: either is asked again, never said gone.
	entry.take(MAX_FILE + 1).read_to_end(&mut bytes).map_err(|_| Why::Drive)?;
	if bytes.len() as u64 > MAX_FILE {
		return Err(Why::Refused);
	}
	Ok(bytes)
}

/// Why a bundle was not opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
	/// It does not check out: never to be opened.
	Refused,
	/// The drive failed: asked again.
	Drive,
}

/// A zip's failure: the drive's when it is I/O, else the bundle's.
#[allow(clippy::needless_pass_by_value)]
fn zip_error(err: zip::result::ZipError) -> Why {
	if matches!(err, zip::result::ZipError::Io(_)) {
		Why::Drive
	} else {
		Why::Refused
	}
}

/// Writes `bytes` to `name` under `stage`.
fn stage_file(stage: &Path, name: &str, bytes: &[u8]) -> Result<(), Why> {
	let to = stage.join(name);
	if let Some(parent) = to.parent() {
		std::fs::create_dir_all(parent).map_err(|_| Why::Drive)?;
	}
	std::fs::write(to, bytes).map_err(|_| Why::Drive)
}

/// Checks the bundle at `zip` against `run`, as the module doc says, and
/// stages its manifest and pictures in `stage` under their names.
fn open(zip: &Path, stage: &Path, run: &Run) -> Result<(), Why> {
	let file = std::fs::File::open(zip).map_err(|_| Why::Drive)?;
	let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;
	if archive.len() > MAX_FILES {
		return Err(Why::Refused);
	}
	let sums = sums(std::str::from_utf8(&read(&mut archive, "SHA256SUMS")?).map_err(|_| Why::Refused)?).ok_or(Why::Refused)?;
	let manifest_bytes = read(&mut archive, "manifest.json")?;
	if sums.get("manifest.json") != Some(&hex::encode(Sha256::digest(&manifest_bytes))) {
		return Err(Why::Refused);
	}
	let manifest: Manifest<'_> = serde_json::from_slice(&manifest_bytes).map_err(|_| Why::Refused)?;
	if manifest.schema != MANIFEST_SCHEMA || manifest.commit != run.head_sha {
		return Err(Why::Refused);
	}
	// Every file the records name, and the manifest: exactly what the sums list.
	let mut named = BTreeSet::from([String::from("manifest.json")]);
	let mut ids = BTreeSet::new();
	let mut records = Vec::with_capacity(manifest.snips.len());
	for raw in &manifest.snips {
		let record: Record = serde_json::from_str(raw.get()).map_err(|_| Why::Refused)?;
		let (version, hash) = id_parts(&record.id).ok_or(Why::Refused)?;
		let files = std::iter::once(&record.image).chain(record.recording.as_ref());
		let plain = files.clone().all(|file| {
			SNIP_FILE.is_match(&file.name)
				&& file.name.rsplit_once('.').is_some_and(|(_, extension)| extension == file.kind)
				&& sums.get(&file.name) == Some(&file.sha256)
				&& (1..=MAX_FILE).contains(&file.bytes)
		});
		let ok = plain
			&& version == manifest.app_version
			&& record.app_version == manifest.app_version
			&& record.image.name.rsplit_once('.').is_some_and(|(_, extension)| extension == "png")
			&& record.image.sha256.starts_with(hash)
			&& ids.insert(record.id.clone());
		if !ok {
			return Err(Why::Refused);
		}
		for file in files {
			if !named.insert(file.name.clone()) {
				return Err(Why::Refused);
			}
		}
		records.push(record);
	}
	if named.iter().ne(sums.keys()) {
		return Err(Why::Refused);
	}
	let unpacked: u64 = records
		.iter()
		.flat_map(|record| std::iter::once(&record.image).chain(record.recording.as_ref()))
		.map(|file| file.bytes)
		.sum();
	if unpacked > MAX_UNPACKED {
		return Err(Why::Refused);
	}
	let listed: Result<Vec<String>, _> = archive.file_names().map(|entry| entry.map(std::borrow::Cow::into_owned)).collect();
	let held: BTreeSet<String> = listed.map_err(|_| Why::Refused)?.into_iter().filter(|name| !name.ends_with('/')).collect();
	if held.len() != named.len() + 1 || !held.contains("SHA256SUMS") || !named.iter().all(|name| held.contains(name)) {
		return Err(Why::Refused);
	}
	for record in &records {
		// Only the pictures are handed; a recording is checked, not kept.
		for (file, kept) in std::iter::once((&record.image, true)).chain(record.recording.as_ref().map(|file| (file, false))) {
			let bytes = read(&mut archive, &file.name)?;
			if bytes.len() as u64 != file.bytes || hex::encode(Sha256::digest(&bytes)) != file.sha256 {
				return Err(Why::Refused);
			}
			if kept {
				stage_file(stage, &file.name, &bytes)?;
			}
		}
	}
	stage_file(stage, "manifest.json", &manifest_bytes)
}

/// Every bundle, by family and key, an item names in an essay home holds
/// that the essays' folder has not been given yet: one read of each body.
async fn wanted(db: &SqlitePool, essays: &Path) -> Result<BTreeSet<(Family, String)>, sqlx::Error> {
	let mut conn = db.acquire().await?;
	let mut keys = BTreeSet::new();
	for essay in cards_essay_repo::held(&mut conn, cards_essay_repo::Reader::Home).await? {
		if essays.join(String::from(&essay.key) + ".json").exists() {
			continue;
		}
		let Some(body) = cards_essay_repo::body(&mut conn, cards_essay_repo::Reader::Home, &essay.key).await? else {
			continue;
		};
		let essay = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
		for family in Family::ALL {
			for item in crate::essay_media::named(family.kind(), &essay) {
				// An item is `<key> …`: its bundle's key first.
				if let Some(key) = item.split(' ').next().filter(|key| family.is_key(key)) {
					keys.insert((family, key.to_owned()));
				}
			}
		}
	}
	Ok(keys)
}

/// The run a `.gone` mark names, or `None` without one.
async fn marked(folder: &Path, key: &str) -> Option<String> {
	let text = tokio::fs::read_to_string(gone_of(folder, key)).await.ok()?;
	Some(text.lines().find_map(|line| line.strip_prefix("run=")).unwrap_or_default().to_owned())
}

/// `<key>.retry`, touched when a key's fetch failed in a way that may
/// clear: when, by its time, never why.
#[must_use]
pub fn retry_of(folder: &Path, key: &str) -> PathBuf {
	folder.join(String::from(key) + ".retry")
}

/// Touches `key`'s retry mark.
async fn mark_retry(folder: &Path, key: &str) -> std::io::Result<()> {
	tokio::fs::write(retry_of(folder, key), b"").await
}

/// Marks `key` gone, naming `run` and why.
async fn mark_gone(folder: &Path, key: &str, run: Option<&Run>, reason: &str) -> std::io::Result<()> {
	let partial = folder.join(String::from(".") + key + ".gone.partial");
	let text = String::from("reason=") + reason + "\nrun=" + &run.map_or_else(String::new, Run::mark) + "\n";
	tokio::fs::write(&partial, text).await?;
	tokio::fs::rename(&partial, gone_of(folder, key)).await
}

/// Marks `key` gone and counts it once (`snips-pickup`/`gone`, #1177), in a
/// task of its own. The pickup's deadline (`PASS_DEADLINE`) can drop the
/// pass mid-write, and a mark that lands then would never be counted: every
/// later pass meets it and skips it. The spawned task finishes the write and
/// its count together. A mark that fails is not counted: the key is asked
/// again. Bound: a mark `drop_unwanted` removes (no essay waits on the key)
/// and a later essay's wait marks again is counted again.
async fn mark_gone_counted(folder: &Path, key: &str, run: Option<&Run>, reason: &'static str) -> std::io::Result<()> {
	let (folder, key, run) = (folder.to_path_buf(), key.to_owned(), run.cloned());
	let marked = tokio::spawn(async move {
		mark_gone(&folder, &key, run.as_ref(), reason).await?;
		Failure::alone(Step::SnipsPickupGone, &reason);
		Ok::<(), std::io::Error>(())
	});
	match marked.await {
		Ok(done) => done,
		Err(join) => Err(std::io::Error::other(join)),
	}
}

/// Removes the cache's entries no waiting essay names, and what a stopped
/// pass left: the pickup is the cache's one writer, and runs in one task.
async fn drop_unwanted(folder: &Path, family: Family, wanted: &BTreeSet<(Family, String)>, picked: &mut Picked) {
	let Ok(mut entries) = tokio::fs::read_dir(folder).await else {
		return;
	};
	while let Ok(Some(entry)) = entries.next_entry().await {
		let name = entry.file_name().to_string_lossy().into_owned();
		let key = name.strip_suffix(".gone").or_else(|| name.strip_suffix(".retry")).unwrap_or(&name);
		if !name.starts_with('.') && wanted.contains(&(family, key.to_owned())) {
			continue;
		}
		let path = entry.path();
		let removed = if path.is_dir() {
			tokio::fs::remove_dir_all(&path).await
		} else {
			tokio::fs::remove_file(&path).await
		};
		if removed.is_ok() && !name.starts_with('.') {
			picked.dropped += 1;
			// Only a key is named: anything else here is nothing the pass made.
			if family.is_key(key) {
				picked.took("dropped", family, key);
			}
		}
	}
}

/// One pass of the pickup, as the module doc says: the bundles of every
/// family the essays home holds and has not given to `essays` name, each
/// cached in its family's folder of `folders`.
///
/// # Errors
/// A storage failure.
pub async fn run_once<C: Capture>(db: &SqlitePool, capture: &C, essays: &Path, folders: &Folders) -> Result<Picked, sqlx::Error> {
	let mut picked = Picked::default();
	let wanted = wanted(db, essays).await?;
	for family in Family::ALL {
		drop_unwanted(folders.of(family), family, &wanted, &mut picked).await;
	}
	// By standing, then (for a failed key) longest ago, and only then pages
	// first: never looked at and gone keys carry no retry time, so pages lead
	// there, and failed keys keep their turn whatever their family.
	let mut missing: Vec<(u8, std::time::SystemTime, u8, Family, &String)> = Vec::new();
	for (family, key) in &wanted {
		let folder = folders.of(*family);
		if bundle_of(folder, key).is_dir() {
			continue;
		}
		// Never looked at first, then those whose fetch failed, longest ago
		// first, then those marked gone (only a newer run clears one): so no
		// key, of either family, holds another back for good.
		let retried = tokio::fs::metadata(retry_of(folder, key)).await.and_then(|meta| meta.modified()).ok();
		let rank = if gone_of(folder, key).exists() { 2 } else { u8::from(retried.is_some()) };
		missing.push((rank, retried.unwrap_or(std::time::UNIX_EPOCH), family.first(), *family, key));
	}
	missing.sort();
	for (_, _, _, family, key) in missing.into_iter().take(COMMITS_LOOKED) {
		let folder = folders.of(family);
		if tokio::fs::create_dir_all(folder).await.is_err() {
			picked.retry(family, key, "drive");
			continue;
		}
		// Marked before it is tried, and cleared once it comes to an outcome:
		// a pass the deadline cuts short mid-request leaves the key at the
		// back of the queue, never at its head.
		let _ = mark_retry(folder, key).await;
		let runs = match capture.runs(family, key).await {
			Ok(runs) => runs,
			Err(kind) => {
				if kind == UNFINISHED {
					// A newer attempt under way: what was said of an older one
					// is no longer so. Said again if this one fails too.
					let _ = tokio::fs::remove_file(gone_of(folder, key)).await;
				}
				picked.retry(family, key, kind);
				continue;
			}
		};
		let newest = runs.into_iter().filter(|run| family.owns(run, key)).max_by_key(|run| (run.id, run.run_attempt));
		let mark = marked(folder, key).await;
		let Some(run) = newest else {
			if mark.is_none() {
				picked.gone += 1;
				picked.took("gone", family, key);
				if mark_gone_counted(folder, key, None, "no-run").await.is_err() {
					picked.retry(family, key, "drive");
					continue;
				}
			}
			// Only once it is marked gone: a mark the drive refused leaves it
			// at the back, never at the head.
			let _ = tokio::fs::remove_file(retry_of(folder, key)).await;
			continue;
		};
		if mark.as_deref() == Some(run.mark().as_str()) {
			// Gone as this run, and no newer one: said, not asked again.
			let _ = tokio::fs::remove_file(retry_of(folder, key)).await;
			continue;
		}
		let zip = folder.join(String::from(".") + key + ".zip.partial");
		let stage = folder.join(String::from(".") + key + ".partial");
		let _ = tokio::fs::remove_dir_all(&stage).await;
		picked.downloaded = true;
		let outcome = match capture.bundle(family, &run, &zip).await {
			Err(kind) => Err(kind),
			Ok(Bundle::Gone) => Ok(Some("gone")),
			Ok(Bundle::TooBig) => Ok(Some("refused")),
			Ok(Bundle::Saved) => {
				let (zip_at, stage_at, asked) = (zip.clone(), stage.clone(), run.clone());
				match tokio::task::spawn_blocking(move || family.open(&zip_at, &stage_at, &asked)).await {
					Ok(Ok(())) => match tokio::fs::rename(&stage, bundle_of(folder, key)).await {
						Ok(()) => Ok(None),
						Err(_) => Err("drive"),
					},
					Ok(Err(Why::Refused)) => Ok(Some("refused")),
					// A panic is as a drive's failure: nothing is said of it.
					Ok(Err(Why::Drive)) | Err(_) => Err("drive"),
				}
			}
		};
		let _ = tokio::fs::remove_file(&zip).await;
		let _ = tokio::fs::remove_dir_all(&stage).await;
		match outcome {
			Ok(None) => {
				let _ = tokio::fs::remove_file(gone_of(folder, key)).await;
				let _ = tokio::fs::remove_file(retry_of(folder, key)).await;
				picked.fetched += 1;
				picked.took("fetched", family, key);
				if family == Family::Snips {
					list_cached(folder, &run, &mut picked).await;
				}
			}
			Ok(Some(reason)) => {
				picked.gone += 1;
				picked.took("gone", family, key);
				if mark_gone_counted(folder, key, Some(&run), reason).await.is_err() {
					picked.retry(family, key, "drive");
				} else {
					let _ = tokio::fs::remove_file(retry_of(folder, key)).await;
				}
			}
			// Its retry mark stays: to the back of the queue, so it holds no
			// other key back.
			Err(kind) => picked.retry(family, key, kind),
		}
		// One bundle a pass, of either family.
		break;
	}
	crate::failure::open(Step::SnipsPickupRetry, retrying(&wanted, folders));
	Ok(picked)
}

/// Keys an essay waits on whose last fetch failed and may clear, as a pass
/// leaves them: held open, a level, never a recount (invariant 9, #1177).
/// A retry mark older than the key's gone mark is what a pass the deadline
/// dropped left beside the mark it wrote: not waiting. One newer (a newer
/// run's fetch failed after an older run was marked gone, Codex on #1230)
/// is.
fn retrying(wanted: &BTreeSet<(Family, String)>, folders: &Folders) -> usize {
	wanted
		.iter()
		.filter(|(family, key)| {
			let folder = folders.of(*family);
			!bundle_of(folder, key).is_dir() && waits_on_a_fetch(&retry_of(folder, key), &gone_of(folder, key))
		})
		.count()
}

/// Whether `retry` marks a fetch still owed: there, and newer than `gone`
/// or with no `gone` beside it. A time that can't be read is owed: an open
/// level too many is the side to err on.
fn waits_on_a_fetch(retry: &Path, gone: &Path) -> bool {
	let when = |path: &Path| std::fs::metadata(path).and_then(|meta| meta.modified());
	match (when(retry), when(gone)) {
		(Err(retry), _) => retry.kind() != std::io::ErrorKind::NotFound,
		// No gone mark, or one whose time can't be read: owed either way.
		(Ok(_), Err(_)) => true,
		(Ok(retry), Ok(gone)) => retry > gone,
	}
}

/// The pickup's pass, then a look at the newest captures for a list.
///
/// The look runs when the pass downloaded nothing, for a list the mailbox
/// lacks (C2540): `listed` holds the marks of the runs whose list was put or
/// settled, and `tried` those whose fetch for a list was begun and gave
/// none, longest ago first, which go behind every other run. A run goes to
/// its back before its fetch begins and leaves once it gives a list, so a
/// fetch the pass's deadline cuts off rotates too.
///
/// # Errors
/// As [`run_once`].
pub async fn run_pass<C: Capture>(
	db: &SqlitePool,
	capture: &C,
	essays: &Path,
	folders: &Folders,
	listed: &BTreeSet<String>,
	tried: &mut Vec<String>,
) -> Result<Picked, sqlx::Error> {
	let mut picked = run_once(db, capture, essays, folders).await?;
	if !picked.downloaded {
		list_newest(capture, &folders.snips, listed, tried, &mut picked).await;
	}
	Ok(picked)
}

/// `run`'s list from its bundle cached in `folder`, the manifest the check
/// passed: a drive that can't read it is a failure, asked again by the
/// newest captures' look while the run is among them.
async fn list_cached(folder: &Path, run: &Run, picked: &mut Picked) {
	match tokio::fs::read(bundle_of(folder, &run.head_sha).join("manifest.json")).await {
		Ok(manifest) => picked.lists.push(List::of(run, Some(&manifest), true)),
		Err(_) => picked.failures.push("drive"),
	}
}

/// The run id a manifest's `run` names, the end of its URL, when it is one.
fn run_of(manifest: &[u8]) -> Option<String> {
	#[derive(Deserialize)]
	struct Of {
		run: String,
	}
	match serde_json::from_slice::<Of>(manifest) {
		Ok(of) => of.run.rsplit('/').next().filter(|id| is_run(id)).map(str::to_owned),
		Err(_) => None,
	}
}

/// Removes `path`, a file or a folder this pass staged; one already gone is
/// fine, and one that won't go is a failure (the next pass drops it).
async fn clear(path: &Path, picked: &mut Picked) {
	let removed = if path.is_dir() {
		tokio::fs::remove_dir_all(path).await
	} else {
		tokio::fs::remove_file(path).await
	};
	if removed.is_err_and(|err| err.kind() != std::io::ErrorKind::NotFound) {
		picked.failures.push("drive");
	}
}

/// The newest of `Snips Capture`'s [`NEWEST`] newest runs whose mark is not
/// in `listed`, and not in `tried` unless every such run is (then the one
/// tried longest ago), gives its list: from the cache when an essay fetched its
/// commit, or else downloaded and checked whole for the list alone, its
/// pictures dropped with the stage. A run whose bundle is gone or refused
/// is settled with no list.
async fn list_newest<C: Capture>(capture: &C, folder: &Path, listed: &BTreeSet<String>, tried: &mut Vec<String>, picked: &mut Picked) {
	let mut runs = match capture.newest().await {
		Ok(runs) => runs,
		Err(kind) => {
			picked.failures.push(kind);
			return;
		}
	};
	runs.retain(|run| is_commit(&run.head_sha));
	runs.sort_by_key(|run| std::cmp::Reverse((run.id, run.run_attempt)));
	runs.dedup_by_key(|run| run.id);
	runs.truncate(NEWEST);
	let newest: Vec<String> = runs.iter().map(Run::mark).collect();
	tried.retain(|mark| newest.contains(mark));
	picked.newest = Some(newest);
	runs.retain(|run| !listed.contains(&run.mark()));
	// A run whose fetch failed goes behind the others, as an essay's
	// `.retry` does, so none holds another back.
	let untried = runs.iter().find(|run| !tried.contains(&run.mark()));
	let Some(run) = untried.or_else(|| tried.iter().find_map(|mark| runs.iter().find(|run| &run.mark() == mark))).cloned() else {
		return;
	};
	// To the back before anything is asked, so a fetch cut off by the
	// deadline rotates as one that failed does.
	let mark = run.mark();
	tried.retain(|tried| *tried != mark);
	tried.push(mark.clone());
	// The cache is by commit: it holds this run's list only when its
	// manifest names this run (a commit captured twice is two runs).
	match tokio::fs::read(bundle_of(folder, &run.head_sha).join("manifest.json")).await {
		Ok(manifest) if run_of(&manifest).as_deref() == Some(run.id.to_string().as_str()) => {
			tried.retain(|tried| *tried != mark);
			picked.lists.push(List::of(&run, Some(&manifest), false));
			return;
		}
		Ok(_) => {}
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
		Err(_) => {
			picked.failures.push("drive");
			picked.list_failed = Some(mark);
			return;
		}
	}
	if tokio::fs::create_dir_all(folder).await.is_err() {
		picked.failures.push("drive");
		picked.list_failed = Some(mark);
		return;
	}
	let zip = folder.join(String::from(".") + &run.head_sha + ".list.zip.partial");
	let stage = folder.join(String::from(".") + &run.head_sha + ".list.partial");
	clear(&stage, picked).await;
	picked.downloaded = true;
	let outcome = match capture.bundle(Family::Snips, &run, &zip).await {
		Err(kind) => Err(kind),
		Ok(Bundle::Gone | Bundle::TooBig) => Ok(None),
		Ok(Bundle::Saved) => {
			let (zip_at, stage_at, asked) = (zip.clone(), stage.clone(), run.clone());
			match tokio::task::spawn_blocking(move || open(&zip_at, &stage_at, &asked)).await {
				Ok(Ok(())) => tokio::fs::read(stage.join("manifest.json"))
					.await
					.map_or_else(|_| Err("drive"), |manifest| Ok(Some(manifest))),
				Ok(Err(Why::Refused)) => Ok(None),
				Ok(Err(Why::Drive)) | Err(_) => Err("drive"),
			}
		}
	};
	clear(&zip, picked).await;
	clear(&stage, picked).await;
	match outcome {
		Ok(manifest) => {
			tried.retain(|tried| *tried != mark);
			picked.lists.push(List::of(&run, manifest.as_deref(), false));
		}
		Err(kind) => {
			picked.failures.push(kind);
			picked.list_failed = Some(mark);
		}
	}
}

#[cfg(test)]
mod tests;
