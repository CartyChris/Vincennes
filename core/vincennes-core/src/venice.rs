//! HTTP to Venice's official API.
//!
//! The key goes into one header, marked sensitive, on requests to one base address. Those requests
//! never follow redirects. What Venice says in an error body is not passed on, except for a short
//! cleaned sentence when a request was malformed.

use crate::error::{Code, CoreError, Result};
use crate::secrets::{ApiKey, SecretStore};
use crate::util::{clean, lock};
use reqwest::header::{HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{redirect, Client, Method, RequestBuilder, Response, Url};
use serde_json::Value;
use std::sync::Mutex;
use std::time::Duration;
use zeroize::Zeroizing;

pub const BASE_URL: &str = "https://api.venice.ai/api/v1";
const MAX_JSON: usize = 64 * 1024 * 1024;
const MAX_ERROR: usize = 64 * 1024;
const MAX_RETRIES: u32 = 2;
const MAX_RETRY_WAIT: u64 = 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Retry {
    /// Anything that costs money and may already have happened.
    Never,
    /// Lookups.
    Safe,
    /// Chat calls turned away before they began.
    TurnedAway,
}

pub enum Body {
    Empty,
    Json(Value),
    /// Field name, file name, MIME type and bytes, then plain fields.
    Form(&'static str, String, String, Vec<u8>, Vec<(&'static str, String)>),
}

pub struct Venice {
    http: Client,
    files: Client,
    base: String,
    loopback: bool,
    secrets: Box<dyn SecretStore>,
    /// Asking the Keychain every time could show a prompt every time.
    key: Mutex<Option<ApiKey>>,
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => name == "localhost",
        None => false,
    }
}

/// Where generated files may be fetched from.
fn may_download(url: &Url, loopback: bool) -> bool {
    let host = url.host_str().unwrap_or("");
    let venice = url.scheme() == "https" && (host == "venice.ai" || host.ends_with(".venice.ai")) && url.port().is_none();
    let clean = url.username().is_empty() && url.password().is_none();
    clean && (venice || loopback && is_loopback(url))
}

fn network_error(error: &reqwest::Error) -> CoreError {
    // The error's own text can name addresses, so it stays here.
    let message = if error.is_timeout() { "Venice took too long to answer." } else { "Venice can't be reached." };
    CoreError::new(Code::Network, message).hint("Check your internet connection, then try again.")
}

/// Hides every word that shares eight or more characters in a row with the key.
fn redact(text: &str, header: &HeaderValue) -> String {
    let key = header.as_bytes().strip_prefix(b"Bearer ").unwrap_or_default();
    let leaks = |word: &str| key.windows(8).any(|part| word.as_bytes().windows(8).any(|w| w == part));
    text.split_whitespace().map(|w| if leaks(w) { "[hidden]" } else { w }).collect::<Vec<_>>().join(" ")
}

fn upstream_sentence(body: &[u8], header: &HeaderValue) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let text = [&v["error"], &v["error"]["message"], &v["message"]].into_iter().find_map(Value::as_str)?;
    Some(clean(&redact(text, header), 200)).filter(|t| !t.is_empty())
}

fn status_error(status: u16, path: &str, retry_after: Option<u64>, sentence: Option<String>) -> CoreError {
    let model_call = !path.starts_with("/augment") && !path.starts_with("/characters") && !path.contains("/retrieve");
    match status {
        401 | 403 => CoreError::new(Code::Unauthorized, "Venice didn't accept your API key.")
            .hint("Check the key in Settings, or make a new one on Venice's site."),
        402 => CoreError::new(Code::InsufficientBalance, "Your Venice account doesn't have enough balance for this.")
            .hint("Add credit on Venice's site, then try again."),
        404 if model_call => CoreError::new(Code::ModelNotFound, "Venice doesn't offer this model any more.").hint("Pick another model."),
        404 => CoreError::new(Code::NotFound, "Venice couldn't find that."),
        422 => CoreError::new(Code::ContentRefused, "Venice refused this content.").hint("Change the wording or pick another model."),
        429 => CoreError {
            retry_after_s: retry_after,
            ..CoreError::new(Code::RateLimited, "Venice is limiting how fast you can send.").hint("Wait a moment, then try again.")
        },
        500.. => CoreError::new(Code::Upstream, "Venice had a problem of its own.").hint("Try again in a minute."),
        _ => {
            let message =
                sentence.map_or("Venice didn't accept this request.".to_owned(), |s| format!("Venice didn't accept this request: {s}"));
            CoreError::new(Code::BadRequest, message)
        }
    }
}

impl Venice {
    pub fn new(base: &str, secrets: Box<dyn SecretStore>) -> Result<Self> {
        let broken = |_| CoreError::internal("Secure connections aren't available.");
        let url = Url::parse(base).map_err(|_| CoreError::invalid("That address isn't valid."))?;
        let loopback = is_loopback(&url);
        let build = |policy| {
            let builder = Client::builder()
                .user_agent(concat!("Vincennes/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(300))
                .redirect(policy);
            if loopback { builder.no_proxy() } else { builder }.build().map_err(broken)
        };
        let follow = redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() < 4 && may_download(attempt.url(), loopback) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        Ok(Self {
            http: build(redirect::Policy::none())?,
            files: build(follow)?,
            base: base.trim_end_matches('/').to_owned(),
            loopback,
            secrets,
            key: Mutex::new(None),
        })
    }

    pub fn is_local(&self) -> bool {
        self.loopback
    }

    fn key(&self) -> Result<Option<ApiKey>> {
        let mut key = lock(&self.key);
        if key.is_none() {
            *key = self.secrets.load()?;
        }
        Ok(key.clone())
    }

    pub fn has_key(&self) -> Result<bool> {
        Ok(self.key()?.is_some())
    }

    pub fn set_key(&self, raw: &str) -> Result<()> {
        let new = ApiKey::parse(raw)?;
        self.secrets.save(&new)?;
        *lock(&self.key) = Some(new);
        Ok(())
    }

    pub fn clear_key(&self) -> Result<()> {
        self.secrets.clear()?;
        *lock(&self.key) = None;
        Ok(())
    }

    /// The one place where the key is read.
    fn authorization(&self) -> Result<HeaderValue> {
        let key = self.key()?.ok_or_else(|| {
            CoreError::new(Code::NoKey, "Add your Venice API key first.").hint("Create one under Settings, API on Venice's site.")
        })?;
        let text = Zeroizing::new(format!("Bearer {}", key.expose()));
        let mut header = HeaderValue::from_str(&text).map_err(|_| CoreError::invalid("That API key can't be sent."))?;
        header.set_sensitive(true);
        Ok(header)
    }

    fn request(&self, method: &Method, path: &str, body: &Body, header: &HeaderValue) -> Result<RequestBuilder> {
        let request = self.http.request(method.clone(), format!("{}{path}", self.base)).header(AUTHORIZATION, header.clone());
        Ok(match body {
            Body::Empty => request,
            Body::Json(value) => request.json(value),
            Body::Form(field, name, mime, data, fields) => {
                let part = reqwest::multipart::Part::bytes(data.clone()).file_name(name.clone());
                let part = part.mime_str(mime).map_err(|_| CoreError::invalid("That file has an unknown type."))?;
                let form = reqwest::multipart::Form::new().part(*field, part);
                request.multipart(fields.iter().fold(form, |form, (k, v)| form.text(*k, v.clone())))
            }
        })
    }

    async fn send(&self, method: Method, path: &str, body: Body, accept: &str, retry: Retry) -> Result<Response> {
        let header = self.authorization()?;
        let mut tries = 0;
        loop {
            let sent = self.request(&method, path, &body, &header)?.header(ACCEPT, accept).send().await;
            let (error, wait) = match sent {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) => {
                    let status = response.status().as_u16();
                    let after = response.headers().get(RETRY_AFTER).and_then(|v| v.to_str().ok()?.trim().parse().ok());
                    let text = read_capped(response, MAX_ERROR).await.ok();
                    let sentence = text.and_then(|t| upstream_sentence(&t, &header));
                    let again = match retry {
                        Retry::Never => false,
                        Retry::Safe => status == 429 || status >= 500,
                        Retry::TurnedAway => matches!(status, 429 | 503),
                    };
                    let wait = after.unwrap_or(1 << tries);
                    (status_error(status, path, after, sentence), (again && wait <= MAX_RETRY_WAIT).then_some(wait))
                }
                Err(e) => (network_error(&e), (retry == Retry::Safe).then_some(1)),
            };
            match wait {
                Some(wait) if tries < MAX_RETRIES => tokio::time::sleep(Duration::from_secs(wait)).await,
                _ => return Err(error),
            }
            tries += 1;
        }
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        let response = self.send(Method::GET, path, Body::Empty, "application/json", Retry::Safe).await?;
        json(&read_capped(response, MAX_JSON).await?)
    }

    pub async fn post(&self, path: &str, body: Body) -> Result<Value> {
        let response = self.send(Method::POST, path, body, "application/json", Retry::Never).await?;
        json(&read_capped(response, MAX_JSON).await?)
    }

    /// For answers that are a file, or JSON while the file is not ready. Gives the MIME type and bytes.
    pub async fn post_file(&self, path: &str, body: Body, max: usize) -> Result<(String, Vec<u8>)> {
        let response = self.send(Method::POST, path, body, "*/*", Retry::Never).await?;
        let mime = mime_of(&response);
        Ok((mime, read_capped(response, max).await?))
    }

    /// Starts a chat call. The caller reads the stream.
    pub async fn chat(&self, body: Value) -> Result<Response> {
        self.send(Method::POST, "/chat/completions", Body::Json(body), "text/event-stream", Retry::TurnedAway).await
    }

    /// Fetches a finished file from Venice's own hosts, without the key.
    pub async fn download(&self, raw: &str, max: usize) -> Result<(String, Vec<u8>)> {
        let url = Url::parse(raw).ok().filter(|u| may_download(u, self.loopback));
        let url = url.ok_or_else(|| CoreError::new(Code::Upstream, "Venice pointed to a file on another site, so it wasn't fetched."))?;
        let response = self.files.get(url).send().await.map_err(|e| network_error(&e))?;
        if !response.status().is_success() {
            return Err(CoreError::new(Code::Upstream, "Venice couldn't deliver the finished file."));
        }
        Ok((mime_of(&response), read_capped(response, max).await?))
    }
}

pub fn mime_of(response: &Response) -> String {
    let raw = response.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

fn json(body: &[u8]) -> Result<Value> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Object(Default::default()));
    }
    serde_json::from_slice(body).map_err(|_| CoreError::new(Code::Upstream, "Venice's answer couldn't be read."))
}

pub async fn read_capped(mut response: Response, max: usize) -> Result<Vec<u8>> {
    let too_large = || CoreError::new(Code::Upstream, "Venice sent a file that is too large.");
    if response.content_length().is_some_and(|n| n > max as u64) {
        return Err(too_large());
    }
    let mut out = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| CoreError::new(Code::Network, "The connection to Venice broke off."))? {
        if out.len() + chunk.len() > max {
            return Err(too_large());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// A local address given by the shell for debugging. Release builds ignore it.
pub fn debug_base(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw.filter(|_| cfg!(debug_assertions)) else { return Ok(None) };
    match Url::parse(raw) {
        Ok(url) if is_loopback(&url) => Ok(Some(raw.to_owned())),
        _ => Err(CoreError::invalid("base_url may only point at this Mac.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_come_from_venice_only() {
        let ok = |u: &str, local| may_download(&Url::parse(u).unwrap(), local);
        for good in ["https://venice.ai/f.mp4", "https://cdn.venice.ai/a?sig=1"] {
            assert!(ok(good, false), "{good}");
        }
        for bad in [
            "http://venice.ai/f",
            "https://venice.ai.evil.example/f",
            "https://evilvenice.ai/",
            "https://u:p@venice.ai/",
            "https://venice.ai:8443/",
            "http://127.0.0.1/x",
            "file:///etc/passwd",
        ] {
            assert!(!ok(bad, false), "{bad}");
        }
        assert!(ok("http://127.0.0.1:9/x", true) && !ok("http://10.0.0.1/x", true));
    }

    #[test]
    fn the_key_never_shows_in_a_sentence() {
        let header = HeaderValue::from_static("Bearer SENTINEL-abcdefghijklmnop");
        let body = br#"{"error":"Bad key SENTINEL-abcdefghijklmnop, or (abcdefgh...) for model x"}"#;
        assert_eq!(upstream_sentence(body, &header).unwrap(), "Bad key [hidden] or [hidden] for model x");
        assert_eq!(upstream_sentence(b"<html>", &header), None);
        assert!(
            upstream_sentence(format!("{{\"error\":{{\"message\":\"{}\"}}}}", "y ".repeat(900)).as_bytes(), &header)
                .unwrap()
                .chars()
                .count()
                <= 201
        );
    }

    #[test]
    fn debug_addresses_must_be_local() {
        assert!(debug_base(Some("https://example.com/")).is_err());
        assert!(debug_base(Some("http://localhost.evil.example/")).is_err());
        assert_eq!(debug_base(Some("http://127.0.0.1:1/x")).unwrap().as_deref(), Some("http://127.0.0.1:1/x"));
        assert_eq!(debug_base(None).unwrap(), None);
    }
}
