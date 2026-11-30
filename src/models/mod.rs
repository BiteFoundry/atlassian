//! Shared normalized domain models across Jira, Jira Agile, Confluence, ADF/Rich Documents, Storage, Sync, and TUI.

mod common;
mod confluence;
mod doc;
mod federation;
mod jira;
#[cfg(test)]
mod tests;

#[cfg(test)]
use common::OFFSET_CURSOR_ERROR;
pub(crate) use common::{parse_offset_cursor, slice_page};
pub use common::{
    AttachmentItem, Collected, DownloadedFile, ListPage, StatusCategory, UserSummary,
};
pub use confluence::{
    ConfluenceComment, OutgoingPage, PageAncestor, PageDetail, PageSummary, PageUpdate,
    SpaceSummary, TocEntry,
};
pub use doc::{DocBlock, InlineNode, InlineStyle, PanelKind, TaskItem};
pub use federation::{
    CoreEvent, FederatedBoard, FederatedIssue, FederatedPage, FederatedProject, FederatedSearchHit,
    FederatedSpace, OpenItemTarget, SearchHitKind, SiteScope, SiteStatusSummary, UnifiedSearchHit,
    UpdateCheckResult,
};
pub use jira::{
    BoardColumn, BoardSummary, CrossRefTarget, IssueComment, IssueCustomField, IssueDetail,
    IssuePriority, IssueStatus, IssueSummary, IssueTransition, IssueType, IssueUpdate,
    JqlSearchPage, LinkedConfluencePage, LinkedIssueItem, OutgoingIssue, ProjectSummary,
    SavedFilter, SprintSummary, SubtaskSummary,
};
