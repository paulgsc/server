//! The cards essays' metrics (CARDS7, #854).
//!
//! The `cards_essays` worker that keeps each essay and what home's render
//! worker has made of them, for the `CardsEssay*` alerts
//! (`infra/prometheus/rules/home.yml`). No label carries an essay: counts and
//! times only.

use crate::call_weeks::render::Renders;
use crate::cards_essays::pass::Pass;
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> f64 {
	SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

#[allow(clippy::cast_precision_loss)] // counts of essays and Unix seconds, far below 2^52
const fn as_f64(value: i64) -> f64 {
	value as f64
}

fn count(value: usize) -> f64 {
	as_f64(i64::try_from(value).unwrap_or(i64::MAX))
}

/// The worker started: its pass reads as not failing until one does.
pub fn record_started() {
	metrics::gauge!("cards_essays_pass_failing").set(0.0);
}

/// A pass begins.
pub fn record_pass_started() {
	metrics::gauge!("cards_essays_last_attempt_timestamp_seconds").set(now());
}

/// Whether the pass failed: storage, or any essay it could not read or write.
///
/// A pass that read its essays also says how many wait on a take not heard
/// yet, the transcriber's waiter (`crate::stage::Waiter::CardsEssays`).
pub fn record_pass(result: &Result<Pass, sqlx::Error>) {
	let failing = !result.as_ref().is_ok_and(|done| done.failures.is_empty());
	metrics::gauge!("cards_essays_pass_failing").set(if failing { 1.0 } else { 0.0 });
	if let Ok(done) = result {
		metrics::gauge!("cards_essays_waiting_on_takes").set(count(done.waiting_on_takes));
	}
}

/// `at`, Unix seconds, to the end of its hour.
///
/// The gauges count the owner's own essays too (paulgsc/some-ui#4472), and
/// `/metrics` asks for no session, so this one does not say the second one
/// came, which is in its key (`cards_essay_own`). The mailbox pass's own gauges
/// still say when it last ran, to about the second. Up, not down: what waits is said to have
/// waited up to an hour less than it has, so no alert is early.
const fn to_the_hour(at: i64) -> i64 {
	at.saturating_add(3599).div_euclid(3600).saturating_mul(3600)
}

/// What the render worker has made of the essays home holds. A time that is
/// not there reads 0; one that is, [`to_the_hour`].
pub fn record_renders(seen: &Renders) {
	metrics::gauge!("cards_essay_render_waiting").set(count(seen.waiting));
	metrics::gauge!("cards_essay_render_failed").set(count(seen.failed));
	metrics::gauge!("cards_essay_render_oldest_waiting_taken_timestamp_seconds").set(seen.oldest_waiting_taken.map_or(0.0, |at| as_f64(to_the_hour(at))));
}

/// What the render worker has made is unknown: the tick could not read it.
/// Every gauge [`record_renders`] sets is `NaN`, a gap, never its last
/// value (#1227, OA6).
pub fn record_renders_unknown() {
	for name in [
		"cards_essay_render_waiting",
		"cards_essay_render_failed",
		"cards_essay_render_oldest_waiting_taken_timestamp_seconds",
	] {
		metrics::gauge!(name).set(f64::NAN);
	}
}

#[cfg(test)]
mod tests {
	use super::{record_renders, record_renders_unknown, Renders};
	use metrics_util::debugging::{DebugValue, DebuggingRecorder};

	/// Every gauge `record` set, by name.
	fn gauges(record: impl FnOnce()) -> Vec<(String, f64)> {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		metrics::with_local_recorder(&recorder, record);
		snapshotter
			.snapshot()
			.into_vec()
			.into_iter()
			.filter_map(|(key, _, _, value)| match value {
				DebugValue::Gauge(value) => {
					assert_eq!(key.key().labels().count(), 0, "a label could name an essay");
					Some((key.key().name().to_owned(), value.into_inner()))
				}
				_ => None,
			})
			.collect()
	}

	/// With only an owner's own essay waiting, the gauges say that one waits
	/// and since about when: no key, no label, and not the second home
	/// received it, which its key has.
	#[tokio::test]
	async fn an_owners_essay_waiting_is_a_count_and_an_hour() {
		let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
		crate::schema::MIGRATOR.run(&pool).await.unwrap();
		sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES ('me', 'me')")
			.execute(&pool)
			.await
			.unwrap();
		let item = mailbox_repo::ItemIn {
			folder: "brief",
			name: "cards-essay-quickfire-2027-w02-2027-01-18.json",
			seq: 1,
			sha256: "s",
			body: br#"{"schema":"some-ui.cut-list/2","stamp":{"date":"2027-01-18"}}"#,
		};
		mailbox_repo::keep_item(&mut pool.acquire().await.unwrap(), "me", item, "2027-01-18T16:20:31.457Z")
			.await
			.unwrap();
		let dir = tempfile::tempdir().unwrap();
		let seen = crate::cards_essays::observe(&pool, &dir.path().join("renders"), &dir.path().join("status")).await.unwrap();
		let mut said = gauges(|| record_renders(&seen));
		said.sort_by(|a, b| a.0.cmp(&b.0));
		let hour = chrono::DateTime::parse_from_rfc3339("2027-01-18T17:00:00Z").unwrap().timestamp();
		assert_eq!(
			said,
			[
				(String::from("cards_essay_render_failed"), 0.0),
				(String::from("cards_essay_render_oldest_waiting_taken_timestamp_seconds"), super::as_f64(hour)),
				(String::from("cards_essay_render_waiting"), 1.0),
			]
		);
		assert_eq!(super::to_the_hour(hour), hour, "a time on the hour is its own");
	}

	/// #1227 (OA6): renders the tick could not read are `NaN` on exactly the
	/// gauges `record_renders` sets, a gap, never their last values.
	#[test]
	fn renders_not_read_are_unknown_on_every_gauge_renders_sets() {
		let unknown = gauges(record_renders_unknown);
		assert!(unknown.iter().all(|(_, value)| value.is_nan()), "{unknown:?}");
		let names = |set: Vec<(String, f64)>| {
			let mut names: Vec<String> = set.into_iter().map(|(name, _)| name).collect();
			names.sort();
			names
		};
		assert_eq!(names(unknown), names(gauges(|| record_renders(&Renders::default()))));
	}
}
