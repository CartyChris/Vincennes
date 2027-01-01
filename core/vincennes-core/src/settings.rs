//! What the person can change.

use crate::boost::Boost;
use crate::engines::{check_server, Server};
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
    /// What new chats and site prompts are boosted with.
    pub boost: Boost,
    /// Who criticises answers. A free model is picked if this is empty.
    pub critic_model: Option<String>,
    /// Model servers besides those at the usual addresses.
    pub local_servers: Vec<Server>,
    /// Lets other programs on this Mac use Vincennes, with a token.
    pub gateway: bool,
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
            boost: Boost::full(),
            critic_model: None,
            local_servers: Vec::new(),
            gateway: false,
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
        let mut new: Self = serde_json::from_value(all).map_err(|_| CoreError::invalid("That setting has a value it can't take."))?;
        for limit in [new.daily_limit_usd, new.run_limit_usd] {
            if !limit.is_finite() || !(0.0..=10_000.0).contains(&limit) {
                return Err(CoreError::invalid("A spending limit must be between 0 and 10,000 dollars."));
            }
        }
        if new.local_servers.len() > 20 {
            return Err(CoreError::invalid("There can be 20 servers at most."));
        }
        let checked: Vec<Server> = new.local_servers.iter().map(|s| check_server(&s.name, &s.url)).collect::<Result<_>>()?;
        new.local_servers.clear();
        for server in checked {
            if !new.local_servers.iter().any(|s| s.id == server.id) {
                new.local_servers.push(server);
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
    fn servers_get_an_id_and_stand_once() {
        let twice = json!([{"name": "Studio", "url": "http://localhost:1234"}, {"name": "Again", "url": "http://localhost:1234/v1/"}]);
        let s = Settings::default().merged(json!({"local_servers": twice})).unwrap();
        assert_eq!((s.local_servers.len(), s.local_servers[0].id.as_str()), (1, "localhost-1234-v1"));
    }

    #[test]
    fn settings_from_an_older_version_still_open() {
        let old = json!({"daily_limit_usd": 3.0, "home_url": "https://venice.ai/"});
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(s.daily_limit_usd == 3.0 && s.boost.on && !s.gateway);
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
            json!({"local_servers": [{"name": "Far", "url": "https://api.example.com/v1"}]}),
            json!({"boost": 5}),
            json!([1]),
        ] {
            assert!(Settings::default().merged(bad.clone()).is_err(), "{bad}");
        }
    }
}
