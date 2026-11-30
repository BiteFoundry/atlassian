//! Asynchronous startup workspace bootstrap across configured sites.

use std::sync::atomic::Ordering;

use futures_util::{stream, StreamExt};

use crate::{
    atlassian::AtlassianClient,
    models::SavedFilter,
    sync::{self, SiteSyncTarget},
};

use super::super::{
    state::{UiMsg, UiState},
    AppState,
};

impl AppState {
    pub fn spawn_bootstrap(&self, ui: &mut UiState) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let mut targets: Vec<(String, String, AtlassianClient)> = self
            .site_pool
            .enabled_clients()
            .into_iter()
            .filter(|(site, client)| {
                !site.site_url.trim().is_empty() && client.auth().is_logged_in()
            })
            .map(|(site, client)| (site.id.clone(), site.display_name().to_string(), client))
            .collect();
        if targets.is_empty() && self.auth.is_logged_in() && !self.config.site_url.trim().is_empty()
        {
            targets.push((
                self.client.site_id().to_string(),
                self.site_display_label(self.client.site_id()),
                self.client.clone(),
            ));
        }
        if targets.is_empty() {
            ui.info("Offline cache mode (run `atlassian login` to connect)");
            return;
        }

        ui.tasks.begin("Initial sync");
        let primary_site_id = self.client.site_id().to_string();
        let active_scope = self.site_scope.clone();
        let storage = self.storage.clone();
        let tx = self.ui_tx.clone();
        tokio::spawn(async move {
            let me_targets = targets.clone();
            let filter_targets = targets.clone();
            let me_primary = primary_site_id.clone();
            let me_storage = storage.clone();
            let me_tx = tx.clone();
            let me_fut = async move {
                let primary_sent = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let total_targets = me_targets.len();
                stream::iter(me_targets.into_iter().enumerate())
                    .map(|(idx, (site_id, _site_name, client))| {
                        let primary_sent = primary_sent.clone();
                        let primary_site_id = me_primary.clone();
                        let storage = me_storage.clone();
                        let tx = me_tx.clone();
                        async move {
                            let is_primary = site_id.eq_ignore_ascii_case(&primary_site_id)
                                || (total_targets == 1 && idx == 0);
                            match client.get_myself().await {
                                Ok(me) => {
                                    client.set_cached_me(me.clone());
                                    let _ = storage.save_identity_for_site(&site_id, &me);
                                    if is_primary && !primary_sent.swap(true, Ordering::AcqRel) {
                                        let _ = tx.send(UiMsg::MeLoaded(Ok(me)));
                                    }
                                }
                                Err(e) => {
                                    if is_primary && !primary_sent.swap(true, Ordering::AcqRel) {
                                        let _ = tx.send(UiMsg::MeLoaded(Err(e.to_string())));
                                    }
                                }
                            }
                        }
                    })
                    .buffer_unordered(sync::DEFAULT_MULTI_SITE_CONCURRENCY)
                    .for_each(|()| async {})
                    .await;
            };

            let sync_storage = storage.clone();
            let sync_tx = tx.clone();
            let sync_fut = async move {
                let summary = if targets.len() == 1 {
                    let (site_id, _, client) = &targets[0];
                    sync::bootstrap_workspace_for_site(site_id, client, &sync_storage)
                        .await
                        .map_err(|e| e.to_string())
                } else {
                    let sync_targets: Vec<SiteSyncTarget> = targets
                        .iter()
                        .map(|(site_id, site_name, client)| SiteSyncTarget {
                            site_id: site_id.clone(),
                            site_name: site_name.clone(),
                            client: client.clone(),
                        })
                        .collect();
                    let mut breakers = sync::CircuitBreakerMap::new();
                    let outcome = sync::run_multi_site_sync(
                        &sync_targets,
                        &sync_storage,
                        &mut breakers,
                        sync::DEFAULT_MULTI_SITE_CONCURRENCY,
                        None,
                    )
                    .await;
                    if outcome.succeeded_sites > 0 {
                        Ok(outcome.summary)
                    } else {
                        let first_err = outcome
                            .per_site
                            .iter()
                            .find_map(|r| r.error.clone())
                            .unwrap_or(outcome.summary);
                        Err(first_err)
                    }
                };
                let _ = sync_tx.send(UiMsg::BootstrapFinished(summary));
            };

            let filters_fut = async move {
                let per_site: Vec<(String, Vec<SavedFilter>)> = stream::iter(filter_targets)
                    .map(|(site_id, _, client)| {
                        let storage = storage.clone();
                        async move {
                            match client.list_favourite_filters().await {
                                Ok(filters) => {
                                    let _ =
                                        storage.upsert_saved_filters_for_site(&site_id, &filters);
                                    Some((site_id, filters))
                                }
                                Err(_) => None,
                            }
                        }
                    })
                    .buffered(sync::DEFAULT_MULTI_SITE_CONCURRENCY)
                    .filter_map(|item| async move { item })
                    .collect()
                    .await;
                let mut visible_filters = Vec::new();
                for (site_id, filters) in per_site {
                    if active_scope.matches(&site_id) {
                        for f in filters {
                            if !visible_filters
                                .iter()
                                .any(|existing: &SavedFilter| existing.id == f.id)
                            {
                                visible_filters.push(f);
                            }
                        }
                    }
                }
                if !visible_filters.is_empty() {
                    let _ = tx.send(UiMsg::SavedFiltersLoaded(visible_filters));
                }
            };

            tokio::join!(me_fut, sync_fut, filters_fut);
        });
    }
}
