//! HTTP API query parameter and JSON request/response types.

use serde::{Deserialize, Serialize};

use crate::{
    atlassian::body::{SectionReplacement, TextReplacement},
    models::IssueUpdate,
};

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthResponse {
    pub ok: bool,
    pub version: String,
    pub deployment: String,
    pub site_url: String,
    pub confluence_url: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct SiteQuery {
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RefreshQuery {
    #[serde(default)]
    pub refresh: bool,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct BoardsQuery {
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub refresh: bool,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SprintsQuery {
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct BoardIssuesQuery {
    #[serde(default)]
    pub sprint_id: Option<i64>,
    #[serde(default)]
    pub limit: Option<usize>,
    /// "next_cursor" of the previous answer; absent for the first page.
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct IssuesQuery {
    #[serde(default)]
    pub jql: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    /// Status name: a `status = "..."` clause online, a case-insensitive substring offline.
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub page_token: Option<String>,
    #[serde(default)]
    pub start_at: Option<usize>,
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct OfflineQuery {
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DetailQuery {
    #[serde(default)]
    pub(super) offline: bool,
    #[serde(default)]
    pub(super) compact: bool,
    #[serde(default)]
    pub(super) fields: Option<String>,
    pub(super) site: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateIssueBody {
    pub project_key: String,
    #[serde(default = "default_task_type")]
    pub issue_type: String,
    pub summary: String,
    #[serde(default)]
    pub description_markdown: String,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub assignee_id: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub parent_key: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PatchIssueBody {
    #[serde(flatten)]
    pub update: IssueUpdate,
    pub append_markdown: Option<String>,
    pub replace_text: Option<TextReplacement>,
    #[serde(default)]
    pub site: Option<String>,
}

fn default_task_type() -> String {
    "Task".to_string()
}

#[derive(Debug, Deserialize)]
pub struct TransitionBody {
    pub transition: String,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AssigneeBody {
    #[serde(default)]
    pub assignee_id: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CommentBody {
    pub body_markdown: String,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SpacesQuery {
    #[serde(default)]
    pub refresh: bool,
    #[serde(default)]
    pub limit: Option<usize>,
    /// "next_cursor" of the previous answer; absent for the first page.
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ChildPagesQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    /// "next_cursor" of the previous answer; absent for the first page.
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SpacePagesQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    /// "next_cursor" of the previous answer; absent for the first page.
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreatePageBody {
    pub space_id_or_key: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub body_markdown: String,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdatePageBody {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body_markdown: Option<String>,
    pub append_markdown: Option<String>,
    pub replace_text: Option<TextReplacement>,
    /// `{"heading", "markdown"}`: replace the section under an exact heading (Cloud ADF pages).
    #[serde(default)]
    pub(crate) replace_section: Option<SectionReplacement>,
    /// Preview the computed changes with zero upstream writes and no cache update.
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub prev_version: i32,
    #[serde(default)]
    pub version_message: Option<String>,
    #[serde(default)]
    pub site: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SearchQuery {
    pub q: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub remote: bool,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub site: Option<String>,
}
