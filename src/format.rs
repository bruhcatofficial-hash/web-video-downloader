use crate::cli::Args;
use anyhow::{anyhow, Result};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Mp4,
    Mkv,
    Mov,
    Ts,
    Original,
    M4a,
    Mp3,
}

impl Format {
    pub fn label(&self) -> &'static str {
        match self {
            Format::Mp4 => "MP4",
            Format::Mkv => "MKV",
            Format::Mov => "MOV",
            Format::Ts => "MPEG-TS",
            Format::Original => "Original (no conversion)",
            Format::M4a => "M4A audio",
            Format::Mp3 => "MP3 audio",
        }
    }

    /// source_ext is the original container: "ts" or "mp4" for HLS, URL extension for direct files.
    pub fn extension(&self, source_ext: &str) -> String {
        match self {
            Format::Mp4 => "mp4".into(),
            Format::Mkv => "mkv".into(),
            Format::Mov => "mov".into(),
            Format::Ts => "ts".into(),
            Format::M4a => "m4a".into(),
            Format::Mp3 => "mp3".into(),
            Format::Original => source_ext.to_ascii_lowercase(),
        }
    }

    pub fn needs_ffmpeg(&self, source_ext: &str) -> bool {
        match self {
            Format::Original => false,
            Format::Mp4 => !matches!(source_ext, "mp4" | "m4v"),
            Format::Mkv | Format::Mov | Format::M4a | Format::Mp3 => true,
            Format::Ts => source_ext != "ts",
        }
    }

    pub fn is_audio_only(&self) -> bool {
        matches!(self, Format::M4a | Format::Mp3)
    }

    pub fn from_token(token: &str) -> Option<Self> {
        let t = token.trim().to_ascii_lowercase();
        match t.as_str() {
            "mp4" | "m4v" | "mp4v" => Some(Format::Mp4),
            "mkv" | "matroska" | "webm" => Some(Format::Mkv),
            "mov" | "qt" => Some(Format::Mov),
            "ts" | "mpegts" | "m2ts" | "mts" => Some(Format::Ts),
            "original" | "orig" | "none" | "raw" | "no-convert" | "noconvert" => Some(Format::Original),
            "m4a" | "aac" | "ipod" => Some(Format::M4a),
            "mp3" => Some(Format::Mp3),
            _ => None,
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        let e = ext.trim_start_matches('.').to_ascii_lowercase();
        match e.as_str() {
            "mp4" | "m4v" => Some(Format::Mp4),
            "mkv" => Some(Format::Mkv),
            "mov" => Some(Format::Mov),
            "ts" | "m2ts" | "mts" => Some(Format::Ts),
            "m4a" => Some(Format::M4a),
            "mp3" => Some(Format::Mp3),
            _ => None,
        }
    }

    pub fn help_list() -> &'static str {
        "mp4, mkv, mov, ts, m4a, mp3, original"
    }

    /// Name used with --format.
    pub fn token(&self) -> &'static str {
        match self {
            Format::Mp4 => "mp4",
            Format::Mkv => "mkv",
            Format::Mov => "mov",
            Format::Ts => "ts",
            Format::Original => "original",
            Format::M4a => "m4a",
            Format::Mp3 => "mp3",
        }
    }
}

/// Formats offered in the TUI, in menu order.
pub fn tui_formats() -> [Format; 7] {
    [
        Format::Mp4,
        Format::Mkv,
        Format::Mov,
        Format::Ts,
        Format::M4a,
        Format::Mp3,
        Format::Original,
    ]
}

/// Short menu label for the TUI.
pub fn tui_label(f: Format) -> &'static str {
    match f {
        Format::Mp4 => "MP4 (video)",
        Format::Mkv => "MKV (video)",
        Format::Mov => "MOV (video)",
        Format::Ts => "MPEG-TS (video)",
        Format::M4a => "M4A (audio only)",
        Format::Mp3 => "MP3 (audio only)",
        Format::Original => "Original (no conversion)",
    }
}

/// Resolve --format / --no-convert / --keep-ts; fall back to the --out extension, then mp4.
pub fn requested_formats(args: &Args, single_target: bool) -> Result<Vec<Format>> {
    let mut list: Vec<Format> = Vec::new();
    for raw in &args.format {
        for token in raw.split(',') {
            let t = token.trim();
            if t.is_empty() {
                continue;
            }
            let f = Format::from_token(t).ok_or_else(|| {
                anyhow!("Unsupported format \"{t}\" (available: {})", Format::help_list())
            })?;
            if !list.contains(&f) {
                list.push(f);
            }
        }
    }
    let explicit = !list.is_empty();

    if args.no_convert {
        if explicit {
            eprintln!("[!] --no-convert was specified; ignoring --format and keeping the original format");
        }
        if args.keep_ts && !list.contains(&Format::Original) {
            // Nothing extra to do: the original format already is TS
        }
        return Ok(vec![Format::Original]);
    }

    if list.is_empty() {
        if args.keep_ts {
            list.push(Format::Original);
        } else if single_target {
            if let Some(out) = &args.out {
                if let Some(ext) = out.extension().and_then(|s| s.to_str()) {
                    if let Some(f) = Format::from_extension(ext) {
                        list.push(f);
                    }
                }
            }
        }
        if list.is_empty() {
            list.push(Format::Mp4);
        }
    }
    if args.keep_ts && !list.contains(&Format::Original) {
        list.push(Format::Original);
    }
    for f in &list {
        if f.is_audio_only() {
            // Audio formats need ffmpeg; checked at run time.
        }
    }
    Ok(list)
}

/// Guess the extension of a direct file from the URL path.
pub fn source_ext_from_url(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let name = parsed.path_segments()?.last()?;
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    if ext.is_empty() {
        None
    } else {
        Some(ext)
    }
}