//! Multi-site pool management, site switcher, drafts/config persistence, cache loading, and bootstrap.

mod bootstrap;
mod load;
mod sites;
mod storage_views;

use std::collections::{HashMap, HashSet};

use crate::{
    atlassian::{AtlassianClient, SiteClientPool},
    img_preview,
    models::{ProjectSummary, SiteScope},
    sync,
    ui::{notification, theme::Theme},
};

use super::{state::UiState, AppState};

impl AppState {
    pub fn effective_site_id_and_client(&self) -> (String, AtlassianClient) {
        if let Some(sid) = self.site_scope.site_id() {
            if sid.eq_ignore_ascii_case(self.client.site_id()) {
                return (self.client.site_id().to_string(), self.client.clone());
            }
            if let Ok(c) = self.site_pool.client_for(sid) {
                return (c.site_id().to_string(), c);
            }
        }
        (self.client.site_id().to_string(), self.client.clone())
    }

    pub(crate) fn site_id_and_client_for(
        &self,
        explicit_site: Option<&str>,
    ) -> (String, AtlassianClient) {
        if let Some(sid) = explicit_site.map(str::trim).filter(|s| !s.is_empty()) {
            if sid.eq_ignore_ascii_case(self.client.site_id()) {
                return (self.client.site_id().to_string(), self.client.clone());
            }
            if let Ok(c) = self.site_pool.client_for(sid) {
                return (c.site_id().to_string(), c);
            }
        }
        self.effective_site_id_and_client()
    }

    /// Site id carried by a list event; an empty one (legacy daemon) means the effective site.
    pub(super) fn event_site_or_effective(&self, site_id: String) -> String {
        if site_id.trim().is_empty() {
            self.effective_site_id_and_client().0
        } else {
            site_id
        }
    }

    pub(super) fn reload_projects_all_sites(&mut self) {
        if let Ok(projs) = self.storage.list_projects_all_sites() {
            let filtered: Vec<(String, ProjectSummary)> = projs
                .into_iter()
                .filter(|(sid, _)| self.site_is_enabled_in_config(sid))
                .collect();
            self.project_site_ids = filtered.iter().map(|(s, _)| s.clone()).collect();
            self.projects = filtered.into_iter().map(|(_, p)| p).collect();
        }
    }

    /// Site of the Directory project row `row`, falling back to the effective site.
    pub fn project_row_site(&self, row: usize) -> String {
        self.project_site_ids
            .get(row)
            .cloned()
            .unwrap_or_else(|| self.effective_site_id_and_client().0)
    }

    /// Site of the space row `row` (index into `spaces`), falling back to the effective site.
    pub fn space_row_site(&self, row: usize) -> String {
        self.space_site_ids
            .get(row)
            .cloned()
            .unwrap_or_else(|| self.effective_site_id_and_client().0)
    }

    /// Removes `key` of `site_id` from My Work, keeping the parallel site vectors aligned.
    pub(crate) fn remove_my_issue(&mut self, site_id: &str, key: &str) {
        let mut idx = 0usize;
        while idx < self.my_issues.len() {
            let matches_site = self
                .my_issue_site_ids
                .get(idx)
                .map(|s| s.eq_ignore_ascii_case(site_id))
                .unwrap_or(true);
            if matches_site && self.my_issues[idx].key == key {
                self.my_issues.remove(idx);
                if idx < self.my_issue_site_ids.len() {
                    self.my_issue_site_ids.remove(idx);
                }
                if idx < self.my_issue_site_labels.len() {
                    self.my_issue_site_labels.remove(idx);
                }
            } else {
                idx += 1;
            }
        }
    }

    /// Removes page `page_id` of `site_id` from My Work, keeping the parallel site vectors aligned.
    pub(crate) fn remove_my_page(&mut self, site_id: &str, page_id: &str) {
        let mut idx = 0usize;
        while idx < self.my_pages.len() {
            let matches_site = self
                .my_page_site_ids
                .get(idx)
                .map(|s| s.eq_ignore_ascii_case(site_id))
                .unwrap_or(true);
            if matches_site && self.my_pages[idx].id == page_id {
                self.my_pages.remove(idx);
                if idx < self.my_page_site_ids.len() {
                    self.my_page_site_ids.remove(idx);
                }
                if idx < self.my_page_site_labels.len() {
                    self.my_page_site_labels.remove(idx);
                }
            } else {
                idx += 1;
            }
        }
    }

    /// Persistent draft key for `base` (an overlay's `draft_key()`). With more than one site
    /// configured the site is prefixed, so two sites' `ENG-1` keep separate drafts; a
    /// single-site config keeps the unprefixed key so existing drafts still restore.
    pub fn scoped_draft_key(&self, site_id: Option<&str>, base: String) -> String {
        match site_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(site) if self.config.sites.len() > 1 => {
                format!("site:{}:{base}", site.to_ascii_lowercase())
            }
            _ => base,
        }
    }

    pub(super) fn clear_draft_and_save(&mut self, key: &str) {
        if self.drafts.remove(key).is_some() {
            let _ = self.save_drafts();
        }
    }

    pub fn save_config(&self) -> anyhow::Result<()> {
        if let Some(ref path) = self.config_path_override {
            return self.config.save_to(path);
        }
        if cfg!(test) && std::env::var_os("ATLASSIAN_CONFIG_DIR").is_none() {
            return Ok(());
        }
        self.config.save()
    }

    pub fn save_drafts(&self) -> anyhow::Result<()> {
        if let Some(ref path) = self.drafts_path_override {
            return self.drafts.save_to(path);
        }
        if cfg!(test) && std::env::var_os("ATLASSIAN_CONFIG_DIR").is_none() {
            return Ok(());
        }
        self.drafts.save()
    }

    pub fn sync_ui_from_config(&self, ui: &mut UiState) {
        ui.theme = Theme::resolve_theme(
            self.config.theme,
            self.config.theme_name.as_deref(),
            self.cli_theme_override.as_deref(),
            &crate::config::config_dir(),
        );
        ui.wiki_render_cache.clear();
        ui.issue_render_cache.clear();
        ui.density = self.config.density;
        ui.show_nav_rail = self.config.show_nav_rail;
        ui.inline_images = self.config.inline_images;
        ui.notify = self.config.notify;
        let prev_cell_px = ui.graphics_caps.cell_px;
        let prev_cell_px_exact = ui.graphics_caps.cell_px_exact;
        ui.graphics_caps = img_preview::detect_graphics_caps(self.config.image_protocol);
        if prev_cell_px_exact && !ui.graphics_caps.cell_px_exact {
            ui.graphics_caps.cell_px = prev_cell_px;
            ui.graphics_caps.cell_px_exact = true;
        }
    }

    pub(super) fn notify_desktop(&self, summary: &str, body: &str) {
        if self.config.notify && !cfg!(test) {
            notification::show(
                summary,
                &notification::truncate(body, notification::MAX_BODY_CHARS),
            );
        }
    }

    pub(super) fn notify_desktop_issue(&self, issue_key: &str, summary: &str) {
        if !cfg!(test) {
            notification::notify_issue(self.config.notify, false, false, issue_key, summary);
        }
    }

    pub(super) fn notify_desktop_page(&self, space_key: &str, title: &str) {
        if !cfg!(test) {
            notification::notify_page(self.config.notify, false, false, space_key, title);
        }
    }

    pub fn site_display(&self) -> String {
        if let Some(label) = self.active_scope_label() {
            return label;
        }
        let enabled = self.config.enabled_sites();
        if enabled.len() > 1 {
            return format!("All Sites ({})", enabled.len());
        }
        if let Some(first) = enabled.first() {
            return first.display_name().to_string();
        }
        let raw = self.config.site_url.trim();
        if raw.is_empty() {
            "Not configured".to_string()
        } else {
            raw.trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_end_matches('/')
                .to_string()
        }
    }

    /// Rebuilds the shared `SiteClientPool` from `self.config`, updates `self.client`
    /// when a specific site scope is active, and pushes updated polling targets to `sync_ctrl`.
    pub fn rebuild_site_pool(&mut self) {
        if let Ok(pool) = SiteClientPool::from_config(&self.config) {
            self.site_pool = pool;
        }
        if let SiteScope::Only(ref id) = self.site_scope {
            if let Ok(scoped_client) = self.site_pool.client_for(id) {
                self.client = scoped_client;
            }
        } else if let Some(def) = self.config.default_site_profile() {
            if let Ok(def_client) = self.site_pool.client_for(&def.id) {
                self.client = def_client;
            }
        }
        let targets = sync::sync_targets(&self.site_pool);
        let _ = self.sync_ctrl.update_targets(targets);
    }

    /// Resolves a human-friendly site label for `site_id` (site `name` or fallback `site_id`).
    pub fn site_display_label(&self, site_id: &str) -> String {
        if let Some(site) = self.config.find_effective_site(site_id) {
            return site.display_name().to_string();
        }
        site_id.to_string()
    }

    /// Returns `None` in `All Sites` federated mode, or `Some(display_name)` when scoped to 1 site.
    pub fn active_scope_label(&self) -> Option<String> {
        self.site_scope
            .site_id()
            .map(|id| self.site_display_label(id))
    }

    /// Label rendered inside the clickable top-header site switcher pill.
    pub fn header_site_pill_label(&self) -> String {
        match &self.site_scope {
            SiteScope::All => {
                let enabled = self.config.enabled_sites();
                if enabled.len() > 1 {
                    format!("All Sites ({})", enabled.len())
                } else if self.config.sites.is_empty() && !self.config.site_url.trim().is_empty() {
                    self.config
                        .site_url
                        .trim()
                        .trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .trim_end_matches('/')
                        .to_string()
                } else {
                    "All Sites".to_string()
                }
            }
            SiteScope::Only(id) => self.site_display_label(id),
        }
    }

    /// True when in `All Sites` mode and multiple enabled sites exist (or multiple distinct sites are loaded).
    pub fn is_multi_site_all_mode(&self) -> bool {
        if !self.site_scope.is_all() {
            return false;
        }
        if self.config.enabled_sites().len() > 1 {
            return true;
        }
        let distinct_boards: HashSet<&str> =
            self.board_site_ids.iter().map(String::as_str).collect();
        let distinct_issues: HashSet<&str> =
            self.issue_site_ids.iter().map(String::as_str).collect();
        let distinct_spaces: HashSet<&str> =
            self.space_site_ids.iter().map(String::as_str).collect();
        distinct_boards.len() > 1 || distinct_issues.len() > 1 || distinct_spaces.len() > 1
    }

    pub(super) fn site_is_enabled_in_config(&self, site_id: &str) -> bool {
        if self.config.sites.is_empty() {
            return true;
        }
        match self.config.find_site(site_id) {
            Some(s) => s.enabled,
            None => true,
        }
    }

    /// Returns all known per-site signed-in account IDs (lowercase `site_id -> user.id`)
    /// from SQLite persisted identities, `site_pool` cached profiles, and primary `self.me`.
    pub fn known_me_ids_by_site(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        if let Ok(stored) = self.storage.list_identities() {
            for (sid, user) in stored {
                if !user.id.trim().is_empty() {
                    out.insert(sid.trim().to_ascii_lowercase(), user.id);
                }
            }
        }
        for (site, client) in self.site_pool.all_clients() {
            if let Some(me) = client.cached_me() {
                if !me.id.trim().is_empty() {
                    out.insert(site.id.trim().to_ascii_lowercase(), me.id);
                }
            }
        }
        if let Some(me) = self.me.clone().or_else(|| self.client.cached_me()) {
            if !me.id.trim().is_empty() {
                out.insert(self.client.site_id().trim().to_ascii_lowercase(), me.id);
            }
        }
        out
    }
}
