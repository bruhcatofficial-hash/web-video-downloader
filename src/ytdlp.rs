//! yt-dlp backend: resolves and downloads videos from sites covered by yt-dlp
//! (YouTube, Bilibili, Vimeo, Twitter/X, TikTok, Twitch, ...).

use crate::ui::{LogLevel, Ui};
use crate::util::{backoff_ms, human_bytes, short_url};
use anyhow::{anyhow, bail, Context, Result};
use futures::StreamExt;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const RELEASE_API: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";
const FALLBACK_DOWNLOAD: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";

// ---------- binary discovery ----------

fn ytdlp_ok(path: &Path) -> bool {
    let mut cmd = std::process::Command::new(path);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

pub fn cache_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("web-video-downloader");
        }
    }
    std::env::temp_dir().join("web-video-downloader")
}

fn cached_path() -> PathBuf {
    #[cfg(windows)]
    {
        cache_dir().join("yt-dlp.exe")
    }
    #[cfg(not(windows))]
    {
        cache_dir().join("yt-dlp")
    }
}

/// Look for yt-dlp: --ytdlp-path -> env YTDLP -> next to the exe -> PATH -> cache.
pub fn find_ytdlp(explicit: Option<&Path>) -> Result<Option<PathBuf>> {
    if let Some(p) = explicit {
        if ytdlp_ok(p) {
            return Ok(Some(p.to_path_buf()));
        }
        bail!("Specified yt-dlp is not runnable: {}", p.display());
    }
    if let Ok(p) = std::env::var("YTDLP") {
        let p = p.trim();
        if !p.is_empty() {
            let p = PathBuf::from(p);
            if ytdlp_ok(&p) {
                return Ok(Some(p));
            }
        }
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
    {
        for name in ["yt-dlp.exe", "yt-dlp"] {
            let p = dir.join(name);
            if p.is_file() && ytdlp_ok(&p) {
                return Ok(Some(p));
            }
        }
    }
    for name in ["yt-dlp.exe", "yt-dlp"] {
        let p = PathBuf::from(name);
        if ytdlp_ok(&p) {
            return Ok(Some(p));
        }
    }
    let cached = cached_path();
    if cached.is_file() && ytdlp_ok(&cached) {
        return Ok(Some(cached));
    }
    Ok(None)
}

fn bundled_ffmpeg() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("FFMPEG") {
        let p = p.trim();
        if !p.is_empty() {
            let p = PathBuf::from(p);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
    {
        for name in ["ffmpeg.exe", "ffmpeg"] {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Download yt-dlp.exe from GitHub releases (with optional GITHUB_TOKEN).
pub async fn download_ytdlp(client: &reqwest::Client, ui: &dyn Ui) -> Result<PathBuf> {
    if !cfg!(windows) {
        bail!("Automatic yt-dlp download is only supported on Windows; install yt-dlp and pass --ytdlp-path");
    }
    let target = cached_path();
    if target.is_file() && ytdlp_ok(&target) {
        return Ok(target);
    }
    let dir = cache_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .with_context(|| format!("Failed to create cache directory {}", dir.display()))?;

    let mut url = String::from(FALLBACK_DOWNLOAD);
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::USER_AGENT,
        reqwest::header::HeaderValue::from_static("web-video-downloader"),
    );
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        if !token.trim().is_empty() {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token.trim())) {
                headers.insert(reqwest::header::AUTHORIZATION, v);
            }
        }
    }
    if let Ok(resp) = client.get(RELEASE_API).headers(headers.clone()).send().await {
        if resp.status().is_success() {
            if let Ok(json) = resp.json::<serde_json::Value>().await {
                if let Some(assets) = json.get("assets").and_then(|a| a.as_array()) {
                    for a in assets {
                        let name = a.get("name").and_then(|n| n.as_str()).unwrap_or("");
                        if name == "yt-dlp.exe" {
                            if let Some(u) = a.get("browser_download_url").and_then(|u| u.as_str()) {
                                url = u.to_string();
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    ui.log(LogLevel::Info, &format!("Downloading yt-dlp (about 23 MB, once) from {url}"));
    let resp = client
        .get(&url)
        .headers(headers)
        .send()
        .await
        .context("Failed to download yt-dlp")?;
    if !resp.status().is_success() {
        bail!("Failed to download yt-dlp: HTTP {}", resp.status());
    }
    let total = resp.content_length();
    ui.progress_begin("Downloading yt-dlp", total.unwrap_or(0));
    let tmp = dir.join("yt-dlp-download.exe");
    let _ = tokio::fs::remove_file(&tmp).await;
    let mut file = tokio::fs::File::create(&tmp)
        .await
        .with_context(|| format!("Failed to create {}", tmp.display()))?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("Failed while reading the yt-dlp download stream")?;
        file.write_all(&chunk).await?;
        ui.progress_inc(chunk.len() as u64, "");
    }
    file.flush().await?;
    ui.progress_finish("yt-dlp downloaded");
    if target.exists() {
        let _ = tokio::fs::remove_file(&target).await;
    }
    tokio::fs::rename(&tmp, &target)
        .await
        .with_context(|| format!("Failed to install yt-dlp to {}", target.display()))?;
    if !ytdlp_ok(&target) {
        bail!("The downloaded yt-dlp is not runnable: {}", target.display());
    }
    ui.log(LogLevel::Ok, &format!("yt-dlp installed at: {}", target.display()));
    Ok(target)
}

// ---------- process helpers ----------

fn base_cmd(ytdlp: &Path, ffmpeg: Option<&Path>) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(ytdlp);
    cmd.arg("--no-warnings")
        .arg("--no-colors")
        .arg("--no-simulate")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ff) = ffmpeg {
        cmd.arg("--ffmpeg-location").arg(ff);
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Write a Netscape cookies.txt for yt-dlp. Passing cookies via --add-header is
/// deprecated by yt-dlp and can trigger header parsing errors with long values.
fn write_cookie_file(cookie: &str, host: &str) -> Option<PathBuf> {
    let raw = cookie.trim();
    if raw.is_empty() {
        return None;
    }
    let dir = cache_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let path = dir.join("ytdlp-cookies.txt");
    let mut lines = String::from("# Netscape HTTP Cookie File\n");
    for part in raw.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let domain = if host.trim().is_empty() {
            ".youtube.com".to_string()
        } else {
            let h = host.trim().trim_start_matches('.').to_string();
            format!(".{h}")
        };
        lines.push_str(&format!(
            "{domain}\tTRUE\t/\tFALSE\t0\t{name}\t{}\n",
            value.trim()
        ));
    }
    if lines.lines().count() <= 1 {
        return None;
    }
    std::fs::write(&path, lines).ok()?;
    Some(path)
}

/// Registrable domain (e.g. youtube.com for www.youtube.com) for cookie scope.
fn host_of_url(url: &str) -> String {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_default();
    let host = host.trim_start_matches("www.").to_string();
    host
}

/// yt-dlp needs a JavaScript runtime to solve YouTube's n-challenge.
/// With cookies this challenge is mandatory, otherwise only storyboards are
/// returned. Add --js-runtime when a known runtime is available.
fn js_runtime_args() -> Vec<String> {
    let candidates = ["node", "deno", "bun", "quickjs"];
    for c in candidates {
        let mut cmd = std::process::Command::new(c);
        cmd.arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        if cmd.status().map(|s| s.success()).unwrap_or(false) {
            return vec!["--js-runtime".into(), c.to_string()];
        }
    }
    Vec::new()
}

fn cookie_file_arg(cookie: Option<&str>, url: &str) -> Vec<String> {
    let host = host_of_url(url);
    match cookie.and_then(|c| write_cookie_file(c, &host)) {
        Some(path) => vec!["--cookies".into(), path.display().to_string()],
        None => Vec::new(),
    }
}

fn short_ytdlp_error(stderr: &str, code: Option<i32>) -> String {
    let mut lines: Vec<String> = stderr
        .lines()
        .filter(|l| l.contains("ERROR:"))
        .map(|l| l.trim().to_string())
        .collect();
    if lines.is_empty() {
        lines = stderr
            .lines()
            .filter(|l| !l.trim().is_empty())
            .rev()
            .take(4)
            .map(|l| l.trim().to_string())
            .collect();
        lines.reverse();
    }
    let msg = lines.join(" | ");
    let msg = if msg.is_empty() {
        format!(
            "yt-dlp exited with {}",
            code.map(|c| c.to_string()).unwrap_or_else(|| "unknown status".into())
        )
    } else {
        msg
    };
    if msg.contains("403") || msg.contains("Forbidden") {
        format!("{msg} (YouTube often blocks anonymous downloads; update yt-dlp or add cookies)")
    } else if msg.contains("Requested format is not available")
        || msg.contains("n challenge solving failed")
    {
        format!(
            "{msg} (no video formats were returned; on YouTube with cookies this usually means no JavaScript runtime was found — install Node.js or Deno, or run without cookies)"
        )
    } else {
        msg
    }
}

// ---------- JSON metadata ----------

#[derive(Debug, Clone, Deserialize)]
pub struct FormatInfo {
    #[serde(default)]
    pub format_id: String,
    #[serde(default)]
    pub ext: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub vcodec: Option<String>,
    #[serde(default)]
    pub acodec: Option<String>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub tbr: Option<f64>,
    #[serde(default)]
    pub abr: Option<f64>,
    #[serde(default)]
    pub filesize: Option<u64>,
    #[serde(default)]
    pub filesize_approx: Option<u64>,
    #[serde(default)]
    pub format_note: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

impl FormatInfo {
    pub fn has_video(&self) -> bool {
        matches!(&self.vcodec, Some(v) if !v.is_empty() && v != "none")
    }
    pub fn has_audio(&self) -> bool {
        matches!(&self.acodec, Some(a) if !a.is_empty() && a != "none")
    }
    pub fn is_combined(&self) -> bool {
        self.has_video() && self.has_audio()
    }
    pub fn is_m3u8(&self) -> bool {
        self.protocol.starts_with("m3u8")
    }
    pub fn is_storyboard(&self) -> bool {
        let v = self.vcodec.as_deref().unwrap_or("");
        v == "none" && self.acodec.as_deref() == Some("none")
    }
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let kind = match (self.has_video(), self.has_audio()) {
            (true, true) => "video+audio",
            (true, false) => "video",
            (false, true) => "audio",
            _ => "?",
        };
        parts.push(kind.to_string());
        if let Some(h) = self.height {
            let w = self.width.map(|w| format!("{w}x")).unwrap_or_default();
            parts.push(format!("{w}{h}"));
        }
        if !self.ext.is_empty() {
            parts.push(self.ext.clone());
        }
        let codec = if self.has_video() {
            self.vcodec.clone().unwrap_or_default()
        } else {
            self.acodec.clone().unwrap_or_default()
        };
        if !codec.is_empty() {
            parts.push(codec);
        }
        if let Some(t) = self.tbr.or(self.abr) {
            parts.push(format!("{:.0}k", t));
        }
        if self.is_m3u8() {
            parts.push("hls".to_string());
        }
        parts.join(" · ")
    }
    pub fn size_hint(&self) -> Option<u64> {
        self.filesize.or(self.filesize_approx)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct VideoInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub extractor: String,
    #[serde(default)]
    pub extractor_key: String,
    #[serde(default)]
    pub webpage_url: String,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub formats: Vec<FormatInfo>,
    #[serde(default)]
    pub is_live: Option<serde_json::Value>,
    #[serde(default)]
    pub live_status: Option<String>,
}

impl VideoInfo {
    pub fn display_title(&self) -> String {
        if self.title.trim().is_empty() {
            self.id.clone()
        } else {
            self.title.clone()
        }
    }
    pub fn site(&self) -> String {
        if !self.extractor_key.is_empty() {
            self.extractor_key.clone()
        } else if !self.extractor.is_empty() {
            self.extractor.clone()
        } else {
            "site".to_string()
        }
    }
}

/// Fetch metadata for a video URL using yt-dlp -J.
pub async fn probe(
    ytdlp: &Path,
    ffmpeg: Option<&Path>,
    url: &str,
    cookie: Option<&str>,
    playlist: bool,
    ui: &dyn Ui,
) -> Result<VideoInfo, String> {
    let mut cmd = base_cmd(ytdlp, ffmpeg);
    cmd.arg("--skip-download").arg("--dump-single-json");
    if playlist {
        cmd.arg("--yes-playlist");
    } else {
        cmd.arg("--no-playlist");
    }
    for a in cookie_file_arg(cookie, url) {
        cmd.arg(a);
    }
    for a in js_runtime_args() {
        cmd.arg(a);
    }
    cmd.arg(url);
    ui.stage(&format!("Probing {}…", short_url(url)));
    let output = cmd
        .output()
        .await
        .map_err(|e| format!("failed to launch yt-dlp: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(short_ytdlp_error(&stderr, output.status.code()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("could not parse yt-dlp JSON: {e}"))?;
    if let Some(entries) = json.get("entries").and_then(|e| e.as_array()) {
        if entries.is_empty() {
            return Err("playlist is empty".to_string());
        }
        let first = entries[0].clone();
        let mut info: VideoInfo =
            serde_json::from_value(first).map_err(|e| format!("unexpected yt-dlp entry: {e}"))?;
        if info.webpage_url.is_empty() {
            info.webpage_url = url.to_string();
        }
        return Ok(info);
    }
    let mut info: VideoInfo =
        serde_json::from_value(json).map_err(|e| format!("unexpected yt-dlp JSON: {e}"))?;
    if info.webpage_url.is_empty() {
        info.webpage_url = url.to_string();
    }
    Ok(info)
}

// ---------- format selection ----------

#[derive(Debug, Clone)]
pub struct Selection {
    pub video: Option<String>,
    pub audio: Option<String>,
    pub kind: &'static str,
}

fn parse_quality(selector: &str) -> (String, Option<u32>) {
    let s = selector.trim().to_ascii_lowercase();
    match s.as_str() {
        "" | "best" | "max" | "highest" => ("best".to_string(), None),
        "worst" | "min" | "lowest" => ("worst".to_string(), None),
        other => {
            let h = other.strip_suffix('p').unwrap_or(other);
            match h.parse::<u32>() {
                Ok(v) if v > 0 => ("height".to_string(), Some(v)),
                _ => ("best".to_string(), None),
            }
        }
    }
}

fn video_key_best(f: &FormatInfo) -> (u32, u8, u8, u8, u64) {
    (
        f.height.unwrap_or(0),
        f.is_m3u8() as u8,
        (f.ext == "mp4") as u8,
        (!f.format_note.as_deref().unwrap_or("").to_lowercase().contains("premium")) as u8,
        (f.tbr.unwrap_or(0.0) * 1000.0) as u64,
    )
}

fn video_key_worst(f: &FormatInfo) -> (u32, u8, u8, u64) {
    (
        f.height.unwrap_or(0),
        (!f.is_m3u8()) as u8,
        (f.ext != "mp4") as u8,
        (f.tbr.unwrap_or(0.0) * 1000.0) as u64,
    )
}

fn pick_video<'a>(videos: &'a [&FormatInfo], mode: &str, target: Option<u32>) -> Option<&'a FormatInfo> {
    match (mode, target) {
        ("worst", _) => videos.iter().copied().min_by_key(|f| video_key_worst(f)),
        ("height", Some(h)) => videos
            .iter()
            .copied()
            .filter(|f| f.height.unwrap_or(0) <= h)
            .max_by_key(|f| video_key_best(f))
            .or_else(|| videos.iter().copied().min_by_key(|f| video_key_worst(f))),
        _ => videos.iter().copied().max_by_key(|f| video_key_best(f)),
    }
}

/// Alternative formats to try when the yt-dlp download fails with HTTP 403.
pub fn fallback_selectors(info: &VideoInfo, quality: &str) -> Vec<String> {
    let (mode, target_h) = parse_quality(quality);
    let mut out: Vec<String> = Vec::new();
    let audio = info
        .formats
        .iter()
        .filter(|f| f.has_audio() && !f.has_video() && !f.format_id.is_empty())
        .filter(|f| f.ext == "m4a")
        .max_by(|a, b| {
            a.abr
                .unwrap_or(0.0)
                .partial_cmp(&b.abr.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|f| f.format_id.clone());

    // 1) HLS m3u8 variants per height (most reliable for anonymous YouTube).
    let mut hls: Vec<&FormatInfo> = info
        .formats
        .iter()
        .filter(|f| f.has_video() && !f.has_audio() && f.is_m3u8() && !f.is_storyboard())
        .collect();
    let max_h = match (mode.as_str(), target_h) {
        ("height", Some(h)) => h,
        _ => u32::MAX,
    };
    hls.sort_by_key(|f| std::cmp::Reverse(f.height.unwrap_or(0)));
    for v in hls {
        if v.height.unwrap_or(0) > max_h {
            continue;
        }
        let s = match &audio {
            Some(a) => format!("{}+{}", v.format_id, a),
            None => v.format_id.clone(),
        };
        if !out.contains(&s) {
            out.push(s);
        }
    }
    // 2) Combined progressive formats.
    for c in info
        .formats
        .iter()
        .filter(|f| f.is_combined() && !f.is_storyboard() && !f.format_id.is_empty())
        .filter(|f| f.height.unwrap_or(0) <= max_h)
    {
        if !out.contains(&c.format_id) {
            out.push(c.format_id.clone());
        }
    }
    // 3) Any remaining video format at or below the target height.
    let mut rest: Vec<&FormatInfo> = info
        .formats
        .iter()
        .filter(|f| f.has_video() && !f.has_audio() && !f.is_storyboard() && !f.is_m3u8())
        .filter(|f| f.height.unwrap_or(0) <= max_h)
        .collect();
    rest.sort_by_key(|f| std::cmp::Reverse(f.height.unwrap_or(0)));
    for v in rest {
        let s = match &audio {
            Some(a) => format!("{}+{}", v.format_id, a),
            None => v.format_id.clone(),
        };
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn pick_audio<'a>(audios: &'a [&FormatInfo]) -> Option<&'a FormatInfo> {
    // Prefer m4a (AAC): plays everywhere and remuxes cleanly into MP4.
    audios
        .iter()
        .copied()
        .filter(|f| f.ext == "m4a")
        .max_by(|a, b| a.abr.unwrap_or(0.0).partial_cmp(&b.abr.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal))
        .or_else(|| {
            audios
                .iter()
                .copied()
                .max_by(|a, b| a.abr.unwrap_or(0.0).partial_cmp(&b.abr.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal))
        })
}

/// Pick a format combination for the requested quality.
/// YouTube blocks anonymous https formats (HTTP 403) but serves HLS (m3u8)
/// formats, so when both exist for the same height, HLS is preferred.
pub fn select_formats(info: &VideoInfo, quality: &str) -> Result<Selection> {
    let formats: Vec<&FormatInfo> = info
        .formats
        .iter()
        .filter(|f| !f.is_storyboard() && !f.format_id.is_empty())
        .collect();
    if formats.is_empty() {
        bail!("yt-dlp reported no downloadable formats");
    }
    let (mode, target_h) = parse_quality(quality);

    let mut videos: Vec<&FormatInfo> = formats
        .iter()
        .copied()
        .filter(|f| f.has_video() && !f.has_audio())
        .collect();
    // Prefer HLS variants when heights tie (more reliable on some sites).
    videos.sort_by(|a, b| {
        a.height
            .unwrap_or(0)
            .cmp(&b.height.unwrap_or(0))
            .then(b.is_m3u8().cmp(&a.is_m3u8()))
            .then(
                a.tbr
                    .unwrap_or(0.0)
                    .partial_cmp(&b.tbr.unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    let audios: Vec<&FormatInfo> = formats
        .iter()
        .copied()
        .filter(|f| f.has_audio() && !f.has_video())
        .collect();
    let combined: Vec<&FormatInfo> = formats.iter().copied().filter(|f| f.is_combined()).collect();

    // 1) Combined (muxed) formats. Many sites (including YouTube) now block
    //    anonymous https progressive streams, so when a separate HLS video
    //    stream is available we prefer that instead.
    let has_hls_video = videos.iter().any(|f| f.is_m3u8());
    let has_audio = !audios.is_empty();
    if !(has_hls_video && has_audio) {
        let best_combined = match (mode.as_str(), target_h) {
            ("worst", _) => combined.iter().copied().min_by_key(|f| video_key_worst(f)),
            ("height", Some(h)) => combined
                .iter()
                .copied()
                .filter(|f| f.height.unwrap_or(0) <= h)
                .max_by_key(|f| video_key_best(f))
                .or_else(|| combined.iter().copied().min_by_key(|f| video_key_worst(f))),
            _ => combined.iter().copied().max_by_key(|f| video_key_best(f)),
        };
        if let Some(best) = best_combined {
            let best_video_h = pick_video(&videos, &mode, target_h)
                .and_then(|f| f.height)
                .unwrap_or(0);
            if best.height.unwrap_or(0) >= best_video_h {
                return Ok(Selection {
                    video: Some(best.format_id.clone()),
                    audio: None,
                    kind: "combined",
                });
            }
        }
    }

    // 2) Separate video + audio.
    if let Some(v) = pick_video(&videos, &mode, target_h) {
        if let Some(a) = pick_audio(&audios) {
            return Ok(Selection {
                video: Some(v.format_id.clone()),
                audio: Some(a.format_id.clone()),
                kind: "video+audio",
            });
        }
        return Ok(Selection {
            video: Some(v.format_id.clone()),
            audio: None,
            kind: "video",
        });
    }

    // 3) Audio only (music videos, podcasts, ...).
    if let Some(a) = pick_audio(&audios) {
        return Ok(Selection {
            video: None,
            audio: Some(a.format_id.clone()),
            kind: "audio",
        });
    }
    bail!("No suitable format found")
}

/// Build the yt-dlp -f selector string.
pub fn selector_for(sel: &Selection) -> String {
    match (&sel.video, &sel.audio) {
        (Some(v), Some(a)) => format!("{v}+{a}"),
        (Some(v), None) => v.clone(),
        (None, Some(a)) => a.clone(),
        (None, None) => "b".to_string(),
    }
}

// ---------- download ----------

/// Parse a percentage from a yt-dlp progress line, e.g.
/// "[download]  45.2% of  12.34MiB at 1.2MiB/s ETA 00:10".
fn parse_progress_line(line: &str) -> Option<(u64, Option<u64>)> {
    let pct_pos = line.find('%')?;
    let pct_str = line[..pct_pos].trim().split_whitespace().last()?;
    let pct: f64 = pct_str.parse().ok()?;
    let total = parse_size_after_of(line);
    Some(((pct.clamp(0.0, 100.0) * 10.0) as u64, total))
}

fn parse_size_after_of(line: &str) -> Option<u64> {
    let idx = line.find(" of ")?;
    let rest = &line[idx + 4..];
    let token = rest.split_whitespace().next()?;
    parse_size_token(token)
}

fn parse_size_token(token: &str) -> Option<u64> {
    let t = token.trim();
    let mut num = String::new();
    let mut unit = String::new();
    for ch in t.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            if unit.is_empty() {
                num.push(ch);
            }
        } else {
            unit.push(ch);
        }
    }
    let v: f64 = num.parse().ok()?;
    let mult = match unit.to_ascii_uppercase().as_str() {
        "B" | "" => 1.0,
        "KIB" | "KB" => 1024.0,
        "MIB" | "MB" => 1024.0 * 1024.0,
        "GIB" | "GB" => 1024.0 * 1024.0 * 1024.0,
        "TIB" | "TB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((v * mult) as u64)
}

fn is_retryable(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("http error 5")
        || m.contains("timed out")
        || m.contains("connection")
        || m.contains("temporarily")
        || m.contains("too many requests")
        || m.contains("429")
}

fn list_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|it| {
            it.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file())
                .collect()
        })
        .unwrap_or_default()
}

fn is_media_ext(p: &Path) -> bool {
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "mp4" | "mkv" | "webm" | "mov" | "m4a" | "mp3" | "aac" | "flv" | "ts" | "3gp"
    )
}

fn is_partial(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.ends_with(".part") || n.ends_with(".ytdl") || n.ends_with(".temp"))
        .unwrap_or(false)
}

fn looks_like_split_stream(p: &Path) -> bool {
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let last = stem.rsplit('.').next().unwrap_or("");
    last.len() > 1
        && last.starts_with('f')
        && last[1..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn pick_result_file(_dir: &Path, new_files: &[PathBuf], playlist: bool) -> Result<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = new_files
        .iter()
        .filter(|p| !is_partial(p) && is_media_ext(p))
        .cloned()
        .collect();
    if out.is_empty() {
        return Err(anyhow!(
            "yt-dlp reported success but no new media file was found"
        ));
    }
    out.sort_by_key(|p| {
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let ext_rank = match ext.as_str() {
            "mp4" => 0,
            "mkv" => 1,
            "webm" => 2,
            _ => 3,
        };
        (looks_like_split_stream(p), ext_rank)
    });
    if !playlist {
        return Ok(vec![out.remove(0)]);
    }
    // Playlist: drop split video/audio fragments when merged files exist.
    let merged: Vec<PathBuf> = out
        .iter()
        .filter(|p| !looks_like_split_stream(p))
        .cloned()
        .collect();
    if !merged.is_empty() {
        return Ok(merged);
    }
    Ok(out)
}

/// Run yt-dlp to download into `dir`. Returns the media file(s) it produced.
#[allow(clippy::too_many_arguments)]
pub async fn download(
    ytdlp: &Path,
    ffmpeg: Option<&Path>,
    url: &str,
    cookie: Option<&str>,
    selector: Option<&str>,
    format_selector: Option<&str>,
    dir: &Path,
    playlist: bool,
    retries: usize,
    ui: &dyn Ui,
) -> Result<Vec<PathBuf>> {
    tokio::fs::create_dir_all(dir)
        .await
        .with_context(|| format!("Failed to create download directory {}", dir.display()))?;
    let mut last_err = String::new();
    for attempt in 0..=retries {
        let before: Vec<PathBuf> = list_files(dir);
        let mut cmd = base_cmd(ytdlp, ffmpeg);
        cmd.arg("--no-progress")
            .arg("--newline")
            .arg("--no-overwrites")
            .arg("--retries")
            .arg("10")
            .arg("--fragment-retries")
            .arg("10");
        if playlist {
            cmd.arg("--yes-playlist");
        } else {
            cmd.arg("--no-playlist");
        }
        if let Some(f) = format_selector {
            cmd.arg("-f").arg(f);
        } else if let Some(f) = selector {
            cmd.arg("-f").arg(f);
            if f.contains('+') {
                cmd.arg("--merge-output-format").arg("mp4");
            }
        }
        cmd.arg("-P").arg(dir);
        cmd.arg("-o").arg("%(title).120s [%(id)s].%(ext)s");
        for a in cookie_file_arg(cookie, url) {
            cmd.arg(a);
        }
        for a in js_runtime_args() {
            cmd.arg(a);
        }
        cmd.arg(url);

        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow!("failed to launch yt-dlp: {e}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let stderr_task = tokio::spawn(async move {
            let mut buf = String::new();
            if let Some(se) = stderr {
                let mut reader = BufReader::new(se).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    buf.push_str(&line);
                    buf.push('\n');
                }
            }
            buf
        });

        ui.progress_begin("Downloading with yt-dlp", 0);
        let mut current_total: Option<u64> = None;
        if let Some(out) = stdout {
            let mut reader = BufReader::new(out).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some((pos, total)) = parse_progress_line(trimmed) {
                    if let Some(t) = total {
                        if Some(t) != current_total {
                            current_total = Some(t);
                            ui.progress_set_len(t);
                        }
                    }
                    ui.progress_inc(0, &format!("{}  {}", trimmed, human_bytes(pos)));
                } else if trimmed.starts_with("[download] Destination:")
                    || trimmed.starts_with("[Merger]")
                    || trimmed.starts_with("[ExtractAudio]")
                    || trimmed.starts_with("[VideoConvertor]")
                {
                    ui.log(LogLevel::Info, trimmed);
                }
            }
        }
        let status = child.wait().await;
        let stderr_text = stderr_task.await.unwrap_or_default();
        match status {
            Ok(st) if st.success() => {
                ui.progress_finish("yt-dlp finished");
                let after = list_files(dir);
                let new_files: Vec<PathBuf> = after
                    .iter()
                    .filter(|p| !before.contains(p))
                    .cloned()
                    .collect();
                return pick_result_file(dir, &new_files, playlist);
            }
            Ok(st) => {
                ui.progress_finish("yt-dlp failed");
                last_err = short_ytdlp_error(&stderr_text, st.code());
                if !is_retryable(&last_err) {
                    break;
                }
            }
            Err(e) => {
                ui.progress_finish("yt-dlp failed");
                last_err = format!("yt-dlp wait failed: {e}");
            }
        }
        if attempt < retries {
            tokio::time::sleep(Duration::from_millis(backoff_ms(attempt))).await;
        }
    }
    bail!("{last_err}")
}

/// Run yt-dlp -F and return its output.
pub async fn list_formats(
    ytdlp: &Path,
    ffmpeg: Option<&Path>,
    url: &str,
    cookie: Option<&str>,
    playlist: bool,
) -> Result<String> {
    let mut cmd = tokio::process::Command::new(ytdlp);
    cmd.arg("--no-warnings")
        .arg("--no-colors")
        .arg("--no-progress")
        .arg("-F")
        .arg("--skip-download");
    if playlist {
        cmd.arg("--yes-playlist");
    } else {
        cmd.arg("--no-playlist");
    }
    if let Some(ff) = ffmpeg {
        cmd.arg("--ffmpeg-location").arg(ff);
    }
    for a in cookie_file_arg(cookie, url) {
        cmd.arg(a);
    }
    for a in js_runtime_args() {
        cmd.arg(a);
    }
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    // Inherit stdout/stderr so the caller can pipe the listing as it likes.
    cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    let status = cmd.status().await.context("failed to launch yt-dlp")?;
    if !status.success() {
        return Err(anyhow!(
            "yt-dlp exited with {}",
            status.code().map(|c| c.to_string()).unwrap_or_else(|| "unknown status".into())
        ));
    }
    Ok(String::new())
}

pub fn ffmpeg_path() -> Option<PathBuf> {
    bundled_ffmpeg()
}

/// Pick the best combined (video+audio) format. Used when ffmpeg is not
/// available to merge separate video and audio streams.
pub fn select_combined(info: &VideoInfo, quality: &str) -> Option<Selection> {
    let combined: Vec<&FormatInfo> = info
        .formats
        .iter()
        .filter(|f| f.is_combined() && !f.is_storyboard() && !f.format_id.is_empty())
        .collect();
    if combined.is_empty() {
        return None;
    }
    let (mode, target_h) = parse_quality(quality);
    let best = match (mode.as_str(), target_h) {
        ("worst", _) => combined.iter().copied().min_by_key(|f| video_key_worst(f)),
        ("height", Some(h)) => combined
            .iter()
            .copied()
            .filter(|f| f.height.unwrap_or(0) <= h)
            .max_by_key(|f| video_key_best(f))
            .or_else(|| combined.iter().copied().min_by_key(|f| video_key_worst(f))),
        _ => combined.iter().copied().max_by_key(|f| video_key_best(f)),
    }?;
    Some(Selection {
        video: Some(best.format_id.clone()),
        audio: None,
        kind: "combined",
    })
}

/// Pick the best audio-only format (prefers m4a/AAC).
pub fn select_audio(info: &VideoInfo) -> Result<String> {
    let audios: Vec<&FormatInfo> = info
        .formats
        .iter()
        .filter(|f| f.has_audio() && !f.has_video() && !f.format_id.is_empty())
        .collect();
    if audios.is_empty() {
        bail!("yt-dlp reported no audio-only formats");
    }
    let best = audios
        .iter()
        .copied()
        .filter(|f| f.ext == "m4a")
        .max_by(|a, b| {
            a.abr
                .unwrap_or(0.0)
                .partial_cmp(&b.abr.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .or_else(|| {
            audios.iter().copied().max_by(|a, b| {
                a.abr
                    .unwrap_or(0.0)
                    .partial_cmp(&b.abr.unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        })
        .unwrap();
    Ok(best.format_id.clone())
}
