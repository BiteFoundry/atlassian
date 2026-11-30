//! Asynchronous `UiMsg` event handler decomposed by domain (Jira, Confluence, Media, Workspace).

mod confluence;
mod jira;
mod jira_mutations;
mod media;
mod workspace;

use super::{
    state::{UiMsg, UiState},
    AppState,
};

impl AppState {
    pub fn handle_ui_msg(&mut self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            UiMsg::BoardsLoaded(_)
            | UiMsg::BoardDataLoaded { .. }
            | UiMsg::BoardLoadFailed { .. }
            | UiMsg::IssuesLoaded { .. }
            | UiMsg::IssuesLoadFailed { .. }
            | UiMsg::SavedFiltersLoaded(_)
            | UiMsg::IssueDetailLoaded { .. }
            | UiMsg::IssueMutated { .. }
            | UiMsg::IssueTransitioned { .. }
            | UiMsg::IssueTransitionFailed { .. }
            | UiMsg::KanbanDropAmbiguous { .. }
            | UiMsg::IssueAssignFailed { .. }
            | UiMsg::IssueActionFailed { .. }
            | UiMsg::IssueDeleted { .. }
            | UiMsg::TransitionsLoaded { .. }
            | UiMsg::AssignableUsersLoaded { .. }
            | UiMsg::CommentAdded { .. } => self.handle_jira_ui_msg(ui, msg),

            UiMsg::SpacesLoaded(_)
            | UiMsg::RootPagesLoaded { .. }
            | UiMsg::ChildPagesLoaded { .. }
            | UiMsg::PageDetailLoaded { .. }
            | UiMsg::PageMutated { .. }
            | UiMsg::PageActionFailed { .. }
            | UiMsg::PageDeleted { .. }
            | UiMsg::PageMoved { .. }
            | UiMsg::PageMoveFailed { .. } => self.handle_confluence_ui_msg(ui, msg),

            UiMsg::ImageLoaded { .. }
            | UiMsg::HtmlAttachmentLoaded { .. }
            | UiMsg::PreviewImageSniffedAsHtml { .. }
            | UiMsg::HtmlServed(_)
            | UiMsg::AttachmentDownloaded { .. }
            | UiMsg::AttachmentUploaded { .. } => self.handle_media_ui_msg(ui, msg),

            other => self.handle_workspace_ui_msg(ui, other),
        }
    }
}
