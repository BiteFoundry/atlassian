//! Background reconciliation, revision checks, and 404 purge helpers.

use crate::models::{IssueSummary, PageSummary};

use super::super::{helpers::SiteKey, state::UiState, AppState};

impl AppState {
    pub(in crate::ui::app) fn maybe_refresh_open_items_after_sync(&mut self, ui: &mut UiState) {
        if let Some((sid, key)) = self.current_open_issue_identity() {
            let stale = self
                .storage
                .is_issue_detail_stale_for_site(&sid, &key)
                .unwrap_or(false);
            if stale {
                let row_updated = self
                    .storage
                    .get_issue_row_updated_at_for_site(&sid, &key)
                    .ok()
                    .flatten();
                self.request_issue_detail_for_site_if_needed(
                    ui,
                    Some(&sid),
                    &key,
                    row_updated.as_deref(),
                );
            }
        }
        if let Some((sid, pid)) = self.current_open_page_identity() {
            let stale = self
                .storage
                .is_page_detail_stale_for_site(&sid, &pid)
                .unwrap_or(false);
            if stale {
                let row_ver = self
                    .storage
                    .get_page_row_version_for_site(&sid, &pid)
                    .ok()
                    .flatten();
                self.request_page_detail_for_site_if_needed(ui, Some(&sid), &pid, row_ver);
            }
        }
    }

    pub(in crate::ui::app) fn apply_issue_summary_to_lists(
        &mut self,
        site_id: &str,
        summary: &IssueSummary,
    ) {
        if self
            .board_issue_site_id
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case(site_id))
            .unwrap_or(true)
        {
            if let Some(it) = self.board_issues.iter_mut().find(|i| i.key == summary.key) {
                let prev_comments = it.comment_count;
                let prev_atts = it.attachment_count;
                *it = summary.clone();
                if it.comment_count == 0 && prev_comments > 0 {
                    it.comment_count = prev_comments;
                }
                if it.attachment_count == 0 && prev_atts > 0 {
                    it.attachment_count = prev_atts;
                }
            }
        }
        for (idx, it) in self.issues.iter_mut().enumerate() {
            let row_matches_site = self
                .issue_site_ids
                .get(idx)
                .map(|s| s.eq_ignore_ascii_case(site_id))
                .unwrap_or(true);
            if row_matches_site && it.key == summary.key {
                let prev_comments = it.comment_count;
                let prev_atts = it.attachment_count;
                *it = summary.clone();
                if it.comment_count == 0 && prev_comments > 0 {
                    it.comment_count = prev_comments;
                }
                if it.attachment_count == 0 && prev_atts > 0 {
                    it.attachment_count = prev_atts;
                }
            }
        }
        for (idx, it) in self.my_issues.iter_mut().enumerate() {
            let row_matches_site = self
                .my_issue_site_ids
                .get(idx)
                .map(|s| s.eq_ignore_ascii_case(site_id))
                .unwrap_or(true);
            if row_matches_site && it.key == summary.key {
                let prev_comments = it.comment_count;
                let prev_atts = it.attachment_count;
                *it = summary.clone();
                if it.comment_count == 0 && prev_comments > 0 {
                    it.comment_count = prev_comments;
                }
                if it.attachment_count == 0 && prev_atts > 0 {
                    it.attachment_count = prev_atts;
                }
            }
        }
    }

    pub(in crate::ui::app) fn issue_revision_needs_detail(
        &self,
        site_id: &str,
        incoming: &IssueSummary,
    ) -> bool {
        let Some(cur) = self.active_issue.as_ref() else {
            return true;
        };
        let site_matches = self
            .active_issue_site_id
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case(site_id))
            .unwrap_or_else(|| {
                self.effective_site_id_and_client()
                    .0
                    .eq_ignore_ascii_case(site_id)
            });
        if cur.summary.key != incoming.key || !site_matches {
            return true;
        }
        if self
            .storage
            .is_issue_detail_stale_for_site(site_id, &incoming.key)
            .unwrap_or(false)
        {
            return true;
        }
        match self.active_issue_detail_updated_at.as_deref() {
            None => return true,
            Some(detail_ts) => {
                if crate::storage::jira::compare_updated_at(&incoming.updated_at, detail_ts)
                    == std::cmp::Ordering::Greater
                {
                    return true;
                }
            }
        }
        incoming.summary != cur.summary.summary
            || incoming.status != cur.summary.status
            || incoming.priority != cur.summary.priority
            || incoming.assignee != cur.summary.assignee
            || incoming.labels != cur.summary.labels
    }

    pub(in crate::ui::app) fn page_revision_needs_detail(
        &self,
        site_id: &str,
        incoming: &PageSummary,
    ) -> bool {
        let Some(cur) = self.active_page.as_ref() else {
            return true;
        };
        let site_matches = self
            .active_page_site_id
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case(site_id))
            .unwrap_or_else(|| {
                self.effective_site_id_and_client()
                    .0
                    .eq_ignore_ascii_case(site_id)
            });
        if cur.summary.id != incoming.id || !site_matches {
            return true;
        }
        if self
            .storage
            .is_page_detail_stale_for_site(site_id, &incoming.id)
            .unwrap_or(false)
        {
            return true;
        }
        match self.active_page_detail_version {
            None => return true,
            Some(detail_ver) if incoming.version_number > detail_ver => return true,
            _ => {}
        }
        incoming.title != cur.summary.title
            || crate::storage::jira::compare_updated_at(
                &incoming.updated_at,
                &cur.summary.updated_at,
            ) == std::cmp::Ordering::Greater
    }

    pub(in crate::ui::app) fn purge_deleted_issue(
        &mut self,
        ui: &mut UiState,
        site_id: &str,
        key: &str,
        notify_toast: bool,
    ) {
        let _ = self.storage.delete_issue_for_site(site_id, key);
        let mut idx = 0usize;
        while idx < self.issues.len() {
            let matches_site = self
                .issue_site_ids
                .get(idx)
                .map(|s| s.eq_ignore_ascii_case(site_id))
                .unwrap_or(true);
            if matches_site && self.issues[idx].key == key {
                self.issues.remove(idx);
                if idx < self.issue_site_ids.len() {
                    self.issue_site_ids.remove(idx);
                }
            } else {
                idx += 1;
            }
        }
        if self
            .board_issue_site_id
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case(site_id))
            .unwrap_or(true)
        {
            self.board_issues.retain(|i| i.key != key);
        }
        self.remove_my_issue(site_id, key);
        let mut hit_idx = 0usize;
        while hit_idx < self.search_hits.len() {
            let matches_site = self
                .search_hit_site_ids
                .get(hit_idx)
                .map(|s| s.eq_ignore_ascii_case(site_id))
                .unwrap_or(true);
            if matches_site
                && self.search_hits[hit_idx].kind == crate::models::SearchHitKind::JiraIssue
                && self.search_hits[hit_idx].id_or_key == key
            {
                self.search_hits.remove(hit_idx);
                if hit_idx < self.search_hit_site_ids.len() {
                    self.search_hit_site_ids.remove(hit_idx);
                }
                if hit_idx < self.search_hit_site_labels.len() {
                    self.search_hit_site_labels.remove(hit_idx);
                }
            } else {
                hit_idx += 1;
            }
        }
        let cleared_active = self.active_issue.as_ref().is_some_and(|cur| {
            cur.summary.key == key
                && self
                    .active_issue_site_id
                    .as_deref()
                    .map(|s| s.eq_ignore_ascii_case(site_id))
                    .unwrap_or(true)
        }) || self
            .active_issue_target
            .as_ref()
            .is_some_and(|(s, k)| k == key && s.eq_ignore_ascii_case(site_id));
        if cleared_active {
            self.active_issue = None;
            self.active_issue_site_id = None;
            self.active_issue_target = None;
            self.active_issue_detail_updated_at = None;
            self.in_flight_issue_detail = None;
            if notify_toast {
                ui.info(format!("{key} was deleted remotely and removed from cache"));
            }
        }
        self.refresh_scoped_cache_counts();
        self.clamp_selections(ui);
        self.sync_open_item_watch(ui);
    }

    pub(in crate::ui::app) fn purge_deleted_page(
        &mut self,
        ui: &mut UiState,
        site_id: &str,
        page_id: &str,
        notify_toast: bool,
    ) {
        let _ = self.storage.delete_page_for_site(site_id, page_id);
        for (k, roots) in self.root_pages_by_space.iter_mut() {
            if k.is_site(site_id) {
                roots.retain(|p| p.id != page_id);
            }
        }
        for (k, children) in self.page_children_map.iter_mut() {
            if k.is_site(site_id) {
                children.retain(|p| p.id != page_id);
            }
        }
        self.page_children_map
            .remove(&SiteKey::new(site_id, page_id));
        self.expanded_pages.remove(&SiteKey::new(site_id, page_id));
        self.remove_my_page(site_id, page_id);
        let mut hit_idx = 0usize;
        while hit_idx < self.search_hits.len() {
            let matches_site = self
                .search_hit_site_ids
                .get(hit_idx)
                .map(|s| s.eq_ignore_ascii_case(site_id))
                .unwrap_or(true);
            if matches_site
                && self.search_hits[hit_idx].kind == crate::models::SearchHitKind::ConfluencePage
                && self.search_hits[hit_idx].id_or_key == page_id
            {
                self.search_hits.remove(hit_idx);
                if hit_idx < self.search_hit_site_ids.len() {
                    self.search_hit_site_ids.remove(hit_idx);
                }
                if hit_idx < self.search_hit_site_labels.len() {
                    self.search_hit_site_labels.remove(hit_idx);
                }
            } else {
                hit_idx += 1;
            }
        }
        let cleared_active = self.active_page.as_ref().is_some_and(|cur| {
            cur.summary.id == page_id
                && self
                    .active_page_site_id
                    .as_deref()
                    .map(|s| s.eq_ignore_ascii_case(site_id))
                    .unwrap_or(true)
        }) || self
            .active_page_target
            .as_ref()
            .is_some_and(|(s, p)| p == page_id && s.eq_ignore_ascii_case(site_id));
        if cleared_active {
            self.active_page = None;
            self.active_page_site_id = None;
            self.active_page_target = None;
            self.active_page_detail_version = None;
            self.in_flight_page_detail = None;
            if notify_toast {
                ui.info(format!(
                    "Page #{page_id} was deleted remotely and removed from cache"
                ));
            }
        }
        self.refresh_scoped_cache_counts();
        self.clamp_selections(ui);
        self.sync_open_item_watch(ui);
    }
}
