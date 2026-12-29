//! Pure scoring rules and validation. Invalid is distinct from a valid zero.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvalidReason {
	Missing,
	Malformed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Measurement<T> {
	Valid(T),
	Invalid(InvalidReason),
}

#[derive(Debug, Deserialize)]
pub struct RawPatient {
	pub patient_id: String,
	pub blood_pressure: Option<Value>,
	pub temperature: Option<Value>,
	pub age: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BloodPressure {
	systolic: f64,
	diastolic: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScoredField {
	value: String,
	points: u8,
	valid: bool,
	reason: String,
	invalid_reason: Option<InvalidReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
	BloodPressure,
	Temperature,
	Age,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PatientScore {
	pub id: String,
	pub bp: ScoredField,
	pub temperature: ScoredField,
	pub age: ScoredField,
	pub total: u8,
	pub fever: bool,
	pub issues: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertLists {
	pub high_risk_patients: Vec<String>,
	pub fever_patients: Vec<String>,
	pub data_quality_issues: Vec<String>,
}

fn parse_number(value: &str) -> Measurement<f64> {
	if value.trim().is_empty() {
		return Measurement::Invalid(InvalidReason::Missing);
	}
	match value.trim().parse::<f64>() {
		Ok(number) if number.is_finite() => Measurement::Valid(number),
		_ => Measurement::Invalid(InvalidReason::Malformed),
	}
}

#[must_use]
pub fn number(value: Option<&Value>) -> Measurement<f64> {
	match value {
		None | Some(Value::Null) => Measurement::Invalid(InvalidReason::Missing),
		Some(Value::Number(n)) => match n.as_f64() {
			Some(v) if v.is_finite() => Measurement::Valid(v),
			_ => Measurement::Invalid(InvalidReason::Malformed),
		},
		Some(Value::String(s)) => parse_number(s),
		Some(_) => Measurement::Invalid(InvalidReason::Malformed),
	}
}

#[must_use]
pub fn blood_pressure(value: Option<&Value>) -> Measurement<BloodPressure> {
	let input = match value {
		None | Some(Value::Null) => return Measurement::Invalid(InvalidReason::Missing),
		Some(Value::String(s)) if s.trim().is_empty() => {
			return Measurement::Invalid(InvalidReason::Missing);
		}
		Some(Value::String(s)) => s,
		Some(_) => return Measurement::Invalid(InvalidReason::Malformed),
	};
	let Some((s, d)) = input.split_once('/') else {
		return Measurement::Invalid(InvalidReason::Malformed);
	};
	match (parse_number(s), parse_number(d)) {
		(Measurement::Valid(systolic), Measurement::Valid(diastolic)) => Measurement::Valid(BloodPressure { systolic, diastolic }),
		(Measurement::Invalid(reason), _) | (_, Measurement::Invalid(reason)) => Measurement::Invalid(reason),
	}
}

impl BloodPressure {
	#[must_use]
	pub fn points(self) -> u8 {
		if self.systolic >= 140.0 || self.diastolic >= 90.0 {
			3
		} else if self.systolic >= 130.0 || self.diastolic >= 80.0 {
			2
		} else {
			u8::from(self.systolic >= 120.0)
		}
	}
}

#[must_use]
pub fn temperature_points(value: f64) -> u8 {
	if value >= 101.0 {
		2
	} else {
		u8::from(value >= 99.6)
	}
}

#[must_use]
pub fn age_points(value: f64) -> u8 {
	if value > 65.0 {
		2
	} else {
		u8::from(value >= 40.0)
	}
}

impl ScoredField {
	fn invalid(reason: InvalidReason) -> Self {
		Self {
			value: "—".to_owned(),
			points: 0,
			valid: false,
			reason: "Invalid or missing".to_owned(),
			invalid_reason: Some(reason),
		}
	}

	fn valid(value: String, points: u8, reason: &str) -> Self {
		Self {
			value,
			points,
			valid: true,
			reason: reason.to_owned(),
			invalid_reason: None,
		}
	}
}

#[must_use]
pub fn score(raw: RawPatient) -> PatientScore {
	let bp = match blood_pressure(raw.blood_pressure.as_ref()) {
		Measurement::Invalid(reason) => ScoredField::invalid(reason),
		Measurement::Valid(value) => {
			let points = value.points();
			let reason = match points {
				3 => "Stage 2",
				2 => "Stage 1",
				1 => "Elevated",
				_ => "Normal",
			};
			ScoredField::valid(format!("{}/{}", value.systolic, value.diastolic), points, reason)
		}
	};
	let temperature = match number(raw.temperature.as_ref()) {
		Measurement::Invalid(reason) => ScoredField::invalid(reason),
		Measurement::Valid(value) => {
			let points = temperature_points(value);
			let reason = match points {
				2 => "High fever",
				1 => "Low fever",
				_ => "Normal",
			};
			ScoredField::valid(format!("{value}°F"), points, reason)
		}
	};
	let age = match number(raw.age.as_ref()) {
		Measurement::Invalid(reason) => ScoredField::invalid(reason),
		Measurement::Valid(value) => {
			let points = age_points(value);
			let reason = match points {
				2 => "Over 65",
				1 => "40–65",
				_ => "Under 40",
			};
			ScoredField::valid(value.to_string(), points, reason)
		}
	};
	let mut issues = Vec::with_capacity(3);
	if !bp.valid {
		issues.push(Field::BloodPressure);
	}
	if !temperature.valid {
		issues.push(Field::Temperature);
	}
	if !age.valid {
		issues.push(Field::Age);
	}
	let total = bp.points + temperature.points + age.points;
	let fever = temperature.valid && temperature.points > 0;
	PatientScore {
		id: raw.patient_id,
		bp,
		temperature,
		age,
		total,
		fever,
		issues,
	}
}

impl AlertLists {
	pub(crate) fn from_complete(rows: &[PatientScore]) -> Self {
		let mut high_risk_patients = Vec::new();
		let mut fever_patients = Vec::new();
		let mut data_quality_issues = Vec::new();
		for row in rows {
			if row.total >= 4 {
				high_risk_patients.push(row.id.clone());
			}
			if row.fever {
				fever_patients.push(row.id.clone());
			}
			if !row.issues.is_empty() {
				data_quality_issues.push(row.id.clone());
			}
		}
		high_risk_patients.sort();
		fever_patients.sort();
		data_quality_issues.sort();
		Self {
			high_risk_patients,
			fever_patients,
			data_quality_issues,
		}
	}
}
