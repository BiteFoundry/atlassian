use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Jira status category (Atlassian's 3-color lozenge taxonomy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum StatusCategory {
    #[default]
    Todo,
    InProgress,
    Done,
}

impl StatusCategory {
    pub fn from_atlassian_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "indeterminate" | "inprogress" | "in_progress" | "in progress" => Self::InProgress,
            "done" | "complete" | "completed" => Self::Done,
            _ => Self::Todo,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::InProgress => "in_progress",
            Self::Done => "done",
        }
    }

    pub fn badge_label(self) -> &'static str {
        match self {
            Self::Todo => "TO DO",
            Self::InProgress => "IN PROGRESS",
            Self::Done => "DONE",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UserSummary {
    /// Cloud `accountId` or Data Center `name`/`key`.
    pub id: String,
    pub display_name: String,
    pub email: Option<String>,
    pub avatar_url: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AttachmentItem {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub size: u64,
    pub author_name: Option<String>,
    pub created_at: String,
    pub content_url: String,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadedFile {
    pub path: PathBuf,
    pub filename: String,
    pub size: u64,
    pub mime_type: String,
}

/// One page of a collection plus what the source said about the rest.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ListPage<T> {
    pub items: Vec<T>,
    /// None when the source gave no way to tell.
    pub has_more: Option<bool>,
    pub next_cursor: Option<String>,
}

/// Every page of a collection that could be walked.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Collected<T> {
    pub items: Vec<T>,
    /// True only when the server said there is nothing more. A cache prune needs this.
    pub complete: bool,
}

pub(crate) const OFFSET_CURSOR_ERROR: &str =
    "cursor must be a non-negative integer offset taken from next_cursor";

/// A missing or blank cursor means offset 0.
pub(crate) fn parse_offset_cursor(cursor: Option<&str>) -> Result<usize, String> {
    match cursor.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(0),
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| OFFSET_CURSOR_ERROR.to_string()),
    }
}

/// The input is the whole ordered set, or at least its first offset + limit + 1 rows.
pub(crate) fn slice_page<T>(items: Vec<T>, offset: usize, limit: usize) -> ListPage<T> {
    let has_more = items.len() > offset.saturating_add(limit);
    let page: Vec<T> = items.into_iter().skip(offset).take(limit).collect();
    ListPage {
        items: page,
        has_more: Some(has_more),
        next_cursor: has_more.then(|| offset.saturating_add(limit).to_string()),
    }
}
