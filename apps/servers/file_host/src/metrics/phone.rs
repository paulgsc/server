//! How many paired phones are stuck, and how many kinds of record home has
//! refused that are still on one (paulgsc/some-ui#4582).
//!
//! Something there has waited for home for two days or more, and was still
//! there once the phone had last tried to send. `PhoneStuck` and `PhoneCaughtUp`
//! (`infra/prometheus/rules/home.yml`) read it.
//!
//! `PhoneRefused` and `PhoneNoneRefused` read the other: one for each phone and
//! kind home refused something of, as the phone last told it. A phone tells it
//! as the app opens too, before it has tried again what goes again at each
//! start (Clock's), so it can dip to none; the rules allow for that.
//!
//! **Counts, and nothing else:** no day, kind or phone is a label, since
//! Prometheus keeps what it reads for weeks, and docs/identity.md invariant 44
//! keeps only each phone's latest. The owner sees which phone in Settings,
//! Account.

use auth_repo::{AuthRepository, PhonesByUse};
use metrics::{gauge, Gauge};
use sqlx::SqlitePool;

/// Reads the counts and exports them as `phones_stuck{opened}` and
/// `phone_kinds_refused{opened}`.
///
/// `lately` is a phone that tried to send in the last seven days, `before` any
/// other. One that can't be read leaves the last one standing, held open
/// at `count_stuck`.
pub async fn refresh(pool: &SqlitePool, now: i64) {
	let repo = AuthRepository::new(pool.clone());
	let today = crate::handlers::auth::utc_day(now);
	let stuck = repo.stuck_phones(now, &today).await;
	let refused = repo.refused_kinds(now, &today).await;
	crate::failure::open(crate::failure::Step::PhoneRunningCountStuck, usize::from(stuck.is_err() || refused.is_err()));
	// Each gauge is made only once its count is read: one made before that reads 0.
	match stuck {
		Ok(counted) => set(&counted, &gauge!("phones_stuck", "opened" => "lately"), &gauge!("phones_stuck", "opened" => "before")),
		Err(err) => tracing::warn!(error = %err, "how many phones are stuck can't be read: it stays as last read"),
	}
	match refused {
		Ok(counted) => set(
			&counted,
			&gauge!("phone_kinds_refused", "opened" => "lately"),
			&gauge!("phone_kinds_refused", "opened" => "before"),
		),
		Err(err) => tracing::warn!(error = %err, "what home refused that is still on a phone can't be read: it stays as last read"),
	}
}

#[allow(clippy::cast_precision_loss)] // 16 phones an account at most, 64 kinds each
fn set(counted: &PhonesByUse, lately: &Gauge, before: &Gauge) {
	lately.set(counted.opened_lately as f64);
	before.set(counted.not_opened as f64);
}

#[cfg(test)]
mod tests {
	use super::refresh;
	use auth_repo::{AuthRepository, NewPhone};
	use metrics_util::debugging::{DebugValue, DebuggingRecorder};
	use sqlx::sqlite::SqlitePoolOptions;

	static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");
	/// 2026-12-28, 00:00 UTC.
	const NOW: i64 = 1_798_416_000;

	/// Two phones used lately and one not, each under its own label, and what
	/// home refused on each; what can't be read is held open and says nothing new.
	#[test]
	fn what_phones_told_is_counted_by_whether_each_is_used() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
		let seen = || -> Vec<(String, f64)> {
			let mut seen: Vec<_> = snapshotter
				.snapshot()
				.into_vec()
				.into_iter()
				.filter_map(|(key, _, _, value)| {
					let labels: Vec<_> = key.key().labels().map(|label| label.value().to_owned()).collect();
					match value {
						DebugValue::Gauge(n) => Some(([key.key().name(), " ", &labels.join(" ")].concat(), n.into_inner())),
						_ => None,
					}
				})
				.collect();
			seen.sort_by(|a, b| a.0.cmp(&b.0));
			seen
		};
		let named = |name: &str, n: f64| (name.to_owned(), n);
		metrics::with_local_recorder(&recorder, || {
			runtime.block_on(async {
				let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
				MIGRATOR.run(&pool).await.unwrap();
				sqlx::query("INSERT INTO account (subject_id, user_handle) VALUES ('a', x'01')")
					.execute(&pool)
					.await
					.unwrap();
				let repo = AuthRepository::new(pool.clone());
				for (id, opened) in [(1, "2026-12-27"), (2, "2026-12-28"), (3, "2026-12-01")] {
					let phone = NewPhone {
						token_hash: &[id],
						pairing_id: &[id; 16],
						paired_on: "2026-11-01",
						label: None,
						scope: &[9; 16],
					};
					repo.pair_phone("a", &phone, NOW + 1, 0).await.unwrap();
					assert!(repo
						.tell_running(&[id], r#"{"refused":{"clock":2}}"#, Some(r#"{"clock":"2026-11-02"}"#), opened)
						.await
						.unwrap());
				}
				refresh(&pool, NOW).await;
				let told = |open: f64| {
					[
						named("failures_open phone-running count_stuck", open),
						named("phone_kinds_refused before", 1.0),
						named("phone_kinds_refused lately", 2.0),
						named("phones_stuck before", 1.0),
						named("phones_stuck lately", 2.0),
					]
				};
				assert_eq!(seen(), told(0.0));
				refresh(&pool, NOW).await;
				pool.close().await;
				refresh(&pool, NOW).await;
				// Read again, then not: the last counts stand beside the open failure.
				assert_eq!(seen(), told(1.0));
			});
		});
	}
}
