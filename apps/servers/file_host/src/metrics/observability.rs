use app_config::OtelArgs;
use opentelemetry::{global, trace::TracerProvider as _, KeyValue};
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::{
	trace::{RandomIdGenerator, Sampler, SdkTracerProvider},
	Resource,
};
use std::time::Duration;
use thiserror::Error;
use tracing::{span, subscriber::Interest, Event, Level, Metadata, Subscriber};
use tracing_subscriber::{
	filter::{dynamic_filter_fn, FilterExt, LevelFilter, ParseError},
	layer::{Context, Layer, SubscriberExt},
	registry::{LookupSpan, Registry},
	util::SubscriberInitExt,
	EnvFilter,
};

/// Mirrors every `ERROR`-level `tracing` event, workspace-wide, into
/// `tracing_events_total{target}` — the same generalization this repo
/// already applies to `operation_errors_total` (metrics/instruments.rs), but
/// keyed on tracing call-site metadata instead of a hand-picked operation
/// name, so a fault in a module nobody's gotten around to instrumenting yet
/// (a WS handler, a REST route, a background task) still produces a metric
/// an alert can fire on.
///
/// `target` is `metadata.target()` — a `&'static str` fixed by the call
/// site's module path, not event content — so the label set is bounded by
/// the code that ships, never by what an event happens to log. This is the
/// same cardinality discipline `operation_errors_total`'s callers already
/// follow: labels are a small closed set of categories, never raw external
/// strings. Only `ERROR` is mirrored; `WARN` (routine 4xx responses,
/// `error.rs`'s `into_response` among them — see its own comment) is a
/// normal outcome, not a fault, and mirroring it here would make this
/// metric fire on ordinary client traffic instead of on the operational
/// faults it exists to page on.
struct ErrorEventMetricsLayer;

impl<S> Layer<S> for ErrorEventMetricsLayer
where
	S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
	/// Only `ERROR` is read, so a module `RUST_LOG` turns off costs nothing
	/// below it.
	fn max_level_hint(&self) -> Option<LevelFilter> {
		Some(LevelFilter::ERROR)
	}

	fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
		let metadata = event.metadata();
		if metadata.level() == &Level::ERROR {
			metrics::counter!("tracing_events_total", "level" => "error", "target" => metadata.target()).increment(1);
		}
	}
}

/// What anything here reads: an `ERROR`, which is counted, and what `RUST_LOG`
/// lets through, which is said.
///
/// It answers for every layer at once, so code that asks whether a level is on
/// for it (`enabled!`, or `sqlx` after each statement) is told what is true of
/// its own target. Without it the count, a plain layer, says yes to all of
/// them once some directive raises the overall level, and each does work the
/// log then drops (#1645).
struct OnlyWhatIsRead(EnvFilter);

impl OnlyWhatIsRead {
	/// An `ERROR`, or asking whether one is on, is read whatever the filter
	/// says; anything else no log line may carry never is. `None` leaves it to
	/// the filter.
	fn settled(metadata: &Metadata<'_>) -> Option<bool> {
		if !metadata.is_span() && metadata.level() == &Level::ERROR {
			Some(true)
		} else {
			(!crate::auth::loggable(metadata)).then_some(false)
		}
	}
}

impl<S: Subscriber> Layer<S> for OnlyWhatIsRead {
	fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
		match Self::settled(metadata) {
			Some(true) => Interest::always(),
			Some(false) => Interest::never(),
			None => Layer::<S>::register_callsite(&self.0, metadata),
		}
	}

	fn enabled(&self, metadata: &Metadata<'_>, ctx: Context<'_, S>) -> bool {
		Self::settled(metadata).unwrap_or_else(|| Layer::<S>::enabled(&self.0, metadata, ctx))
	}

	fn max_level_hint(&self) -> Option<LevelFilter> {
		Layer::<S>::max_level_hint(&self.0).map(|hint| hint.max(LevelFilter::ERROR))
	}

	// The rest is the filter's, which follows the spans a directive names.
	fn on_new_span(&self, attrs: &span::Attributes<'_>, id: &span::Id, ctx: Context<'_, S>) {
		Layer::<S>::on_new_span(&self.0, attrs, id, ctx);
	}

	fn on_record(&self, id: &span::Id, values: &span::Record<'_>, ctx: Context<'_, S>) {
		Layer::<S>::on_record(&self.0, id, values, ctx);
	}

	fn on_enter(&self, id: &span::Id, ctx: Context<'_, S>) {
		Layer::<S>::on_enter(&self.0, id, ctx);
	}

	fn on_exit(&self, id: &span::Id, ctx: Context<'_, S>) {
		Layer::<S>::on_exit(&self.0, id, ctx);
	}

	fn on_close(&self, id: span::Id, ctx: Context<'_, S>) {
		Layer::<S>::on_close(&self.0, id, ctx);
	}
}

/// Every `ERROR` counted ([`ErrorEventMetricsLayer`]), and `said` (the log and
/// the traces) given what `rust_log` lets through.
///
/// `RUST_LOG` is what a person wants to read, never what counts: as a filter
/// over both, a directive that quiets a module (`foo=off`) dropped its errors
/// before they were counted, so no alert heard them (#1186). So the filter is
/// `said`'s alone.
///
/// [`OnlyWhatIsRead`], over both, answers a caller that only asks whether a
/// level is on (`enabled!`, or `sqlx` after each statement). It says yes to an
/// `ERROR` anywhere, and then a filtered layer that is asked about one in a
/// module `rust_log` quiets leaves its "no" behind for the next event on that
/// thread. An `ERROR` whose callsite is known to be on is not asked about
/// again, so it would take that "no" and be lost. So the count is a plain
/// layer, which no filter answers for, and `loggable` is a dynamic filter,
/// asked at every event that may be said, which overwrites it.
///
/// Whatever `rust_log` says, `auth::loggable` holds back what no log line may
/// carry: the `WebAuthn` library's own debug spans record whole credentials.
/// Every `ERROR` passes it, and the count takes only an event's target.
///
/// # Errors
/// When `rust_log` does not parse.
fn counted_and_said<L>(said: L, rust_log: &str) -> Result<impl Subscriber + Send + Sync, ParseError>
where
	L: Layer<Registry> + Send + Sync,
{
	// `TRACE` is no limit: `rust_log`'s own hint is the lower.
	let loggable = dynamic_filter_fn(|metadata, _| crate::auth::loggable(metadata)).with_max_level_hint(LevelFilter::TRACE);
	Ok(
		tracing_subscriber::registry()
			.with(said.with_filter(EnvFilter::try_new(rust_log)?.and(loggable)))
			.with(ErrorEventMetricsLayer)
			.with(OnlyWhatIsRead(EnvFilter::try_new(rust_log)?)),
	)
}

#[derive(Error, Debug)]
pub enum ObservabilityError {
	#[error("Failed to initialize OTLP exporter: {0}")]
	ExporterInit(#[from] opentelemetry_otlp::ExporterBuildError),

	#[error("OpenTelemetry error: {0}")]
	OpenTelemetry(String),

	#[error("RUST_LOG: {0}")]
	Filter(#[from] ParseError),
}

/// Tracing-only. Per #139 (P1), application measurements go through the
/// `metrics` facade and a Prometheus scrape (see `metrics::instruments`
/// and the `some-metrics` seam crate), not OTLP — this guard no longer
/// carries a meter provider.
pub struct OtelGuard {
	tracer_provider: SdkTracerProvider,
}

impl OtelGuard {
	/// Create and initialize `OpenTelemetry` tracing with the tracing subscriber.
	///
	/// Both arguments are `Config`'s: this module reads no environment (#484).
	///
	/// # Errors
	///
	/// Fails when the OTLP exporter cannot be built, or `rust_log` does not
	/// parse (`Config` has already refused one that does not). With no
	/// `OTEL_EXPORTER_OTLP_ENDPOINT`, spans are still made, for the log lines
	/// that carry them, but exported nowhere (#407).
	pub fn new(config: &OtelArgs, rust_log: &str) -> Result<Self, ObservabilityError> {
		let sampler = sampler();

		let resource = Resource::builder()
			.with_service_name(SERVICE_NAME)
			.with_attributes(vec![
				KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
				KeyValue::new("service.environment", config.environment.clone()),
			])
			.build();

		let builder = SdkTracerProvider::builder()
			.with_resource(resource)
			.with_sampler(sampler.clone())
			.with_id_generator(RandomIdGenerator::default());
		let tracer_provider = match &config.otel_exporter_otlp_endpoint {
			Some(endpoint) => {
				let trace_exporter = opentelemetry_otlp::SpanExporter::builder()
					.with_tonic()
					.with_endpoint(endpoint)
					.with_timeout(Duration::from_secs(3))
					.build()?;
				builder.with_batch_exporter(trace_exporter).build()
			}
			None => builder.build(),
		};

		let tracer = tracer_provider.tracer(SERVICE_NAME);

		global::set_tracer_provider(tracer_provider.clone());

		let telemetry_layer = tracing_opentelemetry::layer().with_tracer(tracer);
		let said = telemetry_layer.and_then(tracing_subscriber::fmt::layer().with_target(true));
		counted_and_said(said, rust_log)?.init();

		tracing::info!(
			service_name = SERVICE_NAME,
			otlp_endpoint = config.otel_exporter_otlp_endpoint.as_deref().unwrap_or("none: traces are not exported"),
			sampler = ?sampler,
			"OpenTelemetry tracing initialized"
		);

		Ok(Self { tracer_provider })
	}

	/// Shutdown the tracer provider.
	/// Note: This consumes self because shutdown needs to take ownership
	pub async fn shutdown(self) -> Result<(), ObservabilityError> {
		self.tracer_provider.shutdown().map_err(|e| ObservabilityError::OpenTelemetry(e.to_string()))?;
		Ok(())
	}
}

impl Drop for OtelGuard {
	fn drop(&mut self) {
		tracing::info!("OtelGuard dropped (use shutdown() for proper async cleanup)");
	}
}

/// The `service.name` traces are exported under: the binary's own, so no
/// two binaries' traces share one (#617; it was `OTEL_SERVICE_NAME`, which
/// said to leave it unset).
pub const SERVICE_NAME: &str = "file_host";

/// The share of traces kept: all of them. A source constant (#617), as
/// `OTEL_TRACES_SAMPLER=traceidratio` and `OTEL_TRACES_SAMPLER_ARG=1` were
/// by default.
const TRACE_RATIO: f64 = 1.0;

/// Every trace, by trace id at [`TRACE_RATIO`].
const fn sampler() -> Sampler {
	Sampler::TraceIdRatioBased(TRACE_RATIO)
}

#[cfg(test)]
mod tests {
	use super::{counted_and_said, LevelFilter, Subscriber as _};
	use crate::privacy::Captured;
	use metrics_util::debugging::{DebugValue, DebuggingRecorder};

	/// The lines said, and the errors counted, of an error, a warning, a
	/// credential library's debug event, and an error after a caller asked
	/// whether debug is on, under `rust_log`.
	fn under(rust_log: &str) -> (Vec<String>, u64) {
		let captured = Captured::default();
		let subscriber = || counted_and_said(captured.clone(), rust_log).unwrap();
		// A second live dispatcher, as `privacy::CaptureGuard` says why.
		let _second = tracing::Dispatch::new(subscriber());
		let _default = tracing::subscriber::set_default(subscriber());
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		metrics::with_local_recorder(&recorder, || {
			tracing::error!("broke");
			tracing::warn!("odd");
			tracing::debug!(target: "webauthn_rs::core", "a credential");
			for _ in 0..2 {
				let _asked = tracing::enabled!(tracing::Level::DEBUG);
				tracing::error!("broke again");
			}
		});
		let counted = snapshotter
			.snapshot()
			.into_vec()
			.into_iter()
			.filter(|(key, ..)| key.key().name() == "tracing_events_total")
			.map(|(.., value)| match value {
				DebugValue::Counter(n) => n,
				_ => 0,
			})
			.sum();
		(captured.lines(), counted)
	}

	/// #1186: an error is counted whatever `RUST_LOG` quiets, and the log
	/// still says only what it lets through, never a credential's.
	#[test]
	fn an_error_is_counted_whatever_rust_log_says() {
		let said = |lines: &[&str]| lines.iter().map(|line| String::from("message=") + line).collect::<Vec<_>>();
		assert_eq!(under("off"), (said(&[]), 3));
		assert_eq!(under("info,file_host=off"), (said(&[]), 3), "the module's own directive");
		assert_eq!(under("error"), (said(&["broke", "broke again", "broke again"]), 3));
		assert_eq!(under("info,async_nats=warn"), (said(&["broke", "odd", "broke again", "broke again"]), 3), "home's");
		assert_eq!(under("info,sqlx=debug"), (said(&["broke", "odd", "broke again", "broke again"]), 3), "a library turned up");
		assert_eq!(under("trace"), (said(&["broke", "odd", "broke again", "broke again"]), 3), "a credential is never said");
	}

	/// Asking whether an `ERROR` is on in a quieted module, which it is, for the
	/// count, does not keep the next one elsewhere out of the log.
	///
	/// Another test's dispatcher, alive in this process, can hide the fault, so
	/// this runs in a process of its own.
	#[test]
	fn an_error_asked_about_where_it_is_quiet_leaves_the_next_one_said() {
		let alone = std::process::Command::new(std::env::current_exe().unwrap())
			.args(["--exact", "metrics::observability::tests::asked_about_where_it_is_quiet", "--ignored"])
			.output()
			.unwrap();
		let said = String::from_utf8_lossy(&alone.stdout);
		assert!(alone.status.success() && said.contains("1 passed"), "{said}");
	}

	#[test]
	#[ignore = "run by the test above, in a process of its own"]
	fn asked_about_where_it_is_quiet() {
		let captured = Captured::default();
		let subscriber = || counted_and_said(captured.clone(), "info,quiet=off,other=debug").unwrap();
		let _second = tracing::Dispatch::new(subscriber());
		let _default = tracing::subscriber::set_default(subscriber());
		for _ in 0..2 {
			assert!(tracing::enabled!(target: "quiet", tracing::Level::ERROR));
			tracing::error!("broke");
		}
		assert_eq!(captured.lines(), ["message=broke", "message=broke"]);
	}

	/// #1645: code that asks whether debug is on for it is told yes only where
	/// `RUST_LOG` says so, never because another module's is, and never where
	/// no log line may carry what it would say.
	#[test]
	fn a_debug_directive_is_on_for_its_own_module_alone() {
		let asked = |rust_log: &str| {
			let subscriber = || counted_and_said(Captured::default(), rust_log).unwrap();
			let _second = tracing::Dispatch::new(subscriber());
			let _default = tracing::subscriber::set_default(subscriber());
			(
				tracing::enabled!(target: "sqlx::query", tracing::Level::DEBUG),
				tracing::enabled!(target: "async_nats", tracing::Level::DEBUG),
				tracing::enabled!(target: "webauthn_rs::core", tracing::Level::DEBUG),
				!tracing::debug_span!(target: "sqlx::query", "a span").is_disabled(),
				tracing::enabled!(target: "sqlx::query", tracing::Level::ERROR),
			)
		};
		assert_eq!(asked("info,async_nats=debug"), (false, true, false, false, true));
		assert_eq!(asked("debug"), (true, true, false, true, true));
		assert_eq!(asked("off"), (false, false, false, false, true), "an error is read all the same");
	}

	/// The most verbose level the process reads is `RUST_LOG`'s, and `ERROR`
	/// at least, so what is below it is off without a filter being asked.
	#[test]
	fn the_most_verbose_level_read_is_rust_logs_or_error() {
		for (rust_log, level) in [
			("off", LevelFilter::ERROR),
			("info,async_nats=warn", LevelFilter::INFO),
			("info,sqlx=debug", LevelFilter::DEBUG),
		] {
			let subscriber = counted_and_said(Captured::default(), rust_log).unwrap();
			assert_eq!(subscriber.max_level_hint(), Some(level), "{rust_log}");
		}
	}
}
