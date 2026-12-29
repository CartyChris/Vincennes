//! Images, video, music and speech.
//!
//! Nothing here is sent twice on its own: a call that failed may still have been charged.

use crate::chats::decode;
use crate::error::{Code, CoreError, Result};
use crate::llm::{limit, Budget};
use crate::util::{clean, lock, new_id, now};
use crate::venice::Body;
use crate::Inner;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const MAX_IMAGE: usize = 32 << 20;
const MAX_AUDIO: usize = 64 << 20;
const MAX_VIDEO: usize = 256 << 20;
const MAX_POLLS: u32 = 2000;
/// About an hour of trouble in a row.
const MAX_FAILURES: u32 = 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asset {
    pub id: String,
    pub kind: String,
    pub path: String,
    pub mime: String,
    pub prompt: String,
    pub model: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub model: String,
    pub prompt: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta_s: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    pub created_at: String,
}

/// A job with what only the core needs to know.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    #[serde(flatten)]
    pub job: Job,
    queue_id: String,
    download_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ImageArgs {
    prompt: String,
    model: String,
    negative_prompt: Option<String>,
    aspect_ratio: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    variants: Option<u32>,
    seed: Option<i64>,
    style: Option<String>,
    safe_mode: Option<bool>,
}

impl ImageArgs {
    pub fn simple(prompt: &str, model: &str) -> Self {
        Self { prompt: prompt.into(), model: model.into(), ..Self::default() }
    }
}

#[derive(Deserialize)]
pub struct Speech {
    text: String,
    model: String,
    voice: Option<String>,
    speed: Option<f64>,
}

/// The type a file really has, from its first bytes. Only types that are safe to store and show.
fn sniff(data: &[u8]) -> Option<(&'static str, &'static str, &'static str)> {
    let at = |from: usize, magic: &[u8]| data.get(from..from + magic.len()) == Some(magic);
    Some(match () {
        _ if at(0, b"\x89PNG\r\n\x1a\n") => ("image", "image/png", "png"),
        _ if at(0, b"\xff\xd8\xff") => ("image", "image/jpeg", "jpg"),
        _ if at(0, b"RIFF") && at(8, b"WEBP") => ("image", "image/webp", "webp"),
        _ if at(0, b"GIF8") => ("image", "image/gif", "gif"),
        _ if at(4, b"ftypavif") => ("image", "image/avif", "avif"),
        _ if at(4, b"ftypM4A") => ("audio", "audio/mp4", "m4a"),
        _ if at(4, b"ftypqt") => ("video", "video/quicktime", "mov"),
        _ if at(4, b"ftyp") => ("video", "video/mp4", "mp4"),
        _ if at(0, b"\x1a\x45\xdf\xa3") => ("video", "video/webm", "webm"),
        _ if at(0, b"RIFF") && at(8, b"WAVE") => ("audio", "audio/wav", "wav"),
        _ if at(0, b"fLaC") => ("audio", "audio/flac", "flac"),
        _ if at(0, b"OggS") => ("audio", "audio/ogg", "ogg"),
        _ if at(0, b"ID3") => ("audio", "audio/mpeg", "mp3"),
        _ if data.len() > 2 && data[0] == 0xff && data[1] & 0xf6 == 0xf0 => ("audio", "audio/aac", "aac"),
        _ if data.len() > 2 && data[0] == 0xff && data[1] & 0xe0 == 0xe0 => ("audio", "audio/mpeg", "mp3"),
        _ => return None,
    })
}

fn required(text: &str, what: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(CoreError::invalid(format!("Add {what} first.")));
    }
    Ok(())
}

/// Copies the listed fields that were given.
fn pick(from: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter().filter_map(|k| Some(((*k).to_owned(), from.get(*k).filter(|v| !v.is_null())?.clone()))).collect()
}

/// A price in dollars, wherever the answer keeps it.
fn quoted(v: &Value) -> Option<f64> {
    let number = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim_start_matches('$').parse().ok());
    let direct = ["quote", "usd", "price", "cost", "total", "amount", "data"].iter().find_map(|k| {
        let field = &v[*k];
        number(field).or_else(|| if field.is_object() { quoted(field) } else { None })
    });
    direct.filter(|n| n.is_finite() && *n >= 0.0)
}

fn kind_path(kind: &str) -> Result<&'static str> {
    match kind {
        "video" => Ok("/video"),
        "music" => Ok("/audio"),
        _ => Err(CoreError::invalid("Only video and music have a price to ask for.")),
    }
}

impl Inner {
    fn assets_dir(&self) -> PathBuf {
        self.data_dir.join("assets")
    }

    /// Writes a file under a random name and remembers it.
    async fn keep_asset(&self, kind: &str, data: Vec<u8>, prompt: &str, model: &str) -> Result<Asset> {
        let odd = || CoreError::new(Code::Upstream, "Venice sent a file of an unknown type, so it wasn't kept.");
        let (found, mime, ext) = sniff(&data).ok_or_else(odd)?;
        if found != kind {
            return Err(odd());
        }
        let id = new_id()?;
        let path = self.assets_dir().join(format!("{}.{ext}", new_id()?));
        let failed = |_| CoreError::internal("The file couldn't be saved. Is the disk full?");
        let target = path.clone();
        tokio::task::spawn_blocking(move || {
            // Written aside first, so that a half-written file never looks finished.
            let part = target.with_extension("part");
            std::fs::write(&part, &data).and_then(|()| std::fs::rename(&part, &target))
        })
        .await
        .map_err(|_| CoreError::internal("The file couldn't be saved."))?
        .map_err(failed)?;
        let asset = Asset {
            id,
            kind: kind.into(),
            path: path.to_string_lossy().into_owned(),
            mime: mime.into(),
            prompt: prompt.into(),
            model: model.into(),
            created_at: now(),
        };
        self.store.put_doc("asset", &clean(prompt, 200), &Value::Null, &asset)?;
        Ok(asset)
    }

    async fn asset_bytes(&self, id: &str, kind: &str) -> Result<(Asset, Vec<u8>)> {
        let asset: Asset = self.store.doc("asset", id)?;
        if asset.kind != kind {
            return Err(CoreError::invalid(format!("That needs {}.", if kind == "image" { "an image" } else { "another kind of file" })));
        }
        let data = tokio::fs::read(&asset.path).await.map_err(|_| CoreError::new(Code::NotFound, "That file is no longer on disk."))?;
        Ok((asset, data))
    }

    fn unit_price(&self, model: &str) -> Option<f64> {
        self.model(model)?.unit_usd
    }

    /// `budget` is that of the run that asks for it, if one does.
    pub async fn make_images(&self, args: ImageArgs, budget: Option<&Budget>) -> Result<Vec<Asset>> {
        required(&args.prompt, "a prompt")?;
        required(&args.model, "a model")?;
        let variants = args.variants.unwrap_or(1).clamp(1, 4);
        let cost = self.unit_price(&args.model).map(|c| c * f64::from(variants));
        let mut body =
            json!({"model": args.model, "prompt": args.prompt, "safe_mode": args.safe_mode.unwrap_or(true), "return_binary": false});
        let extras = [
            ("negative_prompt", json!(args.negative_prompt)),
            ("aspect_ratio", json!(args.aspect_ratio)),
            ("width", json!(args.width)),
            ("height", json!(args.height)),
            ("seed", json!(args.seed)),
            ("style_preset", json!(args.style)),
            ("variants", if variants > 1 { json!(variants) } else { Value::Null }),
        ];
        for (key, value) in extras.into_iter().filter(|(_, v)| !v.is_null()) {
            body[key] = value;
        }
        let v = self.paid(budget, cost.unwrap_or(0.0), cost.is_some(), self.venice.post("/image/generate", Body::Json(body))).await?;

        let mut out = Vec::new();
        let list = [&v["images"], &v["data"]].into_iter().find_map(Value::as_array);
        for item in list.into_iter().flatten().take(8) {
            let encoded = item.as_str().or(item["b64_json"].as_str());
            let data = match (encoded, item["url"].as_str()) {
                (Some(text), _) => {
                    let text = text.split_once(";base64,").map_or(text, |(_, b)| b);
                    decode(text).map_err(|_| CoreError::new(Code::Upstream, "Venice sent an image that can't be read."))?
                }
                (None, Some(url)) => self.venice.download(url, MAX_IMAGE).await?.1,
                _ => continue,
            };
            out.push(self.keep_asset("image", data, &args.prompt, &args.model).await?);
        }
        if out.is_empty() {
            return Err(CoreError::new(Code::Upstream, "Venice sent no image."));
        }
        Ok(out)
    }

    pub async fn image_edit(&self, id: &str, prompt: &str, model: Option<&str>) -> Result<Asset> {
        required(prompt, "what to change")?;
        let (asset, data) = self.asset_bytes(id, "image").await?;
        let mut body = json!({"image": STANDARD.encode(data), "prompt": prompt, "safe_mode": true});
        if let Some(model) = model {
            body["model"] = json!(model);
        }
        let cost = model.map_or_else(|| self.default_model("inpaint").and_then(|m| m.unit_usd), |m| self.unit_price(m));
        self.image_from("/image/edit", Body::Json(body), cost, prompt, model.unwrap_or(&asset.model)).await
    }

    pub async fn image_upscale(&self, id: &str, scale: Option<f64>) -> Result<Asset> {
        let scale = scale.unwrap_or(2.0);
        if !(1.0..=4.0).contains(&scale) {
            return Err(CoreError::invalid("An image can be made up to 4 times larger."));
        }
        let (asset, data) = self.asset_bytes(id, "image").await?;
        let cost = self.default_model("upscale").and_then(|m| m.unit_usd);
        let form = Body::Form("image", "image".into(), asset.mime.clone(), data, vec![("scale", scale.to_string())]);
        self.image_from("/image/upscale", form, cost, &asset.prompt, &asset.model).await
    }

    pub async fn image_cutout(&self, id: &str) -> Result<Asset> {
        let (asset, data) = self.asset_bytes(id, "image").await?;
        let form = Body::Form("image", "image".into(), asset.mime.clone(), data, Vec::new());
        self.image_from("/image/background-remove", form, None, &asset.prompt, &asset.model).await
    }

    async fn image_from(&self, path: &str, body: Body, cost: Option<f64>, prompt: &str, model: &str) -> Result<Asset> {
        let (_, data) = self.paid(None, cost.unwrap_or(0.0), cost.is_some(), self.venice.post_file(path, body, MAX_IMAGE)).await?;
        self.keep_asset("image", data, prompt, model).await
    }

    pub async fn speech(&self, args: Speech) -> Result<Asset> {
        required(&args.text, "some text")?;
        let length = args.text.chars().count();
        if length > 4096 {
            return Err(CoreError::invalid("Speech can be at most 4,096 characters at a time."));
        }
        let cost = self.model(&args.model).and_then(|m| m.input_usd_per_m).map(|p| p * length as f64 / 1e6);
        let mut body = json!({"input": args.text, "model": args.model});
        if let Some(voice) = &args.voice {
            body["voice"] = json!(voice);
        }
        if let Some(speed) = args.speed {
            body["speed"] = json!(speed);
        }
        let call = self.venice.post_file("/audio/speech", Body::Json(body), MAX_AUDIO);
        let (_, data) = self.paid(None, cost.unwrap_or(0.0), cost.is_some(), call).await?;
        self.keep_asset("audio", data, &args.text, &args.model).await
    }

    pub async fn transcribe(&self, name: &str, mime: &str, data_base64: &str, model: &str) -> Result<Value> {
        let data = decode(data_base64)?;
        if data.is_empty() || data.len() > MAX_AUDIO {
            return Err(CoreError::invalid("A recording can be at most 64 MB."));
        }
        let fields = vec![("model", model.to_owned()), ("response_format", "json".to_owned())];
        let form = Body::Form("file", clean(name, 200), mime.to_owned(), data, fields);
        let v = self.paid(None, 0.0, false, self.venice.post("/audio/transcriptions", form)).await?;
        Ok(json!({"text": v["text"].as_str().unwrap_or("")}))
    }

    pub async fn styles(&self) -> Result<Value> {
        let v = self.venice.get("/image/styles").await?;
        let list = v["data"].as_array().or(v["styles"].as_array()).cloned().unwrap_or_default();
        Ok(list.iter().filter_map(|s| s.as_str().or(s["name"].as_str()).map(|s| json!(s))).collect())
    }

    // Video and music -------------------------------------------------------------------------------

    /// What a video or music call sends, for its price as well as for the real thing.
    fn job_body(kind: &str, args: &Value) -> Result<Value> {
        let model = args["model"].as_str().unwrap_or("");
        required(model, "a model")?;
        let mut body = Map::from_iter([("model".to_owned(), json!(model))]);
        let digits = |v: &Value| match v {
            Value::Number(_) => v.as_f64().map(|n| n.round() as u64),
            Value::String(s) => s.trim().trim_end_matches('s').parse().ok(),
            _ => None,
        };
        if kind == "music" {
            if let Some(seconds) = digits(&args["duration"]).filter(|s| *s > 0) {
                body.insert("duration_seconds".into(), json!(seconds));
            }
        } else if let Some(text) = args["duration"].as_str().map(str::to_owned).or_else(|| Some(format!("{}s", digits(&args["duration"])?)))
        {
            body.insert("duration".into(), json!(text));
        }
        Ok(Value::Object(body))
    }

    pub async fn quote(&self, args: &Value) -> Result<Option<f64>> {
        let kind = args["kind"].as_str().unwrap_or("");
        let path = kind_path(kind)?;
        let mut body = Self::job_body(kind, args)?;
        let more = if kind == "video" { pick(args, &["resolution", "aspect_ratio", "audio"]) } else { pick(args, &["character_count"]) };
        body.as_object_mut().into_iter().for_each(|b| b.extend(more.clone()));
        Ok(quoted(&self.venice.post(&format!("{path}/quote"), Body::Json(body)).await?))
    }

    pub async fn queue_job(self: &Arc<Self>, kind: &str, mut args: Value) -> Result<Job> {
        let path = kind_path(kind)?;
        let prompt = args["prompt"].as_str().unwrap_or("").to_owned();
        required(&prompt, "a prompt")?;
        let mut body = Self::job_body(kind, &args)?;
        if let Some(id) = args["asset"].as_str().map(str::to_owned).filter(|_| kind == "video") {
            let (asset, data) = self.asset_bytes(&id, "image").await?;
            args["image_url"] = json!(format!("data:{};base64,{}", asset.mime, STANDARD.encode(data)));
        }
        args["kind"] = json!(kind);
        let price = self.quote(&args).await?;
        let confirmed = args["confirmed_usd"].as_f64();
        if price != Some(0.0) && confirmed.zip(price).is_none_or(|(c, p)| c + 1e-9 < p) {
            let text = price.map_or("Venice gave no price for this, so it wasn't started.".into(), |p| {
                format!("This costs ${p:.2}, which is more than was confirmed.")
            });
            return Err(limit(text));
        }
        let keys: &[&str] = if kind == "video" {
            &["prompt", "aspect_ratio", "resolution", "seed", "negative_prompt", "audio", "image_url", "end_image_url"]
        } else {
            &["prompt", "force_instrumental", "lyrics_prompt", "lyrics_optimizer", "loop", "voice", "language_code", "speed"]
        };
        body.as_object_mut().into_iter().for_each(|b| b.extend(pick(&args, keys)));
        let path = format!("{path}/queue");
        let v = self.paid(None, price.unwrap_or(0.0), price.is_some(), self.venice.post(&path, Body::Json(body))).await?;
        let queue_id = v["queue_id"]
            .as_str()
            .filter(|q| !q.is_empty())
            .ok_or_else(|| CoreError::new(Code::Upstream, "Venice accepted the request but gave no job number."))?;
        let record = JobRecord {
            job: Job {
                id: new_id()?,
                kind: kind.into(),
                model: v["model"].as_str().or(args["model"].as_str()).unwrap_or("").into(),
                prompt,
                status: "queued".into(),
                eta_s: None,
                error: None,
                asset: None,
                created_at: now(),
            },
            queue_id: queue_id.into(),
            download_url: v["download_url"].as_str().map(str::to_owned),
        };
        self.save_job(&record)?;
        let job = record.job.clone();
        self.follow_job(record);
        Ok(job)
    }

    fn save_job(&self, record: &JobRecord) -> Result<()> {
        self.store.put_doc("job", &clean(&record.job.prompt, 200), &record.job, record)
    }

    pub fn follow_job(self: &Arc<Self>, record: JobRecord) {
        let cancel = self.quit.child_token();
        lock(&self.jobs).insert(record.job.id.clone(), cancel.clone());
        let inner = self.clone();
        self.spawn(async move {
            let id = record.job.id.clone();
            inner.poll_job(record, &cancel).await;
            lock(&inner.jobs).remove(&id);
        });
    }

    async fn poll_job(&self, mut record: JobRecord, cancel: &CancellationToken) {
        let mut wait = self.poll_every;
        let mut failures = 0;
        for _ in 0..MAX_POLLS {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(wait) => {}
            }
            let before = (record.job.status.clone(), record.job.eta_s);
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                outcome = self.check_job(&mut record) => outcome,
            };
            match outcome {
                Ok(done) => {
                    (wait, failures) = (self.poll_every, 0);
                    record.job.error = None;
                    if done || before != (record.job.status.clone(), record.job.eta_s) {
                        self.tell_job(&record);
                    }
                    if done {
                        // Venice deletes its copy only after ours is safe.
                        let path = if record.job.kind == "video" { "/video/complete" } else { "/audio/complete" };
                        let body = json!({"queue_id": record.queue_id, "model": record.job.model});
                        let _ = self.venice.post(path, Body::Json(body)).await;
                        return;
                    }
                }
                // The work is paid for, so trouble on the way is waited out.
                Err(e)
                    if failures < MAX_FAILURES
                        && matches!(
                            e.code,
                            Code::Network | Code::Upstream | Code::RateLimited | Code::NoKey | Code::Unauthorized | Code::Internal
                        ) =>
                {
                    failures += 1;
                    wait = (wait * 2).min(Duration::from_secs(60));
                    if record.job.error.is_none() {
                        record.job.error = Some(json!(e));
                        self.tell_job(&record);
                    }
                }
                Err(e) => {
                    record.job.status = "failed".into();
                    record.job.error = Some(json!(e));
                    self.tell_job(&record);
                    return;
                }
            }
        }
        record.job.status = "failed".into();
        record.job.error = Some(json!(CoreError::new(Code::Upstream, "Venice never finished this job.")));
        self.tell_job(&record);
    }

    fn tell_job(&self, record: &JobRecord) {
        // Forgotten meanwhile: neither saved again nor announced.
        if lock(&self.jobs).contains_key(&record.job.id) && self.save_job(record).is_ok() {
            self.bus.emit(json!({"event": "job.updated", "job": record.job}));
        }
    }

    /// Asks once. True when the file is here.
    async fn check_job(&self, record: &mut JobRecord) -> Result<bool> {
        let video = record.job.kind == "video";
        let (path, kind, max) = if video { ("/video/retrieve", "video", MAX_VIDEO) } else { ("/audio/retrieve", "audio", MAX_AUDIO) };
        let body = json!({"queue_id": record.queue_id, "model": record.job.model, "delete_media_on_completion": false});
        let (mime, data) = self.venice.post_file(path, Body::Json(body), max).await?;
        let data = if mime == "application/json" {
            let v: Value = serde_json::from_slice(&data).unwrap_or(Value::Null);
            let status = v["status"].as_str().unwrap_or("").to_ascii_uppercase();
            if matches!(status.as_str(), "FAILED" | "ERROR" | "CANCELLED") {
                return Err(CoreError::new(Code::ContentRefused, "Venice couldn't make this. Try another prompt or model."));
            }
            if status != "COMPLETED" {
                record.job.status = "working".into();
                let left = v["average_execution_time"].as_f64().map(|avg| (avg - v["execution_duration"].as_f64().unwrap_or(0.0)).max(0.0));
                record.job.eta_s = left.map(|ms| (ms / 1000.0).ceil() as u64);
                return Ok(false);
            }
            let url = v["download_url"].as_str().or(v["url"].as_str()).or(record.download_url.as_deref());
            let url = url.ok_or_else(|| CoreError::new(Code::Upstream, "The file is ready, but Venice didn't say where."))?;
            self.venice.download(url, max).await?.1
        } else {
            data
        };
        let asset = self.keep_asset(kind, data, &record.job.prompt, &record.job.model).await?;
        record.job.asset = Some(asset.id);
        record.job.status = "done".into();
        record.job.eta_s = None;
        Ok(true)
    }

    pub fn job_forget(&self, id: &str) -> Result<()> {
        if let Some(cancel) = lock(&self.jobs).remove(id) {
            cancel.cancel();
        }
        self.store.delete_doc("job", id)
    }

    pub fn resume_jobs(self: &Arc<Self>) -> Result<()> {
        for record in self.store.docs::<JobRecord>("job")? {
            if matches!(record.job.status.as_str(), "queued" | "working") {
                self.follow_job(record);
            }
        }
        Ok(())
    }

    pub fn media_list(&self, kind: Option<&str>) -> Result<Vec<Asset>> {
        let mut all: Vec<Asset> = self.store.docs("asset")?;
        all.retain(|a| kind.is_none_or(|k| a.kind == k));
        Ok(all)
    }

    pub fn media_delete(&self, id: &str) -> Result<()> {
        let asset: Asset = self.store.doc("asset", id)?;
        self.store.delete_doc("asset", id)?;
        let path = PathBuf::from(asset.path);
        // Only ever a file that the core made itself.
        if path.parent() == Some(self.assets_dir().as_path()) {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_are_found_in_any_shape() {
        for (v, want) in [
            (json!({"quote": 0.4}), Some(0.4)),
            (json!({"data": {"usd": "1.5"}}), Some(1.5)),
            (json!({"price": {"usd": 2}}), Some(2.0)),
            (json!({"quote": -1}), None),
            (json!({"note": "?"}), None),
            (json!([]), None),
        ] {
            assert_eq!(quoted(&v), want, "{v}");
        }
    }

    #[test]
    fn durations_fit_each_endpoint() {
        let body = |kind, d| Inner::job_body(kind, &json!({"model": "m", "duration": d})).unwrap();
        assert_eq!(body("video", json!("8s"))["duration"], "8s");
        assert_eq!(body("video", json!(8))["duration"], "8s");
        assert_eq!(body("music", json!("30"))["duration_seconds"], 30);
        assert_eq!(body("music", json!("30s"))["duration_seconds"], 30);
        assert!(body("music", Value::Null)["duration_seconds"].is_null());
        assert!(Inner::job_body("video", &json!({})).is_err());
    }

    #[test]
    fn only_media_files_are_kept() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nxx").unwrap().1, "image/png");
        assert_eq!(sniff(b"RIFF\0\0\0\0WAVEfmt").unwrap().0, "audio");
        for bad in [&b"<html>"[..], b"", b"\x7fELF", b"RIFF", b"#!/bin/sh"] {
            assert!(sniff(bad).is_none());
        }
    }
}
