//! Shared leaf MCP constants, options, site/client resolution, cache refresh, and error helpers.
//!
//! Kept free of `super::*` imports so `catalog`, `args`, `jira`, `confluence`, `workspace`, and
//! `mod` form a strict DAG with zero reverse edges.

use std::{path::Path, sync::OnceLock};

use serde_json::json;

use crate::{
    atlassian::{body::TextReplacement, client::error_payload, AtlassianClient, SiteClientPool},
    config::AppConfig,
    storage::Storage,
};

pub(super) const SERVER_NAME: &str = "atlassian";

/// Default tool response budget, sized for large collections and full document bodies.
pub(crate) const MAX_MCP_OUTPUT_CHARS: usize = 512_000;

pub(super) const OFFLINE_JQL_ERROR: &str = "jql cannot be evaluated offline; pass query (a full-text search of the cache) and/or project, or leave offline unset";
pub(super) const ASSIGNEE_REQUIRED: &str =
    "assignee_id is required: pass an account id / username, \"me\", or null to unassign";

pub(super) type BodyInputs = (Option<String>, Option<String>, Option<TextReplacement>);

/// Exact set of read-only query tools exposed when `--read-only` is active.
/// Shared by both `tools/list` and `tools/call`.
pub const READ_ONLY_TOOLS: &[&str] = &[
    "get_myself",
    "list_projects",
    "list_boards",
    "list_sprints",
    "get_board_issues",
    "search_jira_issues",
    "get_jira_issue",
    "list_jira_transitions",
    "list_confluence_spaces",
    "list_space_pages",
    "list_child_pages",
    "get_confluence_page",
    "search_confluence_pages",
    "list_sites",
    "search_all",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpOptions {
    pub read_only: bool,
    pub max_output_chars: usize,
}

impl Default for McpOptions {
    fn default() -> Self {
        Self::FULL
    }
}

impl McpOptions {
    pub const FULL: Self = Self {
        read_only: false,
        max_output_chars: MAX_MCP_OUTPUT_CHARS,
    };
    pub const READ_ONLY: Self = Self {
        read_only: true,
        ..Self::FULL
    };

    pub fn allows_tool(self, name: &str) -> bool {
        !self.read_only || READ_ONLY_TOOLS.contains(&name)
    }
}

/// The [`SiteClientPool`] of one MCP session: built from its config on the first call that
/// targets another site, then reused (one TLS root store and `reqwest::Client`). A failed build
/// is not cached, so the next call retries as before.
#[derive(Default)]
pub(super) struct SharedSitePool(pub(super) OnceLock<SiteClientPool>);

impl SharedSitePool {
    pub(super) fn get(&self, config: &AppConfig) -> anyhow::Result<&SiteClientPool> {
        if let Some(pool) = self.0.get() {
            return Ok(pool);
        }
        let pool = SiteClientPool::from_config(config)?;
        Ok(self.0.get_or_init(|| pool))
    }
}

/// Site scope of a tool call: Ok(None) means every site. See [AppConfig::resolve_site_scope].
pub(super) fn resolve_mcp_site_id(
    config: &AppConfig,
    fallback_client: &AtlassianClient,
    raw_site: Option<&str>,
) -> Result<Option<String>, String> {
    config.resolve_site_scope(raw_site, fallback_client.site_id())
}

pub(super) fn resolve_mcp_single_site_id(
    config: &AppConfig,
    fallback_client: &AtlassianClient,
    raw_site: Option<&str>,
) -> Result<String, String> {
    let Some(trimmed) = raw_site.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(fallback_client.site_id().to_string());
    };
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok(fallback_client.site_id().to_string());
    }
    if let Some(found) = config.find_effective_site(trimmed) {
        return Ok(found.id);
    }
    if trimmed.eq_ignore_ascii_case(fallback_client.site_id()) {
        return Ok(fallback_client.site_id().to_string());
    }
    Err(format!("site not found: '{trimmed}'"))
}

pub(super) fn resolve_mcp_client(
    config: &AppConfig,
    fallback_client: &AtlassianClient,
    site_pool: &SharedSitePool,
    raw_site: Option<&str>,
) -> Result<(String, AtlassianClient), String> {
    let Some(trimmed) = raw_site.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((
            fallback_client.site_id().to_string(),
            fallback_client.clone(),
        ));
    };
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok((
            fallback_client.site_id().to_string(),
            fallback_client.clone(),
        ));
    }
    let canonical = config
        .find_effective_site(trimmed)
        .map(|s| s.id)
        .unwrap_or_else(|| trimmed.to_string());
    if canonical.eq_ignore_ascii_case(fallback_client.site_id()) {
        return Ok((
            fallback_client.site_id().to_string(),
            fallback_client.clone(),
        ));
    }
    // A pool that cannot be built (TLS roots, config) is not an unknown site: report its error.
    let pool = site_pool
        .get(config)
        .map_err(|err| format!("could not prepare a client for site '{trimmed}': {err:#}"))?;
    match pool.client_for(&canonical) {
        Ok(c) => Ok((c.site_id().to_string(), c)),
        Err(_) => Err(format!("site not found: '{trimmed}'")),
    }
}

pub(super) async fn refresh_mcp_issue_cache(
    client: &AtlassianClient,
    storage: &Storage,
    site_id: &str,
    key: &str,
) {
    if let Ok((mut detail, meta)) = client.get_issue_with_meta(key).await {
        let _ = storage.upsert_issue_detail_for_site_merging(
            site_id,
            &mut detail,
            !meta.remote_links_ok,
        );
    }
}

pub(super) async fn refresh_mcp_page_cache(
    client: &AtlassianClient,
    storage: &Storage,
    site_id: &str,
    page_id: &str,
) {
    if let Ok((mut detail, meta)) = client
        .get_page_with_meta_in_cache(page_id, site_id, storage)
        .await
    {
        let _ = storage.upsert_page_detail_for_site_with_meta(site_id, &mut detail, meta);
    }
}

pub(super) fn format_error(err: anyhow::Error) -> String {
    let payload = json!({
        "ok": false,
        "error": error_payload(&err),
    });
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
}

pub(crate) fn normalize_abs_path(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });
    let raw = abs.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}
