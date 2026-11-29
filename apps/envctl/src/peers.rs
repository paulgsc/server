//! Which hosts a container can reach by name inside the compose stack, and
//! whether a variable naming a collector names one of them (#1281).
//!
//! A container resolves another by its service name, its `container_name`,
//! its `hostname` or a network alias. An OTLP endpoint naming any other host
//! fails DNS on every export: home's `file_host` logged
//! `BatchSpanProcessor.ExportError` every five seconds for a collector
//! nothing ran. The preflight refuses it instead, before anything starts.

use regex::Regex;
use serde_json::Value;
use std::{collections::BTreeSet, sync::LazyLock};

/// The OpenTelemetry SDK's endpoint variables: the general one and each
/// signal's own.
static ENDPOINT: LazyLock<Regex> = LazyLock::new(|| crate::dotenv::regex(r"^OTEL_EXPORTER_OTLP(_TRACES|_METRICS|_LOGS)?_ENDPOINT$"));

/// Every name a container in `raw` (a `docker compose config`) answers to.
pub(crate) fn names(raw: &Value) -> BTreeSet<String> {
	let mut names = BTreeSet::new();
	for (name, service) in crate::compose::services(raw) {
		names.insert(name.to_owned());
		for key in ["container_name", "hostname"] {
			if let Some(own) = service.get(key).and_then(Value::as_str) {
				names.insert(own.to_owned());
			}
		}
		if let Some(networks) = service.get("networks").and_then(Value::as_object) {
			let aliases = networks
				.values()
				.filter_map(|network| network.get("aliases").and_then(Value::as_array))
				.flatten()
				.filter_map(Value::as_str);
			names.extend(aliases.map(str::to_owned));
		}
	}
	names
}

/// The host of an endpoint such as `http://user@collector:4317/v1`: no
/// scheme, user, port or path. An IPv6 literal keeps no brackets.
pub(crate) fn host(endpoint: &str) -> &str {
	let rest = endpoint.trim();
	let rest = rest.split_once("://").map_or(rest, |(_, rest)| rest);
	let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
	let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
	if let Some(bracketed) = authority.strip_prefix('[') {
		return bracketed.split(']').next().unwrap_or_default();
	}
	authority.split(':').next().unwrap_or_default()
}

/// Why `name = value` cannot work in this stack, if it names a collector
/// no container answers to. The value is never in what it says.
pub(crate) fn refusal(name: &str, value: &str, names: &BTreeSet<String>) -> Option<String> {
	if !ENDPOINT.is_match(name) || value.trim().is_empty() || names.contains(host(value)) {
		return None;
	}
	Some("its host is no compose service, so every export fails DNS; leave it unset (traces are then not exported), or run the collector in compose".to_owned())
}

#[cfg(test)]
mod tests {
	use super::{host, names, refusal};
	use serde_json::json;

	#[test]
	fn a_host_is_read_from_every_shape_of_endpoint() {
		assert_eq!(host("http://otel-collector:4317"), "otel-collector");
		assert_eq!(host("https://user:pw@collector.example.com:443/v1/traces"), "collector.example.com");
		assert_eq!(host("collector:4317"), "collector");
		assert_eq!(host("http://[::1]:4317"), "::1");
		assert_eq!(host(" http://jaeger "), "jaeger");
	}

	#[test]
	fn only_an_endpoint_naming_no_container_is_refused() {
		let raw = json!({"services": {
			"file_host": {},
			"collector": {"container_name": "otel", "networks": {"default": {"aliases": ["traces"]}}},
		}});
		let names = names(&raw);
		for reachable in ["http://collector:4317", "http://otel:4317", "http://traces:4317", "http://file_host:4317"] {
			assert_eq!(refusal("OTEL_EXPORTER_OTLP_ENDPOINT", reachable, &names), None, "{reachable}");
		}
		for name in ["OTEL_EXPORTER_OTLP_ENDPOINT", "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT"] {
			assert!(refusal(name, "http://otel-collector:4317", &names).is_some(), "{name}");
		}
		assert!(
			refusal("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4317", &names).is_some(),
			"a container's localhost runs no collector"
		);
		assert_eq!(refusal("OTEL_EXPORTER_OTLP_ENDPOINT", "", &names), None, "empty is unset");
		assert_eq!(refusal("NATS_URL", "nats://elsewhere:4222", &names), None, "only the collector's variables");
		let said = refusal("OTEL_EXPORTER_OTLP_ENDPOINT", "http://secret-host:4317", &names).unwrap();
		assert!(!said.contains("secret-host"), "the value was printed: {said}");
	}
}
