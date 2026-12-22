use std::collections::HashSet;

use anyhow::{bail, Result};
use regex::Regex;
use serde_json::Value;

use crate::{
    adf::{blocks_to_markdown, extract_cross_refs, parse_adf_str, parse_storage_xhtml},
    atlassian::{
        body::BodyEditError,
        client::{first_nonempty_str, join_url, json_id_to_string, HttpStatusError},
    },
    models::{ConfluenceComment, CrossRefTarget, DocBlock, PageSummary, SpaceSummary},
};

pub(super) fn parse_space_summary(val: &Value, conf_root: &str) -> SpaceSummary {
    let key = first_nonempty_str(val, &["key"]);
    let id = {
        let raw = json_id_to_string(val.get("id"));
        if raw.is_empty() {
            key.clone()
        } else {
            raw
        }
    };
    let homepage_id = val
        .get("homepageId")
        .or_else(|| val.get("homepage").and_then(|h| h.get("id")))
        .map(|v| json_id_to_string(Some(v)))
        .filter(|s| !s.is_empty());

    let description = val
        .get("description")
        .and_then(|d| {
            d.get("plain")
                .and_then(|p| p.get("value"))
                .and_then(|v| v.as_str())
                .or_else(|| d.as_str())
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let webui = val
        .get("_links")
        .and_then(|l| l.get("webui"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let web_url = join_url(conf_root, webui);

    SpaceSummary {
        id,
        key,
        name: first_nonempty_str(val, &["name"]),
        space_type: first_nonempty_str(val, &["type"]).to_ascii_lowercase(),
        homepage_id,
        description,
        web_url,
        pinned: false,
    }
}

pub(super) fn validate_source_version(page: &Value) -> Result<()> {
    page.pointer("/version/number")
        .and_then(Value::as_i64)
        .and_then(|version| i32::try_from(version).ok())
        .filter(|&version| version > 0)
        .ok_or_else(|| BodyEditError("Confluence did not return a valid current version").into())
        .map(|_| ())
}

pub(super) fn check_page_base_version(expected: i32, actual: i32) -> Result<()> {
    if expected != actual {
        return Err(HttpStatusError {
            status: reqwest::StatusCode::CONFLICT,
            message: format!(
                "Confluence version conflict: expected {expected}, current version is {actual}"
            ),
            body: String::new(),
        }
        .into());
    }
    Ok(())
}

pub(super) fn validate_page_label(label: &str) -> Result<&str> {
    let label = label.trim();
    if label.is_empty() || label.chars().any(char::is_whitespace) {
        bail!("label names must be nonempty and contain no whitespace");
    }
    Ok(label)
}

fn page_author(val: &Value) -> (Option<String>, Option<String>) {
    for source in [&val["version"], val] {
        let id = source["authorId"].as_str().filter(|id| !id.is_empty());
        let name = [&source["by"], &source["author"], source]
            .into_iter()
            .map(|a| first_nonempty_str(a, &["displayName", "publicName"]))
            .find(|s| !s.is_empty() && Some(s.as_str()) != id);
        if id.is_some() || name.is_some() {
            return (id.map(str::to_owned), name);
        }
    }
    (None, None)
}

pub(super) fn parse_cloud_page_summary(val: &Value, conf_root: &str) -> PageSummary {
    let id = json_id_to_string(val.get("id"));
    let space_id = json_id_to_string(val.get("spaceId"));
    let parent_id = val.get("parentId").and_then(|v| {
        if v.is_null() {
            None
        } else {
            let s = json_id_to_string(Some(v));
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        }
    });
    let webui = val
        .get("_links")
        .and_then(|l| l.get("webui"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let web_url = join_url(conf_root, webui);
    let space_key = first_nonempty_str(val, &["spaceKey"])
        .if_empty(|| extract_space_key_from_webui(webui).unwrap_or_default());

    let version = val.get("version").unwrap_or(&Value::Null);
    let version_number = version.get("number").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let (author_id, author_name) = page_author(val);
    let updated_at = first_nonempty_str(version, &["createdAt"])
        .if_empty(|| first_nonempty_str(val, &["createdAt"]));
    let position = val
        .get("position")
        .or_else(|| val.get("childPosition"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    PageSummary {
        id,
        space_id,
        space_key,
        parent_id,
        title: first_nonempty_str(val, &["title"]),
        status: first_nonempty_str(val, &["status"]).if_empty(|| "current".into()),
        version_number,
        author_id,
        author_name,
        updated_at,
        position,
        has_children: None,
        web_url,
    }
}

pub(super) fn parse_dc_page_summary(val: &Value, conf_root: &str) -> PageSummary {
    let id = json_id_to_string(val.get("id"));
    let space = val.get("space").unwrap_or(&Value::Null);
    let space_id = json_id_to_string(space.get("id"));
    let space_key = first_nonempty_str(space, &["key"]);
    let webui = val
        .get("_links")
        .and_then(|l| l.get("webui"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let web_url = join_url(conf_root, webui);
    let space_key = if space_key.is_empty() {
        extract_space_key_from_webui(webui).unwrap_or_default()
    } else {
        space_key
    };

    let parent_id = val
        .get("ancestors")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.last())
        .map(|a| json_id_to_string(a.get("id")))
        .filter(|s| !s.is_empty());

    let version = val.get("version").unwrap_or(&Value::Null);
    let version_number = version.get("number").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let author_name = version
        .get("by")
        .and_then(|b| b.get("displayName"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let updated_at = first_nonempty_str(version, &["when"]);
    let position = val
        .get("extensions")
        .and_then(|e| e.get("position"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    PageSummary {
        id,
        space_id,
        space_key,
        parent_id,
        title: first_nonempty_str(val, &["title"]),
        status: first_nonempty_str(val, &["status"]).if_empty(|| "current".into()),
        version_number,
        author_id: None,
        author_name,
        updated_at,
        position,
        has_children: parse_dc_has_children(val),
        web_url,
    }
}

/// Reads `children.page` of a Data Center content object (present when the request asked for
/// `expand=children.page`): `Some(true)` when it lists or counts a child, `Some(false)` when it is
/// an expanded, empty listing, `None` when the expansion is absent and nothing is known.
fn parse_dc_has_children(val: &Value) -> Option<bool> {
    let listing = val.get("children")?.get("page")?;
    if !listing.is_object() {
        return None;
    }
    let size = listing.get("size").and_then(Value::as_u64);
    let results = listing.get("results").and_then(Value::as_array);
    if size.is_some_and(|n| n > 0) || results.is_some_and(|r| !r.is_empty()) {
        return Some(true);
    }
    if size == Some(0) || results.is_some() {
        return Some(false);
    }
    None
}

pub(super) fn parse_confluence_comment(val: &Value, page_id: &str) -> ConfluenceComment {
    let id = json_id_to_string(val.get("id"));
    let version = val.get("version").unwrap_or(&Value::Null);
    let (author_id, author_name) = page_author(val);
    let created_at = first_nonempty_str(version, &["createdAt", "when"])
        .if_empty(|| first_nonempty_str(val, &["createdAt"]));

    let body = val.get("body").unwrap_or(&Value::Null);
    let adf_raw = body
        .get("atlas_doc_format")
        .and_then(|a| a.get("value"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let storage_raw = body
        .get("storage")
        .and_then(|s| s.get("value"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let (body_raw, blocks) = if !adf_raw.trim().is_empty() {
        (adf_raw.to_string(), parse_adf_str(adf_raw))
    } else if !storage_raw.trim().is_empty() {
        (storage_raw.to_string(), parse_storage_xhtml(storage_raw))
    } else {
        (String::new(), Vec::new())
    };
    let body_markdown = blocks_to_markdown(&blocks);

    ConfluenceComment {
        id,
        page_id: page_id.to_string(),
        author_id,
        author_name: author_name.unwrap_or_default(),
        body_raw,
        body_markdown,
        blocks,
        created_at,
    }
}

pub(super) fn extract_linked_issue_keys(blocks: &[DocBlock], raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for xref in extract_cross_refs(blocks, raw) {
        if let CrossRefTarget::JiraIssue { key, .. } = xref {
            if seen.insert(key.clone()) {
                keys.push(key);
            }
        }
    }
    keys
}

pub(super) fn extract_space_key_from_webui(webui: &str) -> Option<String> {
    static SPACE_WEBUI_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"/spaces/([^/?#]+)").expect("valid confluence webui space regex")
    });
    SPACE_WEBUI_RE
        .captures(webui)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

trait StrFallback {
    fn if_empty<F: FnOnce() -> String>(self, f: F) -> String;
}

impl StrFallback for String {
    fn if_empty<F: FnOnce() -> String>(self, f: F) -> String {
        if self.is_empty() {
            f()
        } else {
            self
        }
    }
}
