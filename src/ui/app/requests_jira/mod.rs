//! Asynchronous Jira requests: board/JQL load, issue detail, transitions, assignment, forms, comments.

mod mutations;
mod workflow;

#[cfg(test)]
pub(crate) use workflow::{match_kanban_column_transition, KanbanTransitionMatch};

use crate::{atlassian::client::is_not_found_error, sync};

use super::{
    state::{UiMsg, UiState},
    AppState, InFlightIssueDetail,
};

impl AppState {
    pub fn board_row_target(&self, row: usize) -> Option<(i64, Option<&str>)> {
        let board = self.boards.get(row)?;
        Some((board.id, self.board_site_ids.get(row).map(String::as_str)))
    }

    /// Loads the board shown in BOARDS row `row` (and `sprint_id`, when given) from that row's site.
    pub fn request_board_load(&mut self, ui: &mut UiState, row: usize, sprint_id: Option<i64>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let Some((board_id, board_site)) = self.board_row_target(row) else {
            return;
        };
        let (site_id, client) = self.site_id_and_client_for(board_site);
        self.board_data_req_seq = self.board_data_req_seq.wrapping_add(1);
        let seq = self.board_data_req_seq;
        ui.tasks.begin(format!("Board #{board_id}"));
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        tokio::spawn(async move {
            let (columns, sprints, issues_res) = if let Some(sid) = sprint_id {
                let (cols_res, sprints_res, issues_res) = tokio::join!(
                    client.get_board_columns(board_id),
                    client.list_board_sprints(board_id),
                    sync::load_board_issues_for_site(
                        &client,
                        &storage,
                        &site_id,
                        board_id,
                        Some(sid),
                    ),
                );
                let sprints = sprints_res.unwrap_or_default();
                if !sprints.is_empty() {
                    let _ = storage.upsert_sprints_for_site(&site_id, &sprints);
                }
                (cols_res.unwrap_or_default(), sprints, issues_res)
            } else {
                let (cols_res, sprints_res) = tokio::join!(
                    client.get_board_columns(board_id),
                    client.list_board_sprints(board_id),
                );
                let sprints = sprints_res.unwrap_or_default();
                if !sprints.is_empty() {
                    let _ = storage.upsert_sprints_for_site(&site_id, &sprints);
                }
                let effective_sprint = sprints
                    .iter()
                    .find(|s| s.state.eq_ignore_ascii_case("active"))
                    .map(|s| s.id);
                let issues_res = sync::load_board_issues_for_site(
                    &client,
                    &storage,
                    &site_id,
                    board_id,
                    effective_sprint,
                )
                .await;
                (cols_res.unwrap_or_default(), sprints, issues_res)
            };
            match issues_res {
                Ok(issues) => {
                    let _ = tx.send(UiMsg::BoardDataLoaded {
                        seq,
                        site_id,
                        board_id,
                        requested_sprint_id: sprint_id,
                        columns,
                        sprints,
                        issues,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::BoardLoadFailed {
                        seq,
                        site_id,
                        board_id,
                        error: e.to_string(),
                    });
                }
            }
        });
    }

    pub fn request_jql_search(&mut self, ui: &mut UiState, jql: String, label: String) {
        self.request_jql_search_for_site(ui, None, jql, label);
    }

    pub fn request_jql_search_for_site(
        &mut self,
        ui: &mut UiState,
        explicit_site: Option<&str>,
        jql: String,
        label: String,
    ) {
        self.issues_custom_query = true;
        self.active_jql_label = Some(label.clone());
        self.active_jql_site_id = explicit_site.map(str::to_string);
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        self.issues_req_seq = self.issues_req_seq.wrapping_add(1);
        let seq = self.issues_req_seq;
        ui.tasks.begin(format!("JQL: {label}"));
        let (site_id, client) = self.site_id_and_client_for(explicit_site);
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        tokio::spawn(async move {
            match client.search_all_issues_jql(&jql, 200).await {
                Ok(collected) => {
                    let _ = storage.upsert_issues_for_site(&site_id, &collected.items);
                    let _ = tx.send(UiMsg::IssuesLoaded {
                        seq,
                        site_id,
                        issues: collected.items,
                        label,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::IssuesLoadFailed {
                        seq,
                        label,
                        error: e.to_string(),
                    });
                }
            }
        });
    }

    pub fn request_issue_detail(&mut self, ui: &mut UiState, key: &str) {
        self.request_issue_detail_for_site(ui, None, key);
    }

    pub fn request_issue_detail_for_site(
        &mut self,
        ui: &mut UiState,
        explicit_site: Option<&str>,
        key: &str,
    ) {
        self.request_issue_detail_internal(ui, explicit_site, key, None, true);
    }

    pub fn request_issue_detail_for_site_if_needed(
        &mut self,
        ui: &mut UiState,
        explicit_site: Option<&str>,
        key: &str,
        expected_updated_at: Option<&str>,
    ) -> bool {
        self.request_issue_detail_internal(ui, explicit_site, key, expected_updated_at, false)
    }

    pub(super) fn request_issue_detail_internal(
        &mut self,
        ui: &mut UiState,
        explicit_site: Option<&str>,
        key: &str,
        expected_updated_at: Option<&str>,
        force_open: bool,
    ) -> bool {
        let resolved_site = explicit_site
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.active_issue_target
                    .as_ref()
                    .filter(|(_, k)| k == key)
                    .map(|(s, _)| s.clone())
            })
            .or_else(|| {
                self.active_issue
                    .as_ref()
                    .filter(|d| d.summary.key == key)
                    .and_then(|_| self.active_issue_site_id.clone())
            })
            .or_else(|| {
                self.issues
                    .iter()
                    .position(|i| i.key == key)
                    .and_then(|idx| self.issue_site_ids.get(idx))
                    .cloned()
            });
        let (site_id, client) = self.site_id_and_client_for(resolved_site.as_deref());

        if !force_open {
            if let Some(ref inflight) = self.in_flight_issue_detail {
                if inflight.site_id.eq_ignore_ascii_case(&site_id) && inflight.key == key {
                    let already_covers = match (
                        expected_updated_at.map(str::trim).filter(|s| !s.is_empty()),
                        inflight.target_updated_at.as_deref(),
                    ) {
                        (None, _) => true,
                        (Some(inc), Some(cur)) => {
                            crate::storage::jira::compare_updated_at(inc, cur)
                                != std::cmp::Ordering::Greater
                        }
                        (Some(_), None) => false,
                    };
                    if already_covers {
                        return false;
                    }
                }
            }
        }

        let same_open_item = self
            .active_issue
            .as_ref()
            .is_some_and(|d| d.summary.key == key)
            && self
                .active_issue_site_id
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case(&site_id))
                .unwrap_or_else(|| {
                    self.effective_site_id_and_client()
                        .0
                        .eq_ignore_ascii_case(&site_id)
                });

        if !same_open_item {
            if let Ok(Some(cached)) = self.storage.get_issue_detail_for_site(&site_id, key) {
                let detail_ts = self
                    .storage
                    .get_issue_detail_updated_at_for_site(&site_id, key)
                    .ok()
                    .flatten();
                self.active_issue = Some(cached);
                self.active_issue_detail_updated_at = detail_ts;
            } else {
                self.active_issue = None;
                self.active_issue_detail_updated_at = None;
            }
            ui.issue_ui.detail_scroll = 0;
            ui.board_ui.detail_scroll = 0;
            if ui.drag_selection.has_selection() {
                ui.drag_selection.clear();
            }
        }
        self.active_issue_site_id = Some(site_id.clone());
        self.active_issue_target = Some((site_id.clone(), key.to_string()));
        self.issue_detail_req_seq = self.issue_detail_req_seq.wrapping_add(1);
        let seq = self.issue_detail_req_seq;
        let target_updated = expected_updated_at
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.storage
                    .get_issue_row_updated_at_for_site(&site_id, key)
                    .ok()
                    .flatten()
            });
        self.in_flight_issue_detail = Some(InFlightIssueDetail {
            site_id: site_id.clone(),
            key: key.to_string(),
            target_updated_at: target_updated,
            seq,
        });
        if tokio::runtime::Handle::try_current().is_err() {
            return true;
        }
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        let key_owned = key.to_string();
        tokio::spawn(async move {
            match client.get_issue_with_meta(&key_owned).await {
                Ok((mut detail, meta)) => {
                    let _ = storage.upsert_issue_detail_for_site_merging(
                        &site_id,
                        &mut detail,
                        !meta.remote_links_ok,
                    );
                    let _ = tx.send(UiMsg::IssueDetailLoaded {
                        seq: Some(seq),
                        site_id,
                        key: key_owned,
                        detail: Ok(detail),
                        not_found: false,
                    });
                }
                Err(e) => {
                    let not_found = is_not_found_error(&e);
                    if not_found {
                        let _ = storage.delete_issue_for_site(&site_id, &key_owned);
                    }
                    let _ = tx.send(UiMsg::IssueDetailLoaded {
                        seq: Some(seq),
                        site_id,
                        key: key_owned,
                        detail: Err(e.to_string()),
                        not_found,
                    });
                }
            }
        });
        true
    }
}
