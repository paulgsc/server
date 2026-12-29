use demomed_assessment::{
	fixture::{Fault, MockApi},
	upstream::{Failure, Source, Upstream},
};
use std::time::Duration;

#[tokio::test]
async fn recover_and_compute_exact_payload() -> Result<(), Box<dyn std::error::Error>> {
	let mock = MockApi::start(Fault::Recover).await?;
	let upstream = Upstream::new(&mock.base, "fixture-only", Source::Fixture, Duration::ZERO, 5)?;
	let result = upstream.analyze().await?;
	assert_eq!(result.telemetry.pages, 3);
	assert_eq!(result.telemetry.requests, 6);
	assert_eq!(result.telemetry.retries, 3);
	assert_eq!(result.telemetry.rate_limited, 1);
	assert_eq!(result.telemetry.server_errors, 2);
	assert_eq!(result.alerts.high_risk_patients, ["SAMPLE-001", "SAMPLE-002", "SAMPLE-006", "SAMPLE-009", "SAMPLE-011"]);
	assert_eq!(
		result.alerts.fever_patients,
		["SAMPLE-001", "SAMPLE-002", "SAMPLE-004", "SAMPLE-007", "SAMPLE-009", "SAMPLE-011"]
	);
	assert_eq!(result.alerts.data_quality_issues, ["SAMPLE-004", "SAMPLE-005", "SAMPLE-008"]);
	Ok(())
}

#[tokio::test]
async fn reject_incomplete_collections() -> Result<(), Box<dyn std::error::Error>> {
	for fault in [
		Fault::Forbidden,
		Fault::Permanent,
		Fault::BadEnvelope,
		Fault::Duplicate,
		Fault::ChangedTotal,
		Fault::MissingPage,
		Fault::MissingId,
		Fault::PrematureEnd,
	] {
		let mock = MockApi::start(fault).await?;
		let upstream = Upstream::new(&mock.base, "fixture-only", Source::Fixture, Duration::ZERO, 5)?;
		let error = upstream.analyze().await;
		match fault {
			Fault::Forbidden => assert!(matches!(error, Err(Failure::Status { status: 401, .. }))),
			Fault::Permanent => assert!(matches!(error, Err(Failure::Exhausted(2)))),
			Fault::BadEnvelope | Fault::MissingId => assert!(matches!(error, Err(Failure::Decode { page: 2, .. }))),
			_ => assert!(matches!(error, Err(Failure::Integrity(_)))),
		}
	}
	Ok(())
}

#[tokio::test]
async fn timeout_is_retried_and_accounted_for() -> Result<(), Box<dyn std::error::Error>> {
	let mock = MockApi::start(Fault::TimeoutRecover).await?;
	let upstream = Upstream::new(&mock.base, "fixture-only", Source::Fixture, Duration::ZERO, 5)?;
	let result = upstream.analyze().await?;
	assert_eq!(result.telemetry.network_errors, 1);
	assert_eq!(result.telemetry.retries, 1);
	assert_eq!(result.telemetry.pages, 3);
	Ok(())
}

#[tokio::test]
async fn prolonged_timeout_and_retry_after_are_terminal() -> Result<(), Box<dyn std::error::Error>> {
	for fault in [Fault::TimeoutPermanent, Fault::LongRetryAfter, Fault::WrongPage] {
		let mock = MockApi::start(fault).await?;
		let upstream = Upstream::new(&mock.base, "fixture-only", Source::Fixture, Duration::ZERO, 5)?;
		let result = upstream.analyze().await;
		match fault {
			Fault::TimeoutPermanent => assert!(matches!(result, Err(Failure::Exhausted(2)))),
			Fault::LongRetryAfter => assert!(matches!(result, Err(Failure::Delay))),
			_ => assert!(matches!(result, Err(Failure::Integrity(2)))),
		}
	}
	Ok(())
}

#[test]
fn fixture_cannot_target_live_vendor() {
	use demomed_assessment::upstream::BASE;
	assert!(matches!(Upstream::new(BASE, "fixture-only", Source::Fixture, Duration::ZERO, 5), Err(Failure::Config)));
	assert!(matches!(
		Upstream::new("http://127.0.0.1:1234/api/", "fixture-only", Source::Assessment, Duration::ZERO, 5),
		Err(Failure::Config)
	));
}
