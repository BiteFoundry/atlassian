//! Board, issue, Confluence space/tree, and attachment selection projections.

use crate::{
    models::{AttachmentItem, IssueSummary, SearchHitKind, SpaceSummary},
    storage::DEFAULT_SITE_ID,
    ui::filter::space_match_score,
};

use super::super::{
    helpers::{build_kanban_columns_for_board, flatten_page_tree, SiteKey},
    state::{space_group_key, KanbanColumn, SpacePaneRow, TreeRow, UiState, WorkspaceTab},
    AppState,
};

impl AppState {
    pub fn build_kanban_columns(&self, ui: &UiState) -> Vec<KanbanColumn> {
        build_kanban_columns_for_board(self.active_board(ui), &self.board_issues)
    }

    pub fn selected_board_issue(&self, ui: &UiState) -> Option<IssueSummary> {
        let cols = self.build_kanban_columns(ui);
        cols.get(ui.board_ui.selected_col)
            .and_then(|c| c.issues.get(ui.board_ui.selected_row))
            .cloned()
    }

    pub fn filtered_issues(&self, ui: &UiState) -> Vec<IssueSummary> {
        self.filtered_issues_with_sites(ui)
            .into_iter()
            .map(|(_, issue)| issue)
            .collect()
    }

    pub fn filtered_issues_with_sites(&self, ui: &UiState) -> Vec<(String, IssueSummary)> {
        self.filtered_issue_refs(ui)
            .into_iter()
            .map(|(sid, issue)| (sid.to_string(), issue.clone()))
            .collect()
    }

    /// [`Self::filtered_issues_with_sites`] without cloning, for per-frame rendering.
    pub fn filtered_issue_refs(&self, ui: &UiState) -> Vec<(&str, &IssueSummary)> {
        let q = ui.issue_ui.local_filter.text.trim().to_ascii_lowercase();
        let fallback_site = self.site_scope.site_id().unwrap_or(DEFAULT_SITE_ID);
        self.issues
            .iter()
            .enumerate()
            .filter(|(_, it)| {
                q.is_empty()
                    || it.key.to_ascii_lowercase().contains(&q)
                    || it.summary.to_ascii_lowercase().contains(&q)
                    || it.status.name.to_ascii_lowercase().contains(&q)
                    || it
                        .assignee
                        .as_ref()
                        .is_some_and(|a| a.display_name.to_ascii_lowercase().contains(&q))
            })
            .map(|(idx, it)| {
                let sid = self
                    .issue_site_ids
                    .get(idx)
                    .map_or(fallback_site, String::as_str);
                (sid, it)
            })
            .collect()
    }

    pub fn active_space(&self, ui: &UiState) -> Option<&SpaceSummary> {
        self.spaces.get(ui.confluence_ui.selected_space)
    }

    pub fn current_confluence_tree(&self, ui: &UiState) -> Vec<TreeRow> {
        let Some(space) = self.active_space(ui) else {
            return Vec::new();
        };
        let site = self.tree_site(ui);
        let roots = self
            .root_pages_by_space
            .get(&SiteKey::new(&site, &space.key))
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        flatten_page_tree(roots, &site, &self.page_children_map, &self.expanded_pages)
    }

    /// Site the SPACES tree currently shows: the selected space's site, else
    /// the effective site of the current scope.
    pub fn tree_site(&self, ui: &UiState) -> String {
        self.active_space_site_id(ui)
            .map(str::to_string)
            .unwrap_or_else(|| self.effective_site_id_and_client().0)
    }

    /// Index of `config.default_space_key` in `spaces` (case-insensitive; the entry on
    /// `config.resolved_site_profile()` wins when several sites have the key), else `0`.
    pub fn resolve_default_space_index(&self) -> usize {
        let Some(key) = self
            .config
            .default_space_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        else {
            return 0;
        };
        self.default_index_on_site(self.spaces.len(), &self.space_site_ids, |i| {
            self.spaces[i].key.eq_ignore_ascii_case(key)
        })
        .unwrap_or(0)
    }

    /// Index of `config.default_board_id`, else of the first board of
    /// `config.default_project` (the order of the sync's default board), else `0`.
    pub fn resolve_default_board_index(&self) -> usize {
        let by_id = self.config.default_board_id.and_then(|bid| {
            self.default_index_on_site(self.boards.len(), &self.board_site_ids, |i| {
                self.boards[i].id == bid
            })
        });
        let by_project = || {
            let project = self
                .config
                .default_project
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())?;
            self.default_index_on_site(self.boards.len(), &self.board_site_ids, |i| {
                self.boards[i]
                    .project_key
                    .as_deref()
                    .is_some_and(|k| k.eq_ignore_ascii_case(project))
            })
        };
        by_id.or_else(by_project).unwrap_or(0)
    }

    /// First index in `0..len` matching `pred`, preferring one whose site in `site_ids`
    /// is `config.resolved_site_profile()` (keys and ids repeat across sites).
    fn default_index_on_site(
        &self,
        len: usize,
        site_ids: &[String],
        pred: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let preferred = self.config.resolved_site_profile().map(|s| s.id);
        let mut first = None;
        for i in (0..len).filter(|&i| pred(i)) {
            let on_preferred = preferred
                .as_deref()
                .is_some_and(|p| site_ids.get(i).is_some_and(|s| s.eq_ignore_ascii_case(p)));
            if on_preferred {
                return Some(i);
            }
            first.get_or_insert(i);
        }
        first
    }

    /// Points the board and SPACES selections at the configured defaults unless the
    /// user already picked one, so a background reload never yanks the cursor.
    pub fn apply_default_selection(&self, ui: &mut UiState) {
        if !ui.board_ui.user_moved_board {
            ui.board_ui.selected_board = self.resolve_default_board_index();
        }
        if !ui.confluence_ui.user_moved_space {
            ui.confluence_ui.selected_space = self.resolve_default_space_index();
        }
    }

    /// Indices into `spaces` matching the SPACES filter, best match first, then
    /// cached order (pinned first); every space in cached order without a filter.
    fn filtered_space_indices(&self, ui: &UiState) -> Vec<usize> {
        let query = ui.confluence_ui.space_filter.text.trim();
        if query.is_empty() {
            return (0..self.spaces.len()).collect();
        }
        let mut scored: Vec<(u32, usize)> = self
            .spaces
            .iter()
            .enumerate()
            .filter_map(|(i, sp)| space_match_score(query, sp).map(|score| (score, i)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, i)| i).collect()
    }

    /// SPACES pane rows in display order: the filtered spaces, grouped under
    /// collapsible site headers in multi-site All Sites mode.
    pub fn space_pane_rows(&self, ui: &UiState) -> Vec<SpacePaneRow> {
        let matches = self.filtered_space_indices(ui);
        if !self.is_multi_site_all_mode() {
            return matches.into_iter().map(SpacePaneRow::Space).collect();
        }
        let mut site_order: Vec<String> = Vec::new();
        let enabled = self.config.enabled_sites().into_iter().map(|s| s.id);
        for sid in enabled.chain(self.space_site_ids.iter().cloned()) {
            if !site_order.iter().any(|s| s.eq_ignore_ascii_case(&sid)) {
                site_order.push(sid);
            }
        }
        let mut rows = Vec::new();
        for site_id in site_order {
            let group: Vec<usize> = matches
                .iter()
                .copied()
                .filter(|&i| {
                    self.space_site_ids
                        .get(i)
                        .is_some_and(|s| s.eq_ignore_ascii_case(&site_id))
                })
                .collect();
            if group.is_empty() {
                continue;
            }
            let collapsed = ui
                .collapsed_site_groups
                .contains(&space_group_key(&site_id));
            rows.push(SpacePaneRow::SiteHeader {
                site_id,
                spaces: group.len(),
                collapsed,
            });
            if !collapsed {
                rows.extend(group.into_iter().map(SpacePaneRow::Space));
            }
        }
        rows
    }

    /// Indices into `spaces` the SPACES pane lists, in display order; navigation
    /// steps over these while `selected_space` stays an index into `spaces`.
    pub fn visible_space_indices(&self, ui: &UiState) -> Vec<usize> {
        self.space_pane_rows(ui)
            .into_iter()
            .filter_map(|row| match row {
                SpacePaneRow::Space(i) => Some(i),
                SpacePaneRow::SiteHeader { .. } => None,
            })
            .collect()
    }

    /// Selects the first listed space when the SPACES filter hides the selected one.
    pub fn keep_space_selection_visible(&self, ui: &mut UiState) {
        let visible = self.visible_space_indices(ui);
        if !visible.contains(&ui.confluence_ui.selected_space) {
            if let Some(&first) = visible.first() {
                ui.confluence_ui.selected_space = first;
            }
        }
    }

    /// Whether personal space `space_key` (`~<account id or username>`) belongs to the
    /// signed-in user on `site_id`; `None` without a cached identity for that site.
    pub fn personal_space_owner_is_me(&self, site_id: &str, space_key: &str) -> Option<bool> {
        let owner = space_key.trim().strip_prefix('~')?.trim();
        let (site, client) = self.site_id_and_client_for(Some(site_id));
        let me = self.known_me_for_site(&site, &client)?;
        let me_id = me.id.trim();
        Some(!me_id.is_empty() && owner.eq_ignore_ascii_case(me_id))
    }

    pub fn selected_issue_key(&self, ui: &UiState) -> Option<String> {
        self.selected_issue_ref(ui).map(|(_, key)| key)
    }

    /// `(site_id, key)` of the issue a write should target: the selected row
    /// together with the site that row was loaded from — never the site of
    /// whichever issue happens to be open in the detail pane (ATL-11).
    pub fn selected_issue_ref(&self, ui: &UiState) -> Option<(String, String)> {
        let fallback_site = || self.effective_site_id_and_client().0;
        let opened = || {
            self.active_issue.as_ref().map(|d| {
                (
                    self.active_issue_site_id
                        .clone()
                        .unwrap_or_else(fallback_site),
                    d.summary.key.clone(),
                )
            })
        };
        match ui.active_tab {
            WorkspaceTab::Board => self
                .selected_board_issue(ui)
                .map(|i| {
                    (
                        self.board_issue_site_id
                            .clone()
                            .unwrap_or_else(fallback_site),
                        i.key,
                    )
                })
                .or_else(opened),
            WorkspaceTab::Issues => self
                .filtered_issues_with_sites(ui)
                .into_iter()
                .nth(ui.issue_ui.selected_issue)
                .map(|(sid, i)| (sid, i.key))
                .or_else(opened),
            // The selected hit and its own site; a page hit (or none) targets no issue.
            WorkspaceTab::Search => {
                let idx = ui.search_ui.selected_hit;
                self.search_hits
                    .get(idx)
                    .filter(|hit| hit.kind == SearchHitKind::JiraIssue)
                    .map(|hit| {
                        (
                            self.search_hit_site_ids
                                .get(idx)
                                .cloned()
                                .unwrap_or_else(fallback_site),
                            hit.id_or_key.clone(),
                        )
                    })
            }
            WorkspaceTab::MyWork if ui.my_work_ui.active_column == 1 => None,
            WorkspaceTab::MyWork => {
                let idx = ui.my_work_ui.selected_issue;
                self.my_issues.get(idx).map(|i| {
                    (
                        self.my_issue_site_ids
                            .get(idx)
                            .cloned()
                            .unwrap_or_else(fallback_site),
                        i.key.clone(),
                    )
                })
            }
            _ => opened(),
        }
    }

    pub fn current_attachments(&self, ui: &UiState) -> (String, Vec<AttachmentItem>) {
        if ui.active_tab == WorkspaceTab::Confluence
            || (ui.active_tab == WorkspaceTab::MyWork && ui.my_work_ui.active_column == 1)
        {
            if let Some(p) = &self.active_page {
                return (p.summary.title.clone(), p.attachments.clone());
            }
        }
        if let Some(issue) = &self.active_issue {
            return (issue.summary.key.clone(), issue.attachments.clone());
        }
        if let Some(page) = &self.active_page {
            return (page.summary.title.clone(), page.attachments.clone());
        }
        (String::new(), Vec::new())
    }

    /// Site of the issue or page `current_cross_ref(tab)` names.
    pub fn current_item_site(&self, tab: WorkspaceTab) -> Option<String> {
        match tab {
            WorkspaceTab::Confluence => self.active_page_site_id.clone(),
            _ => self.active_issue_site_id.clone(),
        }
    }

    /// Site of the item `current_attachments(ui)` lists the attachments of.
    pub fn current_attachments_site(&self, ui: &UiState) -> Option<String> {
        if (ui.active_tab == WorkspaceTab::Confluence
            || (ui.active_tab == WorkspaceTab::MyWork && ui.my_work_ui.active_column == 1))
            && self.active_page.is_some()
        {
            return self.active_page_site_id.clone();
        }
        if self.active_issue.is_some() {
            return self.active_issue_site_id.clone();
        }
        self.active_page_site_id.clone()
    }
}
