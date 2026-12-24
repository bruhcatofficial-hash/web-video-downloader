use crate::format::Format;
use crate::ui::{LogLevel, Ui};
use anyhow::{anyhow, bail, Context, Result};
use futures::StreamExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncWriteExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn ffmpeg_ok(path: &Path) -> bool {
    let mut cmd = std::process::Command::new(path);
    cmd.arg("-version")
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

pub fn cached_ffmpeg_path() -> PathBuf {
    #[cfg(windows)]
    {
        cache_dir().join("ffmpeg.exe")
    }
    #[cfg(not(windows))]
    {
        cache_dir().join("ffmpeg")
    }
}

/// Find ffmpeg: --ffmpeg, FFMPEG env, next to the exe, PATH, then the cache.
pub fn find_ffmpeg(explicit: Option<&Path>) -> Result<Option<PathBuf>> {
    if let Some(p) = explicit {
        if ffmpeg_ok(p) {
            return Ok(Some(p.to_path_buf()));
        }
        bail!("Specified ffmpeg is not runnable: {}", p.display());
    }
    if let Ok(p) = std::env::var("FFMPEG") {
        if !p.trim().is_empty() {
            let p = PathBuf::from(p);
            if ffmpeg_ok(&p) {
                return Ok(Some(p));
            }
        }
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
    {
        for name in ["ffmpeg.exe", "ffmpeg"] {
            let p = dir.join(name);
            if p.is_file() && ffmpeg_ok(&p) {
                return Ok(Some(p));
            }
        }
    }
    for name in ["ffmpeg.exe", "ffmpeg"] {
        let p = PathBuf::from(name);
        if ffmpeg_ok(&p) {
            return Ok(Some(p));
        }
    }
    let cached = cached_ffmpeg_path();
    if cached.is_file() && ffmpeg_ok(&cached) {
        return Ok(Some(cached));
    }
    Ok(None)
}

fn tmp_path(output: &Path) -> PathBuf {
    let mut name = output
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("out")
        .to_string();
    name.push_str(".tmp");
    output.with_file_name(name)
}

fn ffmpeg_args(format: Format, input: &Path, output: &Path, encode_audio: bool) -> Result<Vec<String>> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-y".into(),
        "-i".into(),
        input.to_string_lossy().to_string(),
    ];
    match format {
        Format::Mp4 => {
            args.extend(
                [
                    "-map", "0:v:0?", "-map", "0:a:0?", "-dn", "-sn", "-c", "copy",
                    "-movflags", "+faststart", "-f", "mp4",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        }
        Format::Mkv => {
            args.extend(
                ["-map", "0:v:0?", "-map", "0:a:0?", "-dn", "-sn", "-c", "copy", "-f", "matroska"]
                    .iter()
                    .map(|s| s.to_string()),
            );
        }
        Format::Mov => {
            args.extend(
                [
                    "-map", "0:v:0?", "-map", "0:a:0?", "-dn", "-sn", "-c", "copy",
                    "-movflags", "+faststart", "-f", "mov",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        }
        Format::Ts => {
            args.extend(
                ["-map", "0:v:0?", "-map", "0:a:0?", "-dn", "-sn", "-c", "copy", "-f", "mpegts"]
                    .iter()
                    .map(|s| s.to_string()),
            );
        }
        Format::M4a => {
            if encode_audio {
                args.extend(
                    [
                        "-vn", "-map", "0:a:0?", "-c:a", "aac", "-b:a", "192k",
                        "-movflags", "+faststart", "-f", "ipod",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            } else {
                args.extend(
                    [
                        "-vn", "-map", "0:a:0?", "-c:a", "copy",
                        "-movflags", "+faststart", "-f", "ipod",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            }
        }
        Format::Mp3 => {
            args.extend(
                ["-vn", "-map", "0:a:0?", "-c:a", "libmp3lame", "-b:a", "192k", "-f", "mp3"]
                    .iter()
                    .map(|s| s.to_string()),
            );
        }
        Format::Original => bail!("original format must not call ffmpeg"),
    }
    args.push(output.to_string_lossy().to_string());
    Ok(args)
}

async fn run_ffmpeg(ffmpeg: &Path, args: &[String]) -> Result<()> {
    let mut cmd = tokio::process::Command::new(ffmpeg);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd
        .output()
        .await
        .with_context(|| format!("Failed to run ffmpeg: {}", ffmpeg.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<&str> = stderr.lines().collect();
        let start = lines.len().saturating_sub(15);
        bail!(
            "ffmpeg failed ({}):\n{}",
            output.status,
            lines[start..].join("\n")
        );
    }
    Ok(())
}

/// Remux or extract audio with ffmpeg. Write to .tmp, then rename.
pub async fn remux(ffmpeg: &Path, input: &Path, output: &Path, format: Format) -> Result<()> {
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await.ok();
        }
    }
    let tmp = tmp_path(output);
    let _ = tokio::fs::remove_file(&tmp).await;
    let args = ffmpeg_args(format, input, &tmp, false)?;
    let first = run_ffmpeg(ffmpeg, &args).await;
    if let Err(e) = first {
        let _ = tokio::fs::remove_file(&tmp).await;
        if format == Format::M4a {
            // Non-AAC audio cannot be copied; re-encode to AAC
            let args = ffmpeg_args(format, input, &tmp, true)?;
            run_ffmpeg(ffmpeg, &args)
                .await
                .with_context(|| format!("M4A conversion failed (audio copy also failed: {e:#})"))?;
        } else {
            return Err(e);
        }
    }
    if tokio::fs::metadata(output).await.is_ok() {
        let _ = tokio::fs::remove_file(output).await;
    }
    tokio::fs::rename(&tmp, output)
        .await
        .with_context(|| format!("Failed to rename temporary file to {}", output.display()))?;
    Ok(())
}

/// Download a static Windows ffmpeg build (gyan.dev essentials) when missing.
pub async fn download_ffmpeg(client: &reqwest::Client, ui: &dyn Ui) -> Result<PathBuf> {
    if !cfg!(windows) {
        bail!("Automatic ffmpeg download is only supported on Windows; install ffmpeg and pass --ffmpeg");
    }
    let target = cached_ffmpeg_path();
    if target.is_file() && ffmpeg_ok(&target) {
        return Ok(target);
    }
    let dir = cache_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .with_context(|| format!("Failed to create cache directory {}", dir.display()))?;
    let zip_path = dir.join("ffmpeg-download.zip");
    let _ = tokio::fs::remove_file(&zip_path).await;

    let url = std::env::var("WEB_VIDEO_DOWNLOADER_FFMPEG_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip".to_string()
        });
    ui.log(
        LogLevel::Info,
        &format!("ffmpeg not found; downloading about 120 MB once from {url}"),
    );
    let resp = client
        .get(&url)
        .send()
        .await
        .context("Failed to download ffmpeg")?;
    if !resp.status().is_success() {
        bail!("Failed to download ffmpeg: HTTP {}", resp.status());
    }
    let total = resp.content_length();
    ui.progress_begin("Downloading ffmpeg", total.unwrap_or(0));
    let mut file = tokio::fs::File::create(&zip_path)
        .await
        .with_context(|| format!("Failed to create {}", zip_path.display()))?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("Failed while reading the ffmpeg download stream")?;
        file.write_all(&chunk).await?;
        ui.progress_inc(chunk.len() as u64, "");
    }
    file.flush().await?;
    ui.progress_finish("ffmpeg downloaded");

    let zip_for_task = zip_path.clone();
    let target_for_task = target.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let file = std::fs::File::open(&zip_for_task)
            .with_context(|| format!("Failed to open {}", zip_for_task.display()))?;
        let mut archive = zip::ZipArchive::new(file).context("Failed to parse ffmpeg zip")?;
        let mut chosen: Option<usize> = None;
        for i in 0..archive.len() {
            if let Ok(entry) = archive.by_index(i) {
                let name = entry.name().to_string();
                let lower = name.to_ascii_lowercase();
                if lower.ends_with("/bin/ffmpeg.exe") {
                    chosen = Some(i);
                    break;
                }
                if lower == "ffmpeg.exe" || lower.ends_with("/ffmpeg.exe") {
                    if chosen.is_none() {
                        chosen = Some(i);
                    }
                }
            }
        }
        let idx = chosen.ok_or_else(|| anyhow!("ffmpeg.exe was not found in the downloaded zip"))?;
        let mut entry = archive.by_index(idx)?;
        let tmp = target_for_task.with_extension("exe.tmp");
        {
            let mut out = std::fs::File::create(&tmp)
                .with_context(|| format!("Failed to create {}", tmp.display()))?;
            std::io::copy(&mut entry, &mut out).context("Failed to extract ffmpeg.exe")?;
            out.sync_all().ok();
        }
        if target_for_task.exists() {
            let _ = std::fs::remove_file(&target_for_task);
        }
        std::fs::rename(&tmp, &target_for_task).context("Failed to install ffmpeg.exe")?;
        Ok(())
    })
    .await??;

    let _ = tokio::fs::remove_file(&zip_path).await;
    if !ffmpeg_ok(&target) {
        bail!("The downloaded ffmpeg is not runnable: {}", target.display());
    }
    ui.log(
        LogLevel::Ok,
        &format!("ffmpeg installed at: {}", target.display()),
    );
    Ok(target)
}