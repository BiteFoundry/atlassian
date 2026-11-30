use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result};

pub fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

/// Normalizes a URL or host string for case-insensitive site matching (strips scheme and trailing slashes).
pub(crate) fn normalize_url_for_match(raw: &str) -> String {
    let trimmed = normalize_base_url(raw).to_ascii_lowercase();
    trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(&trimmed)
        .trim_end_matches('/')
        .to_string()
}

/// Derives a clean, stable lowercase slug identifier from a site URL or display name.
///
/// Examples:
/// - `"https://acme-corp.atlassian.net"` -> `"acme-corp"`
/// - `"https://jira.company.com/"` -> `"jira-company-com"`
/// - `"Acme Prod (EU)"` -> `"acme-prod-eu"`
pub fn slugify_site_id(url_or_name: &str) -> String {
    let trimmed = url_or_name.trim();
    if trimmed.is_empty() {
        return "site".to_string();
    }

    let candidate = if trimmed.contains("://") {
        url::Url::parse(trimmed)
            .ok()
            .and_then(|u| {
                let host = u.host_str()?.to_ascii_lowercase();
                if let Some(sub) = host.strip_suffix(".atlassian.net") {
                    if !sub.is_empty() {
                        return Some(sub.to_string());
                    }
                }
                if let Some(sub) = host.strip_suffix(".jira.com") {
                    if !sub.is_empty() {
                        return Some(sub.to_string());
                    }
                }
                if let Some(port) = u.port() {
                    Some(format!("{host}-{port}"))
                } else {
                    Some(host)
                }
            })
            .unwrap_or_else(|| trimmed.to_string())
    } else if !trimmed.contains(char::is_whitespace) && trimmed.contains('.') {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(sub) = lower.strip_suffix(".atlassian.net") {
            sub.to_string()
        } else if let Some(sub) = lower.strip_suffix(".jira.com") {
            sub.to_string()
        } else {
            lower
        }
    } else {
        trimmed.to_string()
    };

    let mut out = String::with_capacity(candidate.len());
    let mut prev_dash = false;
    for ch in candidate.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "site".to_string()
    } else {
        out
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("ATLASSIAN_CONFIG_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return expand_tilde(trimmed);
        }
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("atlassian-cli")
}

pub fn data_dir(profile: &str) -> PathBuf {
    if let Ok(override_dir) = std::env::var("ATLASSIAN_DATA_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return expand_tilde(trimmed).join(profile);
        }
    }
    if let Ok(override_dir) = std::env::var("ATLASSIAN_CONFIG_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return expand_tilde(trimmed).join(profile);
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(config_dir)
        .join("atlassian-cli")
        .join(profile)
}

/// Canonicalizes the deepest existing ancestor of `path` and re-appends the remaining
/// non-existent tail components, falling back to `std::path::absolute`.
pub fn canonicalize_existing_ancestor(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(canon) = fs::canonicalize(&abs) {
        return canon;
    }

    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = abs.as_path();
    while let Some(parent) = cur.parent() {
        let Some(comp) = cur.components().next_back() else {
            break;
        };
        tail.push(comp.as_os_str().to_os_string());
        cur = parent;
        if cur.as_os_str().is_empty() {
            break;
        }
        if let Ok(mut canon) = fs::canonicalize(cur) {
            for part in tail.into_iter().rev() {
                canon.push(part);
            }
            return canon;
        }
    }
    abs
}

pub fn config_file_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn credentials_fallback_path() -> PathBuf {
    config_dir().join("credentials.json")
}

pub fn drafts_file_path() -> PathBuf {
    config_dir().join("drafts.json")
}

pub fn cache_db_path(profile: &str) -> PathBuf {
    data_dir(profile).join("cache.db")
}

pub fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory: {}", parent.display()))?;
    }
    Ok(())
}

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `data` to `path` via a unique temp file. Files containing
/// `"credentials"` or `"drafts"` default to `0o600` permissions on Unix.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let is_secret = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| {
            let lower = n.to_ascii_lowercase();
            lower.contains("credentials") || lower.contains("drafts")
        })
        .unwrap_or(false);
    write_atomic_with_mode(path, data, is_secret)
}

/// Atomically writes `data` to `path` with `0o600` permissions at creation time on Unix.
pub fn write_atomic_0600(path: &Path, data: &[u8]) -> Result<()> {
    write_atomic_with_mode(path, data, true)
}

fn write_atomic_with_mode(path: &Path, data: &[u8], mode_0600: bool) -> Result<()> {
    let target_path: PathBuf = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            if mode_0600 {
                anyhow::bail!(
                    "Refusing to write secret file through symlink: {}",
                    path.display()
                );
            }
            let resolved = fs::canonicalize(path).with_context(|| {
                format!(
                    "Refusing to write through dangling symlink: {}",
                    path.display()
                )
            })?;
            if resolved.is_dir() {
                anyhow::bail!(
                    "Refusing to overwrite directory through symlink: {} -> {}",
                    path.display(),
                    resolved.display()
                );
            }
            resolved
        }
        _ => path.to_path_buf(),
    };

    ensure_parent(&target_path)?;
    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let pid = std::process::id();
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.{pid}.{seq}.tmp"));

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if mode_0600 {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = mode_0600;

    let write_res = (|| -> Result<()> {
        let mut file = opts
            .open(&tmp)
            .with_context(|| format!("Failed to create temp file: {}", tmp.display()))?;
        file.write_all(data)
            .with_context(|| format!("Failed to write temp file: {}", tmp.display()))?;
        file.flush()
            .with_context(|| format!("Failed to flush temp file: {}", tmp.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(rename_err) = fs::rename(&tmp, &target_path) {
        if let Err(replace_err) =
            replace_existing_with_backup(&tmp, &target_path, parent, name, pid, seq, rename_err)
        {
            let _ = fs::remove_file(&tmp);
            return Err(replace_err);
        }
    }
    Ok(())
}

fn replace_existing_with_backup(
    tmp: &Path,
    path: &Path,
    parent: &Path,
    name: &str,
    pid: u32,
    seq: u64,
    original_err: std::io::Error,
) -> Result<()> {
    if path.symlink_metadata().is_err() {
        return Err(original_err)
            .with_context(|| format!("Failed to save file: {}", path.display()));
    }
    let backup = parent.join(format!(".{name}.{pid}.{seq}.bak"));
    fs::rename(path, &backup)
        .with_context(|| format!("Failed to back up existing file: {}", path.display()))?;
    match fs::rename(tmp, path) {
        Ok(()) => {
            let _ = fs::remove_file(&backup);
            Ok(())
        }
        Err(err) => {
            let _ = fs::rename(&backup, path);
            Err(err).with_context(|| format!("Atomic file save failed: {}", path.display()))
        }
    }
}

pub(crate) fn expand_tilde(input: &str) -> PathBuf {
    if input == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from("~"));
    }
    if let Some(rest) = input
        .strip_prefix("~/")
        .or_else(|| input.strip_prefix("~\\"))
    {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(input)
}
