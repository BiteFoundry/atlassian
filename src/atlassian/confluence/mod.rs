//! Confluence REST API (Cloud v2 `/wiki/api/v2` + CQL `/wiki/rest/api/search`, Data Center v1 `/rest/api/content`).

mod comments;
mod mutations;
mod pages;
mod parse;
mod spaces;
#[cfg(test)]
mod tests;

/// Subresource fetch health flags returned alongside [`crate::models::PageDetail`] so callers can
/// preserve previously cached labels, attachments, comments, or ancestors on transient subresource failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PageSubresourceStatus {
    pub labels_ok: bool,
    pub attachments_ok: bool,
    pub comments_ok: bool,
    pub ancestors_ok: bool,
}
