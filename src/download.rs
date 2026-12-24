use crate::api::Ctx;
use crate::hls::{MapSpec, MediaPlaylist, Segment};
use crate::ui::Ui;
use crate::util::{backoff_ms, human_bytes, short_url};
use aes::Aes128;
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use cbc::Decryptor;
use cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use futures::stream::{self, StreamExt, TryStreamExt};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone)]
pub struct Job {
    pub segment: Segment,
    pub map_id: Option<usize>,
}

pub struct Prepared {
    pub jobs: Vec<Job>,
    pub map_paths: Vec<PathBuf>,
    pub keys: HashMap<String, [u8; 16]>,
}

fn iv_from_sequence(seq: u64) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[8..16].copy_from_slice(&seq.to_be_bytes());
    iv
}

fn decrypt_block(data: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> Result<Vec<u8>> {
    if data.is_empty() {
        bail!("Segment is empty");
    }
    if data.len() % 16 != 0 {
        bail!("Ciphertext length {} is not a multiple of 16; the key or IV may be wrong", data.len());
    }
    let mut buf = data.to_vec();
    let dec = Decryptor::<Aes128>::new(key.into(), iv.into());
    let plain = dec
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|e| anyhow!("AES-128-CBC decryption failed (wrong key or IV?): {e:?}"))?;
    Ok(plain.to_vec())
}

fn key_from_bytes(bytes: &[u8]) -> Result<[u8; 16]> {
    if bytes.len() == 16 {
        let mut key = [0u8; 16];
        key.copy_from_slice(bytes);
        return Ok(key);
    }
    if bytes.len() <= 256 {
        let text = String::from_utf8_lossy(bytes).trim().to_string();
        if text.len() == 32 && text.chars().all(|c| c.is_ascii_hexdigit()) {
            let raw = hex::decode(&text).map_err(|e| anyhow!("Failed to hex-decode the key: {e}"))?;
            if raw.len() == 16 {
                let mut key = [0u8; 16];
                key.copy_from_slice(&raw);
                return Ok(key);
            }
        }
        if text.len() == 16 && text.is_ascii() {
            let mut key = [0u8; 16];
            key.copy_from_slice(text.as_bytes());
            return Ok(key);
        }
        let mut padded = text.trim_end_matches('=').to_string();
        while padded.len() % 4 != 0 {
            padded.push('=');
        }
        if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(padded.as_bytes()) {
            if raw.len() == 16 {
                let mut key = [0u8; 16];
                key.copy_from_slice(&raw);
                return Ok(key);
            }
        }
    }
    bail!("Invalid AES-128 key length ({} bytes received)", bytes.len())
}

fn percent_decode(input: &str) -> Vec<u8> {
    let b = input.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

async fn fetch_key(ctx: &Ctx, uri: &str) -> Result<[u8; 16]> {
    if let Some(rest) = uri.strip_prefix("data:") {
        let (meta, data) = rest
            .split_once(',')
            .ok_or_else(|| anyhow!("Malformed data: URI key"))?;
        let raw = if meta.to_ascii_lowercase().contains(";base64") {
            let mut padded = data.trim().trim_end_matches('=').to_string();
            while padded.len() % 4 != 0 {
                padded.push('=');
            }
            base64::engine::general_purpose::STANDARD
                .decode(padded.as_bytes())
                .map_err(|e| anyhow!("Failed to Base64-decode the data: URI key: {e}"))?
        } else {
            percent_decode(data)
        };
        return key_from_bytes(&raw);
    }
    let bytes = ctx
        .get_bytes(uri, ctx.media_headers(None), 4)
        .await
        .with_context(|| format!("Failed to fetch AES-128 key: {}", short_url(uri)))?;
    key_from_bytes(&bytes)
}

async fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    tokio::fs::write(&tmp, data)
        .await
        .with_context(|| format!("Failed to write temporary file {}", tmp.display()))?;
    if tokio::fs::metadata(path).await.is_ok() {
        let _ = tokio::fs::remove_file(path).await;
    }
    tokio::fs::rename(&tmp, path)
        .await
        .with_context(|| format!("Failed to move temporary file to {}", path.display()))?;
    Ok(())
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// Download keys and initialization segments, and build one job per segment.
pub async fn prepare(
    ctx: &Ctx,
    playlist: &MediaPlaylist,
    parts_dir: &Path,
    force: bool,
) -> Result<Prepared> {
    std::fs::create_dir_all(parts_dir)
        .with_context(|| format!("Failed to create temporary directory {}", parts_dir.display()))?;

    // Collect every key URI (segment keys and init-segment keys)
    let mut key_uris: Vec<String> = Vec::new();
    let mut add_key = |k: &Option<crate::hls::KeySpec>| {
        if let Some(k) = k {
            if let Some(uri) = &k.uri {
                if !key_uris.contains(uri) {
                    key_uris.push(uri.clone());
                }
            }
        }
    };
    for seg in &playlist.segments {
        add_key(&seg.key);
        if let Some(map) = &seg.map {
            add_key(&map.key);
        }
    }
    let mut keys: HashMap<String, [u8; 16]> = HashMap::new();
    for uri in &key_uris {
        let key = fetch_key(ctx, uri)
            .await
            .with_context(|| format!("Failed to fetch AES-128 key: {}", short_url(uri)))?;
        keys.insert(uri.clone(), key);
    }

    // Build the map list, each segment's map index, and the first sequence per map
    let mut maps: Vec<MapSpec> = Vec::new();
    let mut map_first_seq: Vec<u64> = Vec::new();
    let mut jobs: Vec<Job> = Vec::with_capacity(playlist.segments.len());
    for seg in &playlist.segments {
        let mut map_id = None;
        if let Some(map) = &seg.map {
            let found = maps
                .iter()
                .position(|m| m.uri == map.uri && m.byterange == map.byterange && m.key == map.key);
            let id = match found {
                Some(i) => i,
                None => {
                    maps.push(map.clone());
                    map_first_seq.push(seg.sequence);
                    maps.len() - 1
                }
            };
            map_id = Some(id);
        }
        jobs.push(Job {
            segment: seg.clone(),
            map_id,
        });
    }

    // Download and decrypt initialization segments
    let mut map_paths: Vec<PathBuf> = Vec::with_capacity(maps.len());
    for (i, map) in maps.iter().enumerate() {
        let path = parts_dir.join(format!("init-{i:03}.dat"));
        if !(force || file_len(&path) == 0) {
            map_paths.push(path);
            continue;
        }
        let range = map
            .byterange
            .as_ref()
            .map(|b| (b.offset, b.offset.saturating_add(b.length).saturating_sub(1)));
        let bytes = ctx
            .get_bytes(&map.uri, ctx.media_headers(range), 4)
            .await
            .with_context(|| format!("Failed to download initialization segment: {}", short_url(&map.uri)))?;
        if let Some(br) = &map.byterange {
            if bytes.len() as u64 != br.length {
                bail!(
                    "Initialization segment length mismatch: expected {}, got {}",
                    br.length,
                    bytes.len()
                );
            }
        }
        let plain: Vec<u8> = if let Some(key_spec) = &map.key {
            let uri = key_spec
                .uri
                .as_ref()
                .ok_or_else(|| anyhow!("Initialization segment is encrypted but has no key URI"))?;
            let key = keys
                .get(uri)
                .ok_or_else(|| anyhow!("Initialization segment key not found"))?;
            let iv = key_spec
                .iv
                .unwrap_or_else(|| iv_from_sequence(*map_first_seq.get(i).unwrap_or(&0)));
            decrypt_block(&bytes, key, &iv)
                .with_context(|| format!("Failed to decrypt initialization segment init-{i:03}"))?
        } else {
            bytes.to_vec()
        };
        write_atomic(&path, &plain).await?;
        map_paths.push(path);
    }

    Ok(Prepared {
        jobs,
        map_paths,
        keys,
    })
}

#[allow(clippy::too_many_arguments)]
async fn download_one(
    ctx: &Ctx,
    job: &Job,
    keys: &HashMap<String, [u8; 16]>,
    parts_dir: &Path,
    force: bool,
    retries: usize,
    bytes_done: &AtomicU64,
    ui: &dyn Ui,
) -> Result<()> {
    let path = parts_dir.join(format!("seg-{:06}.dat", job.segment.index));
    if !force && file_len(&path) > 0 {
        ui.progress_inc(1, "");
        return Ok(());
    }
    let range = job
        .segment
        .byterange
        .as_ref()
        .map(|b| (b.offset, b.offset.saturating_add(b.length).saturating_sub(1)));
    let headers = ctx.media_headers(range);
    let mut last_err = String::new();
    for attempt in 0..=retries {
        match ctx.get_bytes(&job.segment.url, headers.clone(), 0).await {
            Ok(bytes) => {
                let plain: Vec<u8> = if let Some(key_spec) = &job.segment.key {
                    let uri = key_spec
                        .uri
                        .as_ref()
                        .ok_or_else(|| anyhow!("Segment is encrypted but has no key URI"))?;
                    let key = keys.get(uri).ok_or_else(|| anyhow!("Segment key not found"))?;
                    let iv = key_spec
                        .iv
                        .unwrap_or_else(|| iv_from_sequence(job.segment.sequence));
                    decrypt_block(&bytes, key, &iv)
                        .with_context(|| format!("Failed to decrypt segment #{}", job.segment.index + 1))?
                } else {
                    bytes.to_vec()
                };
                if let Some(br) = &job.segment.byterange {
                    if job.segment.key.is_none() && plain.len() as u64 != br.length {
                        bail!(
                            "Segment #{} length mismatch: expected {}, got {}",
                            job.segment.index + 1,
                            br.length,
                            plain.len()
                        );
                    }
                }
                write_atomic(&path, &plain)
                    .await
                    .with_context(|| format!("Failed to write segment #{}", job.segment.index + 1))?;
                let total = bytes_done.fetch_add(plain.len() as u64, Ordering::Relaxed)
                    + plain.len() as u64;
                ui.progress_inc(1, &format!("downloaded {}", human_bytes(total)));
                return Ok(());
            }
            Err(e) => {
                last_err = format!("{e:#}");
                if attempt < retries {
                    tokio::time::sleep(Duration::from_millis(backoff_ms(attempt))).await;
                }
            }
        }
    }
    Err(anyhow!(
        "Segment #{}/{} failed to download: {}",
        job.segment.index + 1,
        job.segment.sequence,
        last_err
    ))
}

/// Download all segments in parallel. Returns the number actually used.
#[allow(clippy::too_many_arguments)]
pub async fn download_all(
    ctx: &Ctx,
    prepared: &Prepared,
    parts_dir: &Path,
    concurrency: usize,
    retries: usize,
    max_segments: usize,
    force: bool,
    ui: &dyn Ui,
    label: &str,
) -> Result<usize> {
    let mut jobs: Vec<Job> = prepared.jobs.clone();
    if max_segments > 0 && max_segments < jobs.len() {
        jobs.truncate(max_segments);
    }
    let total_jobs = jobs.len();
    ui.progress_begin(label, total_jobs as u64);
    let bytes_done = AtomicU64::new(0);
    let bytes_done_ref: &AtomicU64 = &bytes_done;
    let keys = &prepared.keys;
    let concurrency = concurrency.max(1);
    let stream = stream::iter(jobs.into_iter().map(|job| {
        let ctx = ctx.clone();
        async move {
            download_one(
                &ctx,
                &job,
                keys,
                parts_dir,
                force,
                retries,
                bytes_done_ref,
                ui,
            )
            .await
        }
    }));
    let result = stream
        .buffer_unordered(concurrency)
        .try_collect::<Vec<()>>()
        .await;
    match result {
        Ok(_) => {
            let msg = format!(
                "Segments downloaded: {}",
                human_bytes(bytes_done.load(Ordering::Relaxed))
            );
            ui.progress_finish(&msg);
            Ok(total_jobs)
        }
        Err(e) => {
            ui.progress_finish("Segment download failed");
            Err(e)
        }
    }
}

async fn append_file(
    path: &Path,
    writer: &mut tokio::io::BufWriter<tokio::fs::File>,
) -> Result<u64> {
    let mut f = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("Failed to open {}", path.display()))?;
    let n = tokio::io::copy(&mut f, writer).await?;
    Ok(n)
}

/// Concatenate segments in order, inserting init segments between fMP4 maps.
pub async fn concat_jobs(
    prepared: &Prepared,
    jobs: &[Job],
    parts_dir: &Path,
    out: &Path,
    is_fmp4: bool,
) -> Result<u64> {
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).ok();
        }
    }
    let file = tokio::fs::File::create(out)
        .await
        .with_context(|| format!("Failed to create {}", out.display()))?;
    let mut writer = tokio::io::BufWriter::with_capacity(1024 * 1024, file);
    let mut last_map: Option<usize> = None;
    let mut total = 0u64;
    for job in jobs {
        if is_fmp4 {
            if let Some(id) = job.map_id {
                if last_map != Some(id) {
                    let map_path = prepared
                        .map_paths
                        .get(id)
                        .ok_or_else(|| anyhow!("Initialization segment #{id} not found"))?;
                    total += append_file(map_path, &mut writer).await?;
                    last_map = Some(id);
                }
            }
        }
        let seg_path = parts_dir.join(format!("seg-{:06}.dat", job.segment.index));
        total += append_file(&seg_path, &mut writer).await?;
    }
    writer.flush().await?;
    let inner = writer.into_inner();
    inner.sync_all().await.ok();
    Ok(total)
}

async fn read_head(path: &Path) -> Result<Vec<u8>> {
    let mut f = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("Failed to open {}", path.display()))?;
    let mut buf = vec![0u8; 64];
    let n = f.read(&mut buf).await?;
    buf.truncate(n);
    Ok(buf)
}

/// Detect MPEG-TS vs fMP4 from the first segment's bytes.
pub async fn detect_fmp4(parts_dir: &Path, jobs: &[Job]) -> Result<bool> {
    let Some(first) = jobs.first() else {
        return Ok(false);
    };
    let path = parts_dir.join(format!("seg-{:06}.dat", first.segment.index));
    let head = read_head(&path).await?;
    if head.first() == Some(&0x47) {
        return Ok(false);
    }
    if head
        .windows(4)
        .any(|w| w == b"ftyp" || w == b"styp" || w == b"moof" || w == b"sidx")
    {
        return Ok(true);
    }
    // If unknown, treat as fMP4 when EXT-X-MAP exists, otherwise TS
    Ok(first.segment.map.is_some())
}

/// Download a single file directly (for example a .mp4 replay).
pub async fn download_direct(
    ctx: &Ctx,
    url: &str,
    path: &Path,
    retries: usize,
    ui: &dyn Ui,
) -> Result<u64> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).ok();
        }
    }
    let mut last_err = String::new();
    for attempt in 0..=retries {
        match ctx.client.get(url).headers(ctx.media_headers(None)).send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    let ct = resp
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if ct.contains("text/html") {
                        bail!("{} returned HTML; the login may have expired or the signature may be stale", short_url(url));
                    }
                    let total = resp.content_length();
                    ui.progress_begin("Direct download", total.unwrap_or(0));
                    let result: Result<u64> = async {
                        let mut file = tokio::fs::File::create(path)
                            .await
                            .with_context(|| format!("Failed to create {}", path.display()))?;
                        let mut stream = resp.bytes_stream();
                        let mut n = 0u64;
                        let mut pending = 0u64;
                        while let Some(chunk) = stream.next().await {
                            let chunk = chunk.context("Failed while reading the download stream")?;
                            if n == 0 && crate::api::looks_like_html(&chunk) {
                                bail!(
                                    "{} returned HTML; the login may have expired or the signature may be stale",
                                    short_url(url)
                                );
                            }
                            file.write_all(&chunk).await?;
                            n += chunk.len() as u64;
                            pending += chunk.len() as u64;
                            if pending >= 1024 * 1024 {
                                ui.progress_inc(
                                    pending,
                                    &format!("downloaded {}", human_bytes(n)),
                                );
                                pending = 0;
                            }
                        }
                        if pending > 0 {
                            ui.progress_inc(pending, &format!("downloaded {}", human_bytes(n)));
                        }
                        file.flush().await?;
                        Ok(n)
                    }
                    .await;
                    match result {
                        Ok(n) => {
                            ui.progress_finish(&format!("Download complete: {}", human_bytes(n)));
                            return Ok(n);
                        }
                        Err(e) => {
                            ui.progress_finish("Download failed");
                            last_err = format!("{e:#}");
                        }
                    }
                } else {
                    let code = status.as_u16();
                    let body = resp.text().await.unwrap_or_default();
                    if code == 401 || code == 403 {
                        bail!(
                            "HTTP {code}: {} refused access (the signature may be stale)",
                            short_url(url)
                        );
                    }
                    last_err = format!("HTTP {code} {}", crate::util::preview(&body, 200));
                    if !(status.is_server_error() || code == 429 || code == 408) {
                        bail!("Download failed: {last_err}");
                    }
                }
            }
            Err(e) => last_err = format!("{e}"),
        }
        if attempt < retries {
            tokio::time::sleep(Duration::from_millis(backoff_ms(attempt))).await;
        }
    }
    bail!("Failed to download {}: {last_err}", short_url(url))
}
