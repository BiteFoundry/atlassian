use serde::{Deserialize, Serialize};

use super::{AttachmentItem, DocBlock, StatusCategory, UserSummary};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IssueStatus {
    pub id: String,
    pub name: String,
    pub category: StatusCategory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IssuePriority {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IssueType {
    pub id: String,
    pub name: String,
    pub subtask: bool,
    pub epic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProjectSummary {
    pub id: String,
    pub key: String,
    pub name: String,
    pub project_type: String,
    pub lead_name: Option<String>,
    pub avatar_url: Option<String>,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BoardColumn {
    pub name: String,
    pub status_ids: Vec<String>,
    pub status_names: Vec<String>,
    pub category_hint: StatusCategory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BoardSummary {
    pub id: i64,
    pub name: String,
    /// `"scrum"` | `"kanban"` | `"simple"`
    pub board_type: String,
    pub project_key: Option<String>,
    pub project_name: Option<String>,
    pub columns: Vec<BoardColumn>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub columns_fallback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SprintSummary {
    pub id: i64,
    /// The board this sprint was listed under.
    pub board_id: i64,
    /// The board that owns the sprint (Jira `originBoardId`); differs from `board_id` when a
    /// sprint is shared across boards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_board_id: Option<i64>,
    pub name: String,
    /// `"active"` | `"future"` | `"closed"`
    pub state: String,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub goal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SubtaskSummary {
    pub key: String,
    pub summary: String,
    pub status: IssueStatus,
    pub issue_type: String,
    pub assignee_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LinkedIssueItem {
    pub link_type: String,
    /// `"outward"` | `"inward"`
    pub direction: String,
    pub relation_label: String,
    pub key: String,
    pub summary: String,
    pub status: IssueStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LinkedConfluencePage {
    pub page_id: String,
    pub title: String,
    pub space_key: Option<String>,
    pub web_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target_kind", rename_all = "snake_case")]
pub enum CrossRefTarget {
    JiraIssue {
        key: String,
        label: Option<String>,
    },
    ConfluencePage {
        page_id: String,
        title: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IssueComment {
    pub id: String,
    pub issue_key: String,
    pub author: UserSummary,
    pub body_raw: String,
    pub body_markdown: String,
    pub blocks: Vec<DocBlock>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IssueTransition {
    pub id: String,
    pub name: String,
    pub to_status: IssueStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct IssueSummary {
    pub id: String,
    pub key: String,
    pub project_key: String,
    pub summary: String,
    pub status: IssueStatus,
    pub priority: Option<IssuePriority>,
    pub issue_type: IssueType,
    pub assignee: Option<UserSummary>,
    pub reporter: Option<UserSummary>,
    pub parent_key: Option<String>,
    pub parent_summary: Option<String>,
    pub labels: Vec<String>,
    pub story_points: Option<f64>,
    pub sprint_id: Option<i64>,
    pub sprint_name: Option<String>,
    pub comment_count: usize,
    pub attachment_count: usize,
    pub created_at: String,
    pub updated_at: String,
    pub web_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct IssueCustomField {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct IssueDetail {
    pub summary: IssueSummary,
    pub description_raw: String,
    pub description_markdown: String,
    pub description_blocks: Vec<DocBlock>,
    pub fix_versions: Vec<String>,
    pub components: Vec<String>,
    pub subtasks: Vec<SubtaskSummary>,
    pub linked_issues: Vec<LinkedIssueItem>,
    pub linked_pages: Vec<LinkedConfluencePage>,
    pub attachments: Vec<AttachmentItem>,
    pub comments: Vec<IssueComment>,
    /// Collections this read could not confirm in full (failed or truncated subresource).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub incomplete: Vec<String>,
    /// Populated Jira `customfield_*` entries keyed by field ID (excluding built-in story points / sprint).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub custom_fields: std::collections::BTreeMap<String, IssueCustomField>,
}

pub(super) const ISSUE_COMPACT_OMITTED_FIELDS: &[&str] = &[
    "summary.id",
    "summary.project_key",
    "summary.priority",
    "summary.issue_type",
    "summary.assignee",
    "summary.reporter",
    "summary.parent_key",
    "summary.parent_summary",
    "summary.story_points",
    "summary.sprint_id",
    "summary.sprint_name",
    "summary.created_at",
    "summary.updated_at",
    "summary.web_url",
    "description_raw",
    "description_blocks",
];

impl IssueDetail {
    pub(crate) fn output(&self, compact: bool) -> serde_json::Value {
        if compact {
            serde_json::json!({
                "key": self.summary.key,
                "summary": self.summary.summary,
                "status": self.summary.status,
                "description_markdown": self.description_markdown,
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
        let custom_field_summaries: Vec<serde_json::Value> = self
            .custom_fields
            .iter()
            .map(
                |(id, cf)| match cf.name.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(name) => serde_json::json!({ "id": id, "name": name }),
                    None => serde_json::json!({ "id": id }),
                },
            )
            .collect();
        serde_json::json!({
            "key": self.summary.key,
            "summary": self.summary.summary,
            "status": self.summary.status,
            "description_markdown": self.description_markdown,
            "omitted": {
                "comments": self.summary.comment_count,
                "attachments": self.attachments.len(),
                "subtasks": self.subtasks.len(),
                "linked_issues": self.linked_issues.len(),
                "linked_pages": known("linked_pages", self.linked_pages.len()),
                "fix_versions": self.fix_versions.len(),
                "components": self.components.len(),
                "labels": self.summary.labels.len(),
                "fields": ISSUE_COMPACT_OMITTED_FIELDS,
                "custom_fields": custom_field_summaries,
            },
            "hint": hint,
        })
    }

    /// Returns only the requested standard or custom fields by issue key, keeping responses compact
    /// while distinguishing truly absent fields (`missing_fields`) from omitted ones.
    pub(crate) fn projected_output(&self, requested_fields: &[String]) -> serde_json::Value {
        let mut fields_out = serde_json::Map::new();
        let mut missing_fields: Vec<String> = Vec::new();
        let mut incomplete_out: Vec<String> = Vec::new();

        let mut push_incomplete = |col: &str| {
            if self.incomplete.iter().any(|n| n == col) && !incomplete_out.iter().any(|n| n == col)
            {
                incomplete_out.push(col.to_string());
            }
        };

        for raw in requested_fields {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let norm = trimmed.to_ascii_lowercase();
            let stripped = norm
                .strip_prefix("summary.")
                .or_else(|| norm.strip_prefix("custom_fields."))
                .unwrap_or(&norm);

            let matched_standard = match stripped {
                "id" => Some(("summary.id", serde_json::json!(self.summary.id))),
                "key" => Some(("key", serde_json::json!(self.summary.key))),
                "project_key" => Some((
                    "summary.project_key",
                    serde_json::json!(self.summary.project_key),
                )),
                "summary" => Some(("summary", serde_json::json!(self.summary.summary))),
                "status" => Some(("status", serde_json::json!(self.summary.status))),
                "priority" => Some(("summary.priority", serde_json::json!(self.summary.priority))),
                "issue_type" => Some((
                    "summary.issue_type",
                    serde_json::json!(self.summary.issue_type),
                )),
                "assignee" => Some(("summary.assignee", serde_json::json!(self.summary.assignee))),
                "reporter" => Some(("summary.reporter", serde_json::json!(self.summary.reporter))),
                "parent_key" => Some((
                    "summary.parent_key",
                    serde_json::json!(self.summary.parent_key),
                )),
                "parent_summary" => Some((
                    "summary.parent_summary",
                    serde_json::json!(self.summary.parent_summary),
                )),
                "labels" => Some(("labels", serde_json::json!(self.summary.labels))),
                "story_points" => Some((
                    "summary.story_points",
                    serde_json::json!(self.summary.story_points),
                )),
                "sprint_id" => Some((
                    "summary.sprint_id",
                    serde_json::json!(self.summary.sprint_id),
                )),
                "sprint_name" => Some((
                    "summary.sprint_name",
                    serde_json::json!(self.summary.sprint_name),
                )),
                "comment_count" => Some((
                    "summary.comment_count",
                    serde_json::json!(self.summary.comment_count),
                )),
                "attachment_count" => Some((
                    "summary.attachment_count",
                    serde_json::json!(self.summary.attachment_count),
                )),
                "created_at" => Some((
                    "summary.created_at",
                    serde_json::json!(self.summary.created_at),
                )),
                "updated_at" => Some((
                    "summary.updated_at",
                    serde_json::json!(self.summary.updated_at),
                )),
                "web_url" => Some(("summary.web_url", serde_json::json!(self.summary.web_url))),
                "description_markdown" | "description" => Some((
                    "description_markdown",
                    serde_json::json!(self.description_markdown),
                )),
                "description_raw" => {
                    Some(("description_raw", serde_json::json!(self.description_raw)))
                }
                "description_blocks" => Some((
                    "description_blocks",
                    serde_json::json!(self.description_blocks),
                )),
                "fix_versions" => Some(("fix_versions", serde_json::json!(self.fix_versions))),
                "components" => Some(("components", serde_json::json!(self.components))),
                "subtasks" => Some(("subtasks", serde_json::json!(self.subtasks))),
                "linked_issues" => Some(("linked_issues", serde_json::json!(self.linked_issues))),
                "linked_pages" => {
                    push_incomplete("linked_pages");
                    Some(("linked_pages", serde_json::json!(self.linked_pages)))
                }
                "attachments" => Some(("attachments", serde_json::json!(self.attachments))),
                "comments" => {
                    push_incomplete("comments");
                    Some(("comments", serde_json::json!(self.comments)))
                }
                "custom_fields" => Some(("custom_fields", serde_json::json!(self.custom_fields))),
                _ => None,
            };

            if let Some((out_key, val)) = matched_standard {
                fields_out.insert(out_key.to_string(), val);
                continue;
            }

            // Match populated custom field by ID (case-insensitive) or human display name.
            let mut matched_custom = false;
            for (cf_id, cf) in &self.custom_fields {
                let id_matches = cf_id.eq_ignore_ascii_case(stripped);
                let name_matches = cf
                    .name
                    .as_deref()
                    .map(|n| n.trim().eq_ignore_ascii_case(trimmed))
                    .unwrap_or(false);
                if id_matches || name_matches {
                    fields_out.insert(cf_id.clone(), serde_json::json!(cf));
                    matched_custom = true;
                }
            }

            if !matched_custom && !missing_fields.iter().any(|m| m == trimmed) {
                missing_fields.push(trimmed.to_string());
            }
        }

        let mut out = serde_json::json!({
            "key": self.summary.key,
            "fields": fields_out,
        });
        if !missing_fields.is_empty() {
            out["missing_fields"] = serde_json::json!(missing_fields);
        }
        if !incomplete_out.is_empty() {
            out["incomplete"] = serde_json::json!(incomplete_out);
        }
        out
    }

    pub(crate) fn write_output(&self) -> serde_json::Value {
        serde_json::json!({
            "key": self.summary.key,
            "summary": self.summary.summary,
            "status": self.summary.status,
            "web_url": self.summary.web_url,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OutgoingIssue {
    pub project_key: String,
    pub issue_type: String,
    pub summary: String,
    pub description_markdown: String,
    pub priority: Option<String>,
    pub assignee_id: Option<String>,
    pub labels: Vec<String>,
    pub parent_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IssueUpdate {
    pub summary: Option<String>,
    pub description_markdown: Option<String>,
    pub priority: Option<String>,
    /// `Some(Some(id))` assigns user, `Some(None)` unassigns, `None` leaves unchanged.
    #[serde(
        default,
        deserialize_with = "deserialize_assignee_patch",
        skip_serializing_if = "Option::is_none"
    )]
    pub assignee_id: Option<Option<String>>,
    pub labels: Option<Vec<String>>,
    /// `updated` timestamp from the caller's last read. When set, the edit is refused with HTTP 409
    /// unless the issue's current `fields.updated` still matches, compared right before the write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_updated: Option<String>,
}

fn deserialize_assignee_patch<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct JqlSearchPage {
    pub issues: Vec<IssueSummary>,
    pub next_page_token: Option<String>,
    pub next_start_at: Option<usize>,
    pub total: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFilter {
    pub id: String,
    pub name: String,
    pub jql: String,
    pub builtin: bool,
}
