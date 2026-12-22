//! Asynchronous Jira workflow transitions, assignee changes, and optimistic local state helpers.

use std::sync::atomic::Ordering;

use crate::{
    atlassian::AtlassianClient,
    models::{IssueStatus, IssueSummary, IssueTransition, StatusCategory, UserSummary},
    ui::overlays::{assignee::AssigneeOverlay, transition::TransitionOverlay, Overlay},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KanbanTransitionMatch {
    Exact(IssueTransition),
    Ambiguous(Vec<IssueTransition>),
    Disallowed,
}

/// Resolves which workflow transition corresponds to dropping a Kanban card onto a target column.
pub(crate) fn match_kanban_column_transition(
    transitions: &[IssueTransition],
    col_title: &str,
    col_category: StatusCategory,
    col_status_ids: &[String],
    col_status_names: &[String],
) -> KanbanTransitionMatch {
    let target_title = col_title.trim();

    let direct: Vec<IssueTransition> = transitions
        .iter()
        .filter(|tr| {
            (!tr.to_status.id.is_empty() && col_status_ids.iter().any(|id| id == &tr.to_status.id))
                || col_status_names
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(tr.to_status.name.trim()))
                || (!target_title.is_empty()
                    && (tr.to_status.name.trim().eq_ignore_ascii_case(target_title)
                        || tr.name.trim().eq_ignore_ascii_case(target_title)))
        })
        .cloned()
        .collect();
    if direct.len() == 1 {
        return KanbanTransitionMatch::Exact(direct[0].clone());
    }
    if direct.len() > 1 {
        return KanbanTransitionMatch::Ambiguous(direct);
    }

    let by_category: Vec<IssueTransition> = transitions
        .iter()
        .filter(|tr| tr.to_status.category == col_category)
        .cloned()
        .collect();
    if by_category.len() == 1 {
        return KanbanTransitionMatch::Exact(by_category[0].clone());
    }
    if by_category.len() > 1 {
        return KanbanTransitionMatch::Ambiguous(by_category);
    }

    KanbanTransitionMatch::Disallowed
}

use super::super::{
    helpers::site_matches,
    state::{UiMsg, UiState},
    AppState,
};

impl AppState {
    pub fn request_open_transitions(
        &self,
        ui: &mut UiState,
        site_id: Option<&str>,
        issue_key: &str,
    ) {
        let site = self.issue_write_site(site_id);
        let mut overlay = TransitionOverlay::new(issue_key);
        overlay.site_id = site.clone();
        ui.push_overlay(Overlay::Transition(overlay));
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let seq = self
            .transitions_req_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let (resolved_site, client) = self.site_id_and_client_for(site.as_deref());
        let tx = self.ui_tx.clone();
        let key = issue_key.to_string();
        tokio::spawn(async move {
            let res = client
                .list_transitions(&key)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(UiMsg::TransitionsLoaded {
                seq,
                site_id: resolved_site,
                issue_key: key,
                transitions: res,
            });
        });
    }

    pub fn request_transition_issue(&mut self, ui: &mut UiState, key: &str, tr: IssueTransition) {
        self.request_transition_issue_for_site(ui, None, key, tr);
    }

    /// Transitions a Jira issue after dropping its Kanban card onto `dst_col`.
    /// Applies a 0ms optimistic local move and rolls back cleanly on workflow disallow/error.
    pub fn request_drop_kanban_card_for_site(
        &mut self,
        ui: &mut UiState,
        site_id: Option<&str>,
        key: &str,
        dst_col: usize,
        col_title: &str,
        col_category: StatusCategory,
    ) {
        let site = self.issue_write_site(site_id);
        let prev_status = self.current_issue_status(site.as_deref(), key);
        let board_col = self
            .active_board(ui)
            .and_then(|b| b.columns.get(dst_col))
            .cloned();
        let col_status_ids = board_col
            .as_ref()
            .map(|c| c.status_ids.clone())
            .unwrap_or_default();
        let col_status_names = board_col
            .as_ref()
            .map(|c| c.status_names.clone())
            .unwrap_or_default();

        let optimistic_status = IssueStatus {
            id: col_status_ids.first().cloned().unwrap_or_default(),
            name: col_status_names
                .first()
                .cloned()
                .unwrap_or_else(|| col_title.to_string()),
            category: col_category,
        };
        self.apply_local_status_update(site.as_deref(), key, &optimistic_status);
        ui.board_ui.selected_col = dst_col;
        let cols = self.build_kanban_columns(ui);
        if let Some(pos) = cols
            .get(dst_col)
            .and_then(|c| c.issues.iter().position(|it| it.key == key))
        {
            ui.board_ui.selected_row = pos;
        }
        self.clamp_selections(ui);

        if tokio::runtime::Handle::try_current().is_err() {
            ui.success(format!("{key} → {col_title}"));
            return;
        }

        ui.tasks.begin(format!("Transition {key}"));
        let (resolved_site, client) = self.site_id_and_client_for(site.as_deref());
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let key_owned = key.to_string();
        let title_owned = col_title.to_string();
        self.spawn_write(async move {
            let transitions = match client.list_transitions(&key_owned).await {
                Ok(list) => list,
                Err(e) => {
                    let _ = tx.send(UiMsg::IssueTransitionFailed {
                        site_id: resolved_site,
                        key: key_owned,
                        previous_status: prev_status,
                        error: format!("Failed to load transitions: {e}"),
                    });
                    return;
                }
            };
            match match_kanban_column_transition(
                &transitions,
                &title_owned,
                col_category,
                &col_status_ids,
                &col_status_names,
            ) {
                KanbanTransitionMatch::Exact(tr) => {
                    match client.transition_issue(&key_owned, &tr.id, None).await {
                        Ok(_) => {
                            let _ = storage.update_issue_status_for_site(
                                &resolved_site,
                                &key_owned,
                                &tr.to_status,
                            );
                            let _ = tx.send(UiMsg::IssueTransitioned {
                                site_id: resolved_site.clone(),
                                key: key_owned.clone(),
                                to_status: tr.to_status.clone(),
                                toast: format!("{key_owned} → {}", tr.to_status.name),
                            });
                            if let Ok((mut detail, meta)) =
                                client.get_issue_with_meta(&key_owned).await
                            {
                                let _ = storage.upsert_issue_detail_for_site_merging(
                                    &resolved_site,
                                    &mut detail,
                                    !meta.remote_links_ok,
                                );
                                let _ = tx.send(UiMsg::IssueDetailLoaded {
                                    seq: None,
                                    site_id: resolved_site,
                                    key: key_owned,
                                    detail: Ok(detail),
                                    not_found: false,
                                });
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(UiMsg::IssueTransitionFailed {
                                site_id: resolved_site,
                                key: key_owned,
                                previous_status: prev_status,
                                error: format!("Transition failed: {e}"),
                            });
                        }
                    }
                }
                KanbanTransitionMatch::Ambiguous(candidates) => {
                    let _ = tx.send(UiMsg::KanbanDropAmbiguous {
                        site_id: resolved_site,
                        key: key_owned,
                        previous_status: prev_status,
                        column_title: title_owned,
                        transitions: candidates,
                    });
                }
                KanbanTransitionMatch::Disallowed => {
                    let _ = tx.send(UiMsg::IssueTransitionFailed {
                        site_id: resolved_site,
                        key: key_owned,
                        previous_status: prev_status,
                        error: format!(
                            "No workflow transition available to column '{title_owned}'"
                        ),
                    });
                }
            }
        });
    }

    pub fn request_transition_issue_for_site(
        &mut self,
        ui: &mut UiState,
        site_id: Option<&str>,
        key: &str,
        tr: IssueTransition,
    ) {
        let site = self.issue_write_site(site_id);
        // Capture previous status for clean rollback on API error.
        let prev_status = self.current_issue_status(site.as_deref(), key);
        // 0ms optimistic local column update so Kanban card moves right away!
        self.apply_local_status_update(site.as_deref(), key, &tr.to_status);
        self.clamp_selections(ui);
        if tokio::runtime::Handle::try_current().is_err() {
            ui.success(format!("{key} → {}", tr.to_status.name));
            return;
        }
        ui.tasks.begin(format!("Transition {key}"));
        let (site_id, client) = self.site_id_and_client_for(site.as_deref());
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let key_owned = key.to_string();
        self.spawn_write(async move {
            match client.transition_issue(&key_owned, &tr.id, None).await {
                Ok(_) => {
                    let _ =
                        storage.update_issue_status_for_site(&site_id, &key_owned, &tr.to_status);
                    let _ = tx.send(UiMsg::IssueTransitioned {
                        site_id: site_id.clone(),
                        key: key_owned.clone(),
                        to_status: tr.to_status.clone(),
                        toast: format!("{key_owned} → {}", tr.to_status.name),
                    });
                    if let Ok((mut detail, meta)) = client.get_issue_with_meta(&key_owned).await {
                        let _ = storage.upsert_issue_detail_for_site_merging(
                            &site_id,
                            &mut detail,
                            !meta.remote_links_ok,
                        );
                        let _ = tx.send(UiMsg::IssueDetailLoaded {
                            seq: None,
                            site_id,
                            key: key_owned,
                            detail: Ok(detail),
                            not_found: false,
                        });
                    }
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::IssueTransitionFailed {
                        site_id,
                        key: key_owned,
                        previous_status: prev_status,
                        error: format!("Transition failed: {e}"),
                    });
                }
            }
        });
    }

    /// Site a write for an issue goes to: the explicit site carried by the
    /// overlay/row, else the site of the opened issue.
    pub(in crate::ui::app) fn issue_write_site(&self, explicit: Option<&str>) -> Option<String> {
        explicit
            .map(str::to_string)
            .or_else(|| self.active_issue_site_id.clone())
    }

    /// Finds the locally listed issue `key` on `site_id` (`None` = any site).
    pub(in crate::ui::app) fn find_local_issue(
        &self,
        site_id: Option<&str>,
        key: &str,
    ) -> Option<&IssueSummary> {
        if let Some(d) = self.active_issue.as_ref() {
            if d.summary.key == key && site_matches(self.active_issue_site_id.as_deref(), site_id) {
                return Some(&d.summary);
            }
        }
        if site_matches(self.board_issue_site_id.as_deref(), site_id) {
            if let Some(it) = self.board_issues.iter().find(|i| i.key == key) {
                return Some(it);
            }
        }
        let in_list = |list: &'_ [IssueSummary], sites: &'_ [String]| {
            list.iter().enumerate().find_map(|(idx, it)| {
                (it.key == key && site_matches(sites.get(idx).map(String::as_str), site_id))
                    .then_some(idx)
            })
        };
        if let Some(idx) = in_list(&self.issues, &self.issue_site_ids) {
            return self.issues.get(idx);
        }
        in_list(&self.my_issues, &self.my_issue_site_ids).and_then(|idx| self.my_issues.get(idx))
    }

    /// Applies `f` to every local copy of issue `key` that belongs to
    /// `site_id` (`None` = any site): board, list, My Work and the opened issue.
    pub(in crate::ui::app) fn for_each_local_issue_mut(
        &mut self,
        site_id: Option<&str>,
        key: &str,
        mut f: impl FnMut(&mut IssueSummary),
    ) {
        if site_matches(self.board_issue_site_id.as_deref(), site_id) {
            for it in self.board_issues.iter_mut().filter(|i| i.key == key) {
                f(it);
            }
        }
        for (idx, it) in self.issues.iter_mut().enumerate() {
            if it.key == key
                && site_matches(self.issue_site_ids.get(idx).map(String::as_str), site_id)
            {
                f(it);
            }
        }
        for (idx, it) in self.my_issues.iter_mut().enumerate() {
            if it.key == key
                && site_matches(self.my_issue_site_ids.get(idx).map(String::as_str), site_id)
            {
                f(it);
            }
        }
        if let Some(detail) = &mut self.active_issue {
            if detail.summary.key == key
                && site_matches(self.active_issue_site_id.as_deref(), site_id)
            {
                f(&mut detail.summary);
            }
        }
    }

    pub(in crate::ui::app) fn current_issue_status(
        &self,
        site_id: Option<&str>,
        key: &str,
    ) -> Option<IssueStatus> {
        self.find_local_issue(site_id, key)
            .map(|i| i.status.clone())
    }

    pub(in crate::ui::app) fn current_issue_assignee(
        &self,
        site_id: Option<&str>,
        key: &str,
    ) -> Option<Option<UserSummary>> {
        self.find_local_issue(site_id, key)
            .map(|i| i.assignee.clone())
    }

    pub(in crate::ui::app) fn apply_local_status_update(
        &mut self,
        site_id: Option<&str>,
        key: &str,
        to_status: &IssueStatus,
    ) {
        self.for_each_local_issue_mut(site_id, key, |it| it.status = to_status.clone());
    }

    pub(in crate::ui::app) fn apply_local_assignee_update(
        &mut self,
        site_id: Option<&str>,
        key: &str,
        assignee: Option<UserSummary>,
    ) {
        self.for_each_local_issue_mut(site_id, key, |it| it.assignee = assignee.clone());
    }

    pub(in crate::ui::app) fn bump_local_comment_count(
        &mut self,
        site_id: Option<&str>,
        key: &str,
        delta: isize,
    ) {
        self.for_each_local_issue_mut(site_id, key, |it| {
            if delta >= 0 {
                it.comment_count = it.comment_count.saturating_add(delta as usize);
            } else {
                it.comment_count = it.comment_count.saturating_sub((-delta) as usize);
            }
        });
    }

    pub fn request_assign_to_me(&mut self, ui: &mut UiState, key: &str) {
        self.request_assign_to_me_for_site(ui, None, key);
    }

    /// Identity of the signed-in user on `site_id`: the target client's own
    /// cached profile, the primary profile when the target *is* the primary site,
    /// or the persisted identity stored in SQLite for `site_id`. Account ids
    /// differ per site (ATL-25), so another site's "me" is never sent.
    pub(in crate::ui::app) fn known_me_for_site(
        &self,
        site_id: &str,
        client: &AtlassianClient,
    ) -> Option<UserSummary> {
        client
            .cached_me()
            .or_else(|| {
                site_id
                    .eq_ignore_ascii_case(self.client.site_id())
                    .then(|| self.me.clone().or_else(|| self.client.cached_me()))
                    .flatten()
            })
            .or_else(|| self.storage.identity_for_site(site_id).ok().flatten())
    }

    pub fn request_assign_to_me_for_site(
        &mut self,
        ui: &mut UiState,
        site_id: Option<&str>,
        key: &str,
    ) {
        let site = self.issue_write_site(site_id);
        let (site_id, client) = self.site_id_and_client_for(site.as_deref());
        let known_me = self.known_me_for_site(&site_id, &client);
        let has_runtime = tokio::runtime::Handle::try_current().is_ok();
        if known_me.is_none() && !has_runtime {
            ui.error("Current user profile has not been loaded yet");
            return;
        }
        let prev_assignee = self.current_issue_assignee(Some(&site_id), key);
        if let Some(me) = &known_me {
            self.apply_local_assignee_update(Some(&site_id), key, Some(me.clone()));
        }
        if !has_runtime {
            ui.success(format!("Assigned {key} to you"));
            return;
        }
        let task_label = format!("Assign {key} to me");
        ui.tasks.begin(&task_label);
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let key_owned = key.to_string();
        self.spawn_write(async move {
            let me = match known_me {
                Some(me) => me,
                None => match client.get_myself().await {
                    Ok(me) => {
                        client.set_cached_me(me.clone());
                        let _ = storage.save_identity_for_site(&site_id, &me);
                        me
                    }
                    Err(e) => {
                        let _ = tx.send(UiMsg::IssueAssignFailed {
                            site_id,
                            key: key_owned,
                            previous_assignee: None,
                            task_label,
                            error: format!("Could not resolve your account on this site: {e}"),
                        });
                        return;
                    }
                },
            };
            match client.assign_issue(&key_owned, Some(&me.id)).await {
                Ok(()) => {
                    let _ = storage.update_issue_assignee_for_site(&site_id, &key_owned, Some(&me));
                    match client.get_issue_with_meta(&key_owned).await {
                        Ok((mut detail, meta)) => {
                            let _ = storage.upsert_issue_detail_for_site_merging(
                                &site_id,
                                &mut detail,
                                !meta.remote_links_ok,
                            );
                            let _ = tx.send(UiMsg::IssueMutated {
                                site_id,
                                detail,
                                toast: format!("Assigned {key_owned} to you"),
                                submitted_draft: None,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(UiMsg::IssueAssignFailed {
                                site_id,
                                key: key_owned,
                                previous_assignee: None,
                                task_label,
                                error: format!("Assigned issue, but failed to reload detail: {e}"),
                            });
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::IssueAssignFailed {
                        site_id,
                        key: key_owned,
                        previous_assignee: prev_assignee,
                        task_label,
                        error: format!("Failed to assign to me: {e}"),
                    });
                }
            }
        });
    }

    pub fn request_open_assignee_picker(
        &self,
        ui: &mut UiState,
        site_id: Option<&str>,
        key: &str,
        project_key: &str,
    ) {
        let site = self.issue_write_site(site_id);
        let mut overlay = AssigneeOverlay::new(key, project_key);
        overlay.site_id = site.clone();
        let lookup_key = overlay.project_or_issue_key.clone();
        ui.push_overlay(Overlay::Assignee(overlay));
        self.request_assignable_users(site.as_deref(), &lookup_key, "");
    }

    pub fn request_assignable_users(
        &self,
        site_id: Option<&str>,
        project_or_issue: &str,
        query: &str,
    ) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let seq = self
            .assignable_users_req_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let site = self.issue_write_site(site_id);
        let (resolved_site, client) = self.site_id_and_client_for(site.as_deref());
        let tx = self.ui_tx.clone();
        let key = project_or_issue.to_string();
        let q = query.to_string();
        tokio::spawn(async move {
            let res = client
                .search_assignable_users(&key, &q)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(UiMsg::AssignableUsersLoaded {
                seq,
                site_id: resolved_site,
                query: q,
                users: res,
            });
        });
    }

    pub fn request_assign_user(
        &mut self,
        ui: &mut UiState,
        site_id: Option<&str>,
        key: &str,
        user: Option<UserSummary>,
    ) {
        let site = self.issue_write_site(site_id);
        let prev_assignee = self.current_issue_assignee(site.as_deref(), key);
        let label = user
            .as_ref()
            .map(|u| u.display_name.clone())
            .unwrap_or_else(|| "Unassigned".to_string());
        self.apply_local_assignee_update(site.as_deref(), key, user.clone());
        if tokio::runtime::Handle::try_current().is_err() {
            ui.success(format!("{key} assignee → {label}"));
            return;
        }
        let task_label = format!("Assign {key}");
        ui.tasks.begin(&task_label);
        let (site_id, client) = self.site_id_and_client_for(site.as_deref());
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let key_owned = key.to_string();
        self.spawn_write(async move {
            let id_ref = user.as_ref().map(|u| u.id.as_str());
            match client.assign_issue(&key_owned, id_ref).await {
                Ok(()) => {
                    let _ =
                        storage.update_issue_assignee_for_site(&site_id, &key_owned, user.as_ref());
                    match client.get_issue_with_meta(&key_owned).await {
                        Ok((mut detail, meta)) => {
                            let _ = storage.upsert_issue_detail_for_site_merging(
                                &site_id,
                                &mut detail,
                                !meta.remote_links_ok,
                            );
                            let _ = tx.send(UiMsg::IssueMutated {
                                site_id,
                                detail,
                                toast: format!("{key_owned} assignee → {label}"),
                                submitted_draft: None,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(UiMsg::IssueAssignFailed {
                                site_id,
                                key: key_owned,
                                previous_assignee: None,
                                task_label,
                                error: format!(
                                    "Updated assignee, but failed to reload detail: {e}"
                                ),
                            });
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::IssueAssignFailed {
                        site_id,
                        key: key_owned,
                        previous_assignee: prev_assignee,
                        task_label,
                        error: format!("Failed to update assignee: {e}"),
                    });
                }
            }
        });
    }
}
