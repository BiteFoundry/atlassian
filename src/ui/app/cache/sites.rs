//! Site switcher rows, site scope switching, Cloud OAuth discovery, and multi-site sync.

use std::sync::atomic::Ordering;

use crate::{
    auth::{
        fetch_accessible_resources, run_oauth_loopback_login, AuthManager, OAuthLoopbackOptions,
        StoredCredentials, DEFAULT_OAUTH_API_BASE, DEFAULT_OAUTH_AUTH_BASE,
    },
    config::{DeploymentKind, SiteProfile},
    models::SiteScope,
    storage::SiteRecord,
    sync::{self, SiteSyncTarget},
    ui::{
        directory_view::ConnectedSiteRow,
        overlays::site_switcher::{SiteSwitcherCommand, SiteSwitcherEntry},
    },
};

use super::super::{
    state::{UiMsg, UiState},
    AppState,
};

impl AppState {
    fn site_auth_label(&self, site: &SiteProfile) -> String {
        let mgr = self.auth.with_account(&site.account_id);
        let creds = mgr.load_credentials().ok().flatten().or_else(|| {
            if site.account_id == self.auth.account_id() {
                self.auth.load_credentials().ok().flatten()
            } else {
                None
            }
        });
        match creds {
            Some(StoredCredentials::CloudOAuth { .. }) => "Cloud OAuth".to_string(),
            Some(StoredCredentials::CloudAccountToken { .. }) => "Cloud Token".to_string(),
            Some(StoredCredentials::ApiToken { deployment, .. }) => match deployment {
                DeploymentKind::Cloud => "Cloud Token".to_string(),
                DeploymentKind::DataCenter => "DC Basic".to_string(),
            },
            Some(StoredCredentials::BearerPat { deployment, .. }) => match deployment {
                DeploymentKind::Cloud => "Cloud Bearer".to_string(),
                DeploymentKind::DataCenter => "DC PAT".to_string(),
            },
            None => {
                if site.is_oauth_cloud() {
                    "Cloud OAuth".to_string()
                } else {
                    "Offline".to_string()
                }
            }
        }
    }

    /// Builds `SiteSwitcherOverlay` rows from all effective configured sites and SQLite cache counts.
    pub fn build_site_switcher_entries(&self) -> Vec<SiteSwitcherEntry> {
        let sites = self.config.effective_sites();
        let mut entries = Vec::with_capacity(sites.len());
        for site in sites {
            let counts = self
                .storage
                .cache_counts_for_site(&site.id)
                .unwrap_or_default();
            let deployment_label = match site.deployment {
                DeploymentKind::Cloud => "Cloud".to_string(),
                DeploymentKind::DataCenter => "Data Center".to_string(),
            };
            let auth_label = self.site_auth_label(&site);
            let is_active = self
                .site_scope
                .site_id()
                .is_some_and(|id| id.eq_ignore_ascii_case(&site.id));
            entries.push(SiteSwitcherEntry {
                site_id: site.id.clone(),
                name: site.display_name().to_string(),
                site_url: site.site_url.clone(),
                deployment_label,
                auth_label,
                enabled: site.enabled,
                is_active,
                issue_count: counts.issues,
                page_count: counts.pages,
            });
        }
        entries
    }

    /// Builds **Connected Sites & Accounts** rows for the Directory tab.
    pub fn build_connected_site_rows(&self) -> Vec<ConnectedSiteRow> {
        let sites = self.config.effective_sites();
        let mut rows = Vec::with_capacity(sites.len());
        for site in sites {
            let db_rec = self.storage.get_site(&site.id).ok().flatten();
            let deployment_label = match site.deployment {
                DeploymentKind::Cloud => "Cloud".to_string(),
                DeploymentKind::DataCenter => "Data Center".to_string(),
            };
            let auth_label = self.site_auth_label(&site);
            let is_active = match &self.site_scope {
                SiteScope::All => site.enabled,
                SiteScope::Only(id) => id.eq_ignore_ascii_case(&site.id),
            };
            let sync_status = if !site.enabled {
                "Disabled".to_string()
            } else if self.syncing {
                "Syncing…".to_string()
            } else if let Some(ref rec) = db_rec {
                if let Some(ref err) = rec.last_error {
                    format!("Error: {}", err.chars().take(24).collect::<String>())
                } else if let Some(ref ts) = rec.last_synced_at {
                    format!("Synced {}", ts.chars().take(16).collect::<String>())
                } else {
                    "Idle".to_string()
                }
            } else if auth_label == "Offline" {
                "Offline".to_string()
            } else {
                "Ready".to_string()
            };
            rows.push(ConnectedSiteRow {
                site_id: site.id.clone(),
                name: site.display_name().to_string(),
                site_url: site.site_url.clone(),
                deployment_label,
                auth_label,
                enabled: site.enabled,
                is_active,
                sync_status,
            });
        }
        rows
    }

    fn reset_active_view_for_site_switch(&mut self) {
        self.issue_detail_req_seq = self.issue_detail_req_seq.wrapping_add(1);
        self.page_detail_req_seq = self.page_detail_req_seq.wrapping_add(1);
        self.board_data_req_seq = self.board_data_req_seq.wrapping_add(1);
        self.issues_req_seq = self.issues_req_seq.wrapping_add(1);
        self.my_work_req_seq = self.my_work_req_seq.wrapping_add(1);
        self.remote_search_req_seq = self.remote_search_req_seq.wrapping_add(1);
        self.transitions_req_seq.fetch_add(1, Ordering::AcqRel);
        self.assignable_users_req_seq.fetch_add(1, Ordering::AcqRel);
        self.issues_custom_query = false;
        self.active_jql_label = None;
        self.active_jql_site_id = None;
        self.active_board_sprint_id = None;
        self.last_my_work_refresh_at = None;
        self.in_flight_issue_detail = None;
        self.in_flight_page_detail = None;
        self.active_issue = None;
        self.active_issue_site_id = None;
        self.active_issue_target = None;
        self.active_issue_detail_updated_at = None;
        self.active_page = None;
        self.active_page_site_id = None;
        self.active_page_target = None;
        self.active_page_detail_version = None;
        self.root_pages_by_space.clear();
        self.page_children_map.clear();
        self.expanded_pages.clear();
        self.board_issue_site_id = None;
    }

    fn reset_ui_for_site_switch(&self, ui: &mut UiState) {
        ui.drag_selection.clear();
        ui.search_ui.is_remote = false;
        ui.search_ui.selected_hit = 0;
        ui.board_ui.selected_sprint = 0;
        ui.board_ui.selected_col = 0;
        ui.board_ui.selected_row = 0;
        ui.board_ui.detail_scroll = 0;
        ui.board_ui.user_moved_board = false;
        ui.issue_ui.selected_filter = 0;
        ui.issue_ui.selected_issue = 0;
        ui.issue_ui.detail_scroll = 0;
        ui.issue_ui.local_filter.clear();
        ui.issue_ui.local_filter_active = false;
        ui.my_work_ui.selected_issue = 0;
        ui.my_work_ui.selected_page = 0;
        ui.confluence_ui.selected_tree_row = 0;
        ui.confluence_ui.selected_toc = 0;
        ui.confluence_ui.reader_scroll = 0;
        ui.confluence_ui.user_moved_space = false;
        ui.confluence_ui.space_filter.clear();
        ui.confluence_ui.space_filter_active = false;
        ui.directory_ui.selected_project = 0;
        ui.directory_ui.selected_space = 0;
    }

    /// Applies a `SiteSwitcherCommand` emitted by `SiteSwitcherOverlay`, persisting
    /// `active_site` / `enabled` to `config.toml` and refreshing federated views.
    pub fn apply_site_switcher_command(&mut self, cmd: SiteSwitcherCommand, ui: &mut UiState) {
        match cmd {
            SiteSwitcherCommand::SelectAllSites => {
                self.site_scope = SiteScope::All;
                self.config.active_site = None;
                self.finish_site_scope_change(ui);
                ui.success("Scope: All Sites (Federated)");
            }
            SiteSwitcherCommand::SelectSite(site_id) => {
                let label = self.site_display_label(&site_id);
                self.site_scope = SiteScope::Only(site_id.clone());
                self.config.active_site = Some(site_id);
                self.finish_site_scope_change(ui);
                ui.success(format!("Active site: {label}"));
            }
            SiteSwitcherCommand::ToggleSiteEnabled(site_id) => {
                if self.config.sites.is_empty() {
                    self.config.sites = self.config.effective_sites();
                }
                let mut now_enabled = None;
                let mut label = site_id.clone();
                for site in &mut self.config.sites {
                    if site.id.eq_ignore_ascii_case(&site_id) {
                        site.enabled = !site.enabled;
                        now_enabled = Some(site.enabled);
                        label = site.display_name().to_string();
                        let _ = self.storage.upsert_site(&SiteRecord {
                            site_id: site.id.clone(),
                            name: site.display_name().to_string(),
                            site_url: site.site_url.clone(),
                            deployment: site.deployment.as_str().to_string(),
                            enabled: site.enabled,
                            last_synced_at: None,
                            last_error: None,
                        });
                        break;
                    }
                }
                let disabled_active_scope = now_enabled == Some(false)
                    && self
                        .site_scope
                        .site_id()
                        .is_some_and(|active_id| active_id.eq_ignore_ascii_case(&site_id));
                if disabled_active_scope {
                    self.site_scope = SiteScope::All;
                    self.config.active_site = None;
                }
                self.finish_site_scope_change(ui);
                if let Some(enabled) = now_enabled {
                    ui.info(format!(
                        "{}: {}",
                        label,
                        if enabled { "Enabled" } else { "Disabled" }
                    ));
                }
            }
            SiteSwitcherCommand::DiscoverCloudSites => {
                self.request_discover_cloud_sites(ui);
            }
            SiteSwitcherCommand::SyncAllSites => {
                self.request_multi_site_sync(ui);
            }
        }
    }

    fn finish_site_scope_change(&mut self, ui: &mut UiState) {
        self.rebuild_site_pool();
        self.reset_active_view_for_site_switch();
        self.reset_ui_for_site_switch(ui);
        if let Err(err) = self.save_config() {
            ui.error(format!("Failed to save config.toml: {err}"));
        }
        self.load_cached_initial();
        self.refresh_local_search(&ui.search_ui.query.text);
        self.apply_default_selection(ui);
        self.clamp_selections(ui);
        self.sync_open_item_watch(ui);
    }

    /// Triggers Cloud OAuth 2.0 (3LO) `accessible-resources` site discovery in the background.
    pub fn request_discover_cloud_sites(&self, ui: &mut UiState) {
        if tokio::runtime::Handle::try_current().is_err() {
            ui.info("Run `atlassian login --oauth` or `atlassian sites discover` to discover Cloud sites");
            return;
        }
        // Check if any configured account already holds Cloud OAuth credentials.
        let mut oauth_account: Option<AuthManager> = None;
        if let Ok(Some(StoredCredentials::CloudOAuth { .. })) = self.auth.load_credentials() {
            oauth_account = Some(self.auth.clone());
        }
        if oauth_account.is_none() {
            for (site, client) in self.site_pool.all_clients() {
                if let Ok(Some(StoredCredentials::CloudOAuth { .. })) =
                    client.auth().load_credentials()
                {
                    oauth_account = Some(client.auth().clone());
                    let _ = site;
                    break;
                }
            }
        }

        if let Some(auth_mgr) = oauth_account {
            ui.tasks.begin("Discover Cloud sites");
            let http = self.site_pool.http_client().clone();
            let tx = self.ui_tx.clone();
            let account_id = auth_mgr.account_id().to_string();
            tokio::spawn(async move {
                let res = async {
                    let fresh = auth_mgr
                        .ensure_fresh_credentials(&http, DEFAULT_OAUTH_AUTH_BASE)
                        .await?;
                    let token = fresh
                        .oauth_access_token()
                        .ok_or_else(|| anyhow::anyhow!("OAuth access token missing"))?;
                    let resources =
                        fetch_accessible_resources(&http, DEFAULT_OAUTH_API_BASE, token).await?;
                    let profiles = resources
                        .into_iter()
                        .map(|r| r.to_site_profile(account_id.clone()))
                        .collect::<Vec<_>>();
                    Ok::<Vec<SiteProfile>, anyhow::Error>(profiles)
                }
                .await
                .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiMsg::CloudSitesDiscovered(res));
            });
            return;
        }

        if let Some(client_id) = self.config.effective_oauth_client_id() {
            ui.tasks.begin("Discover Cloud sites");
            let http = self.site_pool.http_client().clone();
            let tx = self.ui_tx.clone();
            let auth_mgr = self.auth.clone();
            let client_secret = self.config.effective_oauth_client_secret();
            tokio::spawn(async move {
                let opts = OAuthLoopbackOptions {
                    client_id,
                    client_secret,
                    ..Default::default()
                };
                let res = async {
                    let (creds, resources) = run_oauth_loopback_login(&http, &opts).await?;
                    auth_mgr.save_credentials(&creds)?;
                    let account_id = auth_mgr.account_id().to_string();
                    let profiles = resources
                        .into_iter()
                        .map(|r| r.to_site_profile(account_id.clone()))
                        .collect::<Vec<_>>();
                    Ok::<Vec<SiteProfile>, anyhow::Error>(profiles)
                }
                .await
                .map_err(|e| format!("{e:#}"));
                let _ = tx.send(UiMsg::CloudSitesDiscovered(res));
            });
            return;
        }

        ui.info(
            "No OAuth session found. Run `atlassian login --oauth --client-id <ID>` to discover Cloud sites.",
        );
    }

    /// Triggers parallel multi-site sync across all enabled sites (or falls back to single-site sync).
    pub fn request_multi_site_sync(&mut self, ui: &mut UiState) {
        self.syncing = true;
        let enabled = self.site_pool.enabled_clients();
        if enabled.len() > 1 && tokio::runtime::Handle::try_current().is_ok() {
            ui.tasks.begin("Sync all sites");
            let targets: Vec<SiteSyncTarget> = enabled
                .into_iter()
                .map(|(site, client)| SiteSyncTarget {
                    site_id: site.id.clone(),
                    site_name: site.display_name().to_string(),
                    client,
                })
                .collect();
            let storage = self.storage.clone();
            let tx = self.ui_tx.clone();
            tokio::spawn(async move {
                let mut breakers = sync::CircuitBreakerMap::new();
                let outcome = sync::run_multi_site_sync(
                    &targets,
                    &storage,
                    &mut breakers,
                    sync::DEFAULT_MULTI_SITE_CONCURRENCY,
                    None,
                )
                .await;
                let _ = tx.send(UiMsg::MultiSiteSyncFinished(outcome));
            });
            ui.info("Syncing all enabled sites in parallel…");
        } else {
            let _ = self.sync_ctrl.request(sync::SyncCommand::RefreshAll);
            ui.info("Requested full workspace sync");
        }
    }
}
