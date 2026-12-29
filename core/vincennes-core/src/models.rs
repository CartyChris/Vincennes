//! Venice's model catalogue, read leniently: an odd or missing field is left out, never an error.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub privacy: Option<String>,
    pub traits: Vec<String>,
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_usd_per_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_usd_per_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_usd: Option<f64>,
    pub voices: Vec<String>,
    pub durations: Vec<String>,
    pub aspect_ratios: Vec<String>,
    pub resolutions: Vec<String>,
    pub beta: bool,
    pub offline: bool,
}

impl Model {
    pub fn cost(&self, input_tokens: u64, output_tokens: u64) -> Option<f64> {
        Some((input_tokens as f64 * self.input_usd_per_m? + output_tokens as f64 * self.output_usd_per_m?) / 1e6)
    }
    pub fn has_trait(&self, name: &str) -> bool {
        self.traits.iter().any(|t| t == name)
    }
}

const KINDS: &[&str] = &["text", "image", "video", "tts", "asr", "music", "embedding", "upscale", "inpaint"];

fn count(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64)).filter(|n| *n > 0)
}

fn price(v: &Value) -> Option<f64> {
    [v, &v["usd"]].into_iter().find_map(|p| p.as_f64().or_else(|| p.as_str()?.parse().ok())).filter(|n| n.is_finite() && *n >= 0.0)
}

/// Strings out of `["a", 5, {"id": "b"}]`.
fn names(v: &Value) -> Vec<String> {
    let one = |v: &Value| match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Object(o) => ["id", "value", "name"].iter().find_map(|k| o.get(*k)?.as_str().map(str::to_owned)),
        _ => None,
    };
    v.as_array().into_iter().flatten().filter_map(one).take(500).collect()
}

fn first_names(spec: &Value, keys: &[&str]) -> Vec<String> {
    keys.iter().flat_map(|k| [&spec["constraints"][*k], &spec[*k]]).map(names).find(|n| !n.is_empty()).unwrap_or_default()
}

/// The dearest price under a node, so that a tiered price is never understated.
fn dearest(v: &Value) -> Option<f64> {
    price(v).or_else(|| v.as_object()?.values().filter_map(dearest).reduce(f64::max))
}

pub fn parse(v: &Value) -> Option<Model> {
    let id = v["id"].as_str().filter(|s| !s.is_empty() && s.len() <= 300)?.to_owned();
    let spec = &v["model_spec"];
    let pricing = &spec["pricing"];
    let raw_kind = v["type"].as_str().unwrap_or("other");
    let kind = if KINDS.contains(&raw_kind) { raw_kind } else { "other" };
    let unit = match kind {
        "image" => ["generation", "resolutions", "quality"].iter().find_map(|k| dearest(&pricing[*k])),
        "inpaint" => ["inpaint", "edit", "generation", "resolutions"].iter().find_map(|k| dearest(&pricing[*k])),
        "upscale" => ["upscale", "generation"].iter().find_map(|k| dearest(&pricing[*k])),
        "video" | "music" => ["generation", "per_generation"].iter().find_map(|k| dearest(&pricing[*k])),
        _ => None,
    };
    Some(Model {
        name: spec["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(&id).to_owned(),
        kind: kind.to_owned(),
        context_tokens: count(&spec["availableContextTokens"]).or_else(|| count(&v["context_length"])),
        max_output_tokens: count(&spec["maxCompletionTokens"]),
        privacy: spec["privacy"].as_str().map(str::to_owned),
        traits: names(&spec["traits"]),
        capabilities: spec["capabilities"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, on)| **on == Value::Bool(true))
            .map(|(k, _)| k.clone())
            .collect(),
        input_usd_per_m: price(&pricing["input"]),
        output_usd_per_m: price(&pricing["output"]),
        unit_usd: unit,
        voices: names(&spec["voices"]),
        durations: first_names(spec, &["durations", "duration_options"]),
        aspect_ratios: first_names(spec, &["aspectRatios", "aspect_ratios"]),
        resolutions: first_names(spec, &["resolutions"]),
        beta: spec["betaModel"] == true || spec["beta"] == true,
        offline: spec["offline"] == true,
        id,
    })
}

pub fn parse_list(v: &Value) -> Vec<Model> {
    let list = [&v["data"], &v["models"], v].into_iter().find_map(Value::as_array);
    list.into_iter().flatten().filter_map(parse).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use serde_json::json;

    #[test]
    fn reads_the_practice_catalogue() {
        let list = parse_list(&json!({"data": vincennes_mock::models()}));
        let get = |id: &str| list.iter().find(|m| m.id == id).unwrap();
        let small = get("practice-small");
        assert_eq!((small.input_usd_per_m, small.output_usd_per_m, small.context_tokens), (Some(0.2), Some(0.8), Some(32_000)));
        assert!(small.capabilities.contains(&"supportsFunctionCalling".to_owned()));
        assert!(!small.capabilities.contains(&"supportsReasoning".to_owned()));
        assert_eq!(get("practice-paint").unit_usd, Some(0.01));
        assert_eq!(get("practice-sketch").unit_usd, Some(0.04));
        assert_eq!(get("practice-voice").voices, ["reed", "willow", "ember"]);
        assert_eq!(get("practice-film").durations, ["4s", "8s"]);
        assert!(get("practice-film-link").beta);
        let cost = small.cost(1_000_000, 500_000).unwrap();
        assert!((cost - 0.6).abs() < 1e-9);
    }

    #[test]
    fn odd_shapes_are_tolerated() {
        let list = parse_list(&json!({"models": [
            {"id": "a", "type": "decision", "model_spec": "?"},
            {"id": 5}, null, {"type": "text"},
            {"id": "b", "type": "text", "model_spec": {"pricing": {"input": "0.5", "output": {"usd": -1}}, "traits": {"x": 1}, "capabilities": [1]}}
        ]}));
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].kind.as_str(), list[0].name.as_str()), ("other", "a"));
        assert_eq!((list[1].input_usd_per_m, list[1].output_usd_per_m), (Some(0.5), None));
        assert_eq!(list[1].cost(1, 1), None);
        assert!(parse_list(&json!("x")).is_empty());
    }

    proptest! {
        #[test]
        fn any_scalar_anywhere_is_safe(key in "(id|type|model_spec|context_length)", text in ".{0,20}", n in any::<f64>()) {
            for v in [json!(text), json!(n), json!([text]), json!({ text.clone(): n })] {
                parse_list(&json!({"data": [{"id": "m", key.clone(): v.clone(), "model_spec": {"pricing": v}}]}));
            }
        }
    }
}
