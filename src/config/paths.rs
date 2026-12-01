use std::{
    fs,
    path::{Path, PathBuf},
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
