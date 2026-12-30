use std::fmt;
use std::future::Future;

/// A mailbox bearer token, which never prints.
///
/// Its `Debug` prints `[redacted]` and it has no `Display`, so a `{:?}` of
/// anything holding one leaks nothing; the value is reached only through
/// [`Token::expose`], which is greppable.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
	#[must_use]
	pub const fn new(value: String) -> Self {
		Self(value)
	}

	/// The token itself, for the `Authorization` header and nothing else.
	#[must_use]
	pub fn expose(&self) -> &str {
		&self.0
	}
}

impl fmt::Debug for Token {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("[redacted]")
	}
}

/// The methods the mailbox's `/v1` API answers. `DELETE` archives an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
	Get,
	Put,
	Delete,
}

/// One request, ready for the wire. A `PUT` carries a JSON body; a `DELETE`
/// names the bytes it archives in `If-Match`.
#[derive(Debug, Clone)]
pub struct Request {
	pub method: Method,
	pub url: String,
	pub token: Token,
	pub body: Option<Vec<u8>>,
	/// An `If-Match` value, already quoted.
	pub if_match: Option<String>,
}

impl Request {
	/// Whether its number or its size says how many replies the owner's mail
	/// check read: it reads the `outcome` folder, a file for each; reads one of
	/// the check's own files in `run`, or puts it back when asked for it, whose
	/// lists hold an entry for each message; or puts an index, and the Jobs one can grow by as much for
	/// each rejection. A check may read a few replies, each a rejection, so
	/// neither is told anywhere (the owner's C1896).
	#[must_use]
	pub fn tells_of_mail(&self) -> bool {
		let is_of = |folder: crate::Folder, rest: &str| self.url.contains(&(String::from("/v1/") + folder.as_str() + "/" + rest));
		let is_checks_own = is_of(crate::Folder::Run, "items/run-mail");
		match self.method {
			Method::Get => is_checks_own || is_of(crate::Folder::Outcome, ""),
			Method::Put => is_checks_own || is_of(crate::Folder::Index, ""),
			Method::Delete => false,
		}
	}
}

/// What the mailbox answered: everything [`crate::Mailbox`] reads.
#[derive(Debug, Clone)]
pub struct Response {
	pub status: u16,
	pub body: Vec<u8>,
}

/// Put a request on the wire.
///
/// A generic bound, never a trait object, as `push_kit::PushTransport` is,
/// and for the same reasons. Implementors do not
/// interpret the response: mapping a status to a meaning is
/// [`crate::Mailbox`]'s job.
pub trait MailboxTransport: Send + Sync {
	type Error: fmt::Display + Send;

	fn send(&self, request: Request) -> impl Future<Output = Result<Response, Self::Error>> + Send;
}

#[cfg(feature = "reqwest-transport")]
pub mod reqwest_transport {
	use super::{MailboxTransport, Method, Request, Response};

	/// The adapter for hosts that already have a client, built by
	/// `outbound::client` so each request is recorded as its caller's.
	#[derive(Debug, Clone)]
	pub struct ReqwestTransport {
		client: outbound::Client,
	}

	impl ReqwestTransport {
		#[must_use]
		pub const fn new(client: outbound::Client) -> Self {
			Self { client }
		}

		/// `request` as `outbound` sends it, and counts it.
		fn outgoing(&self, request: Request) -> outbound::Request {
			let tells_of_mail = request.tells_of_mail();
			let outgoing = match request.method {
				Method::Get => self.client.get(&request.url),
				Method::Put => self.client.put(&request.url).header(reqwest::header::CONTENT_TYPE, "application/json"),
				Method::Delete => self.client.delete(&request.url),
			};
			let outgoing = outgoing.bearer_auth(request.token.expose());
			let outgoing = match request.if_match {
				Some(tag) => outgoing.header(reqwest::header::IF_MATCH, tag),
				None => outgoing,
			};
			let outgoing = match request.body {
				Some(body) => outgoing.body(body),
				None => outgoing,
			};
			if tells_of_mail {
				outgoing.count_failures_only()
			} else {
				outgoing
			}
		}
	}

	impl MailboxTransport for ReqwestTransport {
		type Error = reqwest::Error;

		async fn send(&self, request: Request) -> Result<Response, Self::Error> {
			let outgoing = self.outgoing(request);
			// `without_url`: an error's `Display` names the URL, and the caller
			// logs that text. The URL names the owner's Worker; it stays out.
			let response = outgoing.send().await.map_err(reqwest::Error::without_url)?;
			let status = response.status().as_u16();
			let body = response.bytes().await.map_err(reqwest::Error::without_url)?;
			Ok(Response { status, body: body.to_vec() })
		}
	}

	#[cfg(test)]
	mod tests {
		use super::{Method, Request, ReqwestTransport};
		use crate::Token;

		/// Home's own requests for what the mail check read, and the index that
		/// grows with it, are counted only when they fail, so no count says how
		/// many replies there were (the owner's C1896); every other is counted.
		#[test]
		fn requests_that_tell_of_mail_are_counted_only_when_they_fail() {
			let transport = ReqwestTransport::new(outbound::client(outbound::Caller::Mailbox).build().unwrap());
			for (method, path, failures_only) in [
				(Method::Get, "outcome/items/a.json", true),
				(Method::Get, "outcome/items?after=0&limit=1", true),
				(Method::Get, "run/items/run-mailseen-1.json", true),
				(Method::Get, "run/items/run-mail-1.json", true),
				(Method::Get, "run/items/run-jobs-1.json", false),
				(Method::Get, "run/items/run-mailstart-1.json", true),
				(Method::Put, "run/items/run-mailseen-1.json", true),
				(Method::Put, "run/items/run-mail-1.json", true),
				(Method::Put, "run/items/run-mailstart-1.json", true),
				(Method::Put, "run/items/run-jobs-1.json", false),
				(Method::Put, "index/items/index-jobs-1.json", true),
				(Method::Get, "brief/items/outcome.json", false),
				(Method::Get, "brief/items?after=0&limit=1", false),
				(Method::Put, "decisions/items/a.json", false),
				(Method::Delete, "brief/items/a.json", false),
			] {
				let request = Request {
					method,
					url: String::from("https://mailbox.example/v1/") + path,
					token: Token::new(String::from("t")),
					body: None,
					if_match: None,
				};
				assert_eq!(transport.outgoing(request).counts_failures_only(), failures_only, "{path}");
			}
		}
	}
}
