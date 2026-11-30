//! Jira Platform REST API (Cloud v3 `/rest/api/3/search/jql` + ADF, Data Center v2 `/rest/api/2/search` + Wiki Markup).

mod issues;
mod mutations;
mod parse;
#[cfg(test)]
mod tests;
mod workflow;

use crate::{atlassian::AtlassianClient, config::DeploymentKind};

pub(crate) use parse::normalize_issue_summary;

/// Subresource fetch health flags returned alongside [`crate::models::IssueDetail`] so callers can
/// preserve previously cached collections on transient 503/429/403 subresource errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IssueSubresourceStatus {
    pub remote_links_ok: bool,
}

impl AtlassianClient {
    pub(super) fn jira_api_version(&self) -> &'static str {
        match self.deployment() {
            DeploymentKind::Cloud => "3",
            DeploymentKind::DataCenter => "2",
        }
    }
}
