use std::path::{Path, PathBuf};

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0usize;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{} {}", n, UNITS[0])
    } else {
        format!("{:.2} {}", v, UNITS[i])
    }
}

pub fn human_duration(secs: f64) -> String {
    let total = if secs.is_finite() && secs > 0.0 { secs.round() as u64 } else { 0 };
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Collapse to one line and truncate for error messages.
pub fn preview(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (i, ch) in one.chars().enumerate() {
        if i >= max {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Hide the query string so signed tokens do not fill the screen.
pub fn short_url(u: &str) -> String {
    match url::Url::parse(u) {
        Ok(url) => {
            let mut s = String::new();
            if let Some(host) = url.host_str() {
                s.push_str(host);
            }
            s.push_str(url.path());
            if url.query().is_some() {
                s.push_str("?…");
            }
            if s.is_empty() {
                preview(u, 120)
            } else {
                s
            }
        }
        Err(_) => preview(u, 120),
    }
}

/// Strip characters Windows forbids in filenames and avoid reserved names.
pub fn sanitize_filename(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => out.push('_'),
            c if c.is_control() => {}
            // Word joiners, BOMs, bidi controls, variation selectors, emoji
            // presentation chars and replacement-like invisible marks all
            // produce filenames that look blank/broken in Explorer.
            c if is_invisible(c) => {}
            c if is_emoji_like(c) => out.push('_'),
            c => out.push(c),
        }
    }
    let trim = |s: &str| -> String {
        s.trim()
            .trim_end_matches(|c| c == ' ' || c == '.')
            .to_string()
    };
    let mut out = trim(&out);
    if out.is_empty() {
        out = "video".to_string();
    }
    let limited: String = out.chars().take(120).collect();
    let limited = trim(&limited);
    let limited = if limited.is_empty() { "video".to_string() } else { limited };

    let upper = limited.to_ascii_uppercase();
    let bad_prefix = upper.len() == 4
        && (upper.starts_with("COM") || upper.starts_with("LPT"))
        && upper.as_bytes()[3].is_ascii_digit();
    let reserved = matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6"
            | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6"
            | "LPT7" | "LPT8" | "LPT9"
    );
    if reserved || bad_prefix {
        format!("_{limited}")
    } else {
        limited
    }
}

/// If the file exists, return name (1).mp4, name (2).mp4, ...
pub fn unique_output_path(path: &Path) -> PathBuf {
    if !path.exists() {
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
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
}

/// Parse strings like "1920x1080", "1280*720", or "1080p".
pub fn parse_resolution(s: &str) -> Option<(u32, u32)> {
    let t = s
        .trim()
        .to_ascii_lowercase()
        .replace(['×', '*'], "x");
    let t = t.replace(' ', "");
    if let Some((a, b)) = t.split_once('x') {
        let w = a.chars().filter(|c| c.is_ascii_digit()).collect::<String>();
        let h = b.chars().filter(|c| c.is_ascii_digit()).collect::<String>();
        if !w.is_empty() && !h.is_empty() {
            if let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
        }
    }
    if let Some(h) = t.strip_suffix('p') {
        if let Ok(h) = h.parse::<u32>() {
            if h > 0 {
                return Some((0, h));
            }
        }
    }
    None
}

/// Parse a 0x-prefixed hex string into a 16-byte IV.
pub fn parse_hex_iv(s: &str) -> Option<[u8; 16]> {
    let t = s.trim();
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    let only_hex: String = t.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if only_hex.is_empty() {
        return None;
    }
    let padded = format!("{:0>32}", only_hex);
    let padded = &padded[padded.len().saturating_sub(32)..];
    let bytes = hex::decode(padded).ok()?;
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&bytes);
    Some(iv)
}

pub fn backoff_ms(attempt: usize) -> u64 {
    let base = 400u64.saturating_mul(1u64 << attempt.min(6));
    let jitter = rand::random::<u64>() % 250;
    (base + jitter).min(8000)
}

/// Invisible formatting characters that make filenames look empty or broken.
fn is_invisible(c: char) -> bool {
    if c.is_control() {
        return true;
    }
    matches!(
        c as u32,
        0x00AD
            | 0x00A0
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFE0E
            | 0xFE0F
            | 0xFFFC
            | 0xFFFD
    )
}

/// Emoji / pictographic codepoints that Windows Explorer and many players
/// render as blank boxes or mojibake in filenames.
fn is_emoji_like(c: char) -> bool {
    let cp = c as u32;
    (0x1F000..=0x1FAFF).contains(&cp)
        || (0x2600..=0x27BF).contains(&cp)
        || (0x2B00..=0x2BFF).contains(&cp)
        || (0xFE00..=0xFE0F).contains(&cp)
        || (0x1F1E6..=0x1F1FF).contains(&cp)
        || matches!(cp, 0x00A9 | 0x00AE | 0x203C | 0x2049 | 0x2122 | 0x2139 | 0x2194..=0x2199 | 0x21A9 | 0x21AA | 0x231A..=0x231B | 0x23E9..=0x23FA | 0x24C2 | 0x25AA | 0x25AB | 0x25B6 | 0x25C0 | 0x25FB..=0x25FE | 0x2934 | 0x2935 | 0x2B05..=0x2B07 | 0x2B1B | 0x2B1C | 0x2B50 | 0x2B55 | 0x3030 | 0x303D | 0x3297 | 0x3299)
}

/// Remove emoji-like characters from a filename candidate.
pub fn sanitize_human_filename(input: &str) -> String {
    let cleaned: String = input.chars().filter(|c| !is_emoji_like(*c)).collect();
    sanitize_filename(&cleaned)
}
