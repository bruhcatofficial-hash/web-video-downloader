use crate::cli::Args;
use anyhow::{Context, Result};
use std::time::{SystemTime, UNIX_EPOCH};

const COOKIE_ENV: [&str; 2] = ["WEB_VIDEO_DOWNLOADER_COOKIE", "XIAOE_COOKIE"];

pub fn load_cookie(args: &Args, host: &str) -> Result<Option<String>> {
    if let Some(raw) = &args.cookie {
        let c = normalize_cookie(raw);
        if !c.is_empty() {
            return Ok(Some(c));
        }
    }
    if let Some(path) = &args.cookie_file {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read cookie file: {}", path.display()))?;
        let c = parse_cookie_file(&text, host);
        if c.is_empty() {
            anyhow::bail!(
                "No usable cookies found in {} (Netscape cookies.txt, JSON, or a raw cookie string is supported)",
                path.display()
            );
        }
        return Ok(Some(c));
    }
    for name in COOKIE_ENV {
        if let Ok(raw) = std::env::var(name) {
            let c = normalize_cookie(&raw);
            if !c.is_empty() {
                return Ok(Some(c));
            }
        }
    }
    Ok(None)
}

/// Accept "ko_token=...", "Cookie: ko_token=...", or a bare token.
pub fn normalize_cookie(raw: &str) -> String {
    let mut s = raw.trim().trim_matches('"').trim().to_string();
    if s.get(..7).map(|p| p.eq_ignore_ascii_case("cookie:")).unwrap_or(false) {
        s = s[7..].trim().to_string();
    }
    // Join multiple lines into one
    let joined = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let s = joined.trim().to_string();
    if s.is_empty() {
        return String::new();
    }
    if !s.contains('=') {
        return format!("ko_token={s}");
    }
    s
}

fn domain_matches(cookie_domain: &str, host: &str) -> bool {
    let d = cookie_domain
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let h = host.to_ascii_lowercase();
    if d.is_empty() {
        return true;
    }
    h == d || h.ends_with(&format!(".{d}"))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn push_cookie(cookies: &mut Vec<(String, String)>, name: &str, value: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    // A later cookie with the same name overrides the earlier one
    if let Some(slot) = cookies.iter_mut().find(|(k, _)| k == name) {
        slot.1 = value.trim().to_string();
    } else {
        cookies.push((name.to_string(), value.trim().to_string()));
    }
}

fn parse_netscape(text: &str, host: &str) -> Option<String> {
    let mut cookies: Vec<(String, String)> = Vec::new();
    let mut saw_line = false;
    for raw in text.lines() {
        let mut line = raw.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#HttpOnly_") {
            line = rest;
        } else if line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 7 {
            continue;
        }
        saw_line = true;
        let domain = parts[0];
        let expiry = parts[4].parse::<u64>().unwrap_or(0);
        if expiry != 0 && expiry < now_secs() {
            continue;
        }
        if !domain_matches(domain, host) {
            continue;
        }
        push_cookie(&mut cookies, parts[5], parts[6]);
    }
    if !saw_line || cookies.is_empty() {
        return None;
    }
    Some(
        cookies
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

fn parse_json_cookies(text: &str, host: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let arr = value.as_array()?;
    let mut cookies: Vec<(String, String)> = Vec::new();
    for item in arr {
        let name = item.get("name").and_then(|v| v.as_str())?;
        let value = item.get("value").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(domain) = item.get("domain").and_then(|v| v.as_str()) {
            if !domain_matches(domain, host) {
                continue;
            }
        }
        if let Some(exp) = item.get("expirationDate").and_then(|v| v.as_f64()) {
            if exp > 0.0 && (exp as u64) < now_secs() {
                continue;
            }
        }
        push_cookie(&mut cookies, name, value);
    }
    if cookies.is_empty() {
        return None;
    }
    Some(
        cookies
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

/// Try JSON, then Netscape cookies.txt, then a raw cookie string.
pub fn parse_cookie_file(text: &str, host: &str) -> String {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return String::new();
    }
    if text.starts_with('[') || text.starts_with('{') {
        if let Some(c) = parse_json_cookies(text, host) {
            return c;
        }
    }
    if text.lines().any(|l| l.matches('\t').count() >= 6) {
        if let Some(c) = parse_netscape(text, host) {
            return c;
        }
    }
    normalize_cookie(text)
}
