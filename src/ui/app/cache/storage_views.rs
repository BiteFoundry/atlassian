//! Scoped cache counts, My Work reloads, directory sorting, and UI selection clamping.

use crate::{
    models::{IssueSummary, PageSummary, ProjectSummary, SpaceSummary},
    storage::DEFAULT_SITE_ID,
};

use super::super::{state::UiState, AppState};

impl AppState {
    /// Re-reads `cache_counts` scoped to the active site (or across all sites in federated mode).
    pub fn refresh_scoped_cache_counts(&mut self) {
        let counts = match self.site_scope.site_id() {
            Some(sid) => self.storage.cache_counts_for_site(sid),
            None => self.storage.cache_counts(),
        };
        if let Ok(c) = counts {
            self.cache_counts = c;
        }
    }

    /// Re-reads `my_issues` from SQLite respecting the active `site_scope`, per-site `me_id`,
    /// enabled sites, and excluding `Done` issues.
    pub(in crate::ui::app) fn reload_my_issues_from_storage(&mut self) {
        let show_pills = self.site_scope.is_all();
        match self.site_scope.site_id().map(str::to_string) {
            Some(ref site_id) => {
                let (_, site_client) = self.site_id_and_client_for(Some(site_id));
                let me_id = self.known_me_for_site(site_id, &site_client).map(|m| m.id);
                self.my_issues = self
                    .storage
                    .list_my_work_for_site(site_id, me_id.as_deref(), 40)
                    .unwrap_or_default();
                self.my_issue_site_ids = vec![site_id.clone(); self.my_issues.len()];
                self.my_issue_site_labels = vec![None; self.my_issues.len()];
            }
            None => {
                let me_ids = self.known_me_ids_by_site();
                let my_work_pairs: Vec<(String, IssueSummary)> = self
                    .storage
                    .list_my_work_all_sites_for_users(&me_ids, 40)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(sid, _)| self.site_is_enabled_in_config(sid))
                    .collect();
                let has_multi = self.config.enabled_sites().len() > 1
                    || my_work_pairs.iter().any(|(s, _)| s != DEFAULT_SITE_ID);
                self.my_issue_site_ids = my_work_pairs.iter().map(|(sid, _)| sid.clone()).collect();
                self.my_issue_site_labels = my_work_pairs
                    .iter()
                    .map(|(sid, _)| (show_pills && has_multi).then(|| self.site_display_label(sid)))
                    .collect();
                self.my_issues = my_work_pairs.into_iter().map(|(_, i)| i).collect();
            }
        }
    }

    /// Re-reads `my_pages` from SQLite respecting the active `site_scope` and enabled sites.
    pub(in crate::ui::app) fn reload_my_pages_from_storage(&mut self) {
        let show_pills = self.site_scope.is_all();
        match self.site_scope.site_id().map(str::to_string) {
            Some(ref site_id) => {
                if let Ok(pages) = self.storage.list_recent_pages_for_site(site_id, 30) {
                    self.my_pages = pages;
                    self.my_page_site_ids = vec![site_id.clone(); self.my_pages.len()];
                    self.my_page_site_labels = vec![None; self.my_pages.len()];
                }
            }
            None => {
                if let Ok(pages_all) = self.storage.list_recent_pages_all_sites(30) {
                    let filtered: Vec<(String, PageSummary)> = pages_all
                        .into_iter()
                        .filter(|(sid, _)| self.site_is_enabled_in_config(sid))
                        .collect();
                    let has_multi = self.config.enabled_sites().len() > 1
                        || filtered.iter().any(|(s, _)| s != DEFAULT_SITE_ID);
                    self.my_page_site_ids = filtered.iter().map(|(sid, _)| sid.clone()).collect();
                    self.my_page_site_labels = filtered
                        .iter()
                        .map(|(sid, _)| {
                            (show_pills && has_multi).then(|| self.site_display_label(sid))
                        })
                        .collect();
                    self.my_pages = filtered.into_iter().map(|(_, p)| p).collect();
                }
            }
        }
    }

    /// Clamps every list/tree/column cursor index in `UiState` to current collection lengths.
    pub fn clamp_selections(&self, ui: &mut UiState) {
        let clamp = |idx: &mut usize, len: usize| {
            if len == 0 {
                *idx = 0;
            } else if *idx >= len {
                *idx = len - 1;
            }
        };
        clamp(&mut ui.board_ui.selected_board, self.boards.len());
        clamp(&mut ui.board_ui.selected_sprint, self.sprints.len());
        let cols = self.build_kanban_columns(ui);
        clamp(&mut ui.board_ui.selected_col, cols.len());
        let col_len = cols
            .get(ui.board_ui.selected_col)
            .map(|c| c.issues.len())
            .unwrap_or(0);
        clamp(&mut ui.board_ui.selected_row, col_len);

        clamp(&mut ui.issue_ui.selected_filter, self.saved_filters.len());
        let filtered_len = self.filtered_issues(ui).len();
        clamp(&mut ui.issue_ui.selected_issue, filtered_len);

        clamp(&mut ui.my_work_ui.selected_issue, self.my_issues.len());
        clamp(&mut ui.my_work_ui.selected_page, self.my_pages.len());

        clamp(&mut ui.confluence_ui.selected_space, self.spaces.len());
        let tree_len = self.current_confluence_tree(ui).len();
        clamp(&mut ui.confluence_ui.selected_tree_row, tree_len);
        let toc_len = self
            .active_page
            .as_ref()
            .map(|p| p.toc.iter().filter(|t| t.level <= 4).count())
            .unwrap_or(0);
        clamp(&mut ui.confluence_ui.selected_toc, toc_len);

        clamp(&mut ui.search_ui.selected_hit, self.search_hits.len());

        clamp(&mut ui.directory_ui.selected_project, self.projects.len());
        clamp(&mut ui.directory_ui.selected_space, self.spaces.len());
        let site_count = self.config.effective_sites().len();
        clamp(&mut ui.directory_ui.selected_site, site_count);
    }

    /// Re-sorts `projects` and `spaces` so pinned items float to the top (matching SQLite order),
    /// keeping parallel `project_site_ids` and `space_site_ids` strictly aligned.
    pub fn sort_directory_pinned(&mut self) {
        let multi = self.is_multi_site_all_mode();

        let mut proj_pairs: Vec<(String, ProjectSummary)> = self
            .projects
            .drain(..)
            .enumerate()
            .map(|(i, p)| {
                let sid = self
                    .project_site_ids
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| DEFAULT_SITE_ID.to_string());
                (sid, p)
            })
            .collect();
        proj_pairs.sort_by(|(sa, a), (sb, b)| {
            let site_ord = if multi {
                sa.cmp(sb)
            } else {
                std::cmp::Ordering::Equal
            };
            site_ord
                .then_with(|| b.pinned.cmp(&a.pinned))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
                .then_with(|| a.key.cmp(&b.key))
        });
        self.project_site_ids = proj_pairs.iter().map(|(s, _)| s.clone()).collect();
        self.projects = proj_pairs.into_iter().map(|(_, p)| p).collect();

        let mut space_pairs: Vec<(String, SpaceSummary)> = self
            .spaces
            .drain(..)
            .enumerate()
            .map(|(i, s)| {
                let sid = self
                    .space_site_ids
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| DEFAULT_SITE_ID.to_string());
                (sid, s)
            })
            .collect();
        space_pairs.sort_by(|(sa, a), (sb, b)| {
            let site_ord = if multi {
                sa.cmp(sb)
            } else {
                std::cmp::Ordering::Equal
            };
            site_ord
                .then_with(|| b.pinned.cmp(&a.pinned))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
                .then_with(|| a.key.cmp(&b.key))
        });
        self.space_site_ids = space_pairs.iter().map(|(s, _)| s.clone()).collect();
        self.spaces = space_pairs.into_iter().map(|(_, s)| s).collect();
    }
}
