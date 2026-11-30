//! Initial SQLite cache hydration and UI-preserving cache reloads.

use crate::{
    atlassian::collect::SYNC_BOARD_ISSUE_CAP as BOARD_ISSUE_VIEW_CAP,
    models::{BoardSummary, IssueSummary, SpaceSummary},
    storage::DEFAULT_SITE_ID,
};

use super::super::{
    helpers::{builtin_filters, SiteKey},
    state::UiState,
    AppState,
};

impl AppState {
    /// Reloads SQLite cache while preserving user-selected board/sprint, space, custom JQL
    /// results, and active Search results (never wiping search with an empty query).
    pub fn reload_cached_preserving_ui(&mut self, ui: &mut UiState) {
        let prev_board: Option<(String, i64)> = if ui.board_ui.user_moved_board {
            self.active_board_with_site(ui).map(|(sid, b)| (sid, b.id))
        } else {
            None
        };
        let prev_sprint_id = self
            .active_board_sprint_id
            .or_else(|| self.sprints.get(ui.board_ui.selected_sprint).map(|s| s.id));
        let prev_space: Option<(String, String)> = if ui.confluence_ui.user_moved_space {
            self.active_space(ui)
                .map(|sp| (self.tree_site(ui), sp.key.clone()))
        } else {
            None
        };
        let preserved_custom_issues = if self.issues_custom_query {
            Some((self.issues.clone(), self.issue_site_ids.clone()))
        } else {
            None
        };

        self.load_cached_initial();

        if let Some((saved_issues, saved_site_ids)) = preserved_custom_issues {
            self.issues = saved_issues;
            self.issue_site_ids = saved_site_ids;
        }

        if let Some((prev_sid, prev_bid)) = prev_board {
            self.restore_board_selection(ui, prev_sid, prev_bid, prev_sprint_id);
        }

        if let Some((prev_sid, prev_key)) = prev_space {
            if let Some(new_idx) = self.spaces.iter().enumerate().position(|(idx, sp)| {
                sp.key.eq_ignore_ascii_case(&prev_key)
                    && self
                        .space_site_ids
                        .get(idx)
                        .is_some_and(|s| s.eq_ignore_ascii_case(&prev_sid))
            }) {
                ui.confluence_ui.selected_space = new_idx;
                let space_sid = self
                    .space_site_ids
                    .get(new_idx)
                    .cloned()
                    .unwrap_or(prev_sid);
                let space_key = self.spaces[new_idx].key.clone();
                if let Ok(roots) = self
                    .storage
                    .list_space_root_pages_for_site(&space_sid, &space_key)
                {
                    self.root_pages_by_space
                        .insert(SiteKey::new(&space_sid, &space_key), roots);
                }
            }
        }

        self.apply_default_selection(ui);

        if !ui.search_ui.is_remote && !ui.search_ui.query.text.trim().is_empty() {
            let q = ui.search_ui.query.text.clone();
            self.refresh_local_search(&q);
        }

        self.clamp_selections(ui);
    }

    fn restore_board_selection(
        &mut self,
        ui: &mut UiState,
        prev_sid: String,
        prev_bid: i64,
        prev_sprint_id: Option<i64>,
    ) {
        let Some(new_idx) = self.boards.iter().enumerate().position(|(idx, b)| {
            b.id == prev_bid
                && self
                    .board_site_ids
                    .get(idx)
                    .is_some_and(|s| s.eq_ignore_ascii_case(&prev_sid))
        }) else {
            return;
        };
        ui.board_ui.selected_board = new_idx;
        let board_sid = self
            .board_site_ids
            .get(new_idx)
            .cloned()
            .unwrap_or(prev_sid);
        self.board_issue_site_id = Some(board_sid.clone());
        if let Ok(sprints) = self.storage.list_sprints_for_site(&board_sid, prev_bid) {
            self.sprints = sprints;
        }
        let matched_sprint = prev_sprint_id.and_then(|sid| {
            self.sprints
                .iter()
                .position(|s| s.id == sid)
                .map(|idx| (idx, sid))
        });
        let effective_sprint = if let Some((sp_idx, sid)) = matched_sprint {
            ui.board_ui.selected_sprint = sp_idx;
            Some(sid)
        } else {
            self.sprints
                .iter()
                .position(|s| s.state.eq_ignore_ascii_case("active"))
                .map(|idx| {
                    ui.board_ui.selected_sprint = idx;
                    self.sprints[idx].id
                })
        };
        self.active_board_sprint_id = effective_sprint;
        if let Ok(bi) = self.storage.list_board_issues_for_site(
            &board_sid,
            prev_bid,
            effective_sprint,
            BOARD_ISSUE_VIEW_CAP,
        ) {
            self.board_issues = bi;
        }
    }

    pub fn load_cached_initial(&mut self) {
        match self.site_scope.site_id().map(str::to_string) {
            Some(ref site_id) => self.load_cached_single_site(site_id),
            None => self.load_cached_all_sites(),
        }
    }

    fn load_cached_single_site(&mut self, site_id: &str) {
        if let Ok(projs) = self.storage.list_projects_for_site(site_id) {
            self.project_site_ids = vec![site_id.to_string(); projs.len()];
            self.projects = projs;
        }
        if let Ok(boards) = self.storage.list_boards_for_site(site_id, None) {
            self.board_site_ids = vec![site_id.to_string(); boards.len()];
            self.boards = boards;
            self.load_default_board_cache();
        }
        if let Ok(mut filters) = self.storage.list_saved_filters_for_site(site_id) {
            let mut combined = builtin_filters();
            for f in filters.drain(..) {
                if !combined.iter().any(|b| b.id == f.id) {
                    combined.push(f);
                }
            }
            self.saved_filters = combined;
        } else {
            self.saved_filters = builtin_filters();
        }
        self.load_cached_single_site_issues(site_id);
        self.load_cached_single_site_page_and_spaces(site_id);
        self.reload_my_pages_from_storage();
        if let Ok(counts) = self.storage.cache_counts_for_site(site_id) {
            self.cache_counts = counts;
        }
    }

    fn load_cached_single_site_issues(&mut self, site_id: &str) {
        let Ok(issues) = self.storage.list_issues_for_site(site_id, None, 200) else {
            return;
        };
        self.issue_site_ids = vec![site_id.to_string(); issues.len()];
        self.issues = issues.clone();
        self.reload_my_issues_from_storage();

        let preserved_key = self
            .active_issue
            .as_ref()
            .filter(|_| {
                self.active_issue_site_id
                    .as_deref()
                    .map(|s| s.eq_ignore_ascii_case(site_id))
                    .unwrap_or(true)
            })
            .map(|d| d.summary.key.clone())
            .filter(|k| issues.iter().any(|i| &i.key == k));
        if let Some(key) = preserved_key {
            self.hydrate_active_issue_from_cache(site_id, &key);
        } else if let Some(first) = issues.first() {
            if !self.hydrate_active_issue_from_cache(site_id, &first.key)
                && self
                    .active_issue_site_id
                    .as_deref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(site_id))
            {
                self.clear_active_issue();
            }
        } else if self
            .active_issue_site_id
            .as_deref()
            .is_some_and(|s| !s.eq_ignore_ascii_case(site_id))
        {
            self.clear_active_issue();
        }
    }

    fn load_cached_single_site_page_and_spaces(&mut self, site_id: &str) {
        if let Some(active_page_id) = self.active_page.as_ref().map(|p| p.summary.id.clone()) {
            if let Ok(Some(detail)) = self
                .storage
                .get_page_detail_for_site(site_id, &active_page_id)
            {
                let detail_ver = self
                    .storage
                    .get_page_detail_version_for_site(site_id, &active_page_id)
                    .ok()
                    .flatten();
                self.active_page = Some(detail);
                self.active_page_site_id = Some(site_id.to_string());
                self.active_page_target = Some((site_id.to_string(), active_page_id));
                self.active_page_detail_version = detail_ver;
            } else if self
                .active_page_site_id
                .as_deref()
                .is_some_and(|s| !s.eq_ignore_ascii_case(site_id))
            {
                self.active_page = None;
                self.active_page_site_id = None;
                self.active_page_target = None;
                self.active_page_detail_version = None;
            }
        }
        if let Ok(spaces) = self.storage.list_spaces_for_site(site_id) {
            self.space_site_ids = vec![site_id.to_string(); spaces.len()];
            self.spaces = spaces;
            if let Some(default_space) = self.spaces.get(self.resolve_default_space_index()) {
                if let Ok(roots) = self
                    .storage
                    .list_space_root_pages_for_site(site_id, &default_space.key)
                {
                    self.root_pages_by_space
                        .insert(SiteKey::new(site_id, &default_space.key), roots);
                }
            }
        }
    }

    fn load_cached_all_sites(&mut self) {
        self.reload_projects_all_sites();
        if let Ok(boards) = self.storage.list_boards_all_sites(None) {
            let filtered: Vec<(String, BoardSummary)> = boards
                .into_iter()
                .filter(|(sid, _)| self.site_is_enabled_in_config(sid))
                .collect();
            self.board_site_ids = filtered.iter().map(|(s, _)| s.clone()).collect();
            self.boards = filtered.into_iter().map(|(_, b)| b).collect();
            self.load_default_board_cache();
        }
        self.load_cached_all_sites_filters();
        self.load_cached_all_sites_issues();
        self.load_cached_all_sites_page_and_spaces();
        self.reload_my_pages_from_storage();
        if let Ok(counts) = self.storage.cache_counts() {
            self.cache_counts = counts;
        }
    }

    fn load_cached_all_sites_filters(&mut self) {
        let mut combined = builtin_filters();
        let filter_site_id = self.client.site_id().to_string();
        if let Ok(filters) = self.storage.list_saved_filters_for_site(&filter_site_id) {
            for f in filters {
                if !combined.iter().any(|b| b.id == f.id) {
                    combined.push(f);
                }
            }
        }
        if !filter_site_id.eq_ignore_ascii_case(DEFAULT_SITE_ID) {
            if let Ok(filters) = self.storage.list_saved_filters() {
                for f in filters {
                    if !combined.iter().any(|b| b.id == f.id) {
                        combined.push(f);
                    }
                }
            }
        }
        self.saved_filters = combined;
    }

    fn load_cached_all_sites_issues(&mut self) {
        let Ok(issues_all) = self.storage.list_issues_all_sites(None, 200) else {
            return;
        };
        let filtered: Vec<(String, IssueSummary)> = issues_all
            .into_iter()
            .filter(|(sid, _)| self.site_is_enabled_in_config(sid))
            .collect();
        self.issue_site_ids = filtered.iter().map(|(s, _)| s.clone()).collect();
        self.issues = filtered.iter().map(|(_, i)| i.clone()).collect();

        self.reload_my_issues_from_storage();

        let preserved = self.active_issue.as_ref().and_then(|d| {
            let existing_sid = self.active_issue_site_id.as_deref();
            filtered
                .iter()
                .find(|(sid, i)| {
                    i.key == d.summary.key
                        && existing_sid
                            .map(|e| e.eq_ignore_ascii_case(sid))
                            .unwrap_or(true)
                })
                .map(|(sid, i)| (sid.clone(), i.key.clone()))
        });
        if let Some((sid, key)) = preserved {
            self.hydrate_active_issue_from_cache(&sid, &key);
        } else if let Some((first_sid, first)) = filtered.first() {
            self.hydrate_active_issue_from_cache(first_sid, &first.key);
        }
    }

    fn load_cached_all_sites_page_and_spaces(&mut self) {
        if let Some(active_page_id) = self.active_page.as_ref().map(|p| p.summary.id.clone()) {
            let target_sid = self
                .active_page_site_id
                .clone()
                .unwrap_or_else(|| self.client.site_id().to_string());
            if let Ok(Some(detail)) = self
                .storage
                .get_page_detail_for_site(&target_sid, &active_page_id)
            {
                let detail_ver = self
                    .storage
                    .get_page_detail_version_for_site(&target_sid, &active_page_id)
                    .ok()
                    .flatten();
                self.active_page = Some(detail);
                self.active_page_site_id = Some(target_sid.clone());
                self.active_page_target = Some((target_sid, active_page_id));
                self.active_page_detail_version = detail_ver;
            }
        }
        if let Ok(spaces_all) = self.storage.list_spaces_all_sites() {
            let filtered: Vec<(String, SpaceSummary)> = spaces_all
                .into_iter()
                .filter(|(sid, _)| self.site_is_enabled_in_config(sid))
                .collect();
            self.space_site_ids = filtered.iter().map(|(s, _)| s.clone()).collect();
            self.spaces = filtered.into_iter().map(|(_, s)| s).collect();
            let default_idx = self.resolve_default_space_index();
            if let (Some(default_space), Some(space_sid)) = (
                self.spaces.get(default_idx),
                self.space_site_ids.get(default_idx),
            ) {
                if let Ok(roots) = self
                    .storage
                    .list_space_root_pages_for_site(space_sid, &default_space.key)
                {
                    self.root_pages_by_space
                        .insert(SiteKey::new(space_sid, &default_space.key), roots);
                }
            }
        }
    }

    fn load_default_board_cache(&mut self) {
        let default_idx = self.resolve_default_board_index();
        if let (Some(default_board), Some(board_sid)) = (
            self.boards.get(default_idx),
            self.board_site_ids.get(default_idx),
        ) {
            let bid = default_board.id;
            let board_sid = board_sid.clone();
            self.board_issue_site_id = Some(board_sid.clone());
            if let Ok(sprints) = self.storage.list_sprints_for_site(&board_sid, bid) {
                self.sprints = sprints;
            }
            self.active_board_sprint_id = self
                .sprints
                .iter()
                .find(|s| s.state.eq_ignore_ascii_case("active"))
                .map(|s| s.id);
            if let Ok(bi) =
                self.storage
                    .list_board_issues_for_site(&board_sid, bid, None, BOARD_ISSUE_VIEW_CAP)
            {
                self.board_issues = bi;
            }
        } else {
            self.board_issue_site_id = None;
            self.sprints.clear();
            self.board_issues.clear();
            self.active_board_sprint_id = None;
        }
    }

    fn hydrate_active_issue_from_cache(&mut self, site_id: &str, key: &str) -> bool {
        if let Ok(Some(detail)) = self.storage.get_issue_detail_for_site(site_id, key) {
            let detail_ts = self
                .storage
                .get_issue_detail_updated_at_for_site(site_id, key)
                .ok()
                .flatten();
            self.active_issue = Some(detail);
            self.active_issue_site_id = Some(site_id.to_string());
            self.active_issue_target = Some((site_id.to_string(), key.to_string()));
            self.active_issue_detail_updated_at = detail_ts;
            true
        } else {
            false
        }
    }

    fn clear_active_issue(&mut self) {
        self.active_issue = None;
        self.active_issue_site_id = None;
        self.active_issue_target = None;
        self.active_issue_detail_updated_at = None;
    }
}
