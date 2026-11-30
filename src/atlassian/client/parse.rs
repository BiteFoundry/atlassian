use serde_json::Value;
use url::Url;

use crate::{
    config::DeploymentKind,
    models::{AttachmentItem, UserSummary},
};

pub(crate) fn parse_user_summary(val: &Value, deployment: DeploymentKind) -> UserSummary {
    let id = match deployment {
        DeploymentKind::Cloud => first_nonempty_str(val, &["accountId", "id", "name", "key"]),
        DeploymentKind::DataCenter => first_nonempty_str(val, &["name", "key", "accountId", "id"]),
    };
    let display_name = first_nonempty_str(val, &["displayName", "publicName", "name"]);
    let email = val
        .get("emailAddress")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let avatar_url = val.get("avatarUrls").and_then(|urls| {
        ["48x48", "32x32", "24x24", "16x16"]
            .iter()
            .find_map(|k| urls.get(*k).and_then(|v| v.as_str()))
            .map(str::to_string)
    });
    let active = val.get("active").and_then(|v| v.as_bool()).unwrap_or(true);

    UserSummary {
        id,
        display_name,
        email,
        avatar_url,
        active,
    }
}

pub(crate) fn parse_attachment_item(val: &Value, base_url: &str) -> AttachmentItem {
    let id = json_id_to_string(val.get("id"));
    let filename = first_nonempty_str(val, &["filename", "title", "name"]);
    let mime_type = first_nonempty_str(val, &["mimeType", "mediaType"]).if_empty_then(|| {
        val.get("metadata")
            .and_then(|m| m.get("mediaType"))
            .and_then(|v| v.as_str())
            .unwrap_or("application/octet-stream")
            .to_string()
    });
    let size = val
        .get("size")
        .or_else(|| val.get("fileSize"))
        .or_else(|| val.get("extensions").and_then(|e| e.get("fileSize")))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let author_name = val
        .get("author")
        .and_then(|a| a.get("displayName"))
        .and_then(|v| v.as_str())
        .or_else(|| {
            val.get("version")
                .and_then(|v| v.get("by"))
                .and_then(|b| b.get("displayName"))
                .and_then(|v| v.as_str())
        })
        .map(str::to_string);
    let created_at = first_nonempty_str(val, &["created", "createdAt"]).if_empty_then(|| {
        val.get("version")
            .and_then(|v| v.get("when"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    });
    let raw_content = first_nonempty_str(val, &["content", "downloadLink"]).if_empty_then(|| {
        val.get("_links")
            .and_then(|l| l.get("download"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    });
    let content_url = join_url(base_url, &raw_content);
    let thumbnail_url = val
        .get("thumbnail")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|u| join_url(base_url, u));

    AttachmentItem {
        id,
        filename,
        mime_type,
        size,
        author_name,
        created_at,
        content_url,
        thumbnail_url,
    }
}

pub(crate) fn join_url(base: &str, rel_or_abs: &str) -> String {
    let raw = rel_or_abs.trim();
    if raw.is_empty() {
        return String::new();
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return raw.to_string();
    }
    let clean_base = base.trim().trim_end_matches('/');
    if clean_base.is_empty() {
        return raw.to_string();
    }
    if raw.starts_with('/') {
        // Avoid `/wiki/wiki/...` if base already ends with `/wiki` and `_links.webui` starts with `/wiki`.
        if let Ok(parsed) = Url::parse(clean_base) {
            let base_path = parsed.path().trim_end_matches('/');
            if !base_path.is_empty() && raw.starts_with(base_path) {
                let origin = format!(
                    "{}://{}{}",
                    parsed.scheme(),
                    parsed.host_str().unwrap_or(""),
                    parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
                );
                return format!("{origin}{raw}");
            }
        }
        format!("{clean_base}{raw}")
    } else {
        format!("{clean_base}/{raw}")
    }
}

pub(crate) fn json_id_to_string(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn first_nonempty_str(val: &Value, keys: &[&str]) -> String {
    for &k in keys {
        if let Some(s) = val.get(k).and_then(|v| v.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    String::new()
}

/// Paging state for Jira offset APIs (startAt / maxResults, optional isLast / total).
pub(crate) fn offset_page_state(
    val: &Value,
    start: usize,
    got: usize,
    max_results: usize,
) -> (Option<bool>, Option<String>) {
    if got == 0 {
        return (Some(false), None);
    }
    let has_more = if let Some(last) = val.get("isLast").and_then(Value::as_bool) {
        Some(!last)
    } else if let Some(total) = val.get("total").and_then(Value::as_u64) {
        Some(((start + got) as u64) < total)
    } else if got < max_results {
        Some(false)
    } else {
        None
    };
    let next = (has_more != Some(false)).then(|| (start + got).to_string());
    (has_more, next)
}

/// Paging state for Confluence list responses (the _links.next link).
pub(crate) fn next_link_page_state(
    val: &Value,
    cloud: bool,
    start: usize,
    got: usize,
) -> (Option<bool>, Option<String>) {
    let Some(link) = val.pointer("/_links/next").and_then(Value::as_str) else {
        return (Some(false), None);
    };
    let next = if cloud {
        link.split_once('?').and_then(|(_, query)| {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix("cursor="))
                .and_then(|raw| urlencoding::decode(raw).ok())
                .map(|c| c.into_owned())
        })
    } else {
        Some((start + got).to_string())
    };
    (Some(true), next)
}

trait StringExt {
    fn if_empty_then<F: FnOnce() -> String>(self, f: F) -> String;
}

impl StringExt for String {
    fn if_empty_then<F: FnOnce() -> String>(self, f: F) -> String {
        if self.is_empty() {
            f()
        } else {
            self
        }
    }
}
