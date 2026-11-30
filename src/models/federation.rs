use serde::{Deserialize, Serialize};

use super::{BoardSummary, IssueSummary, PageSummary, ProjectSummary, SpaceSummary, SprintSummary};

// ============================================================================
// Unified Search, Updater & Background Sync Events
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchHitKind {
    JiraIssue,
    ConfluencePage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedSearchHit {
    pub kind: SearchHitKind,
    pub id_or_key: String,
    pub container: String,
    pub title: String,
    pub snippet: String,
    pub status_or_version: String,
    pub updated_at: String,
    pub web_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub asset_name: Option<String>,
    pub asset_size: Option<u64>,
    pub updated: bool,
    pub binary_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpenItemTarget {
    JiraIssue { site_id: String, key: String },
    ConfluencePage { site_id: String, page_id: String },
}

impl OpenItemTarget {
    pub fn site_id(&self) -> &str {
        match self {
            Self::JiraIssue { site_id, .. } | Self::ConfluencePage { site_id, .. } => site_id,
        }
    }
}

#[derive(Debug, Clone)]
pub enum CoreEvent {
    SyncStarted,
    SyncFinished {
        summary: String,
    },
    ProjectsUpdated {
        site_id: String,
        items: Vec<ProjectSummary>,
    },
    BoardsUpdated {
        site_id: String,
        items: Vec<BoardSummary>,
    },
    BoardIssuesUpdated {
        site_id: String,
        board_id: i64,
        sprint: Option<SprintSummary>,
        issues: Vec<IssueSummary>,
    },
    IssuesUpdated {
        site_id: String,
        issues: Vec<IssueSummary>,
    },
    SpacesUpdated {
        site_id: String,
        items: Vec<SpaceSummary>,
    },
    SpacePagesUpdated {
        site_id: String,
        space_key: String,
        pages: Vec<PageSummary>,
    },
    OpenIssueRevision {
        site_id: String,
        summary: Box<IssueSummary>,
    },
    OpenPageRevision {
        site_id: String,
        summary: PageSummary,
    },
    SyncError(String),
}

// ============================================================================
// Multi-Site Federation Models
// ============================================================================

/// Scope filter for federated vs single-site queries across SQLite, Sync, TUI, CLI, HTTP, and MCP.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "scope", content = "site_id", rename_all = "snake_case")]
pub enum SiteScope {
    #[default]
    All,
    Only(String),
}

impl SiteScope {
    pub fn from_optional(site_id: Option<&str>) -> Self {
        match site_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) if !id.eq_ignore_ascii_case("all") => Self::Only(id.to_string()),
            _ => Self::All,
        }
    }

    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    pub fn site_id(&self) -> Option<&str> {
        match self {
            Self::All => None,
            Self::Only(id) => Some(id.as_str()),
        }
    }

    pub fn matches(&self, site_id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(target) => target.eq_ignore_ascii_case(site_id.trim()),
        }
    }
}

/// Aggregated status and cache statistics for one registered Atlassian site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SiteStatusSummary {
    pub site_id: String,
    pub name: String,
    pub site_url: String,
    pub deployment: crate::config::DeploymentKind,
    pub auth_kind: String,
    pub enabled: bool,
    pub last_synced_at: Option<String>,
    pub last_error: Option<String>,
    pub issue_count: usize,
    pub page_count: usize,
}

/// Site-tagged wrapper around [`ProjectSummary`] for federated multi-site views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederatedProject {
    #[serde(default)]
    pub site_id: String,
    #[serde(default)]
    pub site_name: Option<String>,
    #[serde(flatten)]
    pub project: ProjectSummary,
}

impl FederatedProject {
    pub fn new(
        site_id: impl Into<String>,
        site_name: Option<String>,
        project: ProjectSummary,
    ) -> Self {
        Self {
            site_id: site_id.into(),
            site_name,
            project,
        }
    }
}

/// Site-tagged wrapper around [`BoardSummary`] for federated multi-site views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederatedBoard {
    #[serde(default)]
    pub site_id: String,
    #[serde(default)]
    pub site_name: Option<String>,
    #[serde(flatten)]
    pub board: BoardSummary,
}

impl FederatedBoard {
    pub fn new(site_id: impl Into<String>, site_name: Option<String>, board: BoardSummary) -> Self {
        Self {
            site_id: site_id.into(),
            site_name,
            board,
        }
    }
}

/// Site-tagged wrapper around [`IssueSummary`] for federated multi-site views.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FederatedIssue {
    #[serde(default)]
    pub site_id: String,
    #[serde(default)]
    pub site_name: Option<String>,
    #[serde(flatten)]
    pub issue: IssueSummary,
}

impl FederatedIssue {
    pub fn new(site_id: impl Into<String>, site_name: Option<String>, issue: IssueSummary) -> Self {
        Self {
            site_id: site_id.into(),
            site_name,
            issue,
        }
    }
}

/// Site-tagged wrapper around [`SpaceSummary`] for federated multi-site views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederatedSpace {
    #[serde(default)]
    pub site_id: String,
    #[serde(default)]
    pub site_name: Option<String>,
    #[serde(flatten)]
    pub space: SpaceSummary,
}

impl FederatedSpace {
    pub fn new(site_id: impl Into<String>, site_name: Option<String>, space: SpaceSummary) -> Self {
        Self {
            site_id: site_id.into(),
            site_name,
            space,
        }
    }
}

/// Site-tagged wrapper around [`PageSummary`] for federated multi-site views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederatedPage {
    #[serde(default)]
    pub site_id: String,
    #[serde(default)]
    pub site_name: Option<String>,
    #[serde(flatten)]
    pub page: PageSummary,
}

impl FederatedPage {
    pub fn new(site_id: impl Into<String>, site_name: Option<String>, page: PageSummary) -> Self {
        Self {
            site_id: site_id.into(),
            site_name,
            page,
        }
    }
}

/// Site-tagged wrapper around [`UnifiedSearchHit`] for federated multi-site search results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederatedSearchHit {
    #[serde(default)]
    pub site_id: String,
    #[serde(default)]
    pub site_name: Option<String>,
    #[serde(flatten)]
    pub hit: UnifiedSearchHit,
}

impl FederatedSearchHit {
    pub fn new(
        site_id: impl Into<String>,
        site_name: Option<String>,
        hit: UnifiedSearchHit,
    ) -> Self {
        Self {
            site_id: site_id.into(),
            site_name,
            hit,
        }
    }
}
