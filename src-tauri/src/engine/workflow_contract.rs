//! Shared, versioned workflow contract used by Studio, CLI validation, execution and resume policy.
use serde_json::{Map, Value};
use std::sync::OnceLock;

fn contract() -> &'static Value {
    static CONTRACT: OnceLock<Value> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        serde_json::from_str(include_str!("../../../src/types/workflow-contract.json"))
            .expect("shared workflow contract must be valid JSON")
    })
}

pub(crate) fn node(kind: &str) -> Option<&'static Map<String, Value>> {
    contract().get("nodes")?.get(kind)?.as_object()
}

/// Every node kind of the contract, in the contract's order.
pub(crate) fn kinds() -> Vec<&'static str> {
    contract()
        .get("nodes")
        .and_then(Value::as_object)
        .map(|nodes| nodes.keys().map(String::as_str).collect())
        .unwrap_or_default()
}

/// The port names of one side (`"inputs"` or `"outputs"`) of a node kind.
pub(crate) fn ports(kind: &str, direction: &str) -> Vec<&'static str> {
    node(kind)
        .and_then(|spec| spec.get(direction))
        .and_then(Value::as_array)
        .map(|ports| ports.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// Settings a node cannot run without; blank text counts as missing.
pub(crate) fn missing_config<'a>(
    kind: &str,
    config: impl Fn(&str) -> Option<&'a Value>,
) -> Option<&'static str> {
    node(kind)?
        .get("requiredConfig")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find(|key| {
            config(key).is_none_or(|value| value.as_str().is_some_and(|s| s.trim().is_empty()))
        })
}

pub(crate) fn known_node(kind: &str) -> bool {
    node(kind).is_some()
}

pub(crate) fn static_port_exists(kind: &str, direction: &str, port: &str) -> bool {
    let Some(spec) = node(kind) else { return false };
    if spec
        .get(direction)
        .and_then(Value::as_array)
        .is_some_and(|ports| {
            ports
                .iter()
                .any(|candidate| candidate.as_str() == Some(port))
        })
    {
        return true;
    }
    let has_flow_port = ["inputs", "outputs"].iter().any(|key| {
        spec.get(*key)
            .and_then(Value::as_array)
            .is_some_and(|ports| {
                ports
                    .iter()
                    .any(|candidate| candidate.as_str() == Some("exec"))
            })
    });
    direction == "outputs"
        && port == "error"
        && contract().get("implicitErrorOutputForFlowNodes") == Some(&Value::Bool(true))
        && has_flow_port
}

pub(crate) fn has_dynamic_dispatcher_outputs(kind: &str) -> bool {
    node(kind)
        .and_then(|spec| spec.get("dynamicOutputs"))
        .and_then(Value::as_str)
        == Some("dispatcherRoutes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_exposes_known_nodes_static_ports_and_implicit_errors() {
        assert!(known_node("task_input"));
        assert!(!known_node("unknown"));
        assert!(static_port_exists("task_input", "outputs", "exec"));
        assert!(static_port_exists("agent", "outputs", "error"));
        assert!(!static_port_exists("local_model", "outputs", "error"));
        assert!(has_dynamic_dispatcher_outputs("llm_dispatcher"));
        assert!(!has_dynamic_dispatcher_outputs("agent"));
    }
}
