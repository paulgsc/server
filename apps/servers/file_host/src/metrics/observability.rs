use app_config::OtelArgs;
use opentelemetry::{global, trace::TracerProvider as _, KeyValue};
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::{
	trace::{RandomIdGenerator, Sampler, SdkTracerProvider},
	Resource,
};
use std::time::Duration;
use thiserror::Error;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::{
	filter::{filter_fn, FilterExt, LevelFilter},
	layer::{Context, Layer, SubscriberExt},
	registry::LookupSpan,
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
	fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
		let metadata = event.metadata();
		if metadata.level() == &Level::ERROR {
			metrics::counter!("tracing_events_total", "level" => "error", "target" => metadata.target()).increment(1);
		}
	}
}

/// Every `ERROR` counted ([`ErrorEventMetricsLayer`]), and `said` (the log and
/// the traces) given what `rust_log` lets through.
///
/// `RUST_LOG` is what a person wants to read, never what counts: as a filter
/// over both, a directive that quiets a module (`foo=off`) dropped its errors
/// before they were counted, so no alert heard them (#1186). So each has its
/// own filter.
///
/// Whatever `rust_log` says, `auth::loggable` holds back what no log line may
/// carry: the `WebAuthn` library's own debug spans record whole credentials.
/// Every `ERROR` passes it, and the count takes only an event's target.
fn counted_and_said<S, L>(said: L, rust_log: EnvFilter) -> impl Layer<S>
where
	S: Subscriber + for<'lookup> LookupSpan<'lookup>,
	L: Layer<S>,
{
	let said = said.with_filter(rust_log.and(filter_fn(crate::auth::loggable)));
	ErrorEventMetricsLayer.with_filter(LevelFilter::ERROR).and_then(said)
}

#[derive(Error, Debug)]
pub enum ObservabilityError {
	#[error("Failed to initialize OTLP exporter: {0}")]
	ExporterInit(#[from] opentelemetry_otlp::ExporterBuildError),

	#[error("OpenTelemetry error: {0}")]
	OpenTelemetry(String),

	#[error("RUST_LOG: {0}")]
	Filter(#[from] tracing_subscriber::filter::ParseError),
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
		let env_filter = EnvFilter::try_new(rust_log)?;

		let said = telemetry_layer.and_then(tracing_subscriber::fmt::layer().with_target(true));
		tracing_subscriber::registry().with(counted_and_said(said, env_filter)).init();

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
	use super::{counted_and_said, EnvFilter};
	use crate::privacy::Captured;
	use metrics_util::debugging::{DebugValue, DebuggingRecorder};
	use tracing_subscriber::layer::SubscriberExt;

	/// The lines said, and the errors counted, of an error, a warning and a
	/// credential library's debug event under `rust_log`.
	fn under(rust_log: &str) -> (Vec<String>, u64) {
		let captured = Captured::default();
		let layers = || counted_and_said(captured.clone(), EnvFilter::try_new(rust_log).unwrap());
		// A second live dispatcher, as `privacy::CaptureGuard` says why.
		let _second = tracing::Dispatch::new(tracing_subscriber::registry().with(layers()));
		let _default = tracing::subscriber::set_default(tracing_subscriber::registry().with(layers()));
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		metrics::with_local_recorder(&recorder, || {
			tracing::error!("broke");
			tracing::warn!("odd");
			tracing::debug!(target: "webauthn_rs::core", "a credential");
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
		assert_eq!(under("off"), (said(&[]), 1));
		assert_eq!(under("info,file_host=off"), (said(&[]), 1), "the module's own directive");
		assert_eq!(under("error"), (said(&["broke"]), 1));
		assert_eq!(under("trace"), (said(&["broke", "odd"]), 1), "a credential is never said");
	}
}
