use crate::api::{self, Candidate, Ctx, PageInfo};
use crate::cli::Args;
use crate::cookie;
use crate::download;
use crate::format::{self, Format};
use crate::hls::{self, MediaPlaylist, Playlist, Variant};
use crate::remux;
use crate::ui::{LogLevel, Ui};
use crate::util::{human_bytes, human_duration, sanitize_filename, short_url};
use crate::ytdlp;
use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use url::Url;

pub const DEFAULT_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub async fn run_cli() -> Result<()> {
    let args = Args::parse();
    let ui = crate::ui::CliUi::new();
    run_with_ui(args, &ui).await
}

#[derive(Debug, Clone)]
enum OutMode {
    Dir(PathBuf),
    SingleFile(PathBuf),
}

impl OutMode {
    fn describe(&self) -> String {
        match self {
            OutMode::Dir(d) => format!("folder {}", d.display()),
            OutMode::SingleFile(p) => format!("file {}", p.display()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirectKind {
    M3u8,
    File,
}

struct Target {
    url: String,
    origin: String,
    host: String,
    app_id: String,
    alive_id: String,
    direct: Option<DirectKind>,
    direct_ext: Option<String>,
}

pub async fn run_with_ui(args: Args, ui: &dyn Ui) -> Result<()> {
    let urls = collect_urls(&args)?;
    if urls.is_empty() {
        bail!("Provide at least one URL");
    }
    if urls.len() > 1 && args.title.is_some() {
        bail!("--title only supports a single video; for multiple videos use each page's title");
    }

    let formats = format::requested_formats(&args, urls.len() == 1)?;
    let mut out_mode = decide_out_mode(&args, urls.len(), formats.len())?;
    normalize_out_mode(&mut out_mode, &formats, ui);
    ensure_output_ready(&out_mode).await?;

    ui.log(
        LogLevel::Info,
        &format!(
            "Videos: {}; formats: {}",
            urls.len(),
            formats
                .iter()
                .map(|f| f.label())
                .collect::<Vec<_>>()
                .join(" / ")
        ),
    );
    ui.log(LogLevel::Info, &format!("Output: {}", out_mode.describe()));

    // Locate ffmpeg first (download only when needed)
    let any_non_original = formats.iter().any(|f| *f != Format::Original);
    let mut ffmpeg = remux::find_ffmpeg(args.ffmpeg.as_deref())?;
    if ffmpeg.is_none() && any_non_original && args.download_ffmpeg {
        let client = reqwest::Client::builder()
            .user_agent(DEFAULT_UA)
            .build()
            .context("Failed to build HTTP client")?;
        ui.stage("Downloading ffmpeg…");
        match remux::download_ffmpeg(&client, ui).await {
            Ok(p) => ffmpeg = Some(p),
            Err(e) => ui.log(
                LogLevel::Warn,
                &format!("Automatic ffmpeg download failed: {e:#} (original format and fMP4-to-MP4 copy still work)"),
            ),
        }
    }
    match &ffmpeg {
        Some(p) => ui.log(LogLevel::Info, &format!("ffmpeg: {}", p.display())),
        None => ui.log(
            LogLevel::Info,
            "ffmpeg: not found (original and fMP4-to-MP4 copy still work; other formats need ffmpeg)",
        ),
    }

    let mut produced: HashSet<PathBuf> = HashSet::new();
    let mut failures = 0usize;
    for (idx, url) in urls.iter().enumerate() {
        if urls.len() > 1 {
            ui.log(
                LogLevel::Info,
                &format!("===== Video {}/{} =====", idx + 1, urls.len()),
            );
        }
        match process_target(
            &args,
            url,
            &formats,
            &out_mode,
            ffmpeg.as_deref(),
            ui,
            &mut produced,
        )
        .await
        {
            Ok(()) => {}
            Err(e) => {
                failures += 1;
                ui.log(LogLevel::Error, &format!("{}: {e:#}", short_url(url)));
            }
        }
    }
    if failures > 0 {
        bail!("{failures} video(s) failed");
    }
    ui.log(LogLevel::Ok, "All done");
    Ok(())
}

fn collect_urls(args: &Args) -> Result<Vec<String>> {
    let mut urls: Vec<String> = args.urls.clone();
    if let Some(path) = &args.urls_file {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read URL file {}", path.display()))?;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            urls.push(line.to_string());
        }
    }
    let mut out: Vec<String> = Vec::new();
    for raw in urls {
        let mut u = raw.trim().trim_matches('"').trim().to_string();
        if u.is_empty() {
            continue;
        }
        if u.starts_with("//") {
            u = format!("https:{u}");
        } else if !u.contains("://") {
            u = format!("https://{u}");
        }
        if !out.contains(&u) {
            out.push(u);
        }
    }
    Ok(out)
}

fn decide_out_mode(args: &Args, targets: usize, formats: usize) -> Result<OutMode> {
    let Some(out) = &args.out else {
        return Ok(OutMode::Dir(PathBuf::from(".")));
    };
    let s = out.to_string_lossy();
    let trailing = s.ends_with('/') || s.ends_with('\\');
    if out.is_dir() || trailing {
        return Ok(OutMode::Dir(out.clone()));
    }
    if out.is_file() {
        if targets == 1 && formats == 1 {
            return Ok(OutMode::SingleFile(out.clone()));
        }
        bail!(
            "--out points to an existing file, but multiple videos or formats were requested; use a folder: {}",
            out.display()
        );
    }
    if targets == 1 && formats == 1 && out.extension().is_some() {
        return Ok(OutMode::SingleFile(out.clone()));
    }
    if (targets > 1 || formats > 1) && out.extension().is_some() {
        bail!(
            "--out must be a folder when processing multiple videos or formats: {}",
            out.display()
        );
    }
    Ok(OutMode::Dir(out.clone()))
}

fn normalize_out_mode(out_mode: &mut OutMode, formats: &[Format], ui: &dyn Ui) {
    if let OutMode::SingleFile(p) = out_mode {
        if formats.len() == 1 {
            let f = formats[0];
            if f != Format::Original {
                let expected = f.extension("mp4");
                let actual = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if actual != expected {
                    let newp = p.with_extension(&expected);
                    ui.log(
                        LogLevel::Warn,
                        &format!(
                            "Output file extension{} does not match format {}; using {} instead",
                            if actual.is_empty() {
                                " (none)".to_string()
                            } else {
                                format!(" .{actual}")
                            },
                            f.label(),
                            newp.display()
                        ),
                    );
                    *p = newp;
                }
            }
        }
    }
}

async fn ensure_output_ready(out_mode: &OutMode) -> Result<()> {
    match out_mode {
        OutMode::Dir(d) => tokio::fs::create_dir_all(d)
            .await
            .with_context(|| format!("Failed to create output folder {}", d.display()))?,
        OutMode::SingleFile(p) => {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    tokio::fs::create_dir_all(parent)
                        .await
                        .with_context(|| format!("Failed to create output folder {}", parent.display()))?;
                }
            }
        }
    }
    Ok(())
}

fn is_media_file_ext(ext: &str) -> bool {
    matches!(
        ext,
        "mp4" | "m4v" | "mov" | "mkv" | "ts" | "m2ts" | "mts" | "m4a" | "mp3" | "aac" | "flac"
            | "wav" | "webm" | "flv"
    )
}

fn parse_target(raw: &str, args: &Args) -> Result<Target> {
    let raw = raw.trim();
    let url = Url::parse(raw).with_context(|| format!("Invalid URL: {raw}"))?;
    let host = url
        .host_str()
        .ok_or_else(|| anyhow!("URL has no host name: {raw}"))?
        .to_ascii_lowercase();
    let mut origin = format!("{}://{}", url.scheme(), host);
    if let Some(port) = url.port() {
        origin.push_str(&format!(":{port}"));
    }
    let mut query: HashMap<String, String> = HashMap::new();
    for (k, v) in url.query_pairs() {
        query.insert(k.to_string(), v.to_string());
    }
    let ext = format::source_ext_from_url(raw);
    let path_lower = url.path().to_ascii_lowercase();
    let is_m3u8 = path_lower.ends_with(".m3u8");
    let is_media_file = ext.as_deref().map(is_media_file_ext).unwrap_or(false);
    let direct = if is_m3u8 {
        Some(DirectKind::M3u8)
    } else if is_media_file {
        Some(DirectKind::File)
    } else {
        None
    };
    let app_id = args
        .app_id
        .clone()
        .or_else(|| query.get("app_id").cloned())
        .unwrap_or_default()
        .trim()
        .to_string();
    let alive_id = args
        .alive_id
        .clone()
        .or_else(|| query.get("id").cloned())
        .or_else(|| query.get("alive_id").cloned())
        .unwrap_or_default()
        .trim()
        .to_string();
    if direct.is_none() && (app_id.is_empty() || alive_id.is_empty()) {
        bail!(
            "Unrecognized URL: a page URL needs app_id and id (or --app-id / --alive-id); a direct media link must end in .m3u8 or a media file extension"
        );
    }
    Ok(Target {
        url: raw.to_string(),
        origin,
        host,
        app_id,
        alive_id,
        direct,
        direct_ext: ext,
    })
}

fn is_builtin_url(url: &str, args: &Args) -> bool {
    if args.app_id.is_some() || args.alive_id.is_some() {
        return true;
    }
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let path = parsed.path().to_ascii_lowercase();
    if path.ends_with(".m3u8") {
        return true;
    }
    if let Some(ext) = format::source_ext_from_url(url) {
        if ext != "m3u8" && is_media_file_ext(&ext) {
            return true;
        }
    }
    let mut has_app = false;
    let mut has_id = false;
    for (k, v) in parsed.query_pairs() {
        if k == "app_id" && !v.is_empty() {
            has_app = true;
        }
        if (k == "id" || k == "alive_id") && !v.is_empty() {
            has_id = true;
        }
    }
    has_app && has_id
}

async fn process_target(
    args: &Args,
    url: &str,
    formats: &[Format],
    out_mode: &OutMode,
    ffmpeg: Option<&Path>,
    ui: &dyn Ui,
    produced: &mut HashSet<PathBuf>,
) -> Result<()> {
    if args.ytdlp && !args.no_ytdlp {
        return process_ytdlp(args, url, formats, out_mode, ffmpeg, ui, produced).await;
    }
    if !args.no_ytdlp && !is_builtin_url(url, args) {
        return process_ytdlp(args, url, formats, out_mode, ffmpeg, ui, produced).await;
    }
    let target = match parse_target(url, args) {
        Ok(t) => t,
        Err(e) => {
            if args.no_ytdlp {
                return Err(e);
            }
            ui.log(
                LogLevel::Info,
                &format!("Built-in parser rejected this URL; trying yt-dlp: {e:#}"),
            );
            return process_ytdlp(args, url, formats, out_mode, ffmpeg, ui, produced).await;
        }
    };
    let cookie = cookie::load_cookie(args, &target.host)?;
    let user_agent = args
        .user_agent
        .clone()
        .unwrap_or_else(|| DEFAULT_UA.to_string());
    let client = Ctx::new_client(&user_agent)?;
    let debug_dir = if args.debug {
        let name = if target.alive_id.is_empty() {
            format!("direct-{}", direct_id(&target.url))
        } else {
            sanitize_filename(&target.alive_id)
        };
        Some(
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join("web-video-downloader-debug")
                .join(name),
        )
    } else {
        None
    };
    let ctx = Ctx {
        client,
        origin: target.origin.clone(),
        host: target.host.clone(),
        app_id: target.app_id.clone(),
        alive_id: target.alive_id.clone(),
        cookie,
        user_agent,
        debug_dir,
    };
    if ctx.cookie.is_none() && target.direct.is_none() {
        ui.log(
            LogLevel::Warn,
            "No cookie provided; the API will fail if login is required (use --cookie / --cookie-file, or a saved profile in the TUI)",
        );
    }
    match target.direct {
        Some(DirectKind::File) => {
            process_direct_file(args, &ctx, &target, formats, out_mode, ffmpeg, ui, produced).await
        }
        Some(DirectKind::M3u8) => {
            process_direct_m3u8(args, &ctx, &target, formats, out_mode, ffmpeg, ui, produced).await
        }
        None => {
            process_live_page(args, &ctx, &target, formats, out_mode, ffmpeg, ui, produced).await
        }
    }
}

fn direct_id(url: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    format!("{:08x}", (h.finish() & 0xffff_ffff) as u32)
}

fn absolutize_url(origin: &str, raw: &str) -> String {
    let raw = raw.trim();
    if raw.starts_with("http://") || raw.starts_with("https://") || raw.starts_with("data:") {
        raw.to_string()
    } else if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        format!("{}/{}", origin.trim_end_matches('/'), raw.trim_start_matches('/'))
    }
}

fn url_stem(url: &str) -> String {
    let parsed = Url::parse(url).ok();
    let seg = parsed
        .as_ref()
        .and_then(|u| u.path_segments())
        .and_then(|s| s.last())
        .unwrap_or("");
    let stem = seg.rsplit_once('.').map(|(a, _)| a).unwrap_or(seg);
    let lower = stem.to_ascii_lowercase();
    if stem.is_empty()
        || matches!(
            lower.as_str(),
            "index" | "master" | "playlist" | "main" | "prog_index" | "variant"
        )
    {
        parsed
            .as_ref()
            .and_then(|u| u.host_str())
            .unwrap_or("video")
            .to_string()
    } else {
        stem.to_string()
    }
}

fn print_candidates(candidates: &[Candidate], ui: &dyn Ui) {
    ui.log(
        LogLevel::Info,
        &format!("Found {} replay lines / qualities:", candidates.len()),
    );
    for (i, c) in candidates.iter().enumerate() {
        ui.log(
            LogLevel::Info,
            &format!(
                "  #{i}  {}  [{}]  {}",
                c.quality_label(),
                c.source,
                short_url(&c.url)
            ),
        );
    }
}

fn print_variants(variants: &[Variant], ui: &dyn Ui) {
    ui.log(
        LogLevel::Info,
        &format!("Found {} video variants:", variants.len()),
    );
    for v in variants {
        ui.log(
            LogLevel::Info,
            &format!("  #{}  {}  {}", v.index, v.label(), short_url(&v.url)),
        );
    }
}

fn media_summary(m: &MediaPlaylist) -> String {
    format!(
        "{} segments, about {}, {}, {}",
        m.segments.len(),
        human_duration(m.total_duration),
        if m.encrypted {
            "AES-128 encrypted"
        } else {
            "not encrypted"
        },
        if m.uses_map {
            "fMP4/CMAF container"
        } else {
            "MPEG-TS container"
        }
    )
}

/// Drop the duplicate original format when the source already has that extension.
fn effective_formats(formats: &[Format], source_ext: &str) -> Vec<Format> {
    let has_same = formats
        .iter()
        .any(|f| *f != Format::Original && f.extension(source_ext) == source_ext);
    let mut out: Vec<Format> = Vec::new();
    for f in formats {
        if has_same && *f == Format::Original {
            continue;
        }
        if !out.contains(f) {
            out.push(*f);
        }
    }
    out
}

fn unique_path_against(path: &Path, produced: &HashSet<PathBuf>) -> PathBuf {
    if !path.exists() && !produced.contains(path) {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("video");
    let ext = path.extension().and_then(|s| s.to_str());
    for i in 1..10000u32 {
        let name = match ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        let p = parent.join(name);
        if !p.exists() && !produced.contains(&p) {
            return p;
        }
    }
    path.to_path_buf()
}

enum OutputChoice {
    Skip,
    Write(PathBuf),
}

fn choose_output(
    out_mode: &OutMode,
    base: &str,
    fmt: Format,
    source_ext: &str,
    produced: &HashSet<PathBuf>,
    force: bool,
) -> OutputChoice {
    match out_mode {
        OutMode::SingleFile(p) => {
            if p.exists() && !produced.contains(p) && !force {
                OutputChoice::Skip
            } else {
                OutputChoice::Write(p.clone())
            }
        }
        OutMode::Dir(dir) => {
            let ext = fmt.extension(source_ext);
            let candidate = dir.join(format!("{base}.{ext}"));
            if produced.contains(&candidate) {
                OutputChoice::Write(unique_path_against(&candidate, produced))
            } else if candidate.exists() && !force {
                OutputChoice::Skip
            } else {
                OutputChoice::Write(candidate)
            }
        }
    }
}

fn all_outputs_exist(
    formats: &[Format],
    source_ext: &str,
    out_mode: &OutMode,
    base: &str,
    produced: &HashSet<PathBuf>,
    force: bool,
) -> bool {
    if force || formats.is_empty() {
        return false;
    }
    formats.iter().all(|fmt| {
        let ext = fmt.extension(source_ext);
        match out_mode {
            OutMode::Dir(d) => {
                let p = d.join(format!("{base}.{ext}"));
                p.exists() && !produced.contains(&p)
            }
            OutMode::SingleFile(p) => p.exists() && !produced.contains(p),
        }
    })
}

fn describe_outputs(
    formats: &[Format],
    source_ext: &str,
    out_mode: &OutMode,
    base: &str,
) -> String {
    formats
        .iter()
        .map(|f| match out_mode {
            OutMode::SingleFile(p) => p.display().to_string(),
            OutMode::Dir(d) => d
                .join(format!("{base}.{}", f.extension(source_ext)))
                .display()
                .to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn parts_dir_for(out_mode: &OutMode, base: &str, id: &str) -> PathBuf {
    match out_mode {
        OutMode::SingleFile(p) => {
            let parent = p.parent().unwrap_or_else(|| Path::new("."));
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("video");
            parent.join(format!("{stem}.{id}.parts"))
        }
        OutMode::Dir(d) => d.join(format!("{base}.{id}.parts")),
    }
}

async fn copy_or_move(src: &Path, dst: &Path, allow_move: bool) -> Result<()> {
    if dst.exists() {
        let _ = tokio::fs::remove_file(dst).await;
    }
    if allow_move {
        if tokio::fs::rename(src, dst).await.is_ok() {
            return Ok(());
        }
    }
    tokio::fs::copy(src, dst)
        .await
        .with_context(|| format!("Failed to copy {} to {}", src.display(), dst.display()))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn write_outputs(
    args: &Args,
    formats: &[Format],
    source_ext: &str,
    merged: &Path,
    base: &str,
    out_mode: &OutMode,
    ffmpeg: Option<&Path>,
    ui: &dyn Ui,
    produced: &mut HashSet<PathBuf>,
    allow_move: bool,
) -> Result<()> {
    for fmt in formats {
        let path = match choose_output(out_mode, base, *fmt, source_ext, produced, args.force) {
            OutputChoice::Skip => {
                let p = match out_mode {
                    OutMode::SingleFile(p) => p.clone(),
                    OutMode::Dir(d) => d.join(format!("{base}.{}", fmt.extension(source_ext))),
                };
                ui.log(
                    LogLevel::Info,
                    &format!("Already exists, skipping {}: {}", fmt.label(), p.display()),
                );
                continue;
            }
            OutputChoice::Write(p) => p,
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await.ok();
            }
        }
        if args.force && path.exists() {
            let _ = tokio::fs::remove_file(&path).await;
        }
        let can_copy = match fmt {
            Format::Original => true,
            Format::Mp4 => matches!(source_ext, "mp4" | "m4v") && ffmpeg.is_none(),
            Format::Ts => source_ext == "ts",
            _ => false,
        };
        if can_copy {
            ui.stage(&format!("Writing {}: {}", fmt.label(), path.display()));
            copy_or_move(merged, &path, allow_move).await?;
        } else {
            let ff = ffmpeg.ok_or_else(|| {
                anyhow!(
                    "ffmpeg is required to output {} (not found; pass --ffmpeg or use --download-ffmpeg)",
                    fmt.label()
                )
            })?;
            ui.stage(&format!("Remuxing to {}: {}", fmt.label(), path.display()));
            match remux::remux(ff, merged, &path, *fmt).await {
                Ok(()) => {}
                Err(e) if *fmt == Format::Mp4 && matches!(source_ext, "mp4" | "m4v") => {
                    ui.log(
                        LogLevel::Warn,
                        &format!("ffmpeg remux failed; copying the fMP4 directly instead: {e:#}"),
                    );
                    copy_or_move(merged, &path, allow_move).await?;
                }
                Err(e) => return Err(e),
            }
        }
        produced.insert(path.clone());
        ui.log(
            LogLevel::Ok,
            &format!("Wrote {}: {}", fmt.label(), path.display()),
        );
    }
    Ok(())
}

async fn fetch_playlist(
    ctx: &Ctx,
    url: &str,
    _ui: &dyn Ui,
    debug_name: &str,
) -> Result<Playlist> {
    let (text, final_url) = ctx
        .get_text(url, ctx.media_headers(None), 2)
        .await
        .with_context(|| format!("Failed to fetch playlist: {}", short_url(url)))?;
    ctx.save_debug(debug_name, text.as_bytes()).await;
    hls::parse_playlist(&text, final_url.as_str())
        .with_context(|| format!("Failed to parse playlist: {}", short_url(url)))
}

async fn fetch_media_playlist(
    ctx: &Ctx,
    url: &str,
    args: &Args,
    ui: &dyn Ui,
) -> Result<MediaPlaylist> {
    let mut current = url.to_string();
    for depth in 0..4 {
        let parsed = fetch_playlist(ctx, &current, ui, &format!("playlist_{depth}.m3u8")).await?;
        match parsed {
            Playlist::Master(variants) => {
                if args.list || args.debug {
                    print_variants(&variants, ui);
                }
                let idx = hls::select_variant(&variants, &args.quality)?;
                ui.log(
                    LogLevel::Info,
                    &format!("Selected variant: {}", variants[idx].label()),
                );
                current = variants[idx].url.clone();
            }
            Playlist::Media(m) => return Ok(m),
        }
    }
    bail!("Playlist nesting is too deep")
}

async fn process_live_page(
    args: &Args,
    ctx: &Ctx,
    target: &Target,
    formats: &[Format],
    out_mode: &OutMode,
    ffmpeg: Option<&Path>,
    ui: &dyn Ui,
    produced: &mut HashSet<PathBuf>,
) -> Result<()> {
    ui.stage("Fetching replay info…");
    let (candidates, logs, page_opt) = api::resolve_candidates(ctx).await;
    if candidates.is_empty() {
        let mut msg = String::from("Could not get a replay URL.\nAttempts:\n");
        for l in &logs {
            msg.push_str(&format!("  - {}: {}\n", l.source, l.result));
        }
        msg.push_str(
            "Hint: check that the cookie's ko_token is valid and unexpired; an empty list can also mean the live has not ended or the replay is not ready yet.",
        );
        bail!("{msg}");
    }
    if args.list {
        print_candidates(&candidates, ui);
        return Ok(());
    }
    let page: Option<PageInfo> = match page_opt {
        Some(p) => Some(p),
        None => api::fetch_page_info(ctx).await.ok(),
    };
    let idx = api::choose_candidate(&candidates, &args.quality)?;
    let chosen = &candidates[idx];
    ui.log(
        LogLevel::Info,
        &format!(
            "Selected quality: {} ({})",
            chosen.quality_label(),
            chosen.source
        ),
    );
    let chosen_url = absolutize_url(&ctx.origin, &chosen.url);

    let title_raw = args
        .title
        .clone()
        .or_else(|| page.as_ref().and_then(|p| p.title.clone()))
        .unwrap_or_default();
    let base_raw = if title_raw.trim().is_empty() {
        target.alive_id.clone()
    } else {
        title_raw
    };
    let base = sanitize_filename(&base_raw);

    if let Some(ext) = format::source_ext_from_url(&chosen_url) {
        if is_media_file_ext(&ext) {
            ui.log(
                LogLevel::Info,
                &format!("The replay is a direct file (.{ext}); downloading it directly"),
            );
            return process_direct_url(
                args,
                ctx,
                &chosen_url,
                &ext,
                &base,
                &target.alive_id,
                formats,
                out_mode,
                ffmpeg,
                ui,
                produced,
            )
            .await;
        }
    }

    let media = fetch_media_playlist(ctx, &chosen_url, args, ui).await?;
    ui.log(
        LogLevel::Info,
        &format!("Playlist: {}", media_summary(&media)),
    );
    download_hls_media(
        ctx,
        &media,
        args,
        formats,
        out_mode,
        ffmpeg,
        ui,
        produced,
        &base,
        &target.alive_id,
    )
    .await
}

async fn process_direct_m3u8(
    args: &Args,
    ctx: &Ctx,
    target: &Target,
    formats: &[Format],
    out_mode: &OutMode,
    ffmpeg: Option<&Path>,
    ui: &dyn Ui,
    produced: &mut HashSet<PathBuf>,
) -> Result<()> {
    let base_raw = args
        .title
        .clone()
        .unwrap_or_else(|| url_stem(&target.url));
    let base = sanitize_filename(&base_raw);

    let first = fetch_playlist(ctx, &target.url, ui, "playlist.m3u8").await?;
    if args.list {
        match first {
            Playlist::Master(variants) => print_variants(&variants, ui),
            Playlist::Media(m) => ui.log(
                LogLevel::Info,
                &format!("Playlist: {}", media_summary(&m)),
            ),
        }
        return Ok(());
    }
    let media = match first {
        Playlist::Media(m) => m,
        Playlist::Master(_) => fetch_media_playlist(ctx, &target.url, args, ui).await?,
    };
    ui.log(
        LogLevel::Info,
        &format!("Playlist: {}", media_summary(&media)),
    );
    download_hls_media(
        ctx,
        &media,
        args,
        formats,
        out_mode,
        ffmpeg,
        ui,
        produced,
        &base,
        &direct_id(&target.url),
    )
    .await
}

async fn process_direct_file(
    args: &Args,
    ctx: &Ctx,
    target: &Target,
    formats: &[Format],
    out_mode: &OutMode,
    ffmpeg: Option<&Path>,
    ui: &dyn Ui,
    produced: &mut HashSet<PathBuf>,
) -> Result<()> {
    let ext = target
        .direct_ext
        .clone()
        .unwrap_or_else(|| "mp4".to_string());
    if args.list {
        ui.log(
            LogLevel::Info,
            &format!(
                "Direct media file: {} (.{ext})",
                short_url(&target.url)
            ),
        );
        return Ok(());
    }
    let base_raw = args
        .title
        .clone()
        .unwrap_or_else(|| url_stem(&target.url));
    let base = sanitize_filename(&base_raw);
    process_direct_url(
        args,
        ctx,
        &target.url,
        &ext,
        &base,
        &direct_id(&target.url),
        formats,
        out_mode,
        ffmpeg,
        ui,
        produced,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn process_direct_url(
    args: &Args,
    ctx: &Ctx,
    url: &str,
    source_ext: &str,
    base: &str,
    id: &str,
    formats: &[Format],
    out_mode: &OutMode,
    ffmpeg: Option<&Path>,
    ui: &dyn Ui,
    produced: &mut HashSet<PathBuf>,
) -> Result<()> {
    let eff_formats = effective_formats(formats, source_ext);
    if args.dry_run {
        ui.log(
            LogLevel::Info,
            &format!("[dry-run] Direct download .{source_ext}: {}", short_url(url)),
        );
        ui.log(
            LogLevel::Info,
            &format!(
                "[dry-run] Planned outputs: {}",
                describe_outputs(&eff_formats, source_ext, out_mode, base)
            ),
        );
        return Ok(());
    }
    if all_outputs_exist(
        &eff_formats,
        source_ext,
        out_mode,
        base,
        produced,
        args.force,
    ) {
        ui.log(
            LogLevel::Info,
            "All outputs already exist; skipping (use --force to re-download)",
        );
        return Ok(());
    }
    if eff_formats
        .iter()
        .any(|f| f.needs_ffmpeg(source_ext))
        && ffmpeg.is_none()
    {
        bail!(
            "Format {} needs ffmpeg, but ffmpeg was not found. Install ffmpeg, pass --ffmpeg, use --download-ffmpeg, or switch to --format original",
            eff_formats
                .iter()
                .filter(|f| f.needs_ffmpeg(source_ext))
                .map(|f| f.label())
                .collect::<Vec<_>>()
                .join(" / ")
        );
    }
    let parts_dir = parts_dir_for(out_mode, base, id);
    tokio::fs::create_dir_all(&parts_dir)
        .await
        .with_context(|| format!("Failed to create temporary folder {}", parts_dir.display()))?;
    let source_path = parts_dir.join(format!("source.{source_ext}"));
    if args.force {
        let _ = tokio::fs::remove_file(&source_path).await;
    }
    ui.stage(&format!("Downloading .{source_ext} file…"));
    let n = download::download_direct(ctx, url, &source_path, args.retries, ui)
        .await
        .with_context(|| format!("Download failed: {}", short_url(url)))?;
    ui.log(
        LogLevel::Ok,
        &format!("Downloaded: {}", human_bytes(n)),
    );
    let allow_move = eff_formats.len() == 1 && !args.keep_parts;
    write_outputs(
        args,
        &eff_formats,
        source_ext,
        &source_path,
        base,
        out_mode,
        ffmpeg,
        ui,
        produced,
        allow_move,
    )
    .await?;
    if !args.keep_parts {
        let _ = tokio::fs::remove_dir_all(&parts_dir).await;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_hls_media(
    ctx: &Ctx,
    media: &MediaPlaylist,
    args: &Args,
    formats: &[Format],
    out_mode: &OutMode,
    ffmpeg: Option<&Path>,
    ui: &dyn Ui,
    produced: &mut HashSet<PathBuf>,
    base: &str,
    id: &str,
) -> Result<()> {
    let planned_ext = if media.uses_map { "mp4" } else { "ts" };
    let planned_formats = effective_formats(formats, planned_ext);
    if args.dry_run {
        ui.log(
            LogLevel::Info,
            &format!(
                "[dry-run] Planned outputs: {}",
                describe_outputs(&planned_formats, planned_ext, out_mode, base)
            ),
        );
        return Ok(());
    }
    if all_outputs_exist(
        &planned_formats,
        planned_ext,
        out_mode,
        base,
        produced,
        args.force,
    ) {
        ui.log(
            LogLevel::Info,
            "All outputs already exist; skipping (use --force to re-download)",
        );
        return Ok(());
    }
    if planned_formats
        .iter()
        .any(|f| f.needs_ffmpeg(planned_ext))
        && ffmpeg.is_none()
    {
        bail!(
            "Format {} needs ffmpeg, but ffmpeg was not found. Install ffmpeg, pass --ffmpeg, use --download-ffmpeg, or switch to --format original",
            planned_formats
                .iter()
                .filter(|f| f.needs_ffmpeg(planned_ext))
                .map(|f| f.label())
                .collect::<Vec<_>>()
                .join(" / ")
        );
    }

    let parts_dir = parts_dir_for(out_mode, base, id);
    tokio::fs::create_dir_all(&parts_dir)
        .await
        .with_context(|| format!("Failed to create temporary folder {}", parts_dir.display()))?;

    ui.stage("Fetching keys and initialization segments…");
    let prepared = download::prepare(ctx, media, &parts_dir, args.force).await?;
    let total = if args.max_segments > 0 {
        prepared.jobs.len().min(args.max_segments)
    } else {
        prepared.jobs.len()
    };
    if args.max_segments > 0 && args.max_segments < prepared.jobs.len() {
        ui.log(
            LogLevel::Warn,
            &format!("Downloading only the first {total} segments (test mode; the output will be incomplete)"),
        );
    }
    let label = format!("Downloading segments ({base})");
    let count = download::download_all(
        ctx,
        &prepared,
        &parts_dir,
        args.concurrency,
        args.retries,
        args.max_segments,
        args.force,
        ui,
        &label,
    )
    .await?;
    let jobs = &prepared.jobs[..count];
    let is_fmp4 = download::detect_fmp4(&parts_dir, jobs).await?;
    let source_ext = if is_fmp4 { "mp4" } else { "ts" };
    let eff_formats = effective_formats(formats, source_ext);
    let merged = parts_dir.join(if is_fmp4 {
        "merged.mp4"
    } else {
        "merged.ts"
    });
    ui.stage("Merging segments…");
    let bytes = download::concat_jobs(&prepared, jobs, &parts_dir, &merged, is_fmp4).await?;
    ui.log(
        LogLevel::Ok,
        &format!(
            "Merged segments: {} ({})",
            human_bytes(bytes),
            if is_fmp4 { "fMP4" } else { "MPEG-TS" }
        ),
    );
    let allow_move = eff_formats.len() == 1 && !args.keep_parts;
    write_outputs(
        args,
        &eff_formats,
        source_ext,
        &merged,
        base,
        out_mode,
        ffmpeg,
        ui,
        produced,
        allow_move,
    )
    .await?;
    if !args.keep_parts {
        let _ = tokio::fs::remove_dir_all(&parts_dir).await;
    }
    Ok(())
}
fn file_ext_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp4")
        .to_ascii_lowercase()
}

async fn process_ytdlp(
    args: &Args,
    url: &str,
    formats: &[Format],
    out_mode: &OutMode,
    ffmpeg: Option<&Path>,
    ui: &dyn Ui,
    produced: &mut HashSet<PathBuf>,
) -> Result<()> {
    let mut ytdlp_bin = ytdlp::find_ytdlp(args.ytdlp_path.as_deref())?;
    // Auto-download yt-dlp when missing (opt out with --no-ytdlp or by setting
    // WEB_VIDEO_DOWNLOADER_NO_YTDLP_AUTO=1).
    let auto_download = !matches!(
        std::env::var("WEB_VIDEO_DOWNLOADER_NO_YTDLP_AUTO").as_deref(),
        Ok("1") | Ok("true") | Ok("yes")
    );
    if ytdlp_bin.is_none() && (args.download_ytdlp || auto_download) {
        let client = reqwest::Client::builder()
            .user_agent(DEFAULT_UA)
            .build()
            .context("Failed to build HTTP client")?;
        ytdlp_bin = Some(ytdlp::download_ytdlp(&client, ui).await?);
    }
    let Some(ytdlp_bin) = ytdlp_bin else {
        bail!(
            "yt-dlp is required for this URL but was not found. Place yt-dlp.exe next to this program, pass --ytdlp-path, or use --download-ytdlp."
        );
    };
    ui.log(LogLevel::Info, &format!("yt-dlp: {}", ytdlp_bin.display()));

    let host = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_string()))
        .unwrap_or_default();
    let cookie = cookie::load_cookie(args, &host)?;
    let info = ytdlp::probe(
        &ytdlp_bin,
        ffmpeg,
        url,
        cookie.as_deref(),
        args.ytdlp_playlist,
        ui,
    )
    .await
    .map_err(|e| anyhow!("{e}"))?;

    let site = info.site();
    let title = args
        .title
        .clone()
        .unwrap_or_else(|| info.display_title());
    let base = crate::util::sanitize_human_filename(&title);
    let duration = info
        .duration
        .map(human_duration)
        .unwrap_or_else(|| "?".to_string());
    ui.log(
        LogLevel::Info,
        &format!("Site: {} · title: {} · duration: {}", site, title, duration),
    );

    if args.list {
        let text = ytdlp::list_formats(
            &ytdlp_bin,
            ffmpeg,
            url,
            cookie.as_deref(),
            args.ytdlp_playlist,
        )
        .await?;
        ui.data(&text);
        return Ok(());
    }

    let audio_only = formats.iter().all(|f| f.is_audio_only());
    let custom = args.ytdlp_format.clone();
    let selection = if custom.is_none() {
        if audio_only {
            Some(ytdlp::Selection {
                video: None,
                audio: Some(ytdlp::select_audio(&info)?),
                kind: "audio",
            })
        } else {
            let sel = ytdlp::select_formats(&info, &args.quality)?;
            // Separate video+audio needs ffmpeg to merge. Without ffmpeg, fall
            // back to a progressive (combined) format when one is available.
            if sel.video.is_some() && sel.audio.is_some() && ffmpeg.is_none() {
                if let Some(combined) = ytdlp::select_combined(&info, &args.quality) {
                    ui.log(
                        LogLevel::Warn,
                        "ffmpeg not found; using a combined format that needs no merging",
                    );
                    Some(combined)
                } else {
                    Some(sel)
                }
            } else {
                Some(sel)
            }
        }
    } else {
        None
    };
    let selector = selection.as_ref().map(ytdlp::selector_for);
    let shown = custom
        .clone()
        .or_else(|| selector.clone())
        .unwrap_or_else(|| "best".to_string());
    ui.log(LogLevel::Info, &format!("Selected format: {shown}"));

    let planned_ext = if audio_only { "m4a" } else { "mp4" };
    if args.dry_run {
        let planned = effective_formats(formats, planned_ext);
        ui.log(
            LogLevel::Info,
            &format!(
                "[dry-run] Planned outputs: {}",
                describe_outputs(&planned, planned_ext, out_mode, &base)
            ),
        );
        return Ok(());
    }

    let id = if args.ytdlp_playlist {
        "ytdlp-playlist".to_string()
    } else if info.id.is_empty() {
        direct_id(url)
    } else {
        info.id.clone()
    };
    let parts_dir = parts_dir_for(out_mode, &base, &format!("ytdlp-{id}"));
    tokio::fs::create_dir_all(&parts_dir)
        .await
        .with_context(|| format!("Failed to create temporary folder {}", parts_dir.display()))?;

    let mut attempts: Vec<String> = Vec::new();
    if custom.is_none() {
        if let Some(s) = &selector {
            attempts.push(s.clone());
        }
        for alt in ytdlp::fallback_selectors(&info, &args.quality) {
            if !attempts.contains(&alt) {
                attempts.push(alt);
            }
        }
    }
    if attempts.is_empty() {
        attempts.push(custom.clone().unwrap_or_else(|| "best".to_string()));
    }
    let mut files: Vec<PathBuf> = Vec::new();
    let mut last_error: Option<anyhow::Error> = None;
    for (i, attempt_selector) in attempts.iter().enumerate() {
        if i > 0 {
            ui.log(
                LogLevel::Warn,
                &format!("Retrying with a different format: {attempt_selector}"),
            );
            let _ = tokio::fs::remove_dir_all(&parts_dir).await;
            tokio::fs::create_dir_all(&parts_dir).await.ok();
        }
        match ytdlp::download(
            &ytdlp_bin,
            ffmpeg,
            url,
            cookie.as_deref(),
            Some(attempt_selector),
            if custom.is_some() { custom.as_deref() } else { None },
            &parts_dir,
            args.ytdlp_playlist,
            if i + 1 == attempts.len() { args.retries } else { 0 },
            ui,
        )
        .await
        {
            Ok(f) if !f.is_empty() => {
                files = f;
                last_error = None;
                break;
            }
            Ok(_) => {
                last_error = Some(anyhow!("yt-dlp reported success but produced no files"));
            }
            Err(e) => {
                last_error = Some(e);
            }
        }
    }
    if files.is_empty() {
        let err = last_error
            .map(|e| format!("{e:#}"))
            .unwrap_or_else(|| "yt-dlp download failed".to_string());
        bail!("yt-dlp download failed: {}: {err}", short_url(url));
    }
    if files.is_empty() {
        bail!("yt-dlp reported success but produced no files");
    }

    for file in &files {
        let source_ext = file_ext_of(file);
        let file_base = if files.len() == 1 {
            base.clone()
        } else {
            crate::util::sanitize_human_filename(
                file.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("video"),
            )
        };
        let eff = effective_formats(formats, &source_ext);
        let allow_move = eff.len() == 1 && !args.keep_parts;
        write_outputs(
            args,
            &eff,
            &source_ext,
            file,
            &file_base,
            out_mode,
            ffmpeg,
            ui,
            produced,
            allow_move,
        )
        .await?;
    }
    if !args.keep_parts {
        let _ = tokio::fs::remove_dir_all(&parts_dir).await;
    }
    Ok(())
}
