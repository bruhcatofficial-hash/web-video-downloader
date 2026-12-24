use crate::util::{parse_hex_iv, parse_resolution};
use anyhow::{anyhow, bail, Context, Result};
use std::cmp::Reverse;
use std::collections::HashMap;
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySpec {
    pub method: String,
    pub uri: Option<String>,
    pub iv: Option<[u8; 16]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteRange {
    pub length: u64,
    pub offset: u64,
    pub has_offset: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapSpec {
    pub uri: String,
    pub key: Option<KeySpec>,
    pub byterange: Option<ByteRange>,
}

#[derive(Debug, Clone)]
pub struct Segment {
    pub index: usize,
    pub sequence: u64,
    pub url: String,
    pub duration: f64,
    pub key: Option<KeySpec>,
    pub map: Option<MapSpec>,
    pub byterange: Option<ByteRange>,
}

#[derive(Debug, Clone)]
pub struct MediaPlaylist {
    pub url: String,
    pub segments: Vec<Segment>,
    pub total_duration: f64,
    pub target_duration: Option<f64>,
    pub endlist: bool,
    pub encrypted: bool,
    pub uses_map: bool,
}

#[derive(Debug, Clone)]
pub struct Variant {
    pub index: usize,
    pub url: String,
    pub bandwidth: u64,
    pub width: u32,
    pub height: u32,
    pub codecs: String,
    pub name: String,
    pub frame_rate: Option<f64>,
}

impl Variant {
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.name.is_empty() {
            parts.push(self.name.clone());
        }
        if self.width > 0 && self.height > 0 {
            parts.push(format!("{}x{}", self.width, self.height));
        }
        if self.bandwidth > 0 {
            parts.push(format!("~{:.2} Mbps", self.bandwidth as f64 / 1_000_000.0));
        }
        if !self.codecs.is_empty() {
            parts.push(self.codecs.clone());
        }
        if parts.is_empty() {
            "Unspecified".to_string()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Debug, Clone)]
pub enum Playlist {
    Master(Vec<Variant>),
    Media(MediaPlaylist),
}

/// Parse an HLS attribute list, handling commas inside quotes.
pub fn parse_attrs(input: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            let key = input[key_start..i].trim().to_ascii_uppercase();
            if !key.is_empty() {
                out.entry(key).or_insert_with(String::new);
            }
            if i < bytes.len() && bytes[i] == b',' {
                i += 1;
            }
            continue;
        }
        let key = input[key_start..i].trim().to_ascii_uppercase();
        i += 1; // '='
        if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let value_start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                }
                i += 1;
            }
            let value = input[value_start..i].replace("\\\"", "\"").replace("\\\\", "\\");
            if i < bytes.len() {
                i += 1; // closing quote
            }
            out.insert(key, value);
        } else {
            let value_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            out.insert(key, input[value_start..i].trim().to_string());
        }
    }
    out
}

fn resolve_uri(base: &Url, reference: &str) -> Result<String> {
    let reference = reference.trim();
    if reference.starts_with("data:") {
        return Ok(reference.to_string());
    }
    let joined = base
        .join(reference)
        .with_context(|| format!("Failed to resolve URL in playlist: {reference}"))?;
    Ok(joined.to_string())
}

fn parse_byterange(value: &str) -> Option<ByteRange> {
    let value = value.trim().trim_matches('"');
    let (len_str, off_str) = match value.split_once('@') {
        Some((a, b)) => (a, Some(b)),
        None => (value, None),
    };
    let length = len_str.trim().parse::<u64>().ok()?;
    let offset = off_str.and_then(|s| s.trim().parse::<u64>().ok());
    Some(ByteRange {
        length,
        offset: offset.unwrap_or(0),
        has_offset: offset.is_some(),
    })
}

fn key_from_attrs(attrs: &HashMap<String, String>, base: &Url) -> Result<Option<KeySpec>> {
    let method = attrs
        .get("METHOD")
        .map(|s| s.trim().to_ascii_uppercase())
        .unwrap_or_default();
    if method.is_empty() || method == "NONE" {
        return Ok(None);
    }
    if method != "AES-128" {
        bail!("Unsupported HLS encryption METHOD={method} (possibly SAMPLE-AES / DRM)");
    }
    if let Some(kf) = attrs.get("KEYFORMAT") {
        if !kf.eq_ignore_ascii_case("identity") {
            bail!("Unsupported KEYFORMAT={kf} (possibly DRM / FairPlay)");
        }
    }
    let uri = match attrs.get("URI") {
        Some(u) if !u.trim().is_empty() => Some(resolve_uri(base, u)?),
        _ => bail!("EXT-X-KEY is missing URI"),
    };
    let iv = attrs.get("IV").and_then(|s| parse_hex_iv(s));
    Ok(Some(KeySpec { method, uri, iv }))
}

fn parse_master(text: &str, base: &Url) -> Result<Vec<Variant>> {
    let mut variants = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(raw) = lines.next() {
        let line = raw.trim();
        if !line.to_ascii_uppercase().starts_with("#EXT-X-STREAM-INF:") {
            continue;
        }
        let attr_text = line.split_once(':').map(|(_, b)| b).unwrap_or("");
        let attrs = parse_attrs(attr_text);
        // The next non-empty, non-comment line is the URI
        let mut uri_line: Option<String> = None;
        while let Some(next) = lines.peek() {
            let n = next.trim();
            if n.is_empty() {
                lines.next();
                continue;
            }
            if n.starts_with('#') {
                lines.next();
                continue;
            }
            uri_line = Some(n.to_string());
            lines.next();
            break;
        }
        let Some(uri_line) = uri_line else { continue };
        let url = resolve_uri(base, &uri_line)?;
        let bandwidth = attrs
            .get("BANDWIDTH")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let (width, height) = attrs
            .get("RESOLUTION")
            .and_then(|s| parse_resolution(s))
            .unwrap_or((0, 0));
        let codecs = attrs.get("CODECS").cloned().unwrap_or_default();
        let name = attrs.get("NAME").cloned().unwrap_or_default();
        let frame_rate = attrs.get("FRAME-RATE").and_then(|s| s.parse::<f64>().ok());
        variants.push(Variant {
            index: variants.len(),
            url,
            bandwidth,
            width,
            height,
            codecs,
            name,
            frame_rate,
        });
    }
    if variants.is_empty() {
        bail!("No #EXT-X-STREAM-INF variants found in the master playlist");
    }
    Ok(variants)
}

fn parse_media(text: &str, base: &Url, playlist_url: &str) -> Result<MediaPlaylist> {
    let mut segments: Vec<Segment> = Vec::new();
    let mut current_key: Option<KeySpec> = None;
    let mut current_map: Option<MapSpec> = None;
    let mut pending_duration: Option<f64> = None;
    let mut pending_byterange: Option<ByteRange> = None;
    let mut media_sequence: u64 = 0;
    let mut target_duration: Option<f64> = None;
    let mut total_duration = 0.0f64;
    let mut endlist = false;
    let mut last_end: HashMap<String, u64> = HashMap::new();

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("#EXT-X-MEDIA-SEQUENCE:") {
            if let Some(v) = line.split_once(':').and_then(|(_, b)| b.trim().parse::<u64>().ok()) {
                media_sequence = v;
            }
            continue;
        }
        if upper.starts_with("#EXT-X-TARGETDURATION:") {
            target_duration = line
                .split_once(':')
                .and_then(|(_, b)| b.trim().parse::<f64>().ok());
            continue;
        }
        if upper.starts_with("#EXT-X-KEY:") {
            let attr_text = line.split_once(':').map(|(_, b)| b).unwrap_or("");
            let attrs = parse_attrs(attr_text);
            current_key = key_from_attrs(&attrs, base)?;
            continue;
        }
        if upper.starts_with("#EXT-X-MAP:") {
            let attr_text = line.split_once(':').map(|(_, b)| b).unwrap_or("");
            let attrs = parse_attrs(attr_text);
            let Some(uri) = attrs.get("URI").filter(|u| !u.trim().is_empty()) else {
                bail!("EXT-X-MAP is missing URI");
            };
            let uri = resolve_uri(base, uri)?;
            let byterange = attrs.get("BYTERANGE").and_then(|s| parse_byterange(s));
            current_map = Some(MapSpec {
                uri,
                key: current_key.clone(),
                byterange,
            });
            continue;
        }
        if upper.starts_with("#EXT-X-BYTERANGE:") {
            pending_byterange = line.split_once(':').and_then(|(_, b)| parse_byterange(b));
            continue;
        }
        if upper.starts_with("#EXTINF:") {
            let v = line
                .split_once(':')
                .map(|(_, b)| b)
                .unwrap_or("")
                .split(',')
                .next()
                .unwrap_or("")
                .trim();
            pending_duration = v.parse::<f64>().ok();
            continue;
        }
        if upper.starts_with("#EXT-X-ENDLIST") {
            endlist = true;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        // URI line
        let Some(duration) = pending_duration.take() else {
            // No matching EXTINF; ignore (possibly a stray line)
            continue;
        };
        let url = resolve_uri(base, line)?;
        let mut byterange = pending_byterange.take();
        if let Some(br) = &mut byterange {
            // With no offset, continue right after the previous range for the same URL
            let start = if br.has_offset {
                br.offset
            } else {
                *last_end.get(&url).unwrap_or(&0)
            };
            br.offset = start;
            br.has_offset = true;
            last_end.insert(url.clone(), start.saturating_add(br.length));
        }
        let index = segments.len();
        segments.push(Segment {
            index,
            sequence: media_sequence + index as u64,
            url,
            duration,
            key: current_key.clone(),
            map: current_map.clone(),
            byterange,
        });
        total_duration += duration;
    }

    if segments.is_empty() {
        bail!("No media segments in the playlist (it may be an empty live playlist or the replay is not ready)");
    }
    let encrypted = segments.iter().any(|s| s.key.is_some());
    let uses_map = segments.iter().any(|s| s.map.is_some());
    Ok(MediaPlaylist {
        url: playlist_url.to_string(),
        segments,
        total_duration,
        target_duration,
        endlist,
        encrypted,
        uses_map,
    })
}

/// Parse m3u8 text. base_url must be the final playlist URL (after redirects).
pub fn parse_playlist(text: &str, base_url: &str) -> Result<Playlist> {
    let text = text.trim_start_matches('\u{feff}');
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        bail!("The playlist is empty");
    }
    if trimmed.starts_with('<') {
        bail!("The playlist response is HTML, not m3u8: {}", crate::util::preview(trimmed, 200));
    }
    if !trimmed.to_ascii_uppercase().contains("#EXTM3U") {
        bail!("Not a valid m3u8 (missing #EXTM3U): {}", crate::util::preview(trimmed, 200));
    }
    let base = Url::parse(base_url).with_context(|| format!("Failed to parse playlist URL: {base_url}"))?;
    if text.to_ascii_uppercase().contains("#EXT-X-STREAM-INF") {
        let variants = parse_master(text, &base)?;
        Ok(Playlist::Master(variants))
    } else {
        let media = parse_media(text, &base, base_url)?;
        Ok(Playlist::Media(media))
    }
}

/// Decide whether a variant has video (some master playlists omit RESOLUTION; use CODECS).
fn variant_has_video(v: &Variant) -> bool {
    if v.height > 0 || v.width > 0 {
        return true;
    }
    let c = v.codecs.to_ascii_lowercase();
    ["avc1", "avc3", "hvc1", "hev1", "vp09", "av01", "mp4v"]
        .iter()
        .any(|k| c.contains(k))
}

/// Select a master playlist variant for --quality.
pub fn select_variant(variants: &[Variant], quality: &str) -> Result<usize> {
    if variants.is_empty() {
        bail!("No selectable variants in the playlist");
    }
    let q = quality.trim().to_ascii_lowercase();
    if let Some(rest) = q.strip_prefix('#') {
        let idx = rest.parse::<usize>().map_err(|_| anyhow!("Invalid index: {quality}"))?;
        if idx >= variants.len() {
            bail!("Index {idx} is out of range ({} variants)", variants.len());
        }
        return Ok(idx);
    }
    let has_video = variants.iter().any(|v| variant_has_video(v));
    let indexes: Vec<usize> = (0..variants.len())
        .filter(|&i| !has_video || variant_has_video(&variants[i]))
        .collect();
    let key = |v: &Variant| (v.height, v.width, v.bandwidth);
    let pick = match q.as_str() {
        "" | "best" | "max" | "highest" => {
            indexes.iter().copied().max_by_key(|&i| key(&variants[i]))
        }
        "worst" | "min" | "lowest" => {
            indexes.iter().copied().min_by_key(|&i| key(&variants[i]))
        }
        other => {
            let target = other
                .strip_suffix('p')
                .unwrap_or(other)
                .parse::<u32>()
                .map_err(|_| anyhow!("Invalid --quality: {quality} (use best / worst / 720 / 1080p / #index)"))?;
            if indexes.iter().any(|&i| variants[i].height > 0) {
                indexes.iter().copied().min_by_key(|&i| {
                    let v = &variants[i];
                    let diff = (v.height as i64 - target as i64).abs();
                    (diff, Reverse(v.bandwidth))
                })
            } else {
                indexes.iter().copied().max_by_key(|&i| key(&variants[i]))
            }
        }
    };
    pick.ok_or_else(|| anyhow!("No variant matches --quality={quality}"))
}