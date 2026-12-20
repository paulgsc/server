//! One fire of the on-call routine: `POST <ROUTINE_FIRE_URL>` with the
//! routine's token, through curl.
//!
//! The request is the routines API's (Claude Code docs, "Trigger a scheduled
//! task"): `Authorization: Bearer <token>`, `anthropic-beta:
//! experimental-cc-routine-2026-04-01`, `anthropic-version: 2023-06-01`, and
//! a body whose `text` carries no owner data. Its answer names the session it
//! started (`claude_code_session_id`).
//!
//! curl reads its whole config, the token's header included, from its
//! standard input (`-K -`): the token is never on a command line, where any
//! user could read it, and never in a log.

use crate::record::Outcome;
use std::io::Write as _;
use std::process::{Command, Stdio};

/// The routines API's beta, as its `/fire` endpoint ships under.
pub const BETA: &str = "experimental-cc-routine-2026-04-01";
/// The API version the endpoint takes.
pub const VERSION: &str = "2023-06-01";
/// The fire's body: it says only that asks are due, never which or whose.
/// The routine reads them from the mailbox itself.
pub const BODY: &str = r#"{"text":"asks are due"}"#;

/// What one fire came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fired {
	pub outcome: Outcome,
	/// The HTTP status, when there was an answer.
	pub status: Option<u16>,
	/// The session it started, when it says.
	pub session: Option<String>,
	/// A `429`'s `Retry-After`, in seconds, when it gives one as a number.
	pub retry_after: Option<u32>,
}

/// How a fire is sent: curl, or a stand-in in tests.
pub trait Send {
	/// Fire the routine once.
	fn fire(&mut self) -> Fired;
}

/// curl, with the routine's URL and token.
pub struct Curl {
	pub url: String,
	pub token: String,
	/// The schemes curl may use: `=https` for the routine.
	pub proto: &'static str,
}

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

/// curl's config for one fire.
#[must_use]
pub fn config_of(url: &str, token: &str) -> String {
	[
		config_line("url", url),
		config_line("request", "POST"),
		config_line("header", &(String::from("Authorization: Bearer ") + token)),
		config_line("header", &(String::from("anthropic-beta: ") + BETA)),
		config_line("header", &(String::from("anthropic-version: ") + VERSION)),
		config_line("header", "Content-Type: application/json"),
		config_line("data-binary", BODY),
	]
	.concat()
}

/// What an answer of `status` with `body` and `retry_after` (the header's
/// value, empty when absent) came to.
#[must_use]
pub fn answered(status: u16, body: &[u8], retry_after: &str) -> Fired {
	let outcome = match status {
		200..=299 => Outcome::Fired,
		401 => Outcome::Unauthorized,
		429 => Outcome::RateLimited,
		// A server's own failure, a gateway's included, may come after the
		// routine started a session.
		500..=599 => Outcome::Unknown,
		_ => Outcome::Failed,
	};
	let session = (outcome == Outcome::Fired)
		.then(|| serde_json::from_slice::<serde_json::Value>(body))
		.and_then(|read| match read {
			Ok(value) => value.get("claude_code_session_id").and_then(serde_json::Value::as_str).map(str::to_owned),
			Err(err) => {
				tracing::warn!(error = %err, "the routine started a session, and its answer does not read");
				None
			}
		});
	let retry_after = (outcome == Outcome::RateLimited).then(|| retry_after.trim().parse::<u32>()).and_then(|read| match read {
		Ok(seconds) => Some(seconds),
		Err(err) => {
			tracing::warn!(error = %err, "a 429 without Retry-After in seconds: the ringer's own wait holds");
			None
		}
	});
	Fired {
		outcome,
		status: Some(status),
		session,
		retry_after,
	}
}

fn unanswered(why: &str, cause: &dyn std::fmt::Display) -> Fired {
	tracing::warn!(cause = %cause, "the fire got no answer: {why}");
	Fired {
		outcome: Outcome::Failed,
		status: None,
		session: None,
		retry_after: None,
	}
}

/// Whether curl exiting with `code` came after the request may have
/// reached the routine (`curl --manual`, "EXIT CODES").
const fn may_have_reached(code: Option<i32>) -> bool {
	matches!(code, Some(8 | 16 | 18 | 28 | 52 | 55 | 56 | 92))
}

/// curl's output, `-w` writing a line with `Retry-After` and one with the
/// status after the body: the body, the header's value and the status.
fn split_output(stdout: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
	let at = stdout.iter().rposition(|byte| *byte == b'\n')?;
	let (rest, status) = (&stdout[..at], &stdout[at + 1..]);
	let before = rest.iter().rposition(|byte| *byte == b'\n')?;
	Some((&rest[..before], &rest[before + 1..], status))
}

impl Send for Curl {
	fn fire(&mut self) -> Fired {
		let config = config_of(&self.url, &self.token);
		let child = Command::new("curl")
			.args(["-sS", "--proto", self.proto, "--max-time", "30", "-K", "-", "-w", "\n%header{retry-after}\n%{http_code}"])
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::null())
			.spawn();
		let mut child = match child {
			Ok(child) => child,
			Err(err) => return unanswered("curl could not run", &err),
		};
		if let Some(mut stdin) = child.stdin.take() {
			if let Err(err) = stdin.write_all(config.as_bytes()) {
				return unanswered("curl's config could not be written", &err);
			}
		}
		let output = match child.wait_with_output() {
			Ok(output) => output,
			Err(err) => return unanswered("curl did not finish", &err),
		};
		if !output.status.success() {
			// After the request may have reached the routine, so it may have
			// started a session: 8, a reply curl can't read; 16, an HTTP/2
			// framing error; 18, the answer was cut short; 28, curl's time
			// ran out; 52, an empty reply; 55, the request broke off while
			// sent; 56, the answer broke off; 92, an HTTP/2 stream reset.
			let mut failed = unanswered("curl failed", &output.status);
			if may_have_reached(output.status.code()) {
				failed.outcome = Outcome::Unknown;
			}
			return failed;
		}
		let Some((body, retry_after, status)) = split_output(&output.stdout) else {
			return unanswered("curl wrote no status", &"no status line");
		};
		let retry_after = String::from_utf8_lossy(retry_after);
		match std::str::from_utf8(status).map(|text| text.trim().parse::<u16>()) {
			Ok(Ok(0)) => unanswered("no response", &"status 0"),
			Ok(Ok(status)) => answered(status, body, &retry_after),
			Ok(Err(err)) => unanswered("curl's status is not a number", &err),
			Err(err) => unanswered("curl's status is not text", &err),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{answered, config_of, Curl, Send as _, BODY};
	use crate::record::Outcome;
	use std::io::{BufRead as _, BufReader, Read as _, Write as _};
	use std::net::TcpListener;

	#[test]
	fn each_answer_is_its_outcome() {
		let started = answered(
			200,
			br#"{"type":"routine_fire","claude_code_session_id":"session_01H","claude_code_session_url":"https://claude.ai/code/session_01H"}"#,
			"",
		);
		assert_eq!((started.outcome, started.session.as_deref()), (Outcome::Fired, Some("session_01H")));
		assert_eq!(answered(200, b"not json", "").session, None, "started, without saying which");
		assert_eq!(answered(401, b"{}", "").outcome, Outcome::Unauthorized);
		assert_eq!(answered(429, b"{}", "").outcome, Outcome::RateLimited);
		assert_eq!(
			answered(400, br#"{"claude_code_session_id":"x"}"#, ""),
			super::Fired {
				outcome: Outcome::Failed,
				status: Some(400),
				session: None,
				retry_after: None
			}
		);
		assert_eq!(answered(429, b"{}", "120").retry_after, Some(120), "a 429's wait, as it says");
		assert_eq!(answered(429, b"{}", "Wed, 21 Oct 2026 07:28:00 GMT").retry_after, None, "a date: the ringer's own wait");
		assert_eq!(answered(503, b"{}", "120").retry_after, None, "only a 429's");
		assert_eq!(answered(504, b"{}", "").outcome, Outcome::Unknown, "a gateway's failure may follow a session");
		assert_eq!(answered(404, b"{}", "").outcome, Outcome::Failed);
	}

	#[test]
	fn an_answer_cut_off_after_the_request_may_have_started_a_session() {
		for code in [8, 16, 18, 28, 52, 55, 56, 92] {
			assert!(super::may_have_reached(Some(code)), "{code}");
		}
		for code in [6, 7, 35, 60] {
			assert!(!super::may_have_reached(Some(code)), "{code}: never reached it");
		}
		assert!(!super::may_have_reached(None), "killed before it said");
	}

	#[test]
	fn the_config_carries_the_token_in_a_header_only() {
		let config = config_of("https://api.anthropic.com/v1/claude_code/routines/trig_1/fire", "sk-ant-oat01-x\"y");
		assert!(config.contains("header = \"Authorization: Bearer sk-ant-oat01-x\\\"y\"\n"), "{config}");
		assert!(config.contains("header = \"anthropic-beta: experimental-cc-routine-2026-04-01\"\n"));
		assert!(config.contains("header = \"anthropic-version: 2023-06-01\"\n"));
		assert!(config.contains("data-binary = \"{\\\"text\\\":\\\"asks are due\\\"}\"\n"));
	}

	/// A stub of the routine's endpoint: answers one request with `status`
	/// and `body`, and hands back what it was sent.
	fn stub(status: u16, headers: &'static str, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = String::from("http://") + &listener.local_addr().unwrap().to_string() + "/v1/claude_code/routines/trig_1/fire";
		let handle = std::thread::spawn(move || {
			let (stream, _) = listener.accept().unwrap();
			let mut reader = BufReader::new(stream);
			let mut head = String::new();
			let mut length = 0;
			loop {
				let mut line = String::new();
				reader.read_line(&mut line).unwrap();
				if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
					length = value.trim().parse().unwrap();
				}
				head.push_str(&line);
				if line == "\r\n" {
					break;
				}
			}
			let mut sent = vec![0; length];
			reader.read_exact(&mut sent).unwrap();
			let answer =
				String::from("HTTP/1.1 ") + &status.to_string() + " X\r\nContent-Length: " + &body.len().to_string() + "\r\n" + headers + "Connection: close\r\n\r\n" + body;
			reader.get_mut().write_all(answer.as_bytes()).unwrap();
			head + &String::from_utf8(sent).unwrap()
		});
		(url, handle)
	}

	/// Never the real routine (server#1584): a stub on this machine.
	#[test]
	fn curl_fires_the_routine_and_reads_its_session() {
		let (url, handle) = stub(200, "", r#"{"type":"routine_fire","claude_code_session_id":"session_01S"}"#);
		let mut curl = Curl {
			url,
			token: String::from("sk-ant-oat01-test"),
			proto: "=http",
		};
		let fired = curl.fire();
		let sent = handle.join().unwrap();
		assert_eq!((fired.outcome, fired.status, fired.session.as_deref()), (Outcome::Fired, Some(200), Some("session_01S")));
		assert!(sent.starts_with("POST /v1/claude_code/routines/trig_1/fire HTTP/1.1\r\n"), "{sent}");
		let lower = sent.to_ascii_lowercase();
		assert!(lower.contains("authorization: bearer sk-ant-oat01-test\r\n"), "{sent}");
		assert!(lower.contains("anthropic-beta: experimental-cc-routine-2026-04-01\r\n"), "{sent}");
		assert!(lower.contains("anthropic-version: 2023-06-01\r\n"), "{sent}");
		assert!(sent.ends_with(BODY), "{sent}");

		let (url, handle) = stub(401, "", r#"{"type":"error"}"#);
		let refused = Curl {
			url,
			token: String::from("revoked"),
			proto: "=http",
		}
		.fire();
		handle.join().unwrap();
		assert_eq!((refused.outcome, refused.status), (Outcome::Unauthorized, Some(401)));

		let (url, handle) = stub(429, "Retry-After: 1800\r\n", r#"{"type":"error"}"#);
		let limited = Curl {
			url,
			token: String::from("t"),
			proto: "=http",
		}
		.fire();
		handle.join().unwrap();
		assert_eq!((limited.outcome, limited.retry_after), (Outcome::RateLimited, Some(1800)));
	}

	#[test]
	fn no_answer_is_a_failure() {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = String::from("http://") + &listener.local_addr().unwrap().to_string() + "/fire";
		drop(listener);
		let fired = Curl {
			url,
			token: String::from("t"),
			proto: "=http",
		}
		.fire();
		assert_eq!((fired.outcome, fired.status), (Outcome::Failed, None));
		let https_only = Curl {
			url: String::from("http://127.0.0.1:1/fire"),
			token: String::from("t"),
			proto: "=https",
		}
		.fire();
		assert_eq!(https_only.outcome, Outcome::Failed, "the routine is reached over https only");
	}
}
