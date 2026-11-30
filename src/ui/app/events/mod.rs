//! Background `CoreEvent` dispatch and domain-specific event handlers.

mod reconcile;

use crate::{
    models::{BoardSummary, CoreEvent, IssueSummary, PageSummary, SpaceSummary, SprintSummary},
    sync,
};

use super::{helpers::SiteKey, state::UiState, AppState};

impl AppState {
    pub fn handle_core_event(&mut self, ui: &mut UiState, ev: CoreEvent) {
        match ev {
            CoreEvent::SyncStarted => {
                self.syncing = true;
            }
            CoreEvent::SyncFinished { summary } => self.handle_sync_finished(ui, summary),
            CoreEvent::ProjectsUpdated { site_id, items } => {
                self.handle_projects_updated(ui, site_id, items);
            }
            CoreEvent::BoardsUpdated { site_id, items } => {
                self.handle_boards_updated(ui, site_id, items);
            }
            CoreEvent::BoardIssuesUpdated {
                site_id,
                board_id,
                sprint,
                issues,
            } => self.handle_board_issues_updated(ui, site_id, board_id, sprint, issues),
            CoreEvent::IssuesUpdated { site_id, issues } => {
                self.handle_issues_updated(ui, site_id, issues);
            }
            CoreEvent::SpacesUpdated { site_id, items } => {
                self.handle_spaces_updated(ui, site_id, items);
            }
            CoreEvent::SpacePagesUpdated {
                site_id,
                space_key,
                pages,
            } => self.handle_space_pages_updated(ui, site_id, space_key, pages),
            CoreEvent::OpenIssueRevision { site_id, summary } => {
                self.handle_open_issue_revision(ui, site_id, summary);
            }
            CoreEvent::OpenPageRevision { site_id, summary } => {
                self.handle_open_page_revision(ui, site_id, summary);
            }
            CoreEvent::SyncError(err) => {
                self.syncing = false;
                ui.tasks.finish("Sync", Some(err.clone()));
                ui.error(format!("Sync error: {err}"));
                self.notify_desktop("Atlassian Sync Error", &err);
            }
        }
    }

    fn handle_sync_finished(&mut self, ui: &mut UiState, summary: String) {
        self.syncing = false;
        self.sync_summary = summary.clone();
        self.refresh_scoped_cache_counts();
        self.reload_my_issues_from_storage();
        self.reload_my_pages_from_storage();
        self.maybe_refresh_open_items_after_sync(ui);
        self.clamp_selections(ui);
        ui.tasks.finish("Sync", None);
        ui.success(summary);
    }

    fn handle_projects_updated(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        items: Vec<crate::models::ProjectSummary>,
    ) {
        let sid = self.event_site_or_effective(site_id);
        if !self.site_scope.matches(&sid) {
            // Another site's list must not replace the one this scope shows.
        } else if !self.is_multi_site_all_mode() {
            self.project_site_ids = vec![sid; items.len()];
            self.projects = items;
        } else {
            self.reload_projects_all_sites();
        }
        self.clamp_selections(ui);
    }

    fn handle_boards_updated(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        items: Vec<BoardSummary>,
    ) {
        let sid = self.event_site_or_effective(site_id);
        if !self.site_scope.matches(&sid) {
            // Another site's list must not replace the one this scope shows.
        } else if !self.is_multi_site_all_mode() {
            self.board_site_ids = vec![sid; items.len()];
            self.boards = items;
        } else if let Ok(all) = self.storage.list_boards_all_sites(None) {
            let filtered: Vec<(String, BoardSummary)> = all
                .into_iter()
                .filter(|(sid, _)| self.site_is_enabled_in_config(sid))
                .collect();
            self.board_site_ids = filtered.iter().map(|(s, _)| s.clone()).collect();
            self.boards = filtered.into_iter().map(|(_, b)| b).collect();
        }
        self.clamp_selections(ui);
    }

    fn handle_board_issues_updated(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        board_id: i64,
        sprint: Option<SprintSummary>,
        issues: Vec<IssueSummary>,
    ) {
        let effective_sid = if site_id.trim().is_empty() {
            self.effective_site_id_and_client().0
        } else {
            site_id
        };
        let active_refresh = self
            .current_open_issue_identity()
            .and_then(|(open_sid, open_key)| {
                if !open_sid.eq_ignore_ascii_case(&effective_sid) {
                    return None;
                }
                issues.iter().find(|i| i.key == open_key).and_then(|inc| {
                    self.issue_revision_needs_detail(&effective_sid, inc)
                        .then(|| (open_sid, open_key, inc.updated_at.clone()))
                })
            });
        let matches_active_board = self.active_board(ui).is_none_or(|b| b.id == board_id)
            && self
                .active_board_site_id(ui)
                .map(|s| s.eq_ignore_ascii_case(&effective_sid))
                .unwrap_or_else(|| self.site_scope.matches(&effective_sid));
        let selected_sprint_id = self
            .active_board_sprint_id
            .or_else(|| self.sprints.get(ui.board_ui.selected_sprint).map(|s| s.id));
        let incoming_sprint_id = sprint.as_ref().map(|s| s.id);
        let sprint_matches = match (selected_sprint_id, incoming_sprint_id) {
            (Some(sel), Some(inc)) => sel == inc,
            (Some(sel), None) => self
                .sprints
                .iter()
                .find(|s| s.id == sel)
                .is_none_or(|s| s.state.eq_ignore_ascii_case("active")),
            (None, _) => true,
        };
        if matches_active_board {
            if let Some(sp) = sprint {
                if !self.sprints.iter().any(|s| s.id == sp.id) {
                    self.sprints.push(sp);
                }
            }
            if sprint_matches {
                self.board_issues = issues;
                self.board_issue_site_id = Some(effective_sid);
                if incoming_sprint_id.is_some() {
                    self.active_board_sprint_id = incoming_sprint_id;
                }
            }
            self.clamp_selections(ui);
        }
        if let Some((sid, key, updated_at)) = active_refresh {
            self.request_issue_detail_for_site_if_needed(ui, Some(&sid), &key, Some(&updated_at));
        }
    }

    fn handle_issues_updated(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        issues: Vec<IssueSummary>,
    ) {
        let effective_sid = if site_id.trim().is_empty() {
            self.effective_site_id_and_client().0
        } else {
            site_id
        };
        let active_refresh = self
            .current_open_issue_identity()
            .and_then(|(open_sid, open_key)| {
                if !open_sid.eq_ignore_ascii_case(&effective_sid) {
                    return None;
                }
                issues.iter().find(|i| i.key == open_key).and_then(|inc| {
                    self.issue_revision_needs_detail(&effective_sid, inc)
                        .then(|| (open_sid, open_key, inc.updated_at.clone()))
                })
            });
        if self.site_scope.matches(&effective_sid) {
            if !self.issues_custom_query {
                if self.is_multi_site_all_mode() {
                    if let Ok(all) = self.storage.list_issues_all_sites(None, 200) {
                        let filtered: Vec<(String, IssueSummary)> = all
                            .into_iter()
                            .filter(|(sid, _)| self.site_is_enabled_in_config(sid))
                            .collect();
                        self.issue_site_ids = filtered.iter().map(|(s, _)| s.clone()).collect();
                        self.issues = filtered.into_iter().map(|(_, i)| i).collect();
                    }
                } else {
                    self.issue_site_ids = vec![effective_sid.clone(); issues.len()];
                    self.issues = issues;
                }
            } else {
                // Preserve custom JQL / Saved Filter rows, updating any matching issues in place.
                for inc in &issues {
                    for (idx, it) in self.issues.iter_mut().enumerate() {
                        let row_matches_site = self
                            .issue_site_ids
                            .get(idx)
                            .map(|s| s.eq_ignore_ascii_case(&effective_sid))
                            .unwrap_or(true);
                        if row_matches_site && it.key == inc.key {
                            let prev_comments = it.comment_count;
                            let prev_atts = it.attachment_count;
                            *it = inc.clone();
                            if it.comment_count == 0 && prev_comments > 0 {
                                it.comment_count = prev_comments;
                            }
                            if it.attachment_count == 0 && prev_atts > 0 {
                                it.attachment_count = prev_atts;
                            }
                        }
                    }
                }
            }
            self.reload_my_issues_from_storage();
            self.clamp_selections(ui);
        }
        if let Some((sid, key, updated_at)) = active_refresh {
            self.request_issue_detail_for_site_if_needed(ui, Some(&sid), &key, Some(&updated_at));
        }
    }

    fn handle_spaces_updated(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        items: Vec<SpaceSummary>,
    ) {
        let sid = self.event_site_or_effective(site_id);
        if !self.site_scope.matches(&sid) {
            // Another site's list must not replace the one this scope shows.
        } else if !self.is_multi_site_all_mode() {
            self.space_site_ids = vec![sid; items.len()];
            self.spaces = items;
        } else if let Ok(all) = self.storage.list_spaces_all_sites() {
            let filtered: Vec<(String, SpaceSummary)> = all
                .into_iter()
                .filter(|(sid, _)| self.site_is_enabled_in_config(sid))
                .collect();
            self.space_site_ids = filtered.iter().map(|(s, _)| s.clone()).collect();
            self.spaces = filtered.into_iter().map(|(_, s)| s).collect();
        }
        self.clamp_selections(ui);
    }

    fn handle_space_pages_updated(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        space_key: String,
        pages: Vec<PageSummary>,
    ) {
        let effective_sid = if site_id.trim().is_empty() {
            self.effective_site_id_and_client().0
        } else {
            site_id
        };
        let active_refresh = self
            .current_open_page_identity()
            .and_then(|(open_sid, open_pid)| {
                if !open_sid.eq_ignore_ascii_case(&effective_sid) {
                    return None;
                }
                pages.iter().find(|p| p.id == open_pid).and_then(|inc| {
                    self.page_revision_needs_detail(&effective_sid, inc)
                        .then_some((open_sid, open_pid, inc.version_number))
                })
            });
        let matches_space_site = self
            .active_space(ui)
            .filter(|sp| sp.key == space_key)
            .and_then(|_| self.active_space_site_id(ui))
            .map(|s| s.eq_ignore_ascii_case(&effective_sid))
            .unwrap_or_else(|| self.site_scope.matches(&effective_sid));
        if matches_space_site {
            self.root_pages_by_space
                .insert(SiteKey::new(&effective_sid, &space_key), pages);
            self.auto_expand_space_home(ui, &effective_sid, &space_key);
        }
        if self.site_scope.matches(&effective_sid) {
            self.reload_my_pages_from_storage();
        }
        self.clamp_selections(ui);
        if let Some((sid, pid, ver)) = active_refresh {
            self.request_page_detail_for_site_if_needed(ui, Some(&sid), &pid, Some(ver));
        }
    }

    fn handle_open_issue_revision(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        summary: Box<IssueSummary>,
    ) {
        let effective_sid = if site_id.trim().is_empty() {
            self.effective_site_id_and_client().0
        } else {
            site_id
        };
        if sync::is_open_issue_not_found(&summary) {
            self.purge_deleted_issue(ui, &effective_sid, &summary.key, true);
            return;
        }
        let matches_open = self
            .current_open_issue_identity()
            .is_some_and(|(sid, key)| {
                sid.eq_ignore_ascii_case(&effective_sid) && key == summary.key
            });
        if !matches_open {
            // Late response after site/item switch: persist strictly to original site cache only.
            let _ = self
                .storage
                .upsert_issue_revision_for_site(&effective_sid, &summary);
            return;
        }
        if self.issue_revision_needs_detail(&effective_sid, &summary) {
            let _ = self
                .storage
                .upsert_issue_revision_for_site(&effective_sid, &summary);
            self.apply_issue_summary_to_lists(&effective_sid, &summary);
            self.request_issue_detail_for_site_if_needed(
                ui,
                Some(&effective_sid),
                &summary.key,
                Some(&summary.updated_at),
            );
        }
    }

    fn handle_open_page_revision(
        &mut self,
        ui: &mut UiState,
        site_id: String,
        summary: PageSummary,
    ) {
        let effective_sid = if site_id.trim().is_empty() {
            self.effective_site_id_and_client().0
        } else {
            site_id
        };
        if sync::is_open_page_not_found(&summary) {
            self.purge_deleted_page(ui, &effective_sid, &summary.id, true);
            return;
        }
        let matches_open = self.current_open_page_identity().is_some_and(|(sid, pid)| {
            sid.eq_ignore_ascii_case(&effective_sid) && pid == summary.id
        });
        if !matches_open {
            // Late response after site/item switch: persist strictly to original site cache only.
            let _ = self.storage.upsert_authoritative_pages_for_site(
                &effective_sid,
                std::slice::from_ref(&summary),
            );
            return;
        }
        if self.page_revision_needs_detail(&effective_sid, &summary) {
            let _ = self.storage.upsert_authoritative_pages_for_site(
                &effective_sid,
                std::slice::from_ref(&summary),
            );
            self.request_page_detail_for_site_if_needed(
                ui,
                Some(&effective_sid),
                &summary.id,
                Some(summary.version_number),
            );
        }
    }
}
