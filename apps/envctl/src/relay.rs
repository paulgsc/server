//! The deploy relay (RELAY, epic #787; docs/release.md, "The relay"): home
//! deploys a release the coordinator asks for through the Jobs mailbox, and
//! tells the mailbox what it runs.
//!
//! The owner's story (2026-12-05): "When I'm not available, can't reach
//! home, or can't be bothered to watch for a new release and run
//! `make home-deploy`, have a relay. The coordinator knows a new release is
//! out and writes it to the mailbox. Home, on a lazy cron, sees the ask and
//! runs the deploy itself. When it runs a release, home writes to the mailbox
//! which release it's running."
//!
//! `envctl relay` is one tick of a systemd timer (`nix/modules/home-deploy.nix`,
//! every 15 minutes), its own process, never inside `file_host`. Under the
//! deploy's lock, so it never runs beside a deploy, it:
//!
//! 1. **Posts what home's deploys did.** Each deploy pass that applied (or
//!    tried to apply) a release leaves a report in the state directory's
//!    outbox (`reports.json`, [`queue`]); the tick puts each in the
//!    mailbox's `deployed` folder as `deployed-<serial>.json` (then
//!    `-<n>.json`, n 2 to 99, for later reports of the same release),
//!    `{schema, serial, commit, at, outcome, reason?}` (paulgsc/some-ui#3677),
//!    and drops it once the mailbox holds it. A deploy never waits on the mailbox and never fails
//!    for it: a put that fails leaves the report for the next tick and is
//!    counted (`report_failed` in `${STORAGE}/deploy/state.json`, which
//!    `file_host` exports and `DeployRelayFailing` reads).
//! 2. **Reads the asks.** The `deploy` folder's items after the cursor it
//!    last consumed, each `{schema, serial, commit, askedAt, by}`; only the
//!    serial is read. Only the newest counts;
//!    the rest are superseded.
//! 3. **Writes the on-demand marker** (`${STORAGE}/deploy/wanted`,
//!    `{release, ask, at}`) only when [`decide`] says so: the ask is main's
//!    current release, and it is newer than the release home last applied.
//!    While a marker already waits, or a pull ran within the deploy's gap,
//!    it waits and keeps the ask for the next tick. The marker starts the
//!    on-demand unit (`envctl deploy --on-demand`), which applies main's
//!    release only while it is still that serial (`deploy::on_demand`).
//!
//! So the token that writes asks reaches as far as `/compat` does: at most
//! main's current release, applied the way `make home-deploy` applies it,
//! and only once per ask. Nothing an ask says is a commit, an image or a
//! path; its serial is compared, never followed.
//!
//! The mailbox is reached with `file_host`'s own `MAILBOX_URL` and
//! `MAILBOX_TOKEN`, decrypted from the applied release's
//! `deploy/<role>/file_host.sops.env` by sops, as the checkout's user: no
//! variable of its own (README.md, "ENV-CLASS"). Requests go through `curl`,
//! the token on its standard input, never on a command line.

use crate::deploy::{self, Demand, Host, RealDemand, RealHost};
use anyhow::{Context as _, Result};
use mailbox_kit::{Folder, Mailbox, MailboxError, MailboxTransport, Method, Put, Request, Response, Token, PAGE_LIMIT};
use serde_json::{json, Map, Value};
use std::{
	future::Future,
	io::Write as _,
	path::{Path, PathBuf},
	process::{Command, Stdio},
};

/// How many reports the outbox keeps: one deploy each, so a mailbox down for
/// days still loses only the oldest beyond these.
pub(crate) const OUTBOX_KEPT: usize = 20;

/// The most listing pages one tick reads: a cursor normally leaves one item
/// or none, so this bounds only a cursor lost or a folder flooded.
const PAGES: usize = 20;

/// What one tick decides about an ask, from three serials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
	/// Write the marker: the ask is main's release, newer than home's.
	Deploy,
	/// The ask is not main's current release: nothing is deployed for it.
	NotMain,
	/// Main's release is not newer than the one home last applied.
	NotNewer,
}

/// Whether the ask for `asked` deploys, given main's current release and
/// the one home last applied (None: none recorded, so any is newer).
///
/// Only main's own current release ever deploys: an ask for an older one, a
/// newer one main does not hold yet, or one already applied, does nothing.
pub(crate) fn decide(asked: u64, main: u64, applied: Option<u64>) -> Decision {
	if asked != main {
		return Decision::NotMain;
	}
	if applied.is_some_and(|applied| main <= applied) {
		return Decision::NotNewer;
	}
	Decision::Deploy
}

/// One ask in `deploy`: its `seq`, and the serial its body names (None
/// when the body does not read as `{serial}`, or was not fetched: only the
/// newest asks are). `unread` says why a body that was fetched could not be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ask {
	pub(crate) seq: i64,
	pub(crate) serial: Option<u64>,
	pub(crate) unread: Option<String>,
	/// The fetch that failed may succeed next tick (the mailbox unreachable
	/// or answering 5xx): the ask is read again, the cursor held below it.
	pub(crate) transient: bool,
}

/// The serial an ask's body names: `{"serial": <n>, ...}`, a whole number.
pub(crate) fn serial_of(body: &[u8]) -> Option<u64> {
	match serde_json::from_slice::<Value>(body) {
		Ok(Value::Object(ask)) => ask.get("serial").and_then(Value::as_u64),
		_ => None,
	}
}

/// How many bodies one tick fetches, newest first, looking for one that
/// reads: older asks are superseded by a newer one whatever they say.
pub(crate) const FETCHED: usize = 5;

/// Whether an ask's fetch failed for good: the item is gone (which the
/// mailbox's D1 store means once it has listed it), is not what its listing
/// said, is too big, or does not decode. Items are append-only, so each of
/// these fails the same way every tick: passed over, so it can never hold
/// the relay. Anything else (unreachable, 5xx, a token refused, a 422 from a
/// Worker that does not yet take the folder, as a report's PUT reads it) may
/// clear, and is tried again.
pub(crate) const fn fetch_is_permanent(err: &MailboxError) -> bool {
	matches!(
		err,
		MailboxError::NotFound | MailboxError::Mismatch | MailboxError::BadName | MailboxError::TooBig | MailboxError::Decode(_)
	)
}

/// The asks listed (`seq`, name), read newest first: bodies are fetched
/// until one names a serial, at most [`FETCHED`]. A body that cannot be
/// fetched is `unread`; one that failed for good never holds back a newer
/// ask, or every ask after it, and one that may yet be read is `transient`.
pub(crate) fn read_newest(listed: &[(i64, String)], get: &mut dyn FnMut(&str) -> Result<Vec<u8>, MailboxError>) -> Vec<Ask> {
	let mut asks: Vec<Ask> = listed
		.iter()
		.map(|(seq, _)| Ask {
			seq: *seq,
			serial: None,
			unread: None,
			transient: false,
		})
		.collect();
	let mut order: Vec<usize> = (0..listed.len()).collect();
	order.sort_by_key(|at| std::cmp::Reverse(listed[*at].0));
	for at in order.into_iter().take(FETCHED) {
		match get(&listed[at].1) {
			Ok(body) => {
				asks[at].serial = serial_of(&body);
				if asks[at].serial.is_some() {
					break;
				}
			}
			Err(err) => {
				asks[at].transient = !fetch_is_permanent(&err);
				asks[at].unread = Some(format!("{}: {err}", listed[at].1));
			}
		}
	}
	asks
}

/// Why a report was not posted, and whether trying again can help.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PostFailure {
	pub(crate) why: String,
	/// The mailbox will never take it (it refused the body, or the release
	/// has no name left): dropped and counted, never left blocking the rest.
	pub(crate) permanent: bool,
}

/// Puts a report of `serial` under the first of its names the mailbox does
/// not hold other bytes under (`put` is the mailbox's PUT of the body).
pub(crate) fn post_walk(serial: u64, put: &mut dyn FnMut(&str) -> Result<Put, MailboxError>) -> Result<String, PostFailure> {
	for n in 1..=REPORT_NAMES {
		let name = report_name(serial, n);
		match put(&name) {
			// Unchanged: this very report, put by a tick whose answer was lost.
			Ok(Put::Added { .. } | Put::Unchanged { .. }) => return Ok(name),
			// An earlier report of the same release: the next name.
			Ok(Put::Conflict) => {}
			Err(err) => {
				// A 422 is not one of these: the body's shape is fixed, so a
				// refusal is a mailbox not yet (or no longer) taking it, which
				// a deploy of the Worker clears. It stays, counted.
				let permanent = matches!(err, MailboxError::TooBig | MailboxError::BadName);
				return Err(PostFailure { why: err.to_string(), permanent });
			}
		}
	}
	Err(PostFailure {
		why: format!("release {serial} has {REPORT_NAMES} reports in the mailbox already"),
		permanent: true,
	})
}

/// What a tick needs of the mailbox, the outbox, the marker and the deploy's
/// records. The real one is [`RealSide`]; the tests bring a fake.
pub(crate) trait Side {
	/// The outbox: reports not yet in the mailbox, oldest first; an error
	/// when it is there and cannot be read.
	fn reports(&mut self) -> Result<Vec<Value>, String>;
	/// The outbox, rewritten with what is left; an error when it could not
	/// be (it is then as it was).
	fn keep_reports(&mut self, left: &[Value]) -> Result<(), String>;
	/// Put one report of `serial` in `deployed` ([`post_walk`]); returns the
	/// name it took.
	fn post(&mut self, serial: u64, body: Vec<u8>) -> Result<String, PostFailure>;
	/// The asks after `after`, oldest first, up to [`PAGES`] pages, read by
	/// [`read_newest`].
	fn asks(&mut self, after: i64) -> Result<Vec<Ask>, String>;
	/// The highest `seq` consumed; an error when its record cannot be read.
	fn cursor(&mut self) -> Result<i64, String>;
	/// An error when the cursor could not be written.
	fn set_cursor(&mut self, seq: i64) -> Result<(), String>;
	/// Why a marker cannot be written now (one waits, or the pull gap holds);
	/// an error when the record that says when the last pull was cannot be
	/// read.
	fn waiting(&mut self) -> Result<Option<String>, String>;
	/// Main's current release's serial (`git fetch origin main`).
	fn main_serial(&mut self) -> Result<u64, String>;
	/// The serial of the release home last applied, None when none is
	/// recorded; an error when one is and cannot be read.
	fn applied_serial(&mut self) -> Result<Option<u64>, String>;
	/// Write the marker; false when another got there first.
	fn want(&mut self, serial: u64, seq: i64) -> Result<bool, String>;
	/// Count one failure (`relay_failed` or `report_failed`).
	fn count(&mut self, what: &str);
	/// An error when `state.json` is there and cannot be read: the record
	/// every count goes to, read at the start of each tick (#1326).
	fn record(&mut self) -> Result<(), String>;
	/// Record that this tick ran to its end (`relay_last_tick_at` in
	/// `state.json`, which `DeployRelayStale` reads), so a tick that hangs
	/// or dies is never stamped; an error when the record cannot be read or
	/// written. Read strictly, never written anew (#1326).
	fn stamp(&mut self) -> Result<(), String>;
}

/// The exit status of a tick: 0 when nothing failed, 1 when anything did
/// (each failure is counted before it is returned).
pub(crate) const EXIT_FAILED: u8 = 1;

/// One tick: post the outbox, then act on the newest ask. Each failure is
/// said and counted once, under its step.
pub(crate) fn tick(side: &mut dyn Side, say: &mut dyn FnMut(&str)) -> u8 {
	let code = steps(side, say);
	// 4. That it ran to its end, however it ended. Not counted (the count
	//    lives in the record that cannot be read or written), but
	//    `DeployRelayStale` fires once the stamp ages (#1326).
	match side.stamp() {
		Ok(()) => code,
		Err(err) => {
			say(&format!("relay: this tick could not be stamped ({err})"));
			EXIT_FAILED
		}
	}
}

/// The tick's steps, before its stamp.
#[allow(clippy::too_many_lines)] // one tick, read top to bottom
fn steps(side: &mut dyn Side, say: &mut dyn FnMut(&str)) -> u8 {
	let mut failed = false;
	let done = |failed: bool| if failed { EXIT_FAILED } else { deploy::EXIT_DEPLOYED };

	// 0. The record. Not counted (the count lives in the record that cannot
	//    be read; file_host's HomeFailuresOpen says so), but never a tick
	//    that exits 0, ask or none (#1326).
	if let Err(err) = side.record() {
		say(&format!("relay: {err}; nothing this tick does can be counted"));
		failed = true;
	}

	// 1. The outbox. One that may yet be taken stays, with everything after
	//    it, so the mailbox receives them in order; one the mailbox will
	//    never take is dropped and counted, never left blocking the rest.
	match side.reports() {
		Err(err) => {
			say(&format!("relay: the outbox cannot be read ({err}); nothing in it is posted or dropped"));
			side.count("report_failed");
			failed = true;
		}
		Ok(reports) => {
			let mut left = Vec::new();
			let mut changed = false;
			for report in reports {
				if !left.is_empty() {
					left.push(report);
					continue;
				}
				let serial = report.get("serial").and_then(Value::as_u64);
				let body = report.get("body").cloned();
				let (Some(serial), Some(body)) = (serial, body) else {
					say("relay: an outbox entry is not {serial, body}; dropped");
					side.count("report_failed");
					failed = true;
					changed = true;
					continue;
				};
				match side.post(serial, body.to_string().into_bytes()) {
					Ok(name) => {
						say(&format!("relay: posted {name}"));
						changed = true;
					}
					Err(failure) if failure.permanent => {
						say(&format!("relay: release {serial}'s report will never be taken ({}); dropped", failure.why));
						side.count("report_failed");
						failed = true;
						changed = true;
					}
					Err(failure) => {
						say(&format!(
							"relay: release {serial}'s report could not be posted ({}); it stays for the next tick",
							failure.why
						));
						side.count("report_failed");
						failed = true;
						left.push(report);
					}
				}
			}
			if changed {
				if let Err(err) = side.keep_reports(&left) {
					// Those posted are posted again next tick, under the
					// next names: counted, never a quiet repeat.
					say(&format!("relay: the outbox could not be rewritten ({err}); what was posted stays in it"));
					side.count("report_failed");
					failed = true;
				}
			}
		}
	}

	// 2. The asks.
	let cursor = match side.cursor() {
		Ok(cursor) => cursor,
		Err(err) => {
			// Harmless to read from the start (only the newest ask counts, and
			// an applied release is not newer), but never silent.
			say(&format!("relay: the cursor cannot be read ({err}); reading every ask"));
			side.count("relay_failed");
			failed = true;
			0
		}
	};
	let asks = match side.asks(cursor) {
		Ok(asks) => asks,
		Err(err) => {
			say(&format!("relay: the asks could not be read: {err}"));
			side.count("relay_failed");
			return EXIT_FAILED;
		}
	};
	let unread: Vec<&Ask> = asks.iter().filter(|ask| ask.unread.is_some()).collect();
	if !unread.is_empty() {
		side.count("relay_failed");
		failed = true;
		if unread.iter().any(|ask| ask.transient) {
			// Never pass over an ask that may read next tick: the cursor
			// stays, so it and everything after it are read again.
			for ask in unread.iter().filter(|ask| ask.transient) {
				say(&format!(
					"relay: an ask could not be read ({}); it is read again next tick",
					ask.unread.as_deref().unwrap_or_default()
				));
			}
			return EXIT_FAILED;
		}
		for ask in &unread {
			say(&format!(
				"relay: an ask could not be read ({}); it is passed over for good",
				ask.unread.as_deref().unwrap_or_default()
			));
		}
	}
	let Some(highest) = asks.iter().map(|ask| ask.seq).max() else {
		return done(failed);
	};
	let newest = asks.iter().filter_map(|ask| ask.serial.map(|serial| (ask.seq, serial))).max_by_key(|(seq, _)| *seq);
	let Some((seq, asked)) = newest else {
		say(&format!("relay: {} ask(s) arrived, none of which names a serial; nothing to do", asks.len()));
		return done(consume(side, highest, say) || failed);
	};
	say(&format!("relay: the coordinator asks for release {asked}"));

	// 3. Waiting keeps the ask: the cursor stays, so the next tick reads it
	//    again.
	match side.waiting() {
		Ok(None) => {}
		Ok(Some(why)) => {
			say(&format!("relay: not now ({why}); the ask is read again next tick"));
			return done(failed);
		}
		Err(err) => {
			// Not counted (the count lives in the record that cannot be read;
			// file_host's HomeFailuresOpen says so), but never a quiet wait.
			say(&format!("relay: {err}; the ask is read again next tick"));
			return EXIT_FAILED;
		}
	}
	let main = match side.main_serial() {
		Ok(main) => main,
		Err(err) => {
			say(&format!("relay: main's release could not be read ({err}); the ask is read again next tick"));
			side.count("relay_failed");
			return EXIT_FAILED;
		}
	};
	let applied = match side.applied_serial() {
		Ok(applied) => applied,
		Err(err) => {
			// Never taken as "none applied", which would let any serial in.
			say(&format!("relay: the release home applied could not be read ({err}); the ask is read again next tick"));
			side.count("relay_failed");
			return EXIT_FAILED;
		}
	};
	match decide(asked, main, applied) {
		Decision::Deploy => match side.want(asked, seq) {
			Ok(true) => say(&format!("relay: release {asked} is main's and newer than home's; the deploy is asked for")),
			Ok(false) => {
				say("relay: another deploy was asked for first; the ask is read again next tick");
				return done(failed);
			}
			Err(err) => {
				say(&format!("relay: the marker could not be written ({err}); the ask is read again next tick"));
				side.count("relay_failed");
				return EXIT_FAILED;
			}
		},
		Decision::NotMain => say(&format!("relay: release {asked} is not main's current release ({main}); nothing to do")),
		Decision::NotNewer => {
			let applied = applied.map_or_else(|| "none".to_owned(), |applied| applied.to_string());
			say(&format!("relay: release {asked} is not newer than home's ({applied}); nothing to do"));
		}
	}
	done(consume(side, highest, say) || failed)
}

/// The asks up to `highest` consumed; true when the cursor could not be
/// written, which is counted (they are read again next tick).
fn consume(side: &mut dyn Side, highest: i64, say: &mut dyn FnMut(&str)) -> bool {
	match side.set_cursor(highest) {
		Ok(()) => false,
		Err(err) => {
			say(&format!("relay: the cursor could not be written ({err}); the asks are read again next tick"));
			side.count("relay_failed");
			true
		}
	}
}

// ── Reports ─────────────────────────────────────────────────────────────────

/// The schema a report's body names (paulgsc/some-ui `apps/mailbox`,
/// some-ui#3677), which the mailbox holds it to.
pub(crate) const REPORT_SCHEMA: &str = "some-ui.deploy-applied/1";

/// The most names one release's reports may take: `deployed-<serial>.json`,
/// then `deployed-<serial>-<n>.json` for n 2 to 99, the mailbox's own bound.
pub(crate) const REPORT_NAMES: u32 = 99;

/// What one deploy pass did to the release it tried, as the mailbox is told it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Report {
	/// The release the pass tried (main's) and its commit. Home runs it when
	/// `outcome` is `ready`; otherwise it runs the release before it.
	pub(crate) serial: u64,
	pub(crate) commit: String,
	/// Seconds since the epoch.
	pub(crate) at: i64,
	pub(crate) outcome: &'static str,
	pub(crate) reason: Option<String>,
}

/// A pass's report, from its exit status, whether it stayed on the previous
/// release because main's failed here before, and the release it tried.
/// Fixed words only: never a log line, which could carry anything a
/// container printed. None when the pass tried nothing (main could not be
/// read): there is no release to say anything of.
pub(crate) fn report_of(code: u8, skipped: bool, tried: Option<(u64, String)>, at: i64) -> Option<Report> {
	let (serial, commit) = tried?;
	let (outcome, reason) = match code {
		deploy::EXIT_DEPLOYED if skipped => ("refused", Some("it failed on home before, and is skipped until a newer release forms")),
		deploy::EXIT_DEPLOYED => ("ready", None),
		deploy::EXIT_ROLLED_BACK => ("rolled-back", Some("it did not come up; the previous release was put back")),
		deploy::EXIT_NOTHING_READY => ("stuck", Some("it did not come up, and nothing could be put back: home needs the owner")),
		_ => (
			"refused",
			Some("it was not applied, and nothing was replaced: `journalctl -u home-deploy` on home says why"),
		),
	};
	Some(Report {
		serial,
		commit,
		at,
		outcome,
		reason: reason.map(str::to_owned),
	})
}

impl Report {
	/// Its body: `{schema, serial, commit, at, outcome, reason?}`.
	pub(crate) fn body(&self) -> Value {
		let mut body = Map::new();
		body.insert("schema".to_owned(), json!(REPORT_SCHEMA));
		body.insert("serial".to_owned(), json!(self.serial));
		body.insert("commit".to_owned(), json!(self.commit));
		body.insert("at".to_owned(), json!(rfc3339(self.at)));
		body.insert("outcome".to_owned(), json!(self.outcome));
		if let Some(reason) = &self.reason {
			body.insert("reason".to_owned(), json!(reason));
		}
		Value::Object(body)
	}
}

/// The `n`th name a report of `serial` may take (1 is the first).
pub(crate) fn report_name(serial: u64, n: u32) -> String {
	if n <= 1 {
		format!("deployed-{serial}.json")
	} else {
		format!("deployed-{serial}-{n}.json")
	}
}

/// The outbox with `report` added, at most [`OUTBOX_KEPT`] kept, oldest
/// dropped first.
pub(crate) fn queue(mut outbox: Vec<Value>, report: &Report) -> Vec<Value> {
	outbox.push(json!({"serial": report.serial, "body": report.body()}));
	let drop = outbox.len().saturating_sub(OUTBOX_KEPT);
	outbox.drain(..drop);
	outbox
}

/// `YYYY-MM-DD` of a day counted from 1970-01-01 (Howard Hinnant's
/// `civil_from_days`).
const fn civil(days: i64) -> (i64, i64, i64) {
	let z = days + 719_468;
	let era = z.div_euclid(146_097);
	let doe = z.rem_euclid(146_097);
	let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let day = doy - (153 * mp + 2) / 5 + 1;
	let month = if mp < 10 { mp + 3 } else { mp - 9 };
	let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
	(year, month, day)
}

const fn parts(at: i64) -> (i64, i64, i64, i64, i64, i64) {
	let (year, month, day) = civil(at.div_euclid(86_400));
	let second = at.rem_euclid(86_400);
	(year, month, day, second / 3600, second % 3600 / 60, second % 60)
}

/// `2026-12-05T10:00:00Z`.
pub(crate) fn rfc3339(at: i64) -> String {
	let (year, month, day, hour, minute, second) = parts(at);
	format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

// ── The mailbox, through curl ───────────────────────────────────────────────

/// `mailbox_kit`'s transport, through `curl`: envctl has no async runtime and
/// no HTTP client of its own, and runs git, docker and sops the same way.
/// The whole request is curl's config, on its standard input, so the token
/// is never on a command line. An error names curl's exit status only: its
/// message would name the Worker's host.
pub(crate) struct Curl;

/// One line of curl's config: `name = "value"`, the value escaped as curl
/// reads a quoted one.
fn config_line(name: &str, value: &str) -> String {
	let mut line = String::from(name) + " = \"";
	for c in value.chars() {
		match c {
			'\\' => line.push_str("\\\\"),
			'"' => line.push_str("\\\""),
			'\n' => line.push_str("\\n"),
			'\r' => line.push_str("\\r"),
			'\t' => line.push_str("\\t"),
			c => line.push(c),
		}
	}
	line.push_str("\"\n");
	line
}

/// curl's config for `request`.
pub(crate) fn config_of(request: &Request) -> Result<String, String> {
	let method = match request.method {
		Method::Get => "GET",
		Method::Put => "PUT",
		Method::Delete => "DELETE",
	};
	let mut config = config_line("url", &request.url);
	config.push_str(&config_line("request", method));
	config.push_str(&config_line("header", &(String::from("Authorization: Bearer ") + request.token.expose())));
	if let Some(tag) = &request.if_match {
		config.push_str(&config_line("header", &(String::from("If-Match: ") + tag)));
	}
	if let Some(body) = &request.body {
		let text = std::str::from_utf8(body).map_err(|err| format!("a body that is not UTF-8: {err}"))?;
		config.push_str(&config_line("header", "Content-Type: application/json"));
		config.push_str(&config_line("data-binary", text));
	}
	Ok(config)
}

/// curl's output, `-w '\n%{http_code}'` after the body, as a response.
pub(crate) fn response_of(stdout: &[u8]) -> Result<Response, String> {
	let at = stdout.iter().rposition(|byte| *byte == b'\n').ok_or("curl wrote no status")?;
	let status = std::str::from_utf8(&stdout[at + 1..])
		.map_err(|err| format!("curl's status is not text: {err}"))?
		.trim()
		.parse::<u16>()
		.map_err(|err| format!("curl's status is not a number: {err}"))?;
	if status == 0 {
		return Err("no response".to_owned());
	}
	Ok(Response {
		status,
		body: stdout[..at].to_vec(),
	})
}

fn curl(request: &Request) -> Result<Response, String> {
	let config = config_of(request)?;
	let mut child = Command::new("curl")
		.args(["-sS", "--proto", "=https", "--max-time", "30", "-K", "-", "-w", "\n%{http_code}"])
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.spawn()
		.map_err(|err| format!("curl could not run: {err}"))?;
	if let Some(mut stdin) = child.stdin.take() {
		stdin.write_all(config.as_bytes()).map_err(|err| format!("curl's config could not be written: {err}"))?;
	}
	let output = child.wait_with_output().map_err(|err| format!("curl did not finish: {err}"))?;
	if !output.status.success() {
		return Err(output.status.code().map_or_else(|| "curl was killed".to_owned(), |code| format!("curl exited {code}")));
	}
	response_of(&output.stdout)
}

impl MailboxTransport for Curl {
	type Error = String;

	fn send(&self, request: Request) -> impl Future<Output = Result<Response, Self::Error>> + Send {
		std::future::ready(curl(&request))
	}
}

/// Runs a future [`Curl`] drives to its end: each of its requests is done
/// before it returns, so the future is ready at its first poll.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
	let mut future = std::pin::pin!(future);
	let mut context = std::task::Context::from_waker(std::task::Waker::noop());
	loop {
		if let std::task::Poll::Ready(output) = future.as_mut().poll(&mut context) {
			return output;
		}
		std::thread::yield_now();
	}
}

// ── The real side ───────────────────────────────────────────────────────────

/// The names in a decrypted `file_host.sops.env` the relay reads.
const URL: &str = "MAILBOX_URL";
const TOKEN: &str = "MAILBOX_TOKEN";

/// The mailbox `file_host` reaches, from the release's own
/// `deploy/<role>/file_host.sops.env`.
fn mailbox_from(sops: &[String], tree: &Path, role: &str) -> Result<Mailbox<Curl>> {
	let file = crate::sops::decrypt(sops, tree, &crate::sops::relative(role, "file_host"))?;
	let value = |name: &str| -> Result<String> {
		file
			.get(name)
			.filter(|value| !value.is_empty())
			.cloned()
			.with_context(|| format!("deploy/{role}/file_host.sops.env sets no {name}"))
	};
	let url = value(URL)?;
	let token = value(TOKEN)?;
	Mailbox::new(&url, Token::new(token), Curl).map_err(|why| anyhow::anyhow!("{URL}: {why}"))
}

/// The tick on home: the mailbox through curl, the deploy's own records.
pub(crate) struct RealSide<'a> {
	pub(crate) host: &'a mut RealHost,
	pub(crate) demand: &'a mut RealDemand,
	/// The words that run sops as the checkout's user.
	pub(crate) sops: Vec<String>,
	pub(crate) role: String,
	pub(crate) wall: f64,
	mailbox: Option<Mailbox<Curl>>,
}

impl<'a> RealSide<'a> {
	pub(crate) const fn new(host: &'a mut RealHost, demand: &'a mut RealDemand, sops: Vec<String>, role: String, wall: f64) -> Self {
		Self {
			host,
			demand,
			sops,
			role,
			wall,
			mailbox: None,
		}
	}

	/// The mailbox, its credentials decrypted once a tick, from the tree of
	/// the release last applied (what `file_host` runs with), else the
	/// checkout.
	fn mailbox(&mut self) -> Result<&Mailbox<Curl>, String> {
		if self.mailbox.is_none() {
			let tree = self.host.applied_tree().unwrap_or_else(|| self.host.checkout().to_owned());
			let mailbox = mailbox_from(&self.sops, &tree, &self.role).map_err(|err| format!("{err:#}"))?;
			self.mailbox = Some(mailbox);
		}
		self.mailbox.as_ref().ok_or_else(|| "no mailbox".to_owned())
	}
}

impl Side for RealSide<'_> {
	fn reports(&mut self) -> Result<Vec<Value>, String> {
		self.host.outbox()
	}

	fn keep_reports(&mut self, left: &[Value]) -> Result<(), String> {
		self.host.set_outbox(left)
	}

	fn post(&mut self, serial: u64, body: Vec<u8>) -> Result<String, PostFailure> {
		let mailbox = self.mailbox().map_err(|why| PostFailure { why, permanent: false })?;
		post_walk(serial, &mut |name| block_on(mailbox.put(Folder::Deployed, name, body.clone())))
	}

	fn asks(&mut self, after: i64) -> Result<Vec<Ask>, String> {
		let mailbox = self.mailbox()?;
		let mut listed = Vec::new();
		let mut after = after;
		let mut items = Vec::new();
		for _ in 0..PAGES {
			let page = block_on(mailbox.list(Folder::Deploy, after, PAGE_LIMIT)).map_err(|err| err.to_string())?;
			let full = page.len() >= usize::try_from(PAGE_LIMIT).map_err(|err| err.to_string())?;
			for item in page {
				after = after.max(item.seq);
				listed.push((item.seq, item.name.clone()));
				items.push(item);
			}
			if !full {
				break;
			}
		}
		Ok(read_newest(&listed, &mut |name| {
			let item = items.iter().find(|item| item.name == name).ok_or(MailboxError::NotFound)?;
			block_on(mailbox.get(Folder::Deploy, item))
		}))
	}

	fn cursor(&mut self) -> Result<i64, String> {
		self.host.relay_cursor()
	}

	fn set_cursor(&mut self, seq: i64) -> Result<(), String> {
		self.host.set_relay_cursor(seq)
	}

	fn waiting(&mut self) -> Result<Option<String>, String> {
		if self.demand.read_marker().is_some() {
			return Ok(Some("a deploy is already asked for".to_owned()));
		}
		let state = self.demand.read_state()?;
		let Some(last_pull) = state.get("last_pull_at").and_then(Value::as_i64) else {
			return Ok(None);
		};
		#[allow(clippy::cast_precision_loss)] // Unix seconds, far below 2^52
		let since = self.wall - last_pull as f64;
		#[allow(clippy::cast_precision_loss)] // 600
		let gap = deploy::PULL_GAP_SECONDS as f64;
		Ok((since < gap).then(|| format!("the last pull was under {} s ago", deploy::PULL_GAP_SECONDS)))
	}

	fn main_serial(&mut self) -> Result<u64, String> {
		self.host.newest().map(|target| target.release.serial)
	}

	fn applied_serial(&mut self) -> Result<Option<u64>, String> {
		let Some(commit) = self.host.applied().or_else(|| self.host.checked_out()) else {
			return Ok(None);
		};
		self
			.host
			.at(&commit)
			.map(|target| Some(target.release.serial))
			.map_err(|err| format!("main {commit}: {err}"))
	}

	fn want(&mut self, serial: u64, seq: i64) -> Result<bool, String> {
		self.demand.request_release(serial, seq, deploy::whole(self.wall)).map_err(|err| format!("{err:#}"))
	}

	fn count(&mut self, what: &str) {
		count_in(self.demand, what);
	}

	fn record(&mut self) -> Result<(), String> {
		self.demand.read_state().map(drop)
	}

	fn stamp(&mut self) -> Result<(), String> {
		let mut state = self.demand.read_state()?;
		state.insert(LAST_TICK.to_owned(), json!(deploy::whole(self.wall)));
		self.demand.write_state(&state).map_err(|err| format!("state.json could not be written: {err:#}"))
	}
}

/// `state.json`'s key for when the relay last ticked, in seconds since the
/// epoch: `file_host` exports it and `DeployRelayStale` fires when it ages
/// past an hour (#1326).
pub(crate) const LAST_TICK: &str = "relay_last_tick_at";

/// Count one `what` in `state.json`. Strictly: a record that cannot be read
/// is never written anew from nothing, which would drop its last pull and
/// its totals; `file_host`'s `HomeFailuresOpen` says so instead.
pub(crate) fn count_in(demand: &mut dyn Demand, what: &str) {
	let mut state = match demand.read_state() {
		Ok(state) => state,
		Err(err) => {
			println!("relay: could not count {what}: {err} (file_host's HomeFailuresOpen says so)");
			return;
		}
	};
	let mut counts = deploy::counts_of(&state);
	deploy::bump(&mut counts, what, 1);
	state.insert("counts".to_owned(), Value::Object(counts));
	if let Err(err) = demand.write_state(&state) {
		println!("relay: could not count {what} in state.json: {err:#}");
	}
}

/// Whether `report` says again what the last one queued said: the same
/// release, the same outcome. A `make home-deploy` run again on the release
/// it applied says nothing new, so it takes no name of the release's 99.
pub(crate) fn repeats(last: Option<&(u64, String)>, report: &Report) -> bool {
	last.is_some_and(|(serial, outcome)| *serial == report.serial && outcome == report.outcome)
}

/// After a deploy pass: its report, into the outbox, unless it repeats the
/// last one. Never fails the pass; what it cannot do it says, and each
/// report lost (not queued, or the oldest dropped past [`OUTBOX_KEPT`]) is
/// handed to `count` as `report_failed` (#1326).
pub(crate) fn record(host: &RealHost, code: u8, skipped: bool, tried: Option<(u64, String)>, at: i64, count: &mut dyn FnMut(&str)) {
	let Some(report) = report_of(code, skipped, tried, at) else {
		println!("deploy: main's release could not be read, so there is no release to report to the mailbox");
		return;
	};
	let outbox = match host.outbox() {
		Ok(outbox) => outbox,
		Err(err) => {
			// Not written anew from nothing (the relay also counts the
			// outbox each tick it cannot read it).
			println!("deploy: release {}'s outcome is not queued for the mailbox: {err}", report.serial);
			count("report_failed");
			return;
		}
	};
	// A record that cannot be read only costs the check for a repeat: the
	// report is queued all the same, never lost for it.
	let last = match host.last_reported() {
		Ok(last) => last,
		Err(err) => {
			println!("deploy: the last report cannot be read ({err}); queuing this one regardless");
			None
		}
	};
	if repeats(last.as_ref(), &report) {
		println!("deploy: release {} is {} as last reported; nothing new for the mailbox", report.serial, report.outcome);
		return;
	}
	let dropped = (outbox.len() + 1).saturating_sub(OUTBOX_KEPT);
	// Only once it is in the outbox is it the last reported: one that never
	// reached it is never a repeat to skip (#1326).
	if let Err(err) = host.set_outbox(&queue(outbox, &report)) {
		println!("deploy: release {}'s outcome is not queued for the mailbox: {err}", report.serial);
		count("report_failed");
		return;
	}
	if dropped > 0 {
		println!("deploy: the outbox keeps {OUTBOX_KEPT} reports; the oldest {dropped} were dropped unposted");
		for _ in 0..dropped {
			count("report_failed");
		}
	}
	if let Err(err) = host.set_last_reported(report.serial, report.outcome) {
		// This report is queued and will be posted: only a later same
		// report is queued again, under another of the release's names.
		println!("deploy: the last report could not be recorded: {err}");
	}
	println!(
		"deploy: release {}'s outcome ({}) is queued for the mailbox (`envctl relay` posts it)",
		report.serial, report.outcome
	);
}

/// Counts a tick that failed before it could start (its host, its lock), in
/// `state.json`, strictly.
pub(crate) fn count_early(demand: &mut RealDemand, why: &str) {
	println!("relay: {why}");
	count_in(demand, "relay_failed");
}

/// The words that run sops as `as_user`, from the shell's own sops.
pub(crate) fn sops_as(as_user: &[String], shell: &indexmap::IndexMap<String, String>) -> Vec<String> {
	let mut words = as_user.to_vec();
	words.extend(crate::sops::program(shell));
	words
}

/// The deploy's state directory, as `envctl deploy` resolves it.
pub(crate) fn state_dir_of(given: Option<PathBuf>, home: Option<&str>) -> Result<PathBuf> {
	let state_dir = given.unwrap_or_else(|| deploy::default_state_dir(None, home));
	std::path::absolute(&state_dir).context("reading the current directory")
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The property the owner's design rests on: whoever holds the ask's
	/// token, only main's current release, and only one newer than home's,
	/// is ever deployed.
	#[test]
	fn only_mains_current_release_newer_than_homes_deploys() {
		// (asked, main, applied) → decision
		let cases: [(u64, u64, Option<u64>, Decision); 12] = [
			(205, 205, Some(204), Decision::Deploy),
			(205, 205, None, Decision::Deploy),
			(210, 210, Some(204), Decision::Deploy),
			// An ask main does not hold yet, or no longer: nothing.
			(206, 205, Some(204), Decision::NotMain),
			(204, 205, Some(203), Decision::NotMain),
			(1, 205, Some(204), Decision::NotMain),
			(u64::MAX, 205, Some(204), Decision::NotMain),
			(0, 205, None, Decision::NotMain),
			// Main's release, but home runs it (or newer) already.
			(205, 205, Some(205), Decision::NotNewer),
			(205, 205, Some(206), Decision::NotNewer),
			(0, 0, None, Decision::Deploy),
			(0, 0, Some(0), Decision::NotNewer),
		];
		for (asked, main, applied, expected) in cases {
			assert_eq!(decide(asked, main, applied), expected, "asked {asked}, main {main}, applied {applied:?}");
		}
	}

	#[test]
	fn an_asks_serial_is_its_bodys_whole_number() {
		assert_eq!(serial_of(br#"{"serial": 205, "at": "2026-12-05T10:00:00Z"}"#), Some(205));
		for body in [&br#"{"serial": "205"}"#[..], br#"{"serial": -1}"#, br#"{"serial": 2.5}"#, b"205", b"not json", b"{}"] {
			assert_eq!(serial_of(body), None, "{}", String::from_utf8_lossy(body));
		}
	}

	#[derive(Clone, Copy, PartialEq, Eq)]
	enum Down {
		Post,
		Refused,
		Asks,
		Applied,
		State,
		/// The outbox and the cursor cannot be written.
		Write,
	}

	#[derive(Default)]
	struct FakeSide {
		outbox: Vec<Value>,
		posted: Vec<String>,
		asks: Vec<Ask>,
		/// Which of the mailbox's calls fail.
		down: Option<Down>,
		cursor: i64,
		waiting: Option<String>,
		main: u64,
		applied: Option<u64>,
		marker: Option<(u64, i64)>,
		marker_taken: bool,
		counts: Vec<String>,
		fetched: bool,
		stamped: usize,
	}

	impl Side for FakeSide {
		fn reports(&mut self) -> Result<Vec<Value>, String> {
			Ok(self.outbox.clone())
		}

		fn keep_reports(&mut self, left: &[Value]) -> Result<(), String> {
			if self.down == Some(Down::Write) {
				return Err("could not write reports.json".to_owned());
			}
			self.outbox = left.to_vec();
			Ok(())
		}

		fn post(&mut self, serial: u64, _body: Vec<u8>) -> Result<String, PostFailure> {
			if self.down == Some(Down::Post) {
				return Err(PostFailure {
					why: "the mailbox could not be reached".to_owned(),
					permanent: false,
				});
			}
			if self.down == Some(Down::Refused) {
				return Err(PostFailure {
					why: "refused".to_owned(),
					permanent: true,
				});
			}
			let name = report_name(serial, 1);
			self.posted.push(name.clone());
			Ok(name)
		}

		fn asks(&mut self, after: i64) -> Result<Vec<Ask>, String> {
			if self.down == Some(Down::Asks) {
				return Err("the mailbox could not be reached".to_owned());
			}
			Ok(self.asks.iter().filter(|ask| ask.seq > after).cloned().collect())
		}

		fn cursor(&mut self) -> Result<i64, String> {
			Ok(self.cursor)
		}

		fn set_cursor(&mut self, seq: i64) -> Result<(), String> {
			if self.down == Some(Down::Write) {
				return Err("could not write relay.json".to_owned());
			}
			self.cursor = seq;
			Ok(())
		}

		fn waiting(&mut self) -> Result<Option<String>, String> {
			if self.down == Some(Down::State) {
				return Err("state.json is not JSON".to_owned());
			}
			Ok(self.waiting.clone())
		}

		fn main_serial(&mut self) -> Result<u64, String> {
			self.fetched = true;
			Ok(self.main)
		}

		fn applied_serial(&mut self) -> Result<Option<u64>, String> {
			if self.down == Some(Down::Applied) {
				return Err("unreadable".to_owned());
			}
			Ok(self.applied)
		}

		fn want(&mut self, serial: u64, seq: i64) -> Result<bool, String> {
			if self.marker_taken {
				return Ok(false);
			}
			self.marker = Some((serial, seq));
			Ok(true)
		}

		fn count(&mut self, what: &str) {
			self.counts.push(what.to_owned());
		}

		fn record(&mut self) -> Result<(), String> {
			if self.down == Some(Down::State) {
				return Err("state.json is not JSON".to_owned());
			}
			Ok(())
		}

		fn stamp(&mut self) -> Result<(), String> {
			if self.down == Some(Down::State) {
				return Err("state.json is not JSON".to_owned());
			}
			self.stamped += 1;
			Ok(())
		}
	}

	fn run(side: &mut FakeSide) -> (u8, Vec<String>) {
		let mut said = Vec::new();
		let code = tick(side, &mut |line| said.push(line.to_owned()));
		(code, said)
	}

	fn ask(seq: i64, serial: u64) -> Ask {
		Ask {
			seq,
			serial: Some(serial),
			unread: None,
			transient: false,
		}
	}

	#[test]
	fn no_ask_reads_nothing_else() {
		let mut side = FakeSide { main: 5, ..FakeSide::default() };
		assert_eq!(run(&mut side).0, 0);
		assert!(!side.fetched && side.marker.is_none() && side.cursor == 0);
	}

	#[test]
	fn the_newest_ask_for_mains_release_writes_the_marker_once() {
		let mut side = FakeSide {
			asks: vec![ask(3, 204), ask(7, 205)],
			main: 205,
			applied: Some(204),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, 0);
		assert_eq!(side.marker, Some((205, 7)));
		assert_eq!(side.cursor, 7);
		// The ask is consumed: the next tick writes nothing.
		side.marker = None;
		assert_eq!(run(&mut side).0, 0);
		assert_eq!(side.marker, None);
	}

	#[test]
	fn an_ask_that_is_not_mains_or_not_newer_is_consumed_without_a_marker() {
		for (asked, main, applied) in [(206, 205, Some(204)), (205, 205, Some(205))] {
			let mut side = FakeSide {
				asks: vec![ask(1, asked)],
				main,
				applied,
				..FakeSide::default()
			};
			assert_eq!(run(&mut side).0, 0);
			assert_eq!((side.marker, side.cursor), (None, 1));
		}
	}

	#[test]
	fn a_waiting_deploy_keeps_the_ask_for_the_next_tick() {
		let mut side = FakeSide {
			asks: vec![ask(1, 205)],
			main: 205,
			applied: Some(204),
			waiting: Some("a deploy is already asked for".to_owned()),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, 0);
		assert_eq!((side.marker, side.cursor, side.fetched), (None, 0, false));
		side.waiting = None;
		run(&mut side);
		assert_eq!((side.marker, side.cursor), (Some((205, 1)), 1));
	}

	#[test]
	fn a_marker_written_first_by_another_keeps_the_ask() {
		let mut side = FakeSide {
			asks: vec![ask(1, 205)],
			main: 205,
			marker_taken: true,
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, 0);
		assert_eq!(side.cursor, 0);
	}

	#[test]
	fn an_unreadable_ask_is_consumed_and_never_deploys() {
		let mut side = FakeSide {
			asks: vec![Ask {
				seq: 4,
				serial: None,
				unread: None,
				transient: false,
			}],
			main: 205,
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, 0);
		assert_eq!((side.marker, side.cursor, side.fetched), (None, 4, false));
	}

	#[test]
	fn a_mailbox_that_cannot_be_read_is_counted() {
		let mut side = FakeSide {
			down: Some(Down::Asks),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, EXIT_FAILED);
		assert_eq!(side.counts, ["relay_failed"]);
	}

	/// #1326: an outbox or a cursor that cannot be written is counted, never
	/// only said.
	#[test]
	fn an_outbox_or_cursor_that_cannot_be_written_is_counted() {
		let report = report_of(deploy::EXIT_DEPLOYED, false, Some(tried(205)), 1_796_464_800).unwrap();
		let mut side = FakeSide {
			outbox: queue(Vec::new(), &report),
			down: Some(Down::Write),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, EXIT_FAILED);
		assert_eq!(side.counts, ["report_failed"]);
		assert_eq!(side.outbox.len(), 1, "as it was");

		let mut side = FakeSide {
			asks: vec![ask(4, 204)],
			main: 205,
			applied: Some(205),
			down: Some(Down::Write),
			..FakeSide::default()
		};
		let (code, said) = run(&mut side);
		assert_eq!(code, EXIT_FAILED);
		assert_eq!((side.counts.as_slice(), side.cursor), (&["relay_failed".to_owned()][..], 0), "{said:?}");
	}

	/// #1326: a report whose outbox write fails is an error for the caller
	/// to count, and is not recorded as the last reported, so the same
	/// report next time is queued, not skipped as a repeat.
	#[test]
	fn a_report_that_never_reached_the_outbox_is_no_repeat() {
		let dir = std::env::temp_dir().join(format!("envctl-relay-record-{}", std::process::id()));
		let state = dir.join("state");
		std::fs::create_dir_all(&state).unwrap();
		let host = RealHost::new(dir.clone(), &state, "home", None, Vec::new()).unwrap();
		// The outbox's temporary file is a folder: its write fails.
		let blocker = state.join(".reports.json.tmp");
		std::fs::create_dir_all(blocker.join("held")).unwrap();
		let mut counted = Vec::new();
		record(&host, deploy::EXIT_DEPLOYED, false, Some(tried(205)), 1_796_464_800, &mut |what| {
			counted.push(what.to_owned());
		});
		assert_eq!(counted, ["report_failed"]);
		assert_eq!(host.outbox().unwrap(), Vec::<Value>::new());
		assert_eq!(host.last_reported().unwrap(), None, "never the last reported");

		std::fs::remove_dir_all(&blocker).unwrap();
		record(&host, deploy::EXIT_DEPLOYED, false, Some(tried(205)), 1_796_464_900, &mut |what| {
			counted.push(what.to_owned());
		});
		assert_eq!(counted, ["report_failed"], "nothing more");
		assert_eq!(host.outbox().unwrap().len(), 1, "queued, not skipped as a repeat");
		assert_eq!(host.last_reported().unwrap(), Some((205, "ready".to_owned())));
		std::fs::remove_dir_all(&dir).unwrap();
	}

	/// #1326: reports dropped past [`OUTBOX_KEPT`] are counted, one each.
	#[test]
	fn reports_dropped_from_a_full_outbox_are_counted() {
		let dir = std::env::temp_dir().join(format!("envctl-relay-full-{}", std::process::id()));
		let state = dir.join("state");
		std::fs::create_dir_all(&state).unwrap();
		let host = RealHost::new(dir.clone(), &state, "home", None, Vec::new()).unwrap();
		let mut counted = Vec::new();
		for serial in 1..=u64::try_from(OUTBOX_KEPT).unwrap() + 2 {
			record(&host, deploy::EXIT_DEPLOYED, false, Some(tried(serial)), 0, &mut |what| {
				counted.push(what.to_owned());
			});
		}
		assert_eq!(host.outbox().unwrap().len(), OUTBOX_KEPT);
		assert_eq!(counted, ["report_failed", "report_failed"]);
		std::fs::remove_dir_all(&dir).unwrap();
	}

	/// #1326: a `relay.json` that cannot be read is written anew by `record`,
	/// as by the cursor, so it stops failing every later report's record.
	#[test]
	fn an_unreadable_relay_record_is_written_anew_by_a_report() {
		let dir = std::env::temp_dir().join(format!("envctl-relay-anew-{}", std::process::id()));
		let state = dir.join("state");
		std::fs::create_dir_all(&state).unwrap();
		std::fs::write(state.join("relay.json"), "not json").unwrap();
		let host = RealHost::new(dir.clone(), &state, "home", None, Vec::new()).unwrap();
		record(&host, deploy::EXIT_DEPLOYED, false, Some(tried(205)), 0, &mut |what| panic!("{what}"));
		assert_eq!(host.last_reported().unwrap(), Some((205, "ready".to_owned())));
		std::fs::remove_dir_all(&dir).unwrap();
	}

	/// #1326: writing `last` keeps a cursor the record already holds.
	#[test]
	fn a_report_keeps_the_relays_cursor() {
		let dir = std::env::temp_dir().join(format!("envctl-relay-keep-{}", std::process::id()));
		let state = dir.join("state");
		std::fs::create_dir_all(&state).unwrap();
		let host = RealHost::new(dir.clone(), &state, "home", None, Vec::new()).unwrap();
		host.set_relay_cursor(9).unwrap();
		record(&host, deploy::EXIT_DEPLOYED, false, Some(tried(205)), 0, &mut |what| panic!("{what}"));
		assert_eq!(host.relay_cursor().unwrap(), 9);
		assert_eq!(host.last_reported().unwrap(), Some((205, "ready".to_owned())));
		std::fs::remove_dir_all(&dir).unwrap();
	}

	/// #1326: a record that cannot be read fails the tick, ask or none.
	#[test]
	fn an_unreadable_record_fails_a_tick_with_no_ask() {
		let mut side = FakeSide {
			down: Some(Down::State),
			..FakeSide::default()
		};
		let (code, said) = run(&mut side);
		assert_eq!(code, EXIT_FAILED, "{said:?}");
		assert!(side.counts.is_empty(), "nothing to count it in");
	}

	/// #1326: every tick that ends is stamped, ask or none, failed or not,
	/// so a relay that stops ticking (or never finishes one) ages its stamp
	/// (`DeployRelayStale`).
	#[test]
	fn every_tick_is_stamped() {
		let mut side = FakeSide::default();
		assert_eq!(run(&mut side).0, 0);
		let mut busy = FakeSide {
			asks: vec![ask(1, 205)],
			main: 205,
			applied: Some(204),
			down: Some(Down::Asks),
			..FakeSide::default()
		};
		assert_eq!(run(&mut busy).0, EXIT_FAILED);
		assert_eq!((side.stamped, busy.stamped), (1, 1));
	}

	/// #1326: the real stamp keeps the record and adds the tick's time; over
	/// a record that cannot be read it writes nothing.
	#[test]
	fn the_real_stamp_keeps_the_record() {
		let dir = std::env::temp_dir().join(format!("envctl-relay-stamp-{}", std::process::id()));
		let state = dir.join("state");
		let deploy_dir = dir.join("deploy");
		std::fs::create_dir_all(&state).unwrap();
		std::fs::create_dir_all(&deploy_dir).unwrap();
		std::fs::write(deploy_dir.join("state.json"), r#"{"counts":{"pulls":4},"last_pull_at":7}"#).unwrap();
		let mut host = RealHost::new(dir.clone(), &state, "home", None, Vec::new()).unwrap();
		let mut demand = RealDemand::new(deploy_dir.clone());
		let mut side = RealSide::new(&mut host, &mut demand, Vec::new(), "home".to_owned(), 1_800_000_000.5);
		side.stamp().unwrap();
		let written = RealDemand::new(deploy_dir.clone()).read_state().unwrap();
		assert_eq!(written["relay_last_tick_at"], json!(1_800_000_000_i64));
		assert_eq!((written["counts"].clone(), written["last_pull_at"].clone()), (json!({"pulls": 4}), json!(7)));
		std::fs::write(deploy_dir.join("state.json"), "not json").unwrap();
		assert!(side.stamp().is_err());
		assert_eq!(std::fs::read_to_string(deploy_dir.join("state.json")).unwrap(), "not json");
		std::fs::remove_dir_all(&dir).unwrap();
	}

	/// #1326: a count over a record that cannot be read writes nothing.
	#[test]
	fn a_count_over_an_unreadable_record_writes_nothing() {
		let dir = std::env::temp_dir().join(format!("envctl-relay-count-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let mut demand = RealDemand::new(dir.clone());
		count_in(&mut demand, "report_failed");
		assert_eq!(demand.read_state().unwrap()["counts"], json!({"report_failed": 1}));
		std::fs::write(dir.join("state.json"), "not json").unwrap();
		count_in(&mut demand, "report_failed");
		assert_eq!(std::fs::read_to_string(dir.join("state.json")).unwrap(), "not json");
		std::fs::remove_dir_all(&dir).unwrap();
	}

	fn tried(serial: u64) -> (u64, String) {
		(serial, "c".repeat(40))
	}

	#[test]
	fn reports_are_posted_in_order_and_a_failure_keeps_them_and_is_counted() {
		let first = report_of(deploy::EXIT_DEPLOYED, false, Some(tried(205)), 1_796_464_800).unwrap();
		let second = report_of(deploy::EXIT_ROLLED_BACK, false, Some(tried(206)), 1_796_470_000).unwrap();
		let outbox = queue(queue(Vec::new(), &first), &second);
		let mut side = FakeSide {
			outbox: outbox.clone(),
			down: Some(Down::Post),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, EXIT_FAILED);
		assert_eq!(side.outbox, outbox);
		assert_eq!(side.counts, ["report_failed"]);
		side.down = None;
		assert_eq!(run(&mut side).0, 0);
		assert_eq!(side.posted, ["deployed-205.json", "deployed-206.json"]);
		assert!(side.outbox.is_empty());
	}

	/// The body some-ui#3677's mailbox takes: `{schema, serial, commit, at,
	/// outcome, reason?}`, the reason for anything but `ready`, in fixed words.
	#[test]
	fn a_report_says_what_became_of_the_release_tried_in_fixed_words() {
		let commit = "c".repeat(40);
		let ready = report_of(deploy::EXIT_DEPLOYED, false, Some(tried(205)), 1_796_464_800).unwrap();
		assert_eq!(
			ready.body(),
			json!({"schema": "some-ui.deploy-applied/1", "serial": 205, "commit": commit, "at": "2026-12-05T10:00:00Z", "outcome": "ready"})
		);
		for (code, skipped, outcome) in [
			(deploy::EXIT_ROLLED_BACK, false, "rolled-back"),
			(deploy::EXIT_DEPLOYED, true, "refused"),
			(deploy::EXIT_NOT_DEPLOYED, false, "refused"),
			(deploy::EXIT_NOTHING_READY, false, "stuck"),
		] {
			let report = report_of(code, skipped, Some(tried(206)), 0).unwrap();
			assert_eq!((report.outcome, report.serial), (outcome, 206));
			let reason = report.reason.unwrap();
			// The mailbox's rule: 1-500 chars, no control character, no U+2028
			// or U+2029, no white space at either end.
			assert!(!reason.is_empty() && reason.chars().count() <= 500, "{reason}");
			assert!(!reason.chars().any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}'), "{reason}");
			assert_eq!(reason.trim(), reason);
		}
		assert_eq!(report_of(deploy::EXIT_NOT_DEPLOYED, false, None, 0), None, "nothing tried, nothing to report");
	}

	#[test]
	fn a_releases_reports_take_its_names_in_turn() {
		assert_eq!(report_name(205, 1), "deployed-205.json");
		assert_eq!(report_name(205, 2), "deployed-205-2.json");
		assert_eq!(report_name(205, REPORT_NAMES), "deployed-205-99.json");
	}

	#[test]
	fn the_outbox_keeps_the_newest() {
		let mut outbox = Vec::new();
		for serial in 0..30 {
			outbox = queue(outbox, &report_of(0, false, Some(tried(serial)), 0).unwrap());
		}
		assert_eq!(outbox.len(), OUTBOX_KEPT);
		assert_eq!(outbox[0]["serial"], json!(10));
	}

	/// A report the mailbox will never take is dropped and counted, and the
	/// ones after it go out.
	#[test]
	fn a_report_the_mailbox_refuses_never_blocks_the_rest() {
		let outbox = queue(Vec::new(), &report_of(0, false, Some(tried(205)), 0).unwrap());
		let mut side = FakeSide {
			outbox,
			down: Some(Down::Refused),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, EXIT_FAILED);
		assert!(side.outbox.is_empty());
		assert_eq!(side.counts, ["report_failed"]);
	}

	/// An applied release that cannot be read is never "none applied",
	/// which would let any serial in: the ask waits, counted.
	#[test]
	fn an_unreadable_applied_release_keeps_the_ask() {
		let mut side = FakeSide {
			asks: vec![ask(1, 205)],
			main: 205,
			down: Some(Down::Applied),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, EXIT_FAILED);
		assert_eq!((side.marker, side.cursor), (None, 0));
		assert_eq!(side.counts, ["relay_failed"]);
	}

	#[test]
	fn an_ask_that_cannot_be_fetched_is_counted_and_passed_over() {
		let mut side = FakeSide {
			asks: vec![
				ask(1, 205),
				Ask {
					seq: 2,
					serial: None,
					unread: Some("deploy-206.json: a fetched item is not what its listing said".to_owned()),
					transient: false,
				},
			],
			main: 205,
			applied: Some(204),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, EXIT_FAILED);
		assert_eq!((side.marker, side.cursor), (Some((205, 1)), 2));
		assert_eq!(side.counts, ["relay_failed"]);
	}

	/// Only the newest bodies are fetched, newest first, until one reads; a
	/// body that cannot be fetched is passed over, never the end of the tick.
	#[test]
	fn the_newest_readable_ask_is_found_without_fetching_the_rest() {
		let listed: Vec<(i64, String)> = (1..=40).map(|seq| (seq, format!("deploy-{seq}.json"))).collect();
		let mut fetched = Vec::new();
		let asks = read_newest(&listed, &mut |name| {
			fetched.push(name.to_owned());
			match name {
				"deploy-40.json" => Err(MailboxError::Mismatch),
				"deploy-39.json" => Ok(b"not json".to_vec()),
				_ => Ok(br#"{"serial": 38}"#.to_vec()),
			}
		});
		assert_eq!(fetched, ["deploy-40.json", "deploy-39.json", "deploy-38.json"]);
		assert_eq!(asks.len(), 40);
		assert_eq!(asks[39].unread.as_deref(), Some("deploy-40.json: a fetched item is not what its listing said"));
		assert!(!asks[39].transient, "a mismatch is for good");
		assert_eq!((asks[38].serial, asks[37].serial, asks[0].serial), (None, Some(38), None));
		// None reads: at most FETCHED are asked for.
		let mut tries = 0;
		read_newest(&listed, &mut |_| {
			tries += 1;
			Err(MailboxError::Transport("down".to_owned()))
		});
		assert_eq!(tries, FETCHED);
	}

	/// The mailbox's answers to a report's names: the next name on a
	/// conflict, done on the same bytes, dropped when it is refused or the
	/// release has no name left, kept when the mailbox is unreachable.
	#[test]
	fn a_report_walks_its_releases_names() {
		let mut tried = Vec::new();
		let taken = post_walk(205, &mut |name| {
			tried.push(name.to_owned());
			Ok(if name == "deployed-205-3.json" { Put::Added { seq: 9 } } else { Put::Conflict })
		});
		assert_eq!(taken, Ok("deployed-205-3.json".to_owned()));
		assert_eq!(tried, ["deployed-205.json", "deployed-205-2.json", "deployed-205-3.json"]);
		assert_eq!(post_walk(205, &mut |_| Ok(Put::Unchanged { seq: 3 })), Ok("deployed-205.json".to_owned()));
		let full = post_walk(205, &mut |_| Ok(Put::Conflict)).unwrap_err();
		assert!(full.permanent);
		// A 422 is a mailbox not (yet) taking the shape: kept for a deploy of
		// the Worker, counted meanwhile.
		assert!(!post_walk(205, &mut |_| Err(MailboxError::Refused("schema".to_owned()))).unwrap_err().permanent);
		assert!(post_walk(205, &mut |_| Err(MailboxError::TooBig)).unwrap_err().permanent);
		assert!(!post_walk(205, &mut |_| Err(MailboxError::Transport("down".to_owned()))).unwrap_err().permanent);
		assert!(!post_walk(205, &mut |_| Err(MailboxError::Http(503))).unwrap_err().permanent);
	}

	/// An ask the mailbox could not give back this tick, but may next, is
	/// never passed over: the cursor stays below it, counted.
	#[test]
	fn an_ask_that_may_read_next_tick_holds_the_cursor() {
		let mut side = FakeSide {
			asks: vec![
				ask(1, 204),
				Ask {
					seq: 2,
					serial: None,
					unread: Some("deploy-205.json: the mailbox could not be reached".to_owned()),
					transient: true,
				},
			],
			main: 205,
			applied: Some(203),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, EXIT_FAILED);
		assert_eq!((side.marker, side.cursor, side.fetched), (None, 0, false));
		assert_eq!(side.counts, ["relay_failed"]);
	}

	/// A record that cannot say when the last pull was is never a quiet
	/// wait: the tick fails, so the unit says so, every tick until it reads.
	#[test]
	fn an_unreadable_record_fails_the_tick_and_keeps_the_ask() {
		let mut side = FakeSide {
			asks: vec![ask(1, 205)],
			main: 205,
			down: Some(Down::State),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, EXIT_FAILED);
		assert_eq!((side.marker, side.cursor), (None, 0));
	}

	/// Which failed fetches pass an ask over for good, and which hold it.
	#[test]
	fn only_an_ask_that_is_gone_or_garbled_is_passed_over() {
		for permanent in [
			MailboxError::NotFound,
			MailboxError::Mismatch,
			MailboxError::BadName,
			MailboxError::TooBig,
			MailboxError::Decode("a listing is not { items }"),
		] {
			assert!(fetch_is_permanent(&permanent), "{permanent}");
		}
		for transient in [
			MailboxError::Transport("down".to_owned()),
			MailboxError::Http(503),
			MailboxError::Unauthorized,
			MailboxError::Forbidden,
			MailboxError::Refused("folder".to_owned()),
		] {
			assert!(!fetch_is_permanent(&transient), "{transient}");
		}
	}

	/// A newer ask is read before an older one that keeps failing: the older
	/// is never fetched, so it can never hold the newer back.
	#[test]
	fn a_newer_ask_goes_through_past_an_older_one_that_cannot_be_read() {
		let listed = [(1, "deploy-204.json".to_owned()), (2, "deploy-205.json".to_owned())];
		let mut fetched = Vec::new();
		let asks = read_newest(&listed, &mut |name| {
			fetched.push(name.to_owned());
			if name == "deploy-204.json" {
				Err(MailboxError::Transport("down".to_owned()))
			} else {
				Ok(br#"{"serial": 205}"#.to_vec())
			}
		});
		assert_eq!(fetched, ["deploy-205.json"]);
		let mut side = FakeSide {
			asks,
			main: 205,
			applied: Some(204),
			..FakeSide::default()
		};
		assert_eq!(run(&mut side).0, 0);
		assert_eq!((side.marker, side.cursor), (Some((205, 2)), 2));
	}

	#[test]
	fn a_report_that_says_nothing_new_is_not_queued() {
		let ready = report_of(0, false, Some(tried(205)), 0).unwrap();
		assert!(repeats(Some(&(205, "ready".to_owned())), &ready));
		assert!(!repeats(Some(&(205, "refused".to_owned())), &ready));
		assert!(!repeats(Some(&(204, "ready".to_owned())), &ready));
		assert!(!repeats(None, &ready));
	}

	#[test]
	fn dates_are_civil() {
		assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
		assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
		assert_eq!(rfc3339(1_796_464_800), "2026-12-05T10:00:00Z");
	}

	#[test]
	fn curls_config_carries_the_request_and_escapes_it() {
		let request = Request {
			method: Method::Put,
			url: "https://mailbox.example/v1/deployed/items/deployed-1.json".to_owned(),
			token: Token::new("t\"k\\n".to_owned()),
			body: Some(br#"{"reason":"a \"quote\""}"#.to_vec()),
			if_match: None,
		};
		let config = config_of(&request).unwrap();
		assert_eq!(
			config,
			"url = \"https://mailbox.example/v1/deployed/items/deployed-1.json\"\n\
			 request = \"PUT\"\n\
			 header = \"Authorization: Bearer t\\\"k\\\\n\"\n\
			 header = \"Content-Type: application/json\"\n\
			 data-binary = \"{\\\"reason\\\":\\\"a \\\\\\\"quote\\\\\\\"\\\"}\"\n"
		);
	}

	#[test]
	fn curls_output_reads_as_a_response() {
		let response = response_of(b"{\"items\":[]}\n200").unwrap();
		assert_eq!((response.status, response.body.as_slice()), (200, &b"{\"items\":[]}"[..]));
		let empty = response_of(b"\n404").unwrap();
		assert_eq!((empty.status, empty.body.len()), (404, 0));
		assert!(response_of(b"\n000").is_err());
		assert!(response_of(b"no status").is_err());
	}

	/// The mailbox client, driven through a transport that answers at once,
	/// as curl does.
	#[test]
	fn the_mailbox_client_runs_without_a_runtime() {
		struct Answers;
		impl MailboxTransport for Answers {
			type Error = String;
			fn send(&self, request: Request) -> impl Future<Output = Result<Response, String>> + Send {
				assert!(request.url.ends_with("/v1/deploy/items?after=3&limit=50"), "{}", request.url);
				std::future::ready(Ok(Response {
					status: 200,
					body: br#"{"items":[]}"#.to_vec(),
				}))
			}
		}
		let mailbox = Mailbox::new("https://mailbox.example", Token::new("t".to_owned()), Answers).unwrap();
		assert_eq!(block_on(mailbox.list(Folder::Deploy, 3, PAGE_LIMIT)).unwrap(), Vec::new());
	}
}
