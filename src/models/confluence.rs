use serde::{Deserialize, Serialize};

use super::{AttachmentItem, DocBlock};

pub(super) const PAGE_COMPACT_OMITTED_FIELDS: &[&str] = &[
    "summary.parent_id",
    "summary.status",
    "summary.author_name",
    "summary.author_id",
    "summary.updated_at",
    "summary.position",
    "summary.has_children",
    "summary.web_url",
    "body_raw",
    "body_representation",
    "blocks",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpaceSummary {
    pub id: String,
    pub key: String,
    pub name: String,
    /// `"global"` | `"personal"` | `"collaboration"`
    pub space_type: String,
    pub homepage_id: Option<String>,
    pub description: Option<String>,
    pub web_url: String,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PageAncestor {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PageSummary {
    pub id: String,
    pub space_id: String,
    pub space_key: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub status: String,
    pub version_number: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    pub author_name: Option<String>,
    pub updated_at: String,
    pub position: i32,
    pub has_children: Option<bool>,
    pub web_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TocEntry {
    pub level: u8,
    pub text: String,
    pub line_hint: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConfluenceComment {
    pub id: String,
    pub page_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    pub author_name: String,
    pub body_raw: String,
    pub body_markdown: String,
    pub blocks: Vec<DocBlock>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PageDetail {
    pub summary: PageSummary,
    pub ancestors: Vec<PageAncestor>,
    pub labels: Vec<String>,
    pub body_raw: String,
    /// `"atlas_doc_format"` | `"storage"` | `"markdown"`
    pub body_representation: String,
    pub body_markdown: String,
    pub blocks: Vec<DocBlock>,
    pub toc: Vec<TocEntry>,
    pub attachments: Vec<AttachmentItem>,
    pub comments: Vec<ConfluenceComment>,
    pub linked_issue_keys: Vec<String>,
    /// Collections this read could not confirm in full (failed or truncated subresource).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub incomplete: Vec<String>,
}

fn author_label(name: Option<&str>, id: Option<&str>) -> String {
    let name = name.unwrap_or_default();
    // Older caches stored Cloud account IDs in author_name.
    let legacy = name.split_once(':').is_some_and(|(prefix, _)| {
        !prefix.is_empty() && prefix.bytes().all(|c| c.is_ascii_digit())
    }) || (name.len() == 24 && name.bytes().all(|c| c.is_ascii_hexdigit()));
    if !legacy && !name.is_empty() && Some(name) != id {
        return name.to_owned();
    }
    let account = id.unwrap_or(name);
    if account.is_empty() {
        return "-".into();
    }
    let start = account.char_indices().rev().nth(5).map_or(0, |(i, _)| i);
    format!("Account …{}", &account[start..])
}

impl PageSummary {
    pub(crate) fn author_label(&self) -> String {
        author_label(self.author_name.as_deref(), self.author_id.as_deref())
    }
}

impl ConfluenceComment {
    pub(crate) fn author_label(&self) -> String {
        author_label(Some(&self.author_name), self.author_id.as_deref())
    }
}

impl PageDetail {
    pub(crate) fn resolve_authors(&mut self, me: &super::UserSummary) {
        if me.id.is_empty() || me.display_name.is_empty() || me.display_name == me.id {
            return;
        }
        if self.summary.author_id.as_ref() == Some(&me.id) && self.summary.author_name.is_none() {
            self.summary.author_name = Some(me.display_name.clone());
        }
        for c in &mut self.comments {
            if c.author_id.as_ref() == Some(&me.id) && c.author_name.is_empty() {
                c.author_name.clone_from(&me.display_name);
            }
        }
    }

    pub(crate) fn output(&self, compact: bool) -> serde_json::Value {
        if compact {
            serde_json::json!({
                "id": self.summary.id,
                "title": self.summary.title,
                "space_id": self.summary.space_id,
                "space_key": self.summary.space_key,
                "version_number": self.summary.version_number,
                "body_markdown": self.body_markdown,
            })
        } else {
            serde_json::json!(self)
        }
    }

    pub(crate) fn compact_output(&self, hint: &str) -> serde_json::Value {
        let known = |name: &str, len: usize| -> serde_json::Value {
            if self.incomplete.iter().any(|n| n == name) {
                serde_json::Value::Null
            } else {
                serde_json::json!(len)
            }
        };
        serde_json::json!({
            "id": self.summary.id,
            "title": self.summary.title,
            "space_id": self.summary.space_id,
            "space_key": self.summary.space_key,
            "version_number": self.summary.version_number,
            "body_markdown": self.body_markdown,
            "omitted": {
                "comments": known("comments", self.comments.len()),
                "attachments": known("attachments", self.attachments.len()),
                "labels": known("labels", self.labels.len()),
                "ancestors": known("ancestors", self.ancestors.len()),
                "toc": self.toc.len(),
                "linked_issue_keys": self.linked_issue_keys.len(),
                "fields": PAGE_COMPACT_OMITTED_FIELDS,
            },
            "hint": hint,
        })
    }

    pub(crate) fn write_output(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.summary.id,
            "title": self.summary.title,
            "space_id": self.summary.space_id,
            "space_key": self.summary.space_key,
            "version_number": self.summary.version_number,
            "web_url": self.summary.web_url,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OutgoingPage {
    pub space_id_or_key: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub body_markdown: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PageUpdate {
    pub title: String,
    pub body_markdown: String,
    /// Optional raw body (`atlas_doc_format` JSON or Confluence `storage` XHTML) preserved verbatim
    /// on title-only edits so macros, mentions, status lozenges, and panels are not lost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_raw_passthrough: Option<String>,
    /// Representation matching `body_raw_passthrough` (`"atlas_doc_format"` or `"storage"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_representation: Option<String>,
    /// Previous version number (client sends `prev_version + 1` to Atlassian).
    pub prev_version: i32,
    pub version_message: Option<String>,
}
