//! Deterministic mock external HTTP API. No vendor traffic.
use axum::{
	extract::{Query, State},
	http::{HeaderMap, StatusCode},
	response::{IntoResponse, Response},
	routing::get,
	Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
	collections::BTreeMap,
	sync::{Arc, Mutex},
};
use tokio::{net::TcpListener, task::JoinHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
	Recover,
	Forbidden,
	Permanent,
	BadEnvelope,
	Duplicate,
	ChangedTotal,
	MissingPage,
	MissingId,
	PrematureEnd,
	TimeoutRecover,
	TimeoutPermanent,
	LongRetryAfter,
	WrongPage,
}

#[derive(Clone)]
struct MockState {
	fault: Fault,
	attempts: Arc<Mutex<BTreeMap<u32, u32>>>,
}

#[derive(Deserialize)]
struct PageQuery {
	page: u32,
	limit: u32,
}

fn patients() -> Vec<Value> {
	vec![
		json!({"patient_id":"SAMPLE-001","age":72,"blood_pressure":"145/92","temperature":101.2}),
		json!({"patient_id":"SAMPLE-002","age":54,"blood_pressure":"125/85","temperature":"99.6"}),
		json!({"patient_id":"SAMPLE-003","age":39,"blood_pressure":"119/79","temperature":98.4}),
		json!({"patient_id":"SAMPLE-004","age":"unknown","blood_pressure":"150/","temperature":101}),
		json!({"patient_id":"SAMPLE-005","age":"65","blood_pressure":"130/79","temperature":"TEMP_ERROR"}),
		json!({"patient_id":"SAMPLE-006","age":83,"blood_pressure":"118/91","temperature":99.5}),
		json!({"patient_id":"SAMPLE-007","age":40,"blood_pressure":"120/79","temperature":100.9}),
		json!({"patient_id":"SAMPLE-008","age":null,"blood_pressure":null,"temperature":null}),
		json!({"patient_id":"SAMPLE-009","age":67,"blood_pressure":"129/79","temperature":99.6}),
		json!({"patient_id":"SAMPLE-010","age":32,"blood_pressure":"140/80","temperature":98.6}),
		json!({"patient_id":"SAMPLE-011","age":"53","blood_pressure":"130/89","temperature":"100.0"}),
		json!({"patient_id":"SAMPLE-012","age":45,"blood_pressure":"120/80","temperature":99.5}),
	]
}

async fn page(State(state): State<MockState>, Query(q): Query<PageQuery>, headers: HeaderMap) -> Response {
	if headers.get("x-api-key") != Some(&axum::http::HeaderValue::from_static("fixture-only")) || state.fault == Fault::Forbidden {
		return StatusCode::UNAUTHORIZED.into_response();
	}
	let attempt = {
		let Ok(mut attempts) = state.attempts.lock() else {
			return StatusCode::INTERNAL_SERVER_ERROR.into_response();
		};
		let attempt = attempts.entry(q.page).or_default();
		*attempt += 1;
		*attempt
	};
	if q.page == 2 && (state.fault == Fault::TimeoutPermanent || (state.fault == Fault::TimeoutRecover && attempt == 1)) {
		tokio::time::sleep(std::time::Duration::from_millis(350)).await;
	}
	if state.fault == Fault::LongRetryAfter && q.page == 2 {
		return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "300")]).into_response();
	}
	if state.fault == Fault::Permanent && q.page == 2 {
		return StatusCode::SERVICE_UNAVAILABLE.into_response();
	}
	if state.fault == Fault::Recover {
		match (q.page, attempt) {
			(1, 1) => return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")]).into_response(),
			(2, 1) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
			(2, 2) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
			_ => {}
		}
	}
	if state.fault == Fault::BadEnvelope && q.page == 2 {
		return Json(json!({"unexpected":[]})).into_response();
	}
	if q.page == 0 || !(1..=20).contains(&q.limit) {
		return StatusCode::BAD_REQUEST.into_response();
	}
	let records = patients();
	let Ok(total) = u32::try_from(records.len()) else {
		return StatusCode::INTERNAL_SERVER_ERROR.into_response();
	};
	let total_pages = total.div_ceil(q.limit);
	let mut data: Vec<Value> = records.iter().skip(((q.page - 1) * q.limit) as usize).take(q.limit as usize).cloned().collect();
	if q.page == 2 {
		match state.fault {
			Fault::Duplicate => {
				if let (Some(first), Some(target)) = (records.first(), data.first_mut()) {
					*target = first.clone();
				}
			}
			Fault::MissingId => {
				if let Some(target) = data.first_mut() {
					*target = json!({"age":55});
				}
			}
			Fault::MissingPage => data.clear(),
			_ => {}
		}
	}
	let total = if state.fault == Fault::ChangedTotal && q.page == 2 { total + 1 } else { total };
	let page = if state.fault == Fault::WrongPage && q.page == 2 { 1 } else { q.page };
	let next = q.page < total_pages && state.fault != Fault::PrematureEnd;
	Json(json!({"data":data,"pagination":{"page":page,"total":total,"totalPages":total_pages,"hasNext":next}})).into_response()
}

pub struct MockApi {
	pub base: String,
	task: JoinHandle<()>,
}

impl Drop for MockApi {
	fn drop(&mut self) {
		self.task.abort();
	}
}

impl MockApi {
	/// Launch the fixture against a real loopback HTTP listener.
	///
	/// # Errors
	/// The loopback socket could not be bound.
	pub async fn start(fault: Fault) -> std::io::Result<Self> {
		let listener = TcpListener::bind("127.0.0.1:0").await?;
		let base = format!("http://{}/api/", listener.local_addr()?);
		let router = Router::new().route("/api/patients", get(page)).with_state(MockState {
			fault,
			attempts: Arc::new(Mutex::new(BTreeMap::new())),
		});
		let task = tokio::spawn(async move {
			if let Err(error) = axum::serve(listener, router).await {
				eprintln!("fixture listener: {error}");
			}
		});
		Ok(Self { base, task })
	}
}
