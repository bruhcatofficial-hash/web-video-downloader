use crate::util::{backoff_ms, parse_resolution, preview, short_url};
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use bytes::Bytes;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, COOKIE, REFERER, USER_AGENT,
};
use reqwest::Url;
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;
use tokio::time::sleep;

/// Fixed obfuscation token of the legacy web get_lookback_list API (not a user login token).
pub const CONFUSION_KO_TOKEN: &str = "8504d7b49787dbeec2cab302718b26da";

#[derive(Clone)]
pub struct Ctx {
    pub client: reqwest::Client,
    pub origin: String,
    pub host: String,
    pub app_id: String,
    pub alive_id: String,
    pub cookie: Option<String>,
    pub user_agent: String,
    pub debug_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub url: String,
    pub raw_url: String,
    pub source: String,
    pub line: usize,
    pub sharp: usize,
    pub kind: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub bandwidth: Option<u64>,
    pub default: bool,
}

impl Candidate {
    pub fn quality_label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.name.is_empty() {
            parts.push(self.name.clone());
        } else if self.height > 0 {
            parts.push(format!("{}p", self.height));
        }
        if self.width > 0 && self.height > 0 {
            parts.push(format!("{}x{}", self.width, self.height));
        }
        if let Some(bw) = self.bandwidth {
            parts.push(format!("~{:.2} Mbps", bw as f64 / 1_000_000.0));
        }
        if self.default {
            parts.push("default".to_string());
        }
        if !self.kind.is_empty() && !self.kind.eq_ignore_ascii_case("lookBack") {
            parts.push(self.kind.clone());
        }
        if parts.is_empty() {
            "Unspecified quality".to_string()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Debug, Clone)]
pub struct AttemptLog {
    pub source: String,
    pub result: String,
}

#[derive(Debug, Clone, Default)]
pub struct PageInfo {
    pub title: Option<String>,
    pub candidates: Vec<Candidate>,
}

impl Ctx {
    pub fn new_client(user_agent: &str) -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .user_agent(user_agent)
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(90))
            .redirect(reqwest::redirect::Policy::limited(12))
            .build()
            .context("Failed to build HTTP client")
    }

    fn base_headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(&self.user_agent) {
            h.insert(USER_AGENT, v);
        }
        h.insert(ACCEPT, HeaderValue::from_static("*/*"));
        if let Some(cookie) = &self.cookie {
            if let Ok(v) = HeaderValue::from_str(cookie) {
                h.insert(COOKIE, v);
            }
        }
        h
    }

    pub fn api_headers(&self) -> HeaderMap {
        let mut h = self.base_headers();
        h.insert(ACCEPT, HeaderValue::from_static("application/json, text/plain, */*"));
        if let Ok(v) = HeaderValue::from_str(&format!("{}/", self.origin)) {
            h.insert(REFERER, v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.app_id) {
            h.insert(HeaderName::from_static("app-id"), v);
        }
        h
    }

    pub fn api_headers_extra(&self, extra: &[(&str, &str)]) -> HeaderMap {
        let mut h = self.api_headers();
        for (k, v) in extra {
            if let (Ok(name), Ok(val)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
                h.insert(name, val);
            }
        }
        h
    }

    pub fn media_headers(&self, range: Option<(u64, u64)>) -> HeaderMap {
        let mut h = self.base_headers();
        if let Ok(v) = HeaderValue::from_str(&format!("{}/", self.origin)) {
            h.insert(REFERER, v);
        }
        h.insert(HeaderName::from_static("accept-encoding"), HeaderValue::from_static("identity"));
        if let Some((start, end)) = range {
            if let Ok(v) = HeaderValue::from_str(&format!("bytes={start}-{end}")) {
                h.insert(reqwest::header::RANGE, v);
            }
        }
        h
    }

    pub async fn save_debug(&self, name: &str, data: &[u8]) {
        let Some(dir) = &self.debug_dir else { return };
        if let Err(e) = tokio::fs::create_dir_all(dir).await {
            eprintln!("[!] Failed to create debug directory {}: {e}", dir.display());
            return;
        }
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let path = dir.join(safe);
        if let Err(e) = tokio::fs::write(&path, data).await {
            eprintln!("[!] Failed to write debug file {}: {e}", path.display());
        }
    }

    pub async fn get_text(&self, url: &str, headers: HeaderMap, retries: usize) -> Result<(String, Url)> {
        let mut last_err = String::new();
        for attempt in 0..=retries {
            match self.client.get(url).headers(headers.clone()).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    let final_url = resp.url().clone();
                    if status.is_success() {
                        let bytes = resp
                            .bytes()
                            .await
                            .with_context(|| format!("Failed to read the response from {}", short_url(url)))?;
                        return Ok((String::from_utf8_lossy(&bytes).to_string(), final_url));
                    }
                    let code = status.as_u16();
                    let body = resp.text().await.unwrap_or_default();
                    if code == 401 || code == 403 {
                        bail!(
                            "HTTP {code}: {} refused access; login required or signature expired{}",
                            short_url(url),
                            auth_hint(&body)
                        );
                    }
                    last_err = format!("HTTP {code} {}", preview(&body, 200));
                    if !(status.is_server_error() || code == 429 || code == 408) {
                        bail!("Request failed: {last_err} ({})", short_url(url));
                    }
                }
                Err(e) => last_err = format!("{e:#}"),
            }
            if attempt < retries {
                sleep(Duration::from_millis(backoff_ms(attempt))).await;
            }
        }
        bail!("Request to {} failed after {} retries: {}", short_url(url), retries, last_err)
    }

    pub async fn get_bytes(&self, url: &str, headers: HeaderMap, retries: usize) -> Result<Bytes> {
        let mut last_err = String::new();
        for attempt in 0..=retries {
            match self.client.get(url).headers(headers.clone()).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        let bytes = resp
                            .bytes()
                            .await
                            .with_context(|| format!("Failed to read {}", short_url(url)))?;
                        if looks_like_html(&bytes) {
                            let head = String::from_utf8_lossy(&bytes[..bytes.len().min(500)]).to_string();
                            bail!(
                                "{} returned HTML instead of media; the login may have expired or the signature may be stale{}",
                                short_url(url),
                                auth_hint(&head)
                            );
                        }
                        return Ok(bytes);
                    }
                    let code = status.as_u16();
                    let body = resp.text().await.unwrap_or_default();
                    if code == 401 || code == 403 {
                        bail!(
                            "HTTP {code}: {} refused access (signature may be stale, or a login cookie is required){}",
                            short_url(url),
                            auth_hint(&body)
                        );
                    }
                    last_err = format!("HTTP {code} {}", preview(&body, 200));
                    if !(status.is_server_error() || code == 429 || code == 408) {
                        bail!("Download failed: {last_err} ({})", short_url(url));
                    }
                }
                Err(e) => last_err = format!("{e:#}"),
            }
            if attempt < retries {
                sleep(Duration::from_millis(backoff_ms(attempt))).await;
            }
        }
        bail!("Download of {} failed after {} retries: {}", short_url(url), retries, last_err)
    }

    pub async fn get_json(&self, url: &str, headers: HeaderMap, debug_name: Option<&str>) -> Result<Value> {
        let (text, _) = self.get_text(url, headers, 2).await?;
        if let Some(name) = debug_name {
            self.save_debug(name, text.as_bytes()).await;
        }
        parse_json_text(&text).with_context(|| format!("Failed to parse JSON from {}", short_url(url)))
    }

    pub async fn post_json(
        &self,
        url: &str,
        headers: HeaderMap,
        body: &Value,
        debug_name: Option<&str>,
    ) -> Result<Value> {
        let mut last_err = String::new();
        for attempt in 0..=2 {
            match self.client.post(url).headers(headers.clone()).json(body).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        let text = resp.text().await.unwrap_or_default();
                        if let Some(name) = debug_name {
                            self.save_debug(name, text.as_bytes()).await;
                        }
                        return parse_json_text(&text);
                    }
                    let code = status.as_u16();
                    let text = resp.text().await.unwrap_or_default();
                    if code == 401 || code == 403 {
                        bail!(
                            "HTTP {code}: {} refused access{}",
                            short_url(url),
                            auth_hint(&text)
                        );
                    }
                    last_err = format!("HTTP {code} {}", preview(&text, 200));
                    if !(status.is_server_error() || code == 429 || code == 408) {
                        bail!("Request failed: {last_err} ({})", short_url(url));
                    }
                }
                Err(e) => last_err = format!("{e}"),
            }
            if attempt < 2 {
                sleep(Duration::from_millis(backoff_ms(attempt))).await;
            }
        }
        bail!("Request to {} failed: {}", short_url(url), last_err)
    }
}

fn auth_hint(body: &str) -> &'static str {
    let b = body.to_ascii_lowercase();
    if b.contains("not login")
        || b.contains("未登录")
        || b.contains("请登录")
        || b.contains("登录")
        || b.contains("login")
        || b.contains("cookie")
        || b.contains("域名")
    {
        "; check that --cookie has a valid, unexpired ko_token copied from a logged-in page on the same host"
    } else {
        ""
    }
}

pub fn looks_like_html(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(64)];
    let s = String::from_utf8_lossy(head);
    let t = s.trim_start().to_ascii_lowercase();
    t.starts_with("<!doctype html") || t.starts_with("<html") || t.starts_with("<head") || t.starts_with("<body")
}

fn parse_json_text(text: &str) -> Result<Value> {
    let t = text.trim_start_matches('\u{feff}').trim();
    if t.is_empty() {
        bail!("Response is empty");
    }
    if t.starts_with('<') {
        bail!("Response is HTML (usually a login or error page): {}", preview(t, 200));
    }
    serde_json::from_str(t).map_err(|e| anyhow!("{e}; response preview: {}", preview(t, 300)))
}

pub fn json_code(v: &Value) -> Option<i64> {
    v.get("code").and_then(|c| {
        c.as_i64()
            .or_else(|| c.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    })
}

pub fn json_msg(v: &Value) -> String {
    v.get("msg")
        .or_else(|| v.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        _ => false,
    }
}

fn as_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

/// Replay URLs use a _+_+b+a prefix; undo the char swaps, then Base64 -> JSON.
pub fn maybe_decrypt_url(raw: &str) -> String {
    if !raw.contains("_+_+b+a") {
        return raw.to_string();
    }
    match decrypt_payload(raw) {
        Some(s) if !s.is_empty() => s,
        _ => {
            eprintln!("[!] Failed to decrypt the replay URL; using the original string");
            raw.to_string()
        }
    }
}

fn decrypt_payload(raw: &str) -> Option<String> {
    let mut t = raw.replace("_+_+b+a", "");
    t = t
        .chars()
        .map(|c| match c {
            '@' => '1',
            '#' => '2',
            '$' => '3',
            '%' => '4',
            other => other,
        })
        .collect();
    t = t.replace('-', "+").replace('_', "/");
    let cleaned: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    let mut padded = cleaned.trim_end_matches('=').to_string();
    while padded.len() % 4 != 0 {
        padded.push('=');
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(padded.as_bytes())
        .ok()?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    if let Ok(v) = serde_json::from_str::<Value>(&text) {
        if let Some(s) = v.as_str() {
            return Some(s.to_string());
        }
        if let Some(s) = v.get("url").and_then(Value::as_str) {
            return Some(s.to_string());
        }
    }
    let trimmed = text.trim().trim_matches('"').to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn find_lines<'a>(v: &'a Value) -> Option<&'a Vec<Value>> {
    match v {
        Value::Array(a) => Some(a),
        Value::Object(o) => {
            for key in ["lines", "line", "lookback_list", "data", "list"] {
                if let Some(child) = o.get(key) {
                    if let Some(a) = find_lines(child) {
                        return Some(a);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Map API quality names (often Chinese) to plain English. Display only.
fn normalize_quality_label(name: &str) -> String {
    let trimmed = name.trim();
    match trimmed {
        "原画" | "原畫" | "超清原画" | "蓝光" | "藍光" => "Original".to_string(),
        "超清" => "Ultra HD".to_string(),
        "高清" | "高清模式" => "HD".to_string(),
        "标清" | "標清" => "SD".to_string(),
        "流畅" | "流暢" => "Smooth".to_string(),
        other => other.to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_sharp(
    out: &mut Vec<Candidate>,
    sharp: &Value,
    source: &str,
    line_idx: usize,
    sharp_idx: usize,
    line_default: bool,
    line_kind: &str,
) {
    if let Some(url_str) = sharp.as_str() {
        let raw = url_str.to_string();
        out.push(Candidate {
            url: maybe_decrypt_url(&raw),
            raw_url: raw,
            source: source.to_string(),
            line: line_idx,
            sharp: sharp_idx,
            kind: line_kind.to_string(),
            name: String::new(),
            width: 0,
            height: 0,
            bandwidth: None,
            default: line_default,
        });
        return;
    }
    let Some(obj) = sharp.as_object() else { return };
    let raw = obj.get("url").and_then(Value::as_str).unwrap_or("").trim();
    if raw.is_empty() {
        return;
    }
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| line_kind.to_string());
    let default = truthy(obj.get("default")) || truthy(obj.get("is_default")) || line_default;
    let name = obj
        .get("definition")
        .or_else(|| obj.get("name"))
        .or_else(|| obj.get("sharpness"))
        .or_else(|| obj.get("resolution_name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let resolution = obj.get("resolution").and_then(Value::as_str).unwrap_or("");
    let (width, height) =
        parse_resolution(resolution).or_else(|| parse_resolution(&name)).unwrap_or((0, 0));
    let bandwidth = obj
        .get("bitrate")
        .or_else(|| obj.get("bit_rate"))
        .or_else(|| obj.get("bandwidth"))
        .and_then(as_u64);
    let name = normalize_quality_label(&name);
    let name = if name.is_empty() && height > 0 {
        format!("{height}p")
    } else {
        name
    };
    out.push(Candidate {
        url: maybe_decrypt_url(raw),
        raw_url: raw.to_string(),
        source: source.to_string(),
        line: line_idx,
        sharp: sharp_idx,
        kind,
        name,
        width,
        height,
        bandwidth,
        default,
    });
}

/// Parse the get_lookback_list data payload (lines -> line_sharpness -> url).
pub fn parse_lookback_value(value: &Value, source: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    let Some(lines) = find_lines(value) else { return out };
    for (line_idx, line) in lines.iter().enumerate() {
        if line.is_array() || line.is_string() {
            // Rare shape: a plain sharp array or a URL
            if let Some(arr) = line.as_array() {
                for (sharp_idx, sharp) in arr.iter().enumerate() {
                    collect_sharp(&mut out, sharp, source, line_idx, sharp_idx, false, "");
                }
            } else if let Some(s) = line.as_str() {
                collect_sharp(&mut out, &Value::String(s.to_string()), source, line_idx, 0, false, "");
            }
            continue;
        }
        let Some(obj) = line.as_object() else { continue };
        let line_default = truthy(obj.get("default"));
        let line_kind = obj
            .get("type")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let mut found = false;
        if let Some(sharps) = obj.get("line_sharpness").and_then(Value::as_array) {
            for (sharp_idx, sharp) in sharps.iter().enumerate() {
                collect_sharp(&mut out, sharp, source, line_idx, sharp_idx, line_default, &line_kind);
                found = true;
            }
        }
        if !found {
            if obj.get("url").is_some() {
                collect_sharp(&mut out, line, source, line_idx, 0, line_default, &line_kind);
            }
        }
    }
    dedupe_candidates(&mut out);
    out
}

pub fn dedupe_candidates(cands: &mut Vec<Candidate>) {
    let mut seen: HashSet<String> = HashSet::new();
    cands.retain(|c| seen.insert(c.url.clone()));
}

fn build_url(origin: &str, path: &str, params: &[(&str, &str)]) -> String {
    let base = format!("{}{}", origin.trim_end_matches('/'), path);
    match Url::parse(&base) {
        Ok(mut u) => {
            {
                let mut q = u.query_pairs_mut();
                for (k, v) in params {
                    q.append_pair(k, v);
                }
            }
            u.to_string()
        }
        Err(_) => base,
    }
}

/// Resolve replay URLs: v3 (signed), then legacy API (obfuscated), then page info.
pub async fn resolve_candidates(ctx: &Ctx) -> (Vec<Candidate>, Vec<AttemptLog>, Option<PageInfo>) {
    let mut logs: Vec<AttemptLog> = Vec::new();
    let mut page_info: Option<PageInfo> = None;

    let v3 = build_url(
        &ctx.origin,
        "/_alive/v3/get_lookback_list",
        &[
            ("app_id", &ctx.app_id),
            ("alive_id", &ctx.alive_id),
            ("protection", "0"),
        ],
    );
    match ctx.get_json(&v3, ctx.api_headers(), Some("lookback_v3.json")).await {
        Ok(v) => {
            let code = json_code(&v).unwrap_or(0);
            if code == 0 {
                let raw = v.get("data").cloned().unwrap_or(Value::Null);
                let cands = parse_lookback_value(&raw, "v3");
                if !cands.is_empty() {
                    return (cands, logs, None);
                }
                logs.push(AttemptLog {
                    source: "v3 get_lookback_list".into(),
                    result: "code=0 but data is empty (the replay may not be ready yet)".into(),
                });
            } else {
                logs.push(AttemptLog {
                    source: "v3 get_lookback_list".into(),
                    result: format!("code={code} msg={}", json_msg(&v)),
                });
            }
        }
        Err(e) => logs.push(AttemptLog {
            source: "v3 get_lookback_list".into(),
            result: format!("{e:#}"),
        }),
    }

    // Legacy web API (URL is obfuscated)
    for (source, path) in [
        ("v2 get_lookback_list", "/_alive/api/get_lookback_list/2.0.0"),
        ("v1 get_lookback_list", "/_alive/api/get_lookback_list"),
    ] {
        let url = build_url(
            &ctx.origin,
            path,
            &[("alive_id", &ctx.alive_id), ("app_id", &ctx.app_id)],
        );
        let headers = ctx.api_headers_extra(&[
            ("confusion", "2"),
            ("ko-token", CONFUSION_KO_TOKEN),
        ]);
        let debug_name = format!("lookback_{}.json", source.split_whitespace().next().unwrap_or("old"));
        match ctx.get_json(&url, headers, Some(&debug_name)).await {
            Ok(v) => {
                let code = json_code(&v).unwrap_or(0);
                if code == 0 {
                    let raw = v.get("data").cloned().unwrap_or(Value::Null);
                    let cands = parse_lookback_value(&raw, source);
                    if !cands.is_empty() {
                        return (cands, logs, None);
                    }
                    logs.push(AttemptLog {
                        source: source.into(),
                        result: "code=0 but data is empty".into(),
                    });
                } else {
                    logs.push(AttemptLog {
                        source: source.into(),
                        result: format!("code={code} msg={}", json_msg(&v)),
                    });
                }
            }
            Err(e) => logs.push(AttemptLog {
                source: source.into(),
                result: format!("{e:#}"),
            }),
        }
    }

    // Last resort: page info may carry new_alive_video_url or lines fields
    match fetch_page_info(ctx).await {
        Ok(info) => {
            let cands = info.candidates.clone();
            if !cands.is_empty() {
                logs.push(AttemptLog {
                    source: "page.get".into(),
                    result: format!("found {} candidate URLs", cands.len()),
                });
                page_info = Some(info);
                return (cands, logs, page_info);
            }
            logs.push(AttemptLog {
                source: "page.get".into(),
                result: "succeeded, but no video URL was found".into(),
            });
            page_info = Some(info);
        }
        Err(e) => logs.push(AttemptLog {
            source: "page.get".into(),
            result: format!("{e:#}"),
        }),
    }

    (Vec::new(), logs, page_info)
}

pub async fn fetch_page_info(ctx: &Ctx) -> Result<PageInfo> {
    let url = format!("{}/_alive/api/alive/xe.alive.page.get/1.0.0", ctx.origin);
    let body = json!({
        "alive_id": ctx.alive_id,
        "app_id": ctx.app_id,
        "user_id": "",
        "from_source": "pc_web_elive",
        "use_im_source": "pc_web_elive"
    });
    let v = ctx
        .post_json(&url, ctx.api_headers(), &body, Some("page.json"))
        .await?;
    let code = json_code(&v).unwrap_or(0);
    if code != 0 {
        bail!("code={code} msg={}", json_msg(&v));
    }
    let data = v.get("data").cloned().unwrap_or(Value::Null);
    let title = data
        .get("title")
        .or_else(|| data.get("alive_title"))
        .or_else(|| data.get("room_title"))
        .or_else(|| data.get("name"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut candidates: Vec<Candidate> = Vec::new();
    if let Some(lines) = data.get("lines") {
        candidates.extend(parse_lookback_value(lines, "page.lines"));
    }
    if let Some(sharps) = data.get("alive_video_more_sharpness").and_then(Value::as_array) {
        for (i, sharp) in sharps.iter().enumerate() {
            collect_sharp(&mut candidates, sharp, "page.sharpness", 0, i, false, "");
        }
    }
    for key in ["new_alive_video_url", "alive_video_url", "video_url", "play_url"] {
        if let Some(u) = data.get(key).and_then(Value::as_str) {
            let u = u.trim();
            if !u.is_empty() {
                candidates.push(Candidate {
                    url: maybe_decrypt_url(u),
                    raw_url: u.to_string(),
                    source: format!("page.{key}"),
                    line: 0,
                    sharp: 0,
                    kind: String::new(),
                    name: String::new(),
                    width: 0,
                    height: 0,
                    bandwidth: None,
                    default: true,
                });
            }
        }
    }
    dedupe_candidates(&mut candidates);
    Ok(PageInfo { title, candidates })
}

fn is_lookback_kind(c: &Candidate) -> bool {
    c.kind.is_empty() || c.kind.eq_ignore_ascii_case("lookBack")
}

/// Pick a candidate according to --quality.
pub fn choose_candidate(candidates: &[Candidate], quality: &str) -> Result<usize> {
    if candidates.is_empty() {
        bail!("No selectable quality");
    }
    let q = quality.trim().to_ascii_lowercase();
    if let Some(rest) = q.strip_prefix('#') {
        let idx = rest
            .parse::<usize>()
            .map_err(|_| anyhow!("Invalid index: {quality}"))?;
        if idx >= candidates.len() {
            bail!("Index {idx} is out of range ({} candidates)", candidates.len());
        }
        return Ok(idx);
    }
    let any_lookback = candidates.iter().any(is_lookback_kind);
    let indexes: Vec<usize> = (0..candidates.len())
        .filter(|&i| !any_lookback || is_lookback_kind(&candidates[i]))
        .collect();
    let key = |c: &Candidate| (c.height, c.bandwidth.unwrap_or(0), c.width, c.default as u8);

    let pick = match q.as_str() {
        "" | "best" | "max" | "highest" => indexes
            .iter()
            .copied()
            .max_by_key(|&i| key(&candidates[i])),
        "worst" | "min" | "lowest" => indexes
            .iter()
            .copied()
            .min_by_key(|&i| key(&candidates[i])),
        other => {
            let target = other
                .strip_suffix('p')
                .unwrap_or(other)
                .parse::<u32>()
                .map_err(|_| {
                    anyhow!("Invalid --quality: {quality} (use best / worst / 720 / 1080p / #index)")
                })?;
            if indexes.iter().any(|&i| candidates[i].height > 0) {
                indexes
                    .iter()
                    .copied()
                    .min_by_key(|&i| {
                        let c = &candidates[i];
                        let diff = (c.height as i64 - target as i64).abs();
                        (diff, Reverse(c.bandwidth.unwrap_or(0)))
                    })
            } else {
                indexes
                    .iter()
                    .copied()
                    .max_by_key(|&i| key(&candidates[i]))
            }
        }
    };
    pick.ok_or_else(|| anyhow!("No quality matches --quality={quality}"))
}