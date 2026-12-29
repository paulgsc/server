//! Bounded, sequential read-side integration. A verified collection is the
//! only constructor of an alert payload.
use crate::scoring::{score, AlertLists, PatientScore, RawPatient};
use reqwest::{
	header::{HeaderMap, HeaderValue, RETRY_AFTER},
	Client, StatusCode, Url,
};
use serde::{Deserialize, Serialize};
use std::{
	collections::BTreeSet,
	time::{Duration, Instant, SystemTime},
};
use thiserror::Error;

pub const BASE: &str = "https://assessment.ksensetech.com/api/";
const MAX_PAGES: u32 = 200;
const MAX_ATTEMPTS: u32 = 5;

#[derive(Debug, Error)]
pub enum Failure {
	#[error("invalid API configuration")]
	Config,
	#[error("invalid API configuration")]
	ConfigSource(#[source] Box<dyn std::error::Error + Send + Sync>),
	#[error("page {page}: HTTP {status}")]
	Status { page: u32, status: u16 },
	#[error("page {0}: retry budget exhausted; no partial report")]
	Exhausted(u32),
	#[error("page {0}: invalid response envelope or patient identifier")]
	Envelope(u32),
	#[error("page {page}: invalid response JSON or patient identifier")]
	Decode {
		page: u32,
		#[source]
		source: reqwest::Error,
	},
	#[error("page {0}: inconsistent pagination or duplicate ID")]
	Integrity(u32),
	#[error("pagination safety budget exhausted")]
	PageBudget,
	#[error("server requested a retry delay longer than 30 seconds")]
	Delay,
	#[error("submission outcome unknown; do not blindly retry")]
	SubmissionUnknown(#[source] reqwest::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
	Fixture,
	Assessment,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Telemetry {
	pub pages: u32,
	pub requests: u32,
	pub retries: u32,
	pub rate_limited: u32,
	pub server_errors: u32,
	pub network_errors: u32,
	pub elapsed_ms: u128,
}

#[derive(Debug, Serialize)]
pub struct Report {
	pub source: Source,
	patients: Vec<PatientScore>,
	pub alerts: AlertLists,
	pub telemetry: Telemetry,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Number {
	Integer(u32),
	Text(String),
}
impl Number {
	fn integer(&self) -> Result<u32, std::num::ParseIntError> {
		match self {
			Self::Integer(value) => Ok(*value),
			Self::Text(text) => text.parse(),
		}
	}
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pagination {
	page: Number,
	total: Number,
	total_pages: Number,
	has_next: bool,
}
#[derive(Deserialize)]
struct Page {
	data: Vec<RawPatient>,
	pagination: Pagination,
}

#[derive(Clone)]
pub struct Upstream {
	client: Client,
	base: Url,
	delay: Duration,
	limit: u32,
	source: Source,
}
impl Upstream {
	/// Construct a client for the fixed vendor URL, or a loopback mock.
	///
	/// # Errors
	/// Invalid credentials, URL or client configuration.
	pub fn new(base: &str, key: &str, source: Source, delay: Duration, limit: u32) -> Result<Self, Failure> {
		let base = Url::parse(base).map_err(|error| Failure::ConfigSource(Box::new(error)))?;
		let allowed = match source {
			Source::Assessment => base == Url::parse(BASE).map_err(|error| Failure::ConfigSource(Box::new(error)))?,
			Source::Fixture => base.scheme() == "http" && base.host_str() == Some("127.0.0.1"),
		};
		if !allowed {
			return Err(Failure::Config);
		}
		if key.trim().is_empty() || !(1..=20).contains(&limit) {
			return Err(Failure::Config);
		}
		let mut headers = HeaderMap::new();
		let mut header = HeaderValue::from_str(key).map_err(|error| Failure::ConfigSource(Box::new(error)))?;
		header.set_sensitive(true);
		headers.insert("x-api-key", header);
		let mut builder = Client::builder();
		if source == Source::Fixture {
			builder = builder.no_proxy();
		}
		let client = builder
			.default_headers(headers)
			.timeout(if source == Source::Fixture {
				Duration::from_millis(150)
			} else {
				Duration::from_secs(10)
			})
			.redirect(reqwest::redirect::Policy::none())
			.build()
			.map_err(|error| Failure::ConfigSource(Box::new(error)))?;
		Ok(Self {
			client,
			base,
			delay,
			limit,
			source,
		})
	}

	async fn page(&self, number: u32, stats: &mut Telemetry) -> Result<Page, Failure> {
		let url = self.base.join("patients").map_err(|error| Failure::ConfigSource(Box::new(error)))?;
		for attempt in 0..MAX_ATTEMPTS {
			stats.requests += 1;
			let mut wait = self.delay.saturating_mul(2_u32.pow(attempt));
			match self.client.get(url.clone()).query(&[("page", number), ("limit", self.limit)]).send().await {
				Ok(response) if response.status().is_success() => {
					return response.json().await.map_err(|source| Failure::Decode { page: number, source });
				}
				Ok(response) => match response.status() {
					StatusCode::TOO_MANY_REQUESTS => {
						stats.rate_limited += 1;
						if let Some(value) = response.headers().get(RETRY_AFTER) {
							if let Some(retry) = retry_after(value) {
								if retry > Duration::from_secs(30) {
									return Err(Failure::Delay);
								}
								wait = wait.max(retry);
							}
						}
					}
					StatusCode::INTERNAL_SERVER_ERROR | StatusCode::SERVICE_UNAVAILABLE => stats.server_errors += 1,
					http_status => {
						return Err(Failure::Status {
							page: number,
							status: http_status.as_u16(),
						})
					}
				},
				Err(_) => stats.network_errors += 1,
			}
			if attempt + 1 < MAX_ATTEMPTS {
				stats.retries += 1;
				tokio::time::sleep(wait).await;
			}
		}
		Err(Failure::Exhausted(number))
	}

	/// Collect, validate, then score all pages. No partial payload is returned.
	///
	/// # Errors
	/// A failed request, inconsistent envelope, missing identity, duplicate
	/// record, or inconsistent total prevents a report.
	pub async fn analyze(&self) -> Result<Report, Failure> {
		let started = Instant::now();
		let mut stats = Telemetry::default();
		let mut rows = Vec::new();
		let mut seen = BTreeSet::new();
		let mut expected = None;
		for page_number in 1..=MAX_PAGES {
			let page = self.page(page_number, &mut stats).await?;
			let metadata = page.pagination;
			let (Ok(actual_page), Ok(total), Ok(total_pages)) = (metadata.page.integer(), metadata.total.integer(), metadata.total_pages.integer()) else {
				return Err(Failure::Envelope(page_number));
			};
			let observed = (total, total_pages);
			if *expected.get_or_insert(observed) != observed
				|| actual_page != page_number
				|| metadata.has_next != (page_number < total_pages)
				|| (total_pages == 0 && (page_number != 1 || total != 0))
				|| (total_pages > 0 && page_number > total_pages)
				|| (metadata.has_next && page.data.is_empty())
			{
				return Err(Failure::Integrity(page_number));
			}
			for raw in page.data {
				if raw.patient_id.trim().is_empty() || !seen.insert(raw.patient_id.clone()) {
					return Err(Failure::Integrity(page_number));
				}
				rows.push(score(raw));
			}
			stats.pages += 1;
			if !metadata.has_next {
				if u32::try_from(rows.len()) != Ok(total) {
					return Err(Failure::Integrity(page_number));
				}
				rows.sort_by(|left, right| right.total.cmp(&left.total).then_with(|| left.id.cmp(&right.id)));
				stats.elapsed_ms = started.elapsed().as_millis();
				let alerts = AlertLists::from_complete(&rows);
				return Ok(Report {
					source: self.source,
					patients: rows,
					alerts,
					telemetry: stats,
				});
			}
		}
		Err(Failure::PageBudget)
	}

	/// Submit once with explicit caller authorization. Never retry POST.
	///
	/// # Errors
	/// Network failure or unreadable response may mean the attempt was consumed.
	pub async fn submit(&self, payload: &AlertLists) -> Result<serde_json::Value, Failure> {
		if self.source != Source::Assessment {
			return Err(Failure::Config);
		}
		let url = self.base.join("submit-assessment").map_err(|error| Failure::ConfigSource(Box::new(error)))?;
		let response = self.client.post(url).json(payload).send().await.map_err(Failure::SubmissionUnknown)?;
		if !response.status().is_success() {
			return Err(Failure::Status {
				page: 0,
				status: response.status().as_u16(),
			});
		}
		response.json().await.map_err(Failure::SubmissionUnknown)
	}
}

fn retry_after(header: &HeaderValue) -> Option<Duration> {
	let Ok(value) = header.to_str() else {
		return None;
	};
	if let Ok(seconds) = value.parse::<u64>() {
		return Some(Duration::from_secs(seconds));
	}
	let Ok(date) = httpdate::parse_http_date(value) else {
		return None;
	};
	Some(date.duration_since(SystemTime::now()).map_or(Duration::ZERO, |duration| duration))
}
