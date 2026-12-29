//! What the person can change.

use crate::error::{CoreError, Result};
use crate::labserve::Network;
use crate::nav;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WebSearch {
    #[default]
    Off,
    Auto,
    On,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub default_model: Option<String>,
    pub build_model: Option<String>,
    pub daily_limit_usd: f64,
    pub run_limit_usd: f64,
    pub lab_network: Network,
    pub clipboard_watch: bool,
    pub web_search_default: WebSearch,
    pub include_venice_system_prompt: bool,
    pub home_url: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_model: None,
            build_model: None,
            daily_limit_usd: 5.0,
            run_limit_usd: 1.0,
            lab_network: Network::None,
            clipboard_watch: true,
            web_search_default: WebSearch::Off,
            include_venice_system_prompt: false,
            home_url: "https://venice.ai/".into(),
        }
    }
}

impl Settings {
    pub fn merged(&self, changes: Value) -> Result<Self> {
        let mut all = serde_json::to_value(self).map_err(|_| CoreError::internal("Settings can't be read."))?;
        let (Some(fields), Value::Object(changes)) = (all.as_object_mut(), changes) else {
            return Err(CoreError::invalid("Settings must be an object."));
        };
        for (key, value) in changes {
            match fields.get_mut(&key) {
                Some(field) => *field = value,
                None => return Err(CoreError::invalid("There is no setting with that name.")),
            }
        }
        let new: Self = serde_json::from_value(all).map_err(|_| CoreError::invalid("That setting has a value it can't take."))?;
        for limit in [new.daily_limit_usd, new.run_limit_usd] {
            if !limit.is_finite() || !(0.0..=10_000.0).contains(&limit) {
                return Err(CoreError::invalid("A spending limit must be between 0 and 10,000 dollars."));
            }
        }
        let home = nav::decide(&new.home_url, nav::Kind::Main);
        if home.trust != nav::Trust::Venice || home.action != nav::Action::Allow {
            return Err(CoreError::invalid("The home page must be an https page on venice.ai."));
        }
        Ok(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn partial_changes_keep_the_rest() {
        let s = Settings::default().merged(json!({"daily_limit_usd": 2, "web_search_default": "auto"})).unwrap();
        assert_eq!((s.daily_limit_usd, s.run_limit_usd, s.web_search_default), (2.0, 1.0, WebSearch::Auto));
    }

    #[test]
    fn bad_values_are_refused() {
        for bad in [
            json!({"daily_limit_usd": -1}),
            json!({"run_limit_usd": "lots"}),
            json!({"lab_network": "open"}),
            json!({"home_url": "https://venice.ai.evil.example/"}),
            json!({"home_url": "http://venice.ai/"}),
            json!({"nope": 1}),
            json!([1]),
        ] {
            assert!(Settings::default().merged(bad.clone()).is_err(), "{bad}");
        }
    }
}
