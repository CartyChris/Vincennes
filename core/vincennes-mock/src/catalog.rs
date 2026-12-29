//! Invented models. None of these names belongs to a real product.

use serde_json::{json, Value};

pub fn models() -> Vec<Value> {
    let text = |id: &str, name: &str, context: u32, price: (f64, f64), traits: &[&str], caps: &[&str]| {
        let flags: serde_json::Map<String, Value> =
            ["supportsFunctionCalling", "supportsVision", "supportsReasoning", "supportsWebSearch", "supportsResponseSchema"]
                .iter()
                .map(|c| (c.to_string(), json!(caps.contains(c))))
                .collect();
        json!({"id": id, "object": "model", "type": "text", "owned_by": "practice", "context_length": context, "model_spec": {
            "name": name, "availableContextTokens": context, "maxCompletionTokens": 16000, "privacy": "private",
            "traits": traits, "capabilities": flags, "offline": false,
            "pricing": {"input": {"usd": price.0, "diem": price.0}, "output": {"usd": price.1, "diem": price.1}}}})
    };
    let other = |id: &str, name: &str, kind: &str, pricing: Value, extra: Value| {
        let mut spec = json!({"name": name, "privacy": "private", "traits": [], "offline": false, "pricing": pricing});
        if let (Some(spec), Some(extra)) = (spec.as_object_mut(), extra.as_object()) {
            spec.extend(extra.clone());
        }
        json!({"id": id, "object": "model", "type": kind, "owned_by": "practice", "model_spec": spec})
    };
    vec![
        text(
            "practice-small",
            "Practice Small",
            32_000,
            (0.2, 0.8),
            &["default", "fastest"],
            &["supportsFunctionCalling", "supportsVision", "supportsWebSearch"],
        ),
        text(
            "practice-large",
            "Practice Large",
            128_000,
            (2.0, 8.0),
            &["most_intelligent"],
            &["supportsFunctionCalling", "supportsReasoning", "supportsVision", "supportsWebSearch", "supportsResponseSchema"],
        ),
        text("practice-plain", "Practice Plain", 16_000, (0.1, 0.3), &[], &["supportsWebSearch"]),
        other(
            "practice-paint",
            "Practice Paint",
            "image",
            json!({"generation": {"usd": 0.01}}),
            json!({"traits": ["default"], "constraints": {"aspectRatios": ["1:1", "16:9", "9:16"], "promptCharacterLimit": 1500}}),
        ),
        other(
            "practice-sketch",
            "Practice Sketch",
            "image",
            json!({"resolutions": {"1K": {"usd": 0.02}, "2K": {"usd": 0.04}}}),
            json!({"constraints": {"aspectRatios": ["1:1", "4:5"], "resolutions": ["1K", "2K"]}}),
        ),
        other("practice-retouch", "Practice Retouch", "inpaint", json!({"inpaint": {"usd": 0.03}}), json!({})),
        other("practice-enlarge", "Practice Enlarge", "upscale", json!({"upscale": {"2x": {"usd": 0.02}, "4x": {"usd": 0.08}}}), json!({})),
        other(
            "practice-film",
            "Practice Film",
            "video",
            json!({}),
            json!({"constraints": {"durations": ["4s", "8s"], "aspect_ratios": ["16:9", "9:16"], "resolutions": ["480p", "720p"]}}),
        ),
        other(
            "practice-film-link",
            "Practice Film (link)",
            "video",
            json!({}),
            json!({"betaModel": true, "constraints": {"durations": ["4s"], "aspect_ratios": ["16:9"]}}),
        ),
        other("practice-tune", "Practice Tune", "music", json!({}), json!({"constraints": {"durations": [15, 30]}})),
        other(
            "practice-voice",
            "Practice Voice",
            "tts",
            json!({"input": {"usd": 3.5}}),
            json!({"voices": ["reed", "willow", {"id": "ember", "name": "Ember"}], "default_voice": "reed"}),
        ),
        other("practice-listen", "Practice Listen", "asr", json!({"per_audio_second": {"usd": 0.0001}}), json!({})),
        other("practice-embed", "Practice Embed", "embedding", json!({"input": {"usd": 0.1}}), json!({})),
    ]
}
