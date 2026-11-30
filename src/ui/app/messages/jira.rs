//! Asynchronous Jira `UiMsg` dispatch and read-path handlers (boards, lists, details, pickers).

use std::sync::atomic::Ordering;

use crate::{
    models::{BoardColumn, IssueDetail, IssueSummary, SprintSummary, StatusCategory},
    ui::overlays::Overlay,
};

use super::super::{
    helpers::{builtin_filters, site_matches},
    state::{UiMsg, UiState},
    AppState,
};
use super::jira_mutations::CommentAdded;

struct BoardDataLoaded {
    seq: u64,
    site_id: String,
    board_id: i64,
    requested_sprint_id: Option<i64>,
    columns: Vec<BoardColumn>,
    sprints: Vec<SprintSummary>,
    issues: Vec<IssueSummary>,
}

impl AppState {
    pub(super) fn handle_jira_ui_msg(&mut self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            UiMsg::BoardsLoaded(Ok(boards)) => {
                self.boards = boards;
                self.clamp_selections(ui);
            }
            UiMsg::BoardsLoaded(Err(e)) => ui.error(e),
            UiMsg::BoardDataLoaded {
                seq,
                site_id,
                board_id,
                requested_sprint_id,
                columns,
                sprints,
                issues,
            } => self.handle_board_data_loaded(
                ui,
                BoardDataLoaded {
                    seq,
                    site_id,
                    board_id,
                    requested_sprint_id,
                    columns,
                    sprints,
                    issues,
                },
            ),
            UiMsg::BoardLoadFailed {
                seq,
                site_id,
                board_id,
                error,
            } => {
                ui.tasks
                    .finish(&format!("Board #{board_id}"), Some(error.clone()));
                if (seq != 0 && seq != self.board_data_req_seq)
                    || !self.site_scope.matches(&site_id)
                {
                    return;
                }
                ui.error(format!("Failed to load board: {error}"));
            }
            UiMsg::IssuesLoaded {
                seq,
                site_id,
                issues,
                label,
            } => self.handle_issues_loaded(ui, seq, site_id, issues, label),
            UiMsg::IssuesLoadFailed { seq, label, error } => {
                ui.tasks
                    .finish(&format!("JQL: {label}"), Some(error.clone()));
                if seq != 0 && seq != self.issues_req_seq {
                    return;
                }
                ui.error(format!("JQL search failed: {error}"));
            }
            UiMsg::SavedFiltersLoaded(filters) => {
                let mut combined = builtin_filters();
                for f in filters {
                    if !combined.iter().any(|b| b.id == f.id) {
                        combined.push(f);
                    }
                }
                self.saved_filters = combined;
                self.clamp_selections(ui);
            }
            UiMsg::IssueDetailLoaded {
                seq,
                site_id,
                key,
                detail,
                not_found,
            } => self.handle_issue_detail_loaded(ui, seq, site_id, key, detail, not_found),
            UiMsg::IssueMutated {
                site_id,
                detail,
                toast,
                clear_draft_key,
            } => self.handle_issue_mutated(ui, site_id, detail, toast, clear_draft_key),
            UiMsg::IssueTransitioned {
                site_id,
                key,
                to_status,
                toast,
            } => {
                ui.tasks.finish(&format!("Transition {key}"), None);
                self.apply_local_status_update(Some(&site_id), &key, &to_status);
                if matches!(to_status.category, StatusCategory::Done) {
                    self.remove_my_issue(&site_id, &key);
                }
                self.clamp_selections(ui);
                ui.success(&toast);
                self.notify_desktop_issue(&key, &format!("Transitioned to {}", to_status.name));
            }
            UiMsg::IssueTransitionFailed {
                site_id,
                key,
                previous_status,
                error,
            } => {
                ui.tasks
                    .finish(&format!("Transition {key}"), Some(error.clone()));
                if let Some(prev) = previous_status {
                    self.apply_local_status_update(Some(&site_id), &key, &prev);
                }
                self.clamp_selections(ui);
                ui.error(&error);
                self.notify_desktop("Atlassian Jira Error", &error);
            }
            UiMsg::KanbanDropAmbiguous {
                site_id,
                key,
                previous_status,
                column_title,
                transitions,
            } => {
                ui.tasks.finish(&format!("Transition {key}"), None);
                if let Some(prev) = previous_status {
                    self.apply_local_status_update(Some(&site_id), &key, &prev);
                }
                self.clamp_selections(ui);
                let mut overlay = crate::ui::overlays::transition::TransitionOverlay::new(&key);
                overlay.site_id = Some(site_id);
                overlay.set_transitions(transitions);
                ui.push_overlay(Overlay::Transition(overlay));
                ui.info(format!(
                    "Multiple transitions for '{column_title}' — select one"
                ));
            }
            UiMsg::IssueAssignFailed {
                site_id,
                key,
                previous_assignee,
                task_label,
                error,
            } => {
                ui.tasks.finish(&task_label, Some(error.clone()));
                if let Some(prev) = previous_assignee {
                    self.apply_local_assignee_update(Some(&site_id), &key, prev);
                } else {
                    self.reload_my_issues_from_storage();
                }
                self.clamp_selections(ui);
                ui.error(&error);
                self.notify_desktop("Atlassian Jira Error", &error);
            }
            UiMsg::IssueActionFailed { task_label, error } => {
                ui.tasks.finish(&task_label, Some(error.clone()));
                ui.error(&error);
                self.notify_desktop("Atlassian Jira Error", &error);
            }
            UiMsg::IssueDeleted {
                site_id,
                key,
                task_label,
            } => self.handle_issue_deleted(ui, site_id, key, task_label),
            UiMsg::TransitionsLoaded { .. } | UiMsg::AssignableUsersLoaded { .. } => {
                self.handle_picker_ui_msg(ui, msg);
            }
            UiMsg::CommentAdded {
                site_id,
                issue_key,
                page_id,
                optimistic_id,
                task_label,
                clear_draft_key,
                result,
            } => self.handle_comment_added(
                ui,
                CommentAdded {
                    site_id,
                    issue_key,
                    page_id,
                    optimistic_id,
                    task_label,
                    clear_draft_key,
                    result,
                },
            ),
            // All other variants are routed by `handle_ui_msg`.
            _ => {}
        }
    }

    fn handle_picker_ui_msg(&self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            UiMsg::TransitionsLoaded {
                seq,
                site_id,
                issue_key,
                transitions,
            } => {
                if seq != self.transitions_req_seq.load(Ordering::Acquire) {
                    return;
                }
                if let Some(Overlay::Transition(ov)) = ui.overlays.last_mut() {
                    if ov.issue_key == issue_key
                        && site_matches(ov.site_id.as_deref(), Some(&site_id))
                    {
                        match transitions {
                            Ok(list) => ov.set_transitions(list),
                            Err(err) => ov.set_error(err),
                        }
                    }
                }
            }
            UiMsg::AssignableUsersLoaded {
                seq,
                site_id,
                query,
                users,
            } => {
                if seq != self.assignable_users_req_seq.load(Ordering::Acquire) {
                    return;
                }
                if let Some(Overlay::Assignee(ov)) = ui.overlays.last_mut() {
                    if ov.query.text == query && site_matches(ov.site_id.as_deref(), Some(&site_id))
                    {
                        match users {
                            Ok(list) => ov.set_users(list),
                            Err(err) => ov.set_error(err),
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_board_data_loaded(&mut self, ui: &mut UiState, data: BoardDataLoaded) {
        let BoardDataLoaded {
            seq,
            site_id,
            board_id,
            requested_sprint_id,
            columns,
            sprints,
            issues,
        } = data;
        ui.tasks.finish(&format!("Board #{board_id}"), None);
        if seq != self.board_data_req_seq || !self.site_scope.matches(&site_id) {
            return;
        }
        let still_active = self.active_board(ui).is_some_and(|b| b.id == board_id)
            && self
                .active_board_site_id(ui)
                .is_none_or(|s| s.eq_ignore_ascii_case(&site_id));
        if !still_active {
            return;
        }
        if !columns.is_empty() {
            if self.board_site_ids.len() == self.boards.len() {
                if let Some((b, _)) = self
                    .boards
                    .iter_mut()
                    .zip(self.board_site_ids.iter())
                    .find(|(b, b_sid)| b.id == board_id && b_sid.eq_ignore_ascii_case(&site_id))
                {
                    b.columns = columns;
                }
            } else if let Some(b) = self.boards.iter_mut().find(|b| b.id == board_id) {
                b.columns = columns;
            }
        }
        let effective_sprint = requested_sprint_id.or_else(|| {
            sprints
                .iter()
                .find(|s| s.state.eq_ignore_ascii_case("active"))
                .map(|s| s.id)
        });
        self.sprints = sprints;
        let prefetch_keys: Vec<String> = issues.iter().map(|i| i.key.clone()).collect();
        self.board_issues = issues;
        self.board_issue_site_id = Some(site_id.clone());
        self.active_board_sprint_id = effective_sprint;
        if let Some(sp_id) = effective_sprint {
            if let Some(pos) = self.sprints.iter().position(|s| s.id == sp_id) {
                ui.board_ui.selected_sprint = pos;
            }
        }
        ui.board_ui.selected_col = 0;
        ui.board_ui.selected_row = 0;
        self.clamp_selections(ui);
        let active_key = self.active_issue.as_ref().map(|d| d.summary.key.clone());
        self.prefetch_uncached_issues(&site_id, &prefetch_keys, active_key.as_deref());
    }

    fn handle_issues_loaded(
        &mut self,
        ui: &mut UiState,
        seq: u64,
        site_id: String,
        issues: Vec<IssueSummary>,
        label: String,
    ) {
        ui.tasks.finish(&format!("JQL: {label}"), None);
        if seq != self.issues_req_seq || !self.site_scope.matches(&site_id) {
            return;
        }
        self.issue_site_ids = vec![site_id.clone(); issues.len()];
        self.issues = issues;
        ui.issue_ui.selected_issue = 0;
        if let Some(first) = self.issues.first().cloned() {
            self.request_issue_detail_for_site(ui, Some(&site_id), &first.key);
            let sibling_keys: Vec<String> =
                self.issues.iter().skip(1).map(|i| i.key.clone()).collect();
            self.prefetch_uncached_issues(&site_id, &sibling_keys, Some(&first.key));
        } else {
            self.active_issue = None;
            self.active_issue_site_id = None;
            self.active_issue_target = None;
            self.active_issue_detail_updated_at = None;
            self.in_flight_issue_detail = None;
            self.sync_open_item_watch(ui);
        }
        self.clamp_selections(ui);
    }

    fn handle_issue_detail_loaded(
        &mut self,
        ui: &mut UiState,
        seq: Option<u64>,
        site_id: String,
        key: String,
        detail: Result<IssueDetail, String>,
        not_found: bool,
    ) {
        if let Some(req_seq) = seq {
            if self
                .in_flight_issue_detail
                .as_ref()
                .is_some_and(|f| f.seq == req_seq)
            {
                self.in_flight_issue_detail = None;
            }
            if req_seq != self.issue_detail_req_seq {
                return;
            }
        } else if self.active_issue.as_ref().is_some_and(|cur| {
            cur.summary.key != key
                || self
                    .active_issue_site_id
                    .as_deref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(&site_id))
        }) {
            return;
        }
        if !self.site_scope.matches(&site_id) {
            return;
        }
        if let Some((ref target_sid, ref target_key)) = self.active_issue_target {
            if !target_sid.eq_ignore_ascii_case(&site_id) || target_key != &key {
                return;
            }
        }
        match detail {
            Ok(d) => {
                let detail_ts = d.summary.updated_at.clone();
                self.apply_issue_summary_to_lists(&site_id, &d.summary);
                for overlay in &mut ui.overlays {
                    if let Overlay::Attachments(ov) = overlay {
                        if ov.owner_label == d.summary.key {
                            ov.items = d.attachments.clone();
                            if !ov.items.is_empty() && ov.selected >= ov.items.len() {
                                ov.selected = ov.items.len() - 1;
                            }
                        }
                    }
                }
                self.active_issue = Some(d);
                self.active_issue_site_id = Some(site_id.clone());
                self.active_issue_target = Some((site_id, key));
                self.active_issue_detail_updated_at = Some(detail_ts);
            }
            Err(err) => {
                if not_found {
                    self.purge_deleted_issue(ui, &site_id, &key, false);
                }
                ui.error(format!("Failed to load issue detail: {err}"));
            }
        }
    }
}
