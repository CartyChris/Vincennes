//! The core's side of the helper.
//!
//! The Mac app runs in Apple's sandbox, so it can't start programs or open the person's folders. A
//! separate program that the person starts in Terminal can: `vincennes helper`. The two talk over
//! 127.0.0.1 with a secret that the helper prints and the person pastes into the app once.

use crate::error::{Code, CoreError, Result};
use crate::util::{clean, lock};
use crate::Inner;
use reqwest::{RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

const KEY: &str = "helper";
const PREFIX: &str = "VCN1-";
const MAX_ANSWER: usize = 32 * 1024 * 1024;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    port: u16,
    token: String,
}

impl Link {
    /// For Practice mode, whose stand-in helper asks for no secret.
    pub fn practice() -> Self {
        Self { port: 0, token: "practice".into() }
    }
}

/// The code that the helper prints, `VCN1-<port>-<secret>`.
pub fn pairing_code(port: u16, token: &str) -> String {
    format!("{PREFIX}{port}-{token}")
}

fn parse_code(raw: &str) -> Result<Link> {
    let bad =
        || CoreError::invalid("That isn't a pairing code.").hint("Run the helper in Terminal and copy the line that starts with VCN1.");
    let found = raw.split_whitespace().find_map(|w| w.strip_prefix(PREFIX)).ok_or_else(bad)?;
    let (port, token) = found.split_once('-').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    if port == 0 || !(32..=128).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    Ok(Link { port, token: token.to_owned() })
}

fn off() -> CoreError {
    CoreError::new(Code::Network, "The Vincennes helper isn't running.")
        .hint("Start it from the Engines page. Your command-line tools need it.")
}

impl Inner {
    fn link(&self) -> Result<Link> {
        lock(&self.link).clone().ok_or_else(|| {
            CoreError::invalid("The Vincennes helper isn't connected yet.").hint("Connect it from the Engines page. It takes two pastes.")
        })
    }

    pub fn load_link(&self) -> Result<()> {
        if self.helper_root.is_none() {
            *lock(&self.link) = self.store.get(KEY)?;
        }
        Ok(())
    }

    fn helper_request(&self, link: &Link, path: &str, body: &Value) -> RequestBuilder {
        let root = self.helper_root.clone().unwrap_or_else(|| format!("http://127.0.0.1:{}", link.port));
        self.local.post(format!("{root}{path}")).bearer_auth(&link.token).json(body)
    }

    async fn helper_send(&self, link: &Link, path: &str, body: &Value, patience: Option<Duration>) -> Result<Response> {
        let request = self.helper_request(link, path, body);
        let request = patience.map_or(request.try_clone(), |t| request.try_clone().map(|r| r.timeout(t))).unwrap_or(request);
        let response = request.send().await.map_err(|_| off())?;
        let status = response.status().as_u16();
        if status < 300 {
            return Ok(response);
        }
        if status == 401 {
            return Err(
                CoreError::new(Code::Unauthorized, "The helper didn't accept this app.").hint("Connect it again from the Engines page.")
            );
        }
        let said = crate::venice::read_capped(response, 64 * 1024).await.ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let said = said.and_then(|v| v["error"]["message"].as_str().map(|s| clean(s, 400)));
        Err(CoreError::invalid(said.unwrap_or_else(|| "The helper couldn't do that.".into())))
    }

    pub async fn helper(&self, path: &str, body: &Value, patience: Option<Duration>) -> Result<Value> {
        let response = self.helper_send(&self.link()?, path, body, patience).await?;
        let bytes = crate::venice::read_capped(response, MAX_ANSWER).await?;
        serde_json::from_slice(&bytes).map_err(|_| CoreError::new(Code::Upstream, "The helper's answer couldn't be read."))
    }

    /// For answers that arrive bit by bit.
    pub async fn helper_stream(&self, path: &str, body: &Value) -> Result<Response> {
        self.helper_send(&self.link()?, path, body, None).await
    }

    /// Never fails: a helper that is off is a normal state.
    pub async fn helper_status(&self) -> Value {
        let Ok(link) = self.link() else { return json!({"linked": false, "running": false, "clis": [], "servers": []}) };
        let answer = self.helper_send(&link, "/status", &json!({}), Some(Duration::from_secs(12))).await;
        let answer = match answer {
            Ok(r) => crate::venice::read_capped(r, MAX_ANSWER).await.ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()),
            Err(e) if e.code == Code::Unauthorized => return json!({"linked": false, "running": true, "clis": [], "servers": []}),
            Err(_) => None,
        };
        let Some(v) = answer else { return json!({"linked": true, "running": false, "clis": [], "servers": []}) };
        self.tell_helper_about_gateway(&link).await;
        json!({"linked": true, "running": true, "version": v["version"], "contained": v["contained"], "clis": v["clis"], "servers": v["servers"]})
    }

    pub async fn helper_link(&self, code: &str) -> Result<Value> {
        let link = parse_code(code)?;
        self.helper_send(&link, "/status", &json!({}), Some(Duration::from_secs(12))).await?;
        self.store.set(KEY, &link)?;
        *lock(&self.link) = Some(link);
        self.refresh_engines().await
    }

    pub fn helper_unlink(&self) -> Result<()> {
        self.store.remove(KEY)?;
        *lock(&self.link) = None;
        lock(&self.engine_models).retain(|m| m.engine != "cli");
        Ok(())
    }

    /// So that `vincennes ask` and the MCP server in Terminal find this app without another code.
    async fn tell_helper_about_gateway(&self, link: &Link) {
        let app = lock(&self.gateway).as_ref().map(|g| json!({"url": g.url, "token": g.token}));
        let _ = self.helper_send(link, "/app", &json!({"app": app}), Some(Duration::from_secs(3))).await;
    }

    pub async fn share_gateway(&self) {
        if let Ok(link) = self.link() {
            self.tell_helper_about_gateway(&link).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_code_survives_a_messy_paste() {
        let token = "ab12".repeat(12);
        let code = pairing_code(47611, &token);
        let link = parse_code(&format!("  Paste this into Vincennes:\n{code}\n")).unwrap();
        assert_eq!((link.port, link.token.as_str()), (47611, token.as_str()));
        for bad in ["", "VCN1-", "VCN1-0-abcdefabcdefabcdefabcdefabcdefabcdef", "VCN1-99999-aa", "VCN1-1-zz", "hello"] {
            assert!(parse_code(bad).is_err(), "{bad}");
        }
    }
}
