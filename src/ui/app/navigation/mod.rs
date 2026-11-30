//! Selection projections, Kanban/tree views, cross-app navigation history, and overlay builders.

mod cross_refs;
mod projections;

use std::time::Instant;

use crate::{
    models::{BoardSummary, OpenItemTarget},
    sync,
    ui::overlays::{comment::CommentTarget, Overlay},
};

use super::{
    state::{UiState, WorkspaceTab},
    AppState, FOCUS_CHECK_DEBOUNCE,
};

impl AppState {
    pub fn active_board(&self, ui: &UiState) -> Option<&BoardSummary> {
        self.boards.get(ui.board_ui.selected_board)
    }

    pub fn active_board_with_site(&self, ui: &UiState) -> Option<(String, BoardSummary)> {
        let board = self.active_board(ui)?.clone();
        let site_id = self
            .active_board_site_id(ui)
            .map(str::to_string)
            .unwrap_or_else(|| self.effective_site_id_and_client().0);
        Some((site_id, board))
    }

    pub fn active_board_site_id(&self, ui: &UiState) -> Option<&str> {
        self.board_site_ids
            .get(ui.board_ui.selected_board)
            .map(String::as_str)
            .or(self.board_issue_site_id.as_deref())
    }

    pub fn active_space_site_id(&self, ui: &UiState) -> Option<&str> {
        self.space_site_ids
            .get(ui.confluence_ui.selected_space)
            .map(String::as_str)
    }

    /// Identifies the single currently open Jira issue or Confluence page on screen,
    /// including its canonical `site_id`, shared by selection, focus return, and periodic checks.
    pub fn current_open_target(&self, ui: &UiState) -> Option<OpenItemTarget> {
        if let Some(top) = ui.overlays.last() {
            match top {
                Overlay::Comment(ov) => match &ov.target {
                    CommentTarget::Issue(key) => {
                        let sid = self
                            .active_issue_site_id
                            .clone()
                            .unwrap_or_else(|| self.effective_site_id_and_client().0);
                        return Some(OpenItemTarget::JiraIssue {
                            site_id: sid,
                            key: key.clone(),
                        });
                    }
                    CommentTarget::Page { page_id, .. } => {
                        let sid = self
                            .active_page_site_id
                            .clone()
                            .unwrap_or_else(|| self.effective_site_id_and_client().0);
                        return Some(OpenItemTarget::ConfluencePage {
                            site_id: sid,
                            page_id: page_id.clone(),
                        });
                    }
                },
                Overlay::IssueForm(ov) => {
                    if let Some(ref key) = ov.edit_key {
                        let sid = self
                            .active_issue_site_id
                            .clone()
                            .unwrap_or_else(|| self.effective_site_id_and_client().0);
                        return Some(OpenItemTarget::JiraIssue {
                            site_id: sid,
                            key: key.clone(),
                        });
                    }
                }
                Overlay::PageForm(ov) => {
                    if let Some(ref page_id) = ov.edit_page_id {
                        let sid = self
                            .active_page_site_id
                            .clone()
                            .unwrap_or_else(|| self.effective_site_id_and_client().0);
                        return Some(OpenItemTarget::ConfluencePage {
                            site_id: sid,
                            page_id: page_id.clone(),
                        });
                    }
                }
                _ => {}
            }
        }

        match ui.active_tab {
            WorkspaceTab::Confluence => {
                if let Some((ref sid, ref pid)) = self.active_page_target {
                    return Some(OpenItemTarget::ConfluencePage {
                        site_id: sid.clone(),
                        page_id: pid.clone(),
                    });
                }
                self.active_page.as_ref().map(|p| {
                    let sid = self
                        .active_page_site_id
                        .clone()
                        .or_else(|| self.active_space_site_id(ui).map(str::to_string))
                        .unwrap_or_else(|| self.effective_site_id_and_client().0);
                    OpenItemTarget::ConfluencePage {
                        site_id: sid,
                        page_id: p.summary.id.clone(),
                    }
                })
            }
            WorkspaceTab::Issues => {
                if let Some((ref sid, ref key)) = self.active_issue_target {
                    return Some(OpenItemTarget::JiraIssue {
                        site_id: sid.clone(),
                        key: key.clone(),
                    });
                }
                if let Some(ref d) = self.active_issue {
                    let sid = self
                        .active_issue_site_id
                        .clone()
                        .unwrap_or_else(|| self.effective_site_id_and_client().0);
                    return Some(OpenItemTarget::JiraIssue {
                        site_id: sid,
                        key: d.summary.key.clone(),
                    });
                }
                None
            }
            WorkspaceTab::Board => {
                if !ui.board_ui.drawer_open
                    && self.active_issue.is_none()
                    && self.active_issue_target.is_none()
                {
                    return None;
                }
                if let Some((ref sid, ref key)) = self.active_issue_target {
                    return Some(OpenItemTarget::JiraIssue {
                        site_id: sid.clone(),
                        key: key.clone(),
                    });
                }
                self.active_issue.as_ref().map(|d| {
                    let sid = self
                        .active_issue_site_id
                        .clone()
                        .or_else(|| self.active_board_site_id(ui).map(str::to_string))
                        .unwrap_or_else(|| self.effective_site_id_and_client().0);
                    OpenItemTarget::JiraIssue {
                        site_id: sid,
                        key: d.summary.key.clone(),
                    }
                })
            }
            _ => {
                if matches!(ui.overlays.last(), Some(Overlay::Attachments(_))) {
                    if let Some((ref sid, ref pid)) = self.active_page_target {
                        return Some(OpenItemTarget::ConfluencePage {
                            site_id: sid.clone(),
                            page_id: pid.clone(),
                        });
                    }
                    if let Some((ref sid, ref key)) = self.active_issue_target {
                        return Some(OpenItemTarget::JiraIssue {
                            site_id: sid.clone(),
                            key: key.clone(),
                        });
                    }
                }
                None
            }
        }
    }

    /// Synchronizes the currently open object with the background sync engine's 5s watcher.
    pub fn sync_open_item_watch(&mut self, ui: &UiState) {
        let target = self.current_open_target(ui);
        if target != self.last_watched_open_item {
            self.last_watched_open_item = target.clone();
            let _ = self
                .sync_ctrl
                .request(sync::SyncCommand::WatchOpenItem { target });
        }
    }

    /// Triggered on terminal `FocusGained`: immediately checks the open screen object's revision
    /// (and refreshes comments/attachments if their dedicated panel is currently visible).
    pub fn handle_focus_gained(&mut self, ui: &mut UiState) {
        self.sync_open_item_watch(ui);
        let Some(target) = self.current_open_target(ui) else {
            return;
        };
        let now = Instant::now();
        if let Some(prev) = self.last_focus_check_at {
            if now.saturating_duration_since(prev) < FOCUS_CHECK_DEBOUNCE
                && self.last_watched_open_item.as_ref() == Some(&target)
            {
                return;
            }
        }
        self.last_focus_check_at = Some(now);
        let _ = self
            .sync_ctrl
            .request(sync::SyncCommand::CheckOpenItemNow { target });

        match ui.overlays.last() {
            Some(Overlay::Attachments(_)) => self.request_attachments_refresh(ui),
            Some(Overlay::Comment(_)) => self.request_comments_refresh(ui),
            _ => {}
        }
    }

    pub(super) fn current_open_issue_identity(&self) -> Option<(String, String)> {
        if let Some((ref sid, ref key)) = self.active_issue_target {
            return Some((sid.clone(), key.clone()));
        }
        self.active_issue.as_ref().map(|d| {
            let sid = self
                .active_issue_site_id
                .clone()
                .unwrap_or_else(|| self.effective_site_id_and_client().0);
            (sid, d.summary.key.clone())
        })
    }

    pub(super) fn current_open_page_identity(&self) -> Option<(String, String)> {
        if let Some((ref sid, ref pid)) = self.active_page_target {
            return Some((sid.clone(), pid.clone()));
        }
        self.active_page.as_ref().map(|p| {
            let sid = self
                .active_page_site_id
                .clone()
                .unwrap_or_else(|| self.effective_site_id_and_client().0);
            (sid, p.summary.id.clone())
        })
    }
}
