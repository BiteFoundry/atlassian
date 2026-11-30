//! Cross-references, navigation history, local search, and overlay builders.

use std::collections::HashSet;

use crate::{
    adf,
    models::{CrossRefTarget, UnifiedSearchHit},
    storage::DEFAULT_SITE_ID,
    ui::overlays::{attachments::AttachmentsOverlay, context_menu::ContextMenuOverlay},
};

use super::super::{
    helpers::scan_issue_keys,
    state::{PaneFocus, UiState, WorkspaceTab},
    AppState, NavEntry,
};

impl AppState {
    pub fn current_cross_ref(&self, tab: WorkspaceTab) -> Option<CrossRefTarget> {
        match tab {
            WorkspaceTab::Confluence => {
                self.active_page
                    .as_ref()
                    .map(|p| CrossRefTarget::ConfluencePage {
                        page_id: p.summary.id.clone(),
                        title: Some(p.summary.title.clone()),
                    })
            }
            _ => self
                .active_issue
                .as_ref()
                .map(|i| CrossRefTarget::JiraIssue {
                    key: i.summary.key.clone(),
                    label: Some(i.summary.summary.clone()),
                }),
        }
    }

    pub fn collect_cross_links(&self, tab: WorkspaceTab) -> (String, Vec<CrossRefTarget>) {
        let mut out: Vec<CrossRefTarget> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        let push_unique = |out: &mut Vec<CrossRefTarget>,
                           seen: &mut HashSet<String>,
                           item: CrossRefTarget| {
            let key = match &item {
                CrossRefTarget::JiraIssue { key, .. } => format!("J:{}", key.to_ascii_uppercase()),
                CrossRefTarget::ConfluencePage { page_id, .. } => format!("C:{page_id}"),
            };
            if seen.insert(key) {
                out.push(item);
            }
        };

        if tab == WorkspaceTab::Confluence {
            let Some(page) = &self.active_page else {
                return ("Confluence".to_string(), out);
            };
            for k in &page.linked_issue_keys {
                push_unique(
                    &mut out,
                    &mut seen,
                    CrossRefTarget::JiraIssue {
                        key: k.clone(),
                        label: None,
                    },
                );
            }
            for r in adf::extract_cross_refs(&page.blocks, &page.body_markdown) {
                push_unique(&mut out, &mut seen, r);
            }
            for k in scan_issue_keys(&page.body_markdown) {
                push_unique(
                    &mut out,
                    &mut seen,
                    CrossRefTarget::JiraIssue {
                        key: k,
                        label: None,
                    },
                );
            }
            return (page.summary.title.clone(), out);
        }

        let Some(issue) = &self.active_issue else {
            return ("Jira".to_string(), out);
        };
        let self_key = issue.summary.key.to_ascii_uppercase();
        for lp in &issue.linked_pages {
            push_unique(
                &mut out,
                &mut seen,
                CrossRefTarget::ConfluencePage {
                    page_id: lp.page_id.clone(),
                    title: Some(lp.title.clone()),
                },
            );
        }
        for li in &issue.linked_issues {
            if li.key.to_ascii_uppercase() != self_key {
                push_unique(
                    &mut out,
                    &mut seen,
                    CrossRefTarget::JiraIssue {
                        key: li.key.clone(),
                        label: Some(li.summary.clone()),
                    },
                );
            }
        }
        for r in adf::extract_cross_refs(&issue.description_blocks, &issue.description_markdown) {
            if let CrossRefTarget::JiraIssue { ref key, .. } = r {
                if key.to_ascii_uppercase() == self_key {
                    continue;
                }
            }
            push_unique(&mut out, &mut seen, r);
        }
        for k in scan_issue_keys(&issue.description_markdown) {
            if k.to_ascii_uppercase() != self_key {
                push_unique(
                    &mut out,
                    &mut seen,
                    CrossRefTarget::JiraIssue {
                        key: k,
                        label: None,
                    },
                );
            }
        }
        for c in &issue.comments {
            for r in adf::extract_cross_refs(&c.blocks, &c.body_markdown) {
                if let CrossRefTarget::JiraIssue { ref key, .. } = r {
                    if key.to_ascii_uppercase() == self_key {
                        continue;
                    }
                }
                push_unique(&mut out, &mut seen, r);
            }
        }
        (issue.summary.key.clone(), out)
    }

    pub fn jump_to_cross_ref(&mut self, ui: &mut UiState, target: CrossRefTarget) {
        self.jump_to_cross_ref_for_site(ui, None, target);
    }

    pub fn jump_to_cross_ref_for_site(
        &mut self,
        ui: &mut UiState,
        site_id: Option<&str>,
        target: CrossRefTarget,
    ) {
        if let Some(current) = self.current_cross_ref(ui.active_tab) {
            if self.nav_history.last().map(|e| &e.target) != Some(&current) && current != target {
                self.nav_history.push(NavEntry {
                    site_id: self.current_item_site(ui.active_tab),
                    target: current,
                });
            }
        }
        self.open_cross_ref_without_push_for_site(ui, site_id, target);
    }

    pub fn pop_nav_history(&mut self, ui: &mut UiState) -> bool {
        let Some(prev) = self.nav_history.pop() else {
            return false;
        };
        self.open_cross_ref_without_push_for_site(ui, prev.site_id.as_deref(), prev.target);
        true
    }

    pub fn open_cross_ref_without_push_for_site(
        &mut self,
        ui: &mut UiState,
        site_id: Option<&str>,
        target: CrossRefTarget,
    ) {
        match target {
            CrossRefTarget::JiraIssue { key, .. } => {
                ui.active_tab = WorkspaceTab::Issues;
                ui.focus = PaneFocus::Main;
                let find_in_filtered = |app: &Self, ui: &UiState| {
                    let filtered = app.filtered_issues_with_sites(ui);
                    if let Some(sid) = site_id {
                        filtered
                            .iter()
                            .position(|(s, i)| i.key == key && s.eq_ignore_ascii_case(sid))
                            .or_else(|| filtered.iter().position(|(_, i)| i.key == key))
                    } else {
                        filtered.iter().position(|(_, i)| i.key == key)
                    }
                };
                if let Some(pos) = find_in_filtered(self, ui) {
                    ui.issue_ui.selected_issue = pos;
                } else if self.issues.iter().any(|i| i.key == key)
                    && !ui.issue_ui.local_filter.text.trim().is_empty()
                {
                    ui.issue_ui.local_filter.clear();
                    ui.issue_ui.local_filter_active = false;
                    if let Some(pos) = find_in_filtered(self, ui) {
                        ui.issue_ui.selected_issue = pos;
                    }
                }
                self.request_issue_detail_for_site(ui, site_id, &key);
            }
            CrossRefTarget::ConfluencePage { page_id, .. } => {
                ui.active_tab = WorkspaceTab::Confluence;
                ui.focus = PaneFocus::Main;
                self.request_page_detail_for_site(ui, site_id, &page_id);
            }
        }
    }

    pub fn refresh_local_search(&mut self, query: &str) {
        if let Ok(scoped_hits) =
            self.storage
                .unified_search_scoped(query, self.site_scope.site_id(), 50)
        {
            let filtered: Vec<(String, UnifiedSearchHit)> = scoped_hits
                .into_iter()
                .filter(|(sid, _)| !self.site_scope.is_all() || self.site_is_enabled_in_config(sid))
                .collect();
            let show_pills = self.site_scope.is_all()
                && (self.config.enabled_sites().len() > 1
                    || filtered.iter().any(|(s, _)| s != DEFAULT_SITE_ID));
            self.search_hit_site_ids = filtered.iter().map(|(s, _)| s.clone()).collect();
            self.search_hit_site_labels = filtered
                .iter()
                .map(|(s, _)| show_pills.then(|| self.site_display_label(s)))
                .collect();
            self.search_hits = filtered.into_iter().map(|(_, h)| h).collect();
        }
    }

    /// Builds the attachments modal for the currently selected issue or Confluence page.
    pub fn build_attachments_overlay(&self, ui: &UiState) -> AttachmentsOverlay {
        let (label, items) = self.current_attachments(ui);
        AttachmentsOverlay::new(label, items)
    }

    /// Builds a context menu inferred from the active workspace tab and current selection.
    pub fn build_context_menu(&self, anchor: (u16, u16), ui: &UiState) -> ContextMenuOverlay {
        match ui.active_tab {
            WorkspaceTab::MyWork => {
                if ui.my_work_ui.active_column == 1 {
                    if let Some(page) = self.my_pages.get(ui.my_work_ui.selected_page) {
                        return ContextMenuOverlay::for_confluence_page(
                            page.id.clone(),
                            page.title.clone(),
                            page.web_url.clone(),
                            anchor,
                        );
                    }
                    return ContextMenuOverlay::for_global(anchor);
                }
                if let Some(issue) = self.my_issues.get(ui.my_work_ui.selected_issue) {
                    let url = if !issue.web_url.is_empty() {
                        issue.web_url.clone()
                    } else {
                        let base = self.config.jira_base_url();
                        if base.is_empty() {
                            String::new()
                        } else {
                            format!("{base}/browse/{}", issue.key)
                        }
                    };
                    return ContextMenuOverlay::for_jira_issue(issue.key.clone(), url, anchor);
                }
                return ContextMenuOverlay::for_global(anchor);
            }
            WorkspaceTab::Confluence => {
                if ui.focus == PaneFocus::Nav {
                    if ui.confluence_ui.nav_section == 0 {
                        return ContextMenuOverlay::for_global(anchor);
                    }
                    let tree = self.current_confluence_tree(ui);
                    if let Some(row) = tree.get(ui.confluence_ui.selected_tree_row) {
                        return ContextMenuOverlay::for_confluence_page(
                            row.page.id.clone(),
                            row.page.title.clone(),
                            row.page.web_url.clone(),
                            anchor,
                        );
                    }
                }
                if let Some(page) = &self.active_page {
                    return ContextMenuOverlay::for_confluence_page(
                        page.summary.id.clone(),
                        page.summary.title.clone(),
                        page.summary.web_url.clone(),
                        anchor,
                    );
                }
                return ContextMenuOverlay::for_global(anchor);
            }
            WorkspaceTab::Search => {
                if let Some(hit) = self.search_hits.get(ui.search_ui.selected_hit) {
                    return match hit.kind {
                        crate::models::SearchHitKind::JiraIssue => {
                            let url = if !hit.web_url.is_empty() {
                                hit.web_url.clone()
                            } else {
                                let base = self.config.jira_base_url();
                                if base.is_empty() {
                                    String::new()
                                } else {
                                    format!("{base}/browse/{}", hit.id_or_key)
                                }
                            };
                            ContextMenuOverlay::for_jira_issue(hit.id_or_key.clone(), url, anchor)
                        }
                        crate::models::SearchHitKind::ConfluencePage => {
                            ContextMenuOverlay::for_confluence_page(
                                hit.id_or_key.clone(),
                                hit.title.clone(),
                                hit.web_url.clone(),
                                anchor,
                            )
                        }
                    };
                }
                return ContextMenuOverlay::for_global(anchor);
            }
            WorkspaceTab::Directory => {
                return ContextMenuOverlay::for_global(anchor);
            }
            WorkspaceTab::Board => {
                if ui.focus == PaneFocus::Nav {
                    return ContextMenuOverlay::for_global(anchor);
                }
            }
            WorkspaceTab::Issues => {
                if ui.focus == PaneFocus::Nav && ui.issue_ui.nav_section == 0 {
                    return ContextMenuOverlay::for_global(anchor);
                }
            }
        }
        if let Some(key) = self.selected_issue_key(ui) {
            let url = self
                .active_issue
                .as_ref()
                .filter(|d| d.summary.key == key)
                .map(|d| d.summary.web_url.clone())
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| {
                    let base = self.config.jira_base_url();
                    if base.is_empty() {
                        String::new()
                    } else {
                        format!("{base}/browse/{key}")
                    }
                });
            return ContextMenuOverlay::for_jira_issue(key, url, anchor);
        }
        ContextMenuOverlay::for_global(anchor)
    }
}
