use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub host: String,
    pub app_id: String,
    pub cookie: Option<String>,
    pub cookie_file: Option<String>,
    pub updated_at: u64,
}

impl Profile {
    pub fn subtitle(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.host.is_empty() {
            parts.push(self.host.clone());
        }
        if self.cookie.is_some() {
            parts.push("Cookie ✓".to_string());
        }
        if let Some(f) = &self.cookie_file {
            if !f.is_empty() {
                parts.push(format!("Cookie file: {f}"));
            }
        }
        if self.updated_at > 0 {
            parts.push(format!("updated {}", format_time(self.updated_at)));
        }
        parts.join(" · ")
    }
}

fn format_time(ts: u64) -> String {
    // Avoid a date crate: a rough "updated" age is enough
    let now = now_secs();
    if ts > now {
        return "just now".to_string();
    }
    let diff = now - ts;
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86400)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    profiles: Vec<StoredProfile>,
}

fn default_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredProfile {
    id: String,
    name: String,
    #[serde(default)]
    host: String,
    #[serde(default)]
    app_id: String,
    #[serde(default)]
    cookie: Option<String>,
    #[serde(default)]
    cookie_file: Option<String>,
    #[serde(default)]
    updated_at: u64,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn config_dir() -> PathBuf {
    for var in ["APPDATA", "LOCALAPPDATA"] {
        if let Ok(v) = std::env::var(var) {
            if !v.trim().is_empty() {
                return PathBuf::from(v).join("web-video-downloader");
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".config").join("web-video-downloader");
        }
    }
    std::env::temp_dir().join("web-video-downloader")
}

pub fn profiles_path() -> PathBuf {
    config_dir().join("profiles.json")
}

#[cfg(windows)]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(anyhow!(
            "Windows DPAPI encryption failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let slice = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
    let out = slice.to_vec();
    unsafe {
        LocalFree(output.pbData as _);
    }
    Ok(out)
}

#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(anyhow!(
            "Windows DPAPI decryption failed (different machine or Windows user?): {}",
            std::io::Error::last_os_error()
        ));
    }
    let slice = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
    let out = slice.to_vec();
    unsafe {
        LocalFree(output.pbData as _);
    }
    Ok(out)
}

#[cfg(not(windows))]
fn dpapi_protect(_data: &[u8]) -> Result<Vec<u8>> {
    bail!("DPAPI is only supported on Windows")
}

#[cfg(not(windows))]
fn dpapi_unprotect(_data: &[u8]) -> Result<Vec<u8>> {
    bail!("This profile is encrypted with Windows DPAPI and cannot be decrypted on non-Windows systems")
}

fn encode_cookie(plain: &str) -> Result<String> {
    let raw = plain.as_bytes();
    #[cfg(windows)]
    {
        let blob = dpapi_protect(raw)?;
        Ok(format!(
            "dpapi:{}",
            base64::engine::general_purpose::STANDARD.encode(blob)
        ))
    }
    #[cfg(not(windows))]
    {
        Ok(format!(
            "plain:{}",
            base64::engine::general_purpose::STANDARD.encode(raw)
        ))
    }
}

fn decode_cookie(stored: Option<&str>) -> Result<Option<String>> {
    let Some(s) = stored else { return Ok(None) };
    if s.is_empty() {
        return Ok(None);
    }
    if let Some(b64) = s.strip_prefix("dpapi:") {
        let blob = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .context("Cookie in profile is not valid Base64")?;
        let plain = dpapi_unprotect(&blob)?;
        return Ok(Some(String::from_utf8(plain).context("Cookie is not valid UTF-8")?));
    }
    if let Some(b64) = s.strip_prefix("plain:") {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .context("Cookie in profile is not valid Base64")?;
        return Ok(Some(String::from_utf8(raw).context("Cookie is not valid UTF-8")?));
    }
    // Old format: plaintext
    Ok(Some(s.to_string()))
}

pub struct ProfileStore {
    pub path: PathBuf,
    pub profiles: Vec<Profile>,
    pub load_warning: Option<String>,
}

impl ProfileStore {
    pub fn load() -> Self {
        Self::load_from(profiles_path())
    }

    /// Load from a given path (tests and selftests).
    pub fn load_from(path: PathBuf) -> Self {
        let mut profiles: Vec<Profile> = Vec::new();
        let mut warning: Option<String> = None;
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<StoredFile>(&text) {
                Ok(file) => {
                    for sp in file.profiles {
                        let cookie = match decode_cookie(sp.cookie.as_deref()) {
                            Ok(c) => c,
                            Err(e) => {
                                warning = Some(format!(
                                    "Cookie for profile \"{}\" could not be decrypted and was skipped: {e}",
                                    sp.name
                                ));
                                None
                            }
                        };
                        profiles.push(Profile {
                            id: sp.id,
                            name: sp.name,
                            host: sp.host,
                            app_id: sp.app_id,
                            cookie,
                            cookie_file: sp.cookie_file.filter(|s| !s.trim().is_empty()),
                            updated_at: sp.updated_at,
                        });
                    }
                }
                Err(e) => {
                    warning = Some(format!("Login profile file is malformed and was ignored: {e}"));
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => warning = Some(format!("Failed to read login profiles: {e}")),
        }
        Self {
            path,
            profiles,
            load_warning: warning,
        }
    }

    pub fn save(&self) -> Result<()> {
        let dir = self
            .path
            .parent()
            .ok_or_else(|| anyhow!("Invalid profile path"))?;
        std::fs::create_dir_all(dir)
            .with_context(|| format!("Failed to create config directory {}", dir.display()))?;
        let mut stored: Vec<StoredProfile> = Vec::with_capacity(self.profiles.len());
        for p in &self.profiles {
            let cookie = match &p.cookie {
                Some(c) if !c.trim().is_empty() => Some(encode_cookie(c)?),
                _ => None,
            };
            stored.push(StoredProfile {
                id: p.id.clone(),
                name: p.name.clone(),
                host: p.host.clone(),
                app_id: p.app_id.clone(),
                cookie,
                cookie_file: p.cookie_file.clone(),
                updated_at: p.updated_at,
            });
        }
        let file = StoredFile {
            version: 1,
            profiles: stored,
        };
        let text = serde_json::to_string_pretty(&file).context("Failed to serialize profiles")?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text)
            .with_context(|| format!("Failed to write {}", tmp.display()))?;
        if self.path.exists() {
            let _ = std::fs::remove_file(&self.path);
        }
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("Failed to rename profile file to {}", self.path.display()))?;
        Ok(())
    }

    /// Add or replace a profile by name (case-insensitive).
    pub fn upsert(
        &mut self,
        name: &str,
        host: &str,
        app_id: &str,
        cookie: Option<&str>,
        cookie_file: Option<&str>,
    ) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("Profile name cannot be empty");
        }
        let cookie = cookie.and_then(|c| {
            let c = c.trim();
            if c.is_empty() {
                None
            } else {
                Some(c.to_string())
            }
        });
        let cookie_file = cookie_file.and_then(|c| {
            let c = c.trim();
            if c.is_empty() {
                None
            } else {
                Some(c.to_string())
            }
        });
        if cookie.is_none() && cookie_file.is_none() {
            bail!("Both Cookie and Cookie file are empty; nothing to save");
        }
        let now = now_secs();
        if let Some(p) = self
            .profiles
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(name))
        {
            p.host = host.trim().to_string();
            p.app_id = app_id.trim().to_string();
            p.cookie = cookie;
            p.cookie_file = cookie_file;
            p.updated_at = now;
        } else {
            let id = format!("p{:x}{:08x}", now, rand::random::<u32>());
            self.profiles.push(Profile {
                id,
                name: name.to_string(),
                host: host.trim().to_string(),
                app_id: app_id.trim().to_string(),
                cookie,
                cookie_file,
                updated_at: now,
            });
        }
        self.save()
    }

    pub fn remove_by_id(&mut self, id: &str) -> Result<()> {
        self.profiles.retain(|p| p.id != id);
        self.save()
    }

    pub fn find_by_id(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip() {
        let secret = "ko_token=abc123";
        let enc = encode_cookie(secret).unwrap();
        assert!(enc.starts_with("dpapi:"));
        let dec = decode_cookie(Some(&enc)).unwrap().unwrap();
        assert_eq!(dec, secret);
    }
}