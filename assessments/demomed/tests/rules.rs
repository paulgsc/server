use demomed_assessment::scoring::{self, Measurement, RawPatient};
use serde_json::json;

#[test]
fn blood_pressure_boundaries_and_mixed_stages() {
	for (input, expected) in [
		("119/79", 0),
		("120/79", 1),
		("129/79", 1),
		("130/79", 2),
		("139/89", 2),
		("140/79", 3),
		("119/80", 2),
		("119/89", 2),
		("119/90", 3),
		("125/90", 3),
		("140/80", 3),
		("120/80", 2),
		(" 130 / 80 ", 2),
	] {
		let output = scoring::blood_pressure(Some(&json!(input)));
		assert!(matches!(output, Measurement::Valid(bp) if bp.points()==expected), "{input}");
	}
}
#[test]
fn temperature_and_age_boundaries() {
	for (temperature, points) in [(99.5, 0), (99.6, 1), (100.9, 1), (101.0, 2), (102.0, 2)] {
		assert_eq!(scoring::temperature_points(temperature), points);
	}
	for (age, points) in [(39.0, 0), (40.0, 1), (65.0, 1), (66.0, 2)] {
		assert_eq!(scoring::age_points(age), points);
	}
}
#[test]
fn malformed_and_missing_not_normal() {
	for value in [
		json!("150/"),
		json!("/90"),
		json!("INVALID"),
		json!("N/A"),
		json!(""),
		json!(null),
		json!("120/80/90"),
		json!("NaN/80"),
	] {
		assert!(matches!(scoring::blood_pressure(Some(&value)), Measurement::Invalid(_)), "{value}");
	}
	for value in [
		json!("TEMP_ERROR"),
		json!("invalid"),
		json!("fifty-three"),
		json!("unknown"),
		json!(""),
		json!(null),
		json!(true),
		json!("53 years"),
		json!("NaN"),
		json!("inf"),
	] {
		assert!(matches!(scoring::number(Some(&value)), Measurement::Invalid(_)), "{value}");
	}
	assert!(matches!(scoring::number(None), Measurement::Invalid(_)));
	assert!(matches!(scoring::blood_pressure(None), Measurement::Invalid(_)));
	let row = scoring::score(RawPatient {
		patient_id: "ID".into(),
		blood_pressure: Some(json!("150/")),
		temperature: Some(json!("101")),
		age: Some(json!("unknown")),
	});
	assert_eq!(row.total, 2);
	assert!(row.fever);
	assert_eq!(row.issues.len(), 2);
	let row = scoring::score(RawPatient {
		patient_id: "ID".into(),
		blood_pressure: Some(json!("118/91")),
		temperature: Some(json!("99.5")),
		age: Some(json!("67")),
	});
	assert_eq!(row.total, 5);
	assert!(!row.fever);
	assert!(row.issues.is_empty());
}

#[test]
fn pressure_cartesian_partition_is_max_not_sum() {
	for (systolic, s) in [(119, 0), (120, 1), (129, 1), (130, 2), (139, 2), (140, 3)] {
		for (diastolic, d) in [(79, 0), (80, 2), (89, 2), (90, 3)] {
			let input = json!(format!("{systolic}/{diastolic}"));
			assert!(matches!(scoring::blood_pressure(Some(&input)),Measurement::Valid(bp) if bp.points()==s.max(d)));
		}
	}
}
