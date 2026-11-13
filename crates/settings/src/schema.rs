//! JSON Schema export from the key registry.
//!
//! The schema is derived from the registered keys (path, kind, description,
//! default), not from serde/schemars derives on the value types — the
//! registry is the single source of truth. v1 consumers: tests/CI validation
//! and the exported documentation asset (ADR-0001); a future data-driven
//! settings UI reads the same registry.

use std::collections::BTreeMap;

use crate::key::{KvBase, KvShape};
use crate::leaf::KvValue;
use serde_json::{Map, json};

/// Builds the schema: one object property per group (titled with the group
/// label), nested by the remaining path segments, leaf nodes carrying type,
/// description and default.
pub fn json_schema() -> KvValue {
    let mut groups: BTreeMap<&str, (&str, Vec<&'static crate::RegisteredKey>)> = BTreeMap::new();
    for key in crate::registered_keys() {
        groups
            .entry(key.group)
            .or_insert_with(|| (key.label, Vec::new()))
            .1
            .push(key);
    }

    let mut properties = Map::new();
    for (group, (label, keys)) in groups {
        let mut node = Map::new();
        for key in keys {
            let rest = &key.path[group.len() + 1..];
            insert_leaf(&mut node, rest.split('.'), key);
        }
        properties.insert(
            group.to_string(),
            json!({
                "title": label,
                "type": "object",
                "properties": node,
            }),
        );
    }

    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "title": "Bit7zFM settings",
        "type": "object",
        "properties": properties,
    })
}

fn insert_leaf<'a>(
    node: &'a mut Map<String, KvValue>,
    mut segments: impl Iterator<Item = &'a str>,
    key: &'static crate::RegisteredKey,
) {
    let Some(segment) = segments.next() else {
        return;
    };
    match segments.next() {
        None => {
            node.insert(segment.to_string(), leaf_schema(key));
        }
        Some(_) => {
            let entry = node
                .entry(segment.to_string())
                .or_insert_with(|| json!({ "type": "object", "properties": {} }));
            let KvValue::Object(child) = entry else {
                return; // prefix conflicts are rejected at startup
            };
            insert_leaf(child, segments, key);
        }
    }
}

fn leaf_schema(key: &crate::RegisteredKey) -> KvValue {
    let mut schema = Map::new();
    schema.insert("description".into(), json!(key.description));
    schema.insert(
        "type".into(),
        json_type(key.kind).unwrap_or_else(|| json!("string")),
    );
    schema.insert("default".into(), (key.default)());
    KvValue::Object(schema)
}

fn json_type(kind: KvShape) -> Option<KvValue> {
    let base = match kind.base {
        KvBase::Bool => json!("boolean"),
        KvBase::Int => json!("integer"),
        KvBase::Float => json!("number"),
        KvBase::Str => json!("string"),
        KvBase::StrList => json!({ "type": "array", "items": { "type": "string" } }),
        KvBase::Json => json!({ "type": "string", "contentMediaType": "application/json" }),
    };
    if !kind.nullable {
        return Some(base);
    }
    // Nullable leaves accept null in the file (explicit `None`), so the
    // schema type becomes a two-element union where possible.
    match base {
        KvValue::String(name) => Some(json!(["null", name])),
        KvValue::Object(mut map) => {
            if let Some(KvValue::String(name)) = map.get("type") {
                let name = name.clone();
                map.insert("type".into(), json!(["null", name]));
                Some(KvValue::Object(map))
            } else {
                Some(KvValue::Object(map))
            }
        }
        other => Some(other),
    }
}
