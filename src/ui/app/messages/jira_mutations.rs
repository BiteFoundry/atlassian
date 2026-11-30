//! Asynchronous Jira mutation `UiMsg` handlers (create/update, delete, comments).

use crate::models::{IssueDetail, StatusCategory};

use super::super::{
    state::{UiState, WorkspaceTab},
    AppState,
};

pub(super) struct CommentAdded {
    pub(super) site_id: String,
    pub(super) issue_key: Option<String>,
    pub(super) page_id: Option<String>,
    pub(super) optimistic_id: Option<String>,
    pub(super) task_label: String,
    pub(super) clear_draft_key: Option<String>,
    pub(super) result: Result<(), String>,
}

impl AppState {
    pub(super) fn handle_issue_mutated(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        detail: IssueDetail,
        toast: String,
        clear_draft_key: Option<String>,
    ) {
        if let Some(dk) = clear_draft_key.as_deref() {
            self.clear_draft_and_save(dk);
        }
        let key = detail.summary.key.clone();
        let summary = detail.summary.summary.clone();
        let is_create = toast.starts_with("Created ")
            || clear_draft_key
                .as_deref()
                .is_some_and(|dk| dk.contains("issue:new"));
        ui.tasks.finish(&format!("Assign {key} to me"), None);
        ui.tasks.finish(&format!("Assign {key}"), None);
        ui.tasks.finish(&format!("Update {key}"), None);
        ui.tasks.finish("Create issue", None);
        if self.site_scope.matches(&site_id) {
            let mut inserted_at_zero = false;
            if let Some(pos) = self.issues.iter().enumerate().position(|(idx, i)| {
                i.key == key
                    && self
                        .issue_site_ids
                        .get(idx)
                        .map(|s| s.eq_ignore_ascii_case(&site_id))
                        .unwrap_or(true)
            }) {
                self.issues[pos] = detail.summary.clone();
            } else if is_create || !self.issues_custom_query {
                let had_issues = !self.issues.is_empty();
                self.issues.insert(0, detail.summary.clone());
                self.issue_site_ids.insert(0, site_id.clone());
                inserted_at_zero = had_issues;
            }

            if self
                .board_issue_site_id
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case(&site_id))
                .unwrap_or(true)
            {
                if let Some(it) = self.board_issues.iter_mut().find(|i| i.key == key) {
                    *it = detail.summary.clone();
                } else if is_create {
                    let board_matches = self.active_board(ui).is_some_and(|b| {
                        b.project_key
                            .as_deref()
                            .is_none_or(|pk| pk.eq_ignore_ascii_case(&detail.summary.project_key))
                    });
                    let sprint_matches = match self.active_board_sprint_id {
                        None => true,
                        Some(sid) => detail.summary.sprint_id == Some(sid),
                    };
                    if board_matches && sprint_matches {
                        self.board_issues.insert(0, detail.summary.clone());
                    }
                }
            }

            let (_, site_client) = self.site_id_and_client_for(Some(&site_id));
            let known_me = self.known_me_for_site(&site_id, &site_client);
            let is_open = !matches!(detail.summary.status.category, StatusCategory::Done);
            let assigned_to_me = known_me.as_ref().map(|me| {
                detail
                    .summary
                    .assignee
                    .as_ref()
                    .is_some_and(|u| u.id.eq_ignore_ascii_case(&me.id))
            });
            if let Some(pos) = self.my_issues.iter().enumerate().position(|(idx, it)| {
                it.key == key
                    && self
                        .my_issue_site_ids
                        .get(idx)
                        .map(|s| s.eq_ignore_ascii_case(&site_id))
                        .unwrap_or(true)
            }) {
                if !is_open || assigned_to_me == Some(false) {
                    self.remove_my_issue(&site_id, &key);
                } else {
                    self.my_issues[pos] = detail.summary.clone();
                }
            } else if is_open && assigned_to_me == Some(true) {
                let show_pill = self.is_multi_site_all_mode();
                let pill = show_pill.then(|| self.site_display_label(&site_id));
                self.my_issues.insert(0, detail.summary.clone());
                self.my_issue_site_ids.insert(0, site_id.clone());
                self.my_issue_site_labels.insert(0, pill);
            }

            let should_update_active = is_create
                || self.active_issue.is_none()
                || self.active_issue.as_ref().is_some_and(|cur| {
                    cur.summary.key == key
                        && self
                            .active_issue_site_id
                            .as_deref()
                            .map(|s| s.eq_ignore_ascii_case(&site_id))
                            .unwrap_or(true)
                });
            if should_update_active {
                let detail_ts = detail.summary.updated_at.clone();
                self.active_issue = Some(detail);
                self.active_issue_site_id = Some(site_id.clone());
                self.active_issue_target = Some((site_id, key.clone()));
                self.active_issue_detail_updated_at = Some(detail_ts);
                if inserted_at_zero && is_create && ui.active_tab == WorkspaceTab::Issues {
                    ui.issue_ui.selected_issue = 0;
                } else if inserted_at_zero {
                    ui.issue_ui.selected_issue = ui.issue_ui.selected_issue.saturating_add(1);
                }
            } else if inserted_at_zero {
                ui.issue_ui.selected_issue = ui.issue_ui.selected_issue.saturating_add(1);
            }
        }
        self.refresh_scoped_cache_counts();
        self.clamp_selections(ui);
        ui.success(&toast);
        self.notify_desktop_issue(&key, &summary);
    }

    pub(super) fn handle_issue_deleted(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        key: String,
        task_label: String,
    ) {
        ui.tasks.finish(&task_label, None);
        self.board_issues.retain(|i| i.key != key);
        let mut kept_issues = Vec::with_capacity(self.issues.len());
        let mut kept_sites = Vec::with_capacity(self.issue_site_ids.len());
        for (idx, issue) in self.issues.drain(..).enumerate() {
            let row_site = self.issue_site_ids.get(idx).cloned().unwrap_or_default();
            let same = issue.key == key
                && (row_site.is_empty() || row_site.eq_ignore_ascii_case(&site_id));
            if !same {
                kept_issues.push(issue);
                if !row_site.is_empty() {
                    kept_sites.push(row_site);
                }
            }
        }
        self.issues = kept_issues;
        self.issue_site_ids = kept_sites;
        if self
            .active_issue
            .as_ref()
            .is_some_and(|d| d.summary.key == key)
        {
            self.active_issue = None;
            self.active_issue_target = None;
        }
        ui.issue_render_cache.clear();
        self.clamp_selections(ui);
        ui.success(format!("Deleted Jira issue {key}"));
    }

    pub(super) fn handle_comment_added(&mut self, ui: &mut UiState, data: CommentAdded) {
        let CommentAdded {
            site_id,
            issue_key,
            page_id,
            optimistic_id,
            task_label,
            clear_draft_key,
            result,
        } = data;
        match result {
            Ok(()) => {
                if let Some(dk) = clear_draft_key.as_deref() {
                    self.clear_draft_and_save(dk);
                }
                ui.tasks.finish(&task_label, None);
                ui.success("Comment posted");
                if let Some(k) = issue_key {
                    self.notify_desktop_issue(&k, "Comment posted");
                    if self
                        .current_open_issue_identity()
                        .is_some_and(|(sid, cur_k)| {
                            sid.eq_ignore_ascii_case(&site_id) && cur_k == k
                        })
                    {
                        self.request_issue_detail_for_site(ui, Some(&site_id), &k);
                    }
                }
                if let Some(pid) = page_id {
                    let space = self
                        .active_page
                        .as_ref()
                        .filter(|p| p.summary.id == pid)
                        .map(|p| p.summary.space_key.clone())
                        .unwrap_or_default();
                    let title = self
                        .active_page
                        .as_ref()
                        .filter(|p| p.summary.id == pid)
                        .map(|p| p.summary.title.clone())
                        .unwrap_or_else(|| format!("Page #{pid}"));
                    self.notify_desktop_page(&space, &format!("Comment posted on {title}"));
                    if self
                        .current_open_page_identity()
                        .is_some_and(|(sid, cur_p)| {
                            sid.eq_ignore_ascii_case(&site_id) && cur_p == pid
                        })
                    {
                        self.request_page_detail_for_site(ui, Some(&site_id), &pid);
                    }
                }
            }
            Err(e) => {
                let msg = format!("Failed to post comment (draft preserved): {e}");
                ui.tasks.finish(&task_label, Some(msg.clone()));
                if let Some(ref opt_id) = optimistic_id {
                    if let Some(ref k) = issue_key {
                        if let Some(detail) = &mut self.active_issue {
                            if detail.summary.key == *k {
                                detail.comments.retain(|c| c.id != *opt_id);
                            }
                        }
                        self.bump_local_comment_count(Some(&site_id), k, -1);
                    }
                    if let Some(ref pid) = page_id {
                        if let Some(page) = &mut self.active_page {
                            if page.summary.id == *pid {
                                page.comments.retain(|c| c.id != *opt_id);
                            }
                        }
                    }
                }
                ui.error(&msg);
                self.notify_desktop("Atlassian Comment Error", &msg);
            }
        }
    }
}
