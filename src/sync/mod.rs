//! Background synchronization engine for Jira projects, boards, active sprint issues,
//! and Confluence spaces & root page trees, with per-endpoint circuit breakers,
//! `Retry-After` / exponential backoff, and quiet transient-error handling.

mod circuit_breaker;
mod controller;
mod engine;
mod full_sync;
mod multi_site;
mod open_item;
mod resources;
#[cfg(test)]
mod tests;

use crate::models::{IssueSummary, PageSummary};

pub use circuit_breaker::{
    classify_sync_error, compute_backoff_ms, parse_retry_after_secs, CircuitBreakerMap,
    CircuitBreakerRegistry, CircuitOpenReason, CircuitState, CircuitTripResult,
    EndpointCircuitBreaker, SiteEndpointKey, SyncEndpoint, SyncErrorKind,
};
pub use controller::{
    bootstrap_workspace, bootstrap_workspace_for_site, sync_site, MultiSiteSyncOutcome,
    SiteSyncResult, SiteSyncTarget, SyncCommand, SyncController,
};
pub use engine::spawn_sync_engine;
#[allow(unused_imports)]
pub(crate) use full_sync::format_sync_summary;
pub use multi_site::{
    run_multi_site_sync, spawn_multi_site_sync_engine, spawn_multi_site_sync_engine_with_status,
    sync_targets,
};
pub(crate) use resources::load_board_for_site;
pub use resources::{
    load_board_issues_for_site, load_child_pages_for_site, load_space_root_pages_for_site,
    store_board_issues_for_site, store_child_pages_for_site, store_space_root_pages_for_site,
};

/// Non-intrusive status summary emitted when background polling encounters transient failures.
pub const POLL_RETRY_SUMMARY: &str = "Sync paused; retrying automatically";

/// Default site identifier used by single-site callers for backwards compatibility.
pub const DEFAULT_SITE_ID: &str = "default";

/// Default bounded concurrency for parallel multi-site synchronization.
pub const DEFAULT_MULTI_SITE_CONCURRENCY: usize = 4;

/// Lightweight open-item revision check cadence (separate from the 45s full workspace sweep).
pub const OPEN_ITEM_POLL_SECS: u64 = 5;

/// Sentinel stored on `OpenIssueRevision::summary.id` and `OpenPageRevision::summary.status`
/// when the 5s open-item watcher receives HTTP 404 (external deletion).
pub const OPEN_ITEM_NOT_FOUND_SENTINEL: &str = "__atlassian_not_found__";

/// Returns `true` when an `OpenIssueRevision` payload signals an HTTP 404 external deletion.
pub fn is_open_issue_not_found(summary: &IssueSummary) -> bool {
    summary.id == OPEN_ITEM_NOT_FOUND_SENTINEL
}

/// Returns `true` when an `OpenPageRevision` payload signals an HTTP 404 external deletion.
pub fn is_open_page_not_found(summary: &PageSummary) -> bool {
    summary.status == OPEN_ITEM_NOT_FOUND_SENTINEL
}
