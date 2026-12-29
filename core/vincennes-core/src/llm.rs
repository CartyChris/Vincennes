//! One chat call: limits, streaming, usage and cost.

use crate::error::{Code, CoreError, Result};
use crate::models::Model;
use crate::settings::WebSearch;
use crate::sse::Sse;
use crate::util::{clean, lock, tokens};
use crate::venice::{mime_of, read_capped};
use crate::Inner;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Text reaches the screen at most 30 times a second.
const FLUSH: Duration = Duration::from_millis(34);
const MAX_ANSWER: usize = 8 * 1024 * 1024;
const MAX_TOOL_CALLS: usize = 64;
/// What an unknown model is assumed to be able to write.
const USUAL_OUTPUT: u64 = 16_384;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Citation {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, Default)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Default)]
pub struct Call {
    pub model: String,
    pub messages: Vec<Value>,
    pub tools: Vec<Value>,
    pub temperature: Option<f64>,
    pub max_output: Option<u64>,
    pub reasoning_effort: Option<String>,
    pub web_search: WebSearch,
    pub character: Option<String>,
}

#[derive(Debug, Default)]
pub struct Reply {
    pub text: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub citations: Vec<Citation>,
    pub usage: Usage,
    pub cost: Option<f64>,
    finish: Option<String>,
    done: bool,
    measured: bool,
}

pub fn cancelled() -> CoreError {
    CoreError::new(Code::Cancelled, "Stopped.")
}

pub fn limit(message: impl Into<String>) -> CoreError {
    CoreError::new(Code::Limit, message)
}

/// Runs a future until it ends or the person stops it.
pub async fn or_cancel<T>(cancel: &CancellationToken, work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(cancelled()),
        done = work => done,
    }
}

// Limits -------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_steps: u32,
    pub max_output_tokens: u64,
    pub max_usd: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_steps: 24, max_output_tokens: 60_000, max_usd: 1.0 }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RunUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub unpriced_calls: u32,
}

#[derive(Default)]
struct Used {
    steps: u32,
    total: RunUsage,
    /// Output tokens and dollars of calls still streaming.
    live: HashMap<u64, (u64, f64)>,
}

/// What one run may use, shared by all its lanes.
pub struct Budget {
    pub limits: Limits,
    used: Mutex<Used>,
}

impl Budget {
    pub fn new(limits: Limits) -> Self {
        Self { limits, used: Mutex::default() }
    }

    pub fn usage(&self) -> RunUsage {
        lock(&self.used).total
    }

    /// Counts a step, or says which limit is in the way.
    pub fn step(&self) -> Result<()> {
        self.check(0.0)?;
        let mut used = lock(&self.used);
        if used.steps >= self.limits.max_steps {
            return Err(limit(format!("The run reached its limit of {} steps.", self.limits.max_steps)));
        }
        used.steps += 1;
        Ok(())
    }

    /// Would `extra` more dollars still be allowed?
    pub fn check(&self, extra: f64) -> Result<()> {
        let (output, usd) = self.left();
        if output == 0 {
            return Err(limit(format!("The run reached its limit of {} output tokens.", self.limits.max_output_tokens)));
        }
        if usd <= 0.0 || extra > usd {
            return Err(limit(format!("The run reached its spending limit of ${:.2}.", self.limits.max_usd)));
        }
        Ok(())
    }

    fn left(&self) -> (u64, f64) {
        let used = lock(&self.used);
        let output: u64 = used.total.output_tokens + used.live.values().map(|l| l.0).sum::<u64>();
        let usd: f64 = used.total.cost_usd + used.live.values().map(|l| l.1).sum::<f64>();
        (self.limits.max_output_tokens.saturating_sub(output), self.limits.max_usd - usd)
    }

    pub fn add(&self, usage: Usage, cost: Option<f64>) {
        let mut used = lock(&self.used);
        used.total.input_tokens += usage.input_tokens;
        used.total.output_tokens += usage.output_tokens;
        used.total.cost_usd += cost.unwrap_or(0.0);
        used.total.unpriced_calls += u32::from(cost.is_none());
    }
}

/// Counts a call while it streams, for its run and for the day, and stops counting when dropped.
struct Meter<'a> {
    id: u64,
    inner: &'a Inner,
    budget: Option<&'a Budget>,
}

impl Meter<'_> {
    fn set(&self, output: u64, usd: f64) {
        lock(&self.inner.day_live).insert(self.id, usd);
        if let Some(budget) = self.budget {
            lock(&budget.used).live.insert(self.id, (output, usd));
        }
    }
}

impl Drop for Meter<'_> {
    fn drop(&mut self) {
        lock(&self.inner.day_live).remove(&self.id);
        if let Some(budget) = self.budget {
            lock(&budget.used).live.remove(&self.id);
        }
    }
}

impl Inner {
    /// Dollars left today, counting calls still running.
    pub fn day_left(&self) -> Result<f64> {
        let live: f64 = lock(&self.day_live).values().sum();
        Ok(lock(&self.settings).daily_limit_usd - self.store.spent_today()?.usd - live)
    }

    pub fn check_day(&self, extra: f64) -> Result<()> {
        let left = self.day_left()?;
        if left <= 0.0 || extra > left {
            let most = lock(&self.settings).daily_limit_usd;
            return Err(limit(format!("This would go past your daily limit of ${most:.2}.")).hint("You can change the limit in Settings."));
        }
        Ok(())
    }
}

// The call --------------------------------------------------------------------------------------------

/// Characters that count as input. A picture is counted as a flat amount, not by its bytes.
fn chars(v: &Value) -> usize {
    match v {
        Value::String(s) if s.starts_with("data:") => 4000,
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(chars).sum(),
        Value::Object(o) => o.values().map(chars).sum(),
        _ => 1,
    }
}

fn request(call: &Call, max_output: Option<u64>, venice_prompt: bool) -> Value {
    let mut body = json!({
        "model": call.model,
        "messages": call.messages,
        "stream": true,
        "stream_options": {"include_usage": true},
        "venice_parameters": {"include_venice_system_prompt": venice_prompt, "enable_web_search": call.web_search},
    });
    if call.web_search != WebSearch::Off {
        body["venice_parameters"]["enable_web_citations"] = json!(true);
    }
    if let Some(slug) = &call.character {
        body["venice_parameters"]["character_slug"] = json!(slug);
    }
    if let Some(t) = call.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(n) = max_output {
        body["max_completion_tokens"] = json!(n);
    }
    if let Some(e) = &call.reasoning_effort {
        body["reasoning_effort"] = json!(e);
    }
    if !call.tools.is_empty() {
        body["tools"] = json!(call.tools);
    }
    body
}

impl Reply {
    /// Takes one streamed piece, or a whole answer in the same shape. Returns the new text and reasoning.
    fn take(&mut self, v: &Value) -> (String, String) {
        let choice = &v["choices"][0];
        let delta = if choice["delta"].is_object() { &choice["delta"] } else { &choice["message"] };
        let text = match &delta["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
            _ => String::new(),
        };
        let reasoning = delta["reasoning_content"].as_str().or(delta["reasoning"].as_str()).unwrap_or("").to_owned();
        self.text.push_str(&text);
        self.reasoning.push_str(&reasoning);
        for (position, part) in delta["tool_calls"].as_array().into_iter().flatten().enumerate() {
            let index = part["index"].as_u64().map_or(position, |i| i as usize);
            if index >= MAX_TOOL_CALLS {
                continue;
            }
            while self.tool_calls.len() <= index {
                let id = format!("call_{}", self.tool_calls.len());
                self.tool_calls.push(ToolCall { id, ..ToolCall::default() });
            }
            let call = &mut self.tool_calls[index];
            if let Some(id) = part["id"].as_str().filter(|s| !s.is_empty()) {
                call.id = id.to_owned();
            }
            call.name.push_str(part["function"]["name"].as_str().unwrap_or(""));
            match &part["function"]["arguments"] {
                Value::String(s) => call.arguments.push_str(s),
                Value::Object(o) => call.arguments = Value::Object(o.clone()).to_string(),
                _ => {}
            }
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish = Some(reason.to_owned());
        }
        if let (Some(input), Some(output)) = (v["usage"]["prompt_tokens"].as_u64(), v["usage"]["completion_tokens"].as_u64()) {
            let cached = v["usage"]["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0);
            self.usage = Usage { input_tokens: input, output_tokens: output, cached_tokens: cached };
            self.measured = true;
        }
        let cited = [&v["venice_parameters"]["web_search_citations"], &delta["venice_parameters"]["web_search_citations"]];
        for source in cited.into_iter().filter_map(Value::as_array).flatten() {
            let url = source["url"].as_str().unwrap_or("");
            let web = url.starts_with("https://") || url.starts_with("http://");
            if web && self.citations.len() < 50 && !self.citations.iter().any(|c| c.url == url) {
                let title = clean(source["title"].as_str().unwrap_or(url), 200);
                self.citations.push(Citation { title, url: clean(url, 2000) });
            }
        }
        (text, reasoning)
    }

    fn written(&self) -> usize {
        self.text.len() + self.reasoning.len() + self.tool_calls.iter().map(|c| c.name.len() + c.arguments.len()).sum::<usize>()
    }

    fn event(&mut self, data: &str) -> Result<(String, String)> {
        if data.trim() == "[DONE]" {
            self.done = true;
            return Ok(Default::default());
        }
        let bad = || CoreError::new(Code::Upstream, "Part of Venice's answer couldn't be read.").hint("Try again.");
        let v: Value = serde_json::from_str(data).map_err(|_| bad())?;
        if !v["error"].is_null() || v["type"].as_str().is_some_and(|t| t.ends_with("_error")) {
            return Err(CoreError::new(Code::Upstream, "Venice stopped with an error while answering.").hint("Try again."));
        }
        Ok(self.take(&v))
    }
}

/// Asks a model. Whatever arrived before an error is kept in the reply.
pub async fn ask(
    inner: &Inner,
    call: &Call,
    budget: Option<&Budget>,
    cancel: &CancellationToken,
    on_delta: &mut (dyn FnMut(&str, &str) + Send),
) -> (Reply, Result<()>) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut reply = Reply::default();
    let model = inner.model(&call.model);
    let input = tokens(call.messages.iter().chain(&call.tools).map(chars).sum());
    let price = |output: u64| model.as_ref().and_then(|m| m.cost(input, output)).unwrap_or(0.0);

    let start = async {
        inner.check_day(price(0))?;
        budget.map_or(Ok(()), |b| b.check(price(0)))?;
        let (cap, ours) = output_cap(call, model.as_ref(), budget, inner.day_left()?, price(0))?;
        let meter = Meter { id: NEXT.fetch_add(1, Ordering::Relaxed), inner, budget };
        meter.set(0, price(0));
        let venice_prompt = lock(&inner.settings).include_venice_system_prompt;
        let response = or_cancel(cancel, inner.venice.chat(request(call, cap, venice_prompt))).await?;
        Ok((meter, response, ours))
    };
    let (meter, response, ours) = match start.await {
        Ok(started) => started,
        Err(error) => return (reply, Err(error)),
    };
    let mut result = stream(inner, &mut reply, response, &meter, &price, cancel, on_delta).await;
    if result.is_ok() && ours && reply.finish.as_deref() == Some("length") {
        result = Err(budget.map_or(Ok(()), |b| b.check(0.0)).err().unwrap_or_else(|| limit("The answer reached the limit that was left.")));
    }

    if !reply.measured {
        reply.usage = Usage { input_tokens: input, output_tokens: tokens(reply.written()), cached_tokens: 0 };
    }
    reply.cost = model.and_then(|m| m.cost(reply.usage.input_tokens, reply.usage.output_tokens));
    drop(meter);
    if let Some(budget) = budget {
        budget.add(reply.usage, reply.cost);
    }
    let saved = inner.store.add_spend(reply.cost);
    (reply, result.and(saved))
}

/// The most the model may write, and whether that is less than it would otherwise have had.
fn output_cap(call: &Call, model: Option<&Model>, budget: Option<&Budget>, day_left: f64, input_cost: f64) -> Result<(Option<u64>, bool)> {
    let (mut left, mut usd) = (u64::MAX, day_left);
    if let Some(budget) = budget {
        let (output, run_usd) = budget.left();
        left = output;
        usd = usd.min(run_usd);
    }
    if let Some(price) = model.and_then(|m| m.output_usd_per_m).filter(|p| *p > 0.0) {
        left = left.min(((usd - input_cost).max(0.0) / price * 1e6) as u64);
    }
    if left == 0 {
        return Err(limit("There isn't enough left in your spending limit for an answer."));
    }
    let usual = call.max_output.or(model.and_then(|m| m.max_output_tokens)).unwrap_or(USUAL_OUTPUT);
    Ok(if left < usual { (Some(left), true) } else { (call.max_output, false) })
}

async fn stream(
    inner: &Inner,
    reply: &mut Reply,
    mut response: reqwest::Response,
    meter: &Meter<'_>,
    price: &(dyn Fn(u64) -> f64 + Sync),
    cancel: &CancellationToken,
    on_delta: &mut (dyn FnMut(&str, &str) + Send),
) -> Result<()> {
    if mime_of(&response) == "application/json" {
        let body = or_cancel(cancel, read_capped(response, MAX_ANSWER)).await?;
        let (text, reasoning) = reply.event(&String::from_utf8_lossy(&body))?;
        on_delta(&text, &reasoning);
        return Ok(());
    }
    let mut sse = Sse::default();
    let mut waiting = (String::new(), String::new());
    let mut flush_at: Option<Instant> = None;
    let mut flushed = Instant::now() - FLUSH;
    let day_left = inner.day_left()?;
    let result = loop {
        let data = tokio::select! {
            biased;
            _ = cancel.cancelled() => break Err(cancelled()),
            _ = tokio::time::sleep_until(flush_at.unwrap_or(flushed)), if flush_at.is_some() => {
                on_delta(&std::mem::take(&mut waiting.0), &std::mem::take(&mut waiting.1));
                (flush_at, flushed) = (None, Instant::now());
                continue;
            }
            data = response.chunk() => data,
        };
        let cut = || CoreError::new(Code::Network, "The connection broke off before the answer was complete.").hint("Try again.");
        let events = match data {
            Ok(Some(bytes)) => match sse.push(&bytes) {
                Ok(events) => events,
                Err(_) => break Err(CoreError::new(Code::Upstream, "Venice's answer couldn't be read.")),
            },
            Ok(None) | Err(_) => {
                // Some servers close without the last blank line.
                if let Some((text, reasoning)) = sse.finish().and_then(|e| reply.event(&e).ok()) {
                    waiting.0.push_str(&text);
                    waiting.1.push_str(&reasoning);
                }
                break if reply.done || reply.finish.is_some() { Ok(()) } else { Err(cut()) };
            }
        };
        let mut failed = None;
        for event in events {
            match reply.event(&event) {
                Ok((text, reasoning)) => {
                    waiting.0.push_str(&text);
                    waiting.1.push_str(&reasoning);
                }
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = failed {
            break Err(error);
        }
        if flush_at.is_none() && !(waiting.0.is_empty() && waiting.1.is_empty()) {
            flush_at = Some(flushed + FLUSH);
        }
        if reply.done {
            break Ok(());
        }
        let output = tokens(reply.written());
        meter.set(output, price(output));
        if reply.written() > MAX_ANSWER {
            break Err(limit("The answer grew too long."));
        }
        if let Some(Err(error)) = meter.budget.map(|b| b.check(0.0)) {
            break Err(error);
        }
        if price(output) >= day_left + price(0) {
            break Err(inner.check_day(0.0).err().unwrap_or_else(|| limit("You reached your daily limit.")));
        }
    };
    if !(waiting.0.is_empty() && waiting.1.is_empty()) {
        on_delta(&waiting.0, &waiting.1);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_calls_come_together_from_pieces() {
        let mut r = Reply::default();
        for piece in [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"two","arguments":""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"one","arguments":"{\"x\""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":":1}"}}]},"finish_reason":"tool_calls"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":2}}}"#,
            "[DONE]",
        ] {
            r.event(piece).unwrap();
        }
        assert_eq!(
            (r.tool_calls[0].name.as_str(), r.tool_calls[0].arguments.as_str(), r.tool_calls[1].id.as_str()),
            ("one", "{\"x\":1}", "b")
        );
        assert_eq!(r.usage, Usage { input_tokens: 5, output_tokens: 7, cached_tokens: 2 });
        assert!(r.done);
    }

    #[test]
    fn odd_events_do_not_panic() {
        let mut r = Reply::default();
        for v in
            ["null", "5", "[]", "{}", r#"{"choices":{}}"#, r#"{"choices":[{"delta":{"content":5,"tool_calls":[{"index":99999999}]}}]}"#]
        {
            r.event(v).unwrap();
        }
        assert!(r.tool_calls.is_empty());
        assert_eq!(r.event("{oops").unwrap_err().code, Code::Upstream);
        assert_eq!(r.event(r#"{"error":{"message":"secret body"}}"#).unwrap_err().code, Code::Upstream);
    }

    #[test]
    fn a_budget_says_which_limit_was_hit() {
        let b = Budget::new(Limits { max_steps: 1, max_output_tokens: 10, max_usd: 0.5 });
        b.step().unwrap();
        assert!(b.step().unwrap_err().message.contains("1 steps"));
        assert!(b.check(0.6).unwrap_err().message.contains("$0.50"));
        b.add(Usage { output_tokens: 10, ..Usage::default() }, None);
        assert!(b.check(0.0).unwrap_err().message.contains("10 output tokens"));
        assert_eq!(b.usage().unpriced_calls, 1);
    }

    #[test]
    fn pictures_are_not_counted_by_their_bytes() {
        assert_eq!(chars(&json!({"url": format!("data:image/png;base64,{}", "A".repeat(100_000))})), 4000);
    }
}
