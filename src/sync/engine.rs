use std::{
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use tokio::{
    sync::mpsc,
    time::{interval_at, Instant as TokioInstant, MissedTickBehavior},
};

use crate::{atlassian::AtlassianClient, config::AppConfig, models::CoreEvent, storage::Storage};

use super::{
    circuit_breaker::{classify_sync_error, CircuitBreakerRegistry, SyncEndpoint},
    controller::{SiteSyncTarget, SyncCommand, SyncController, SyncSharedActivity},
    full_sync::{run_full_sync, FullSyncOutcome},
    multi_site::{
        emit_multi_site_sync_events, refresh_names_other_site, refresh_target, run_multi_site_sync,
    },
    open_item::spawn_open_item_lane,
    resources::{sync_board, sync_project_issues, sync_space_pages},
    DEFAULT_MULTI_SITE_CONCURRENCY, POLL_RETRY_SUMMARY,
};

struct SyncEngineWorker {
    targets: Vec<SiteSyncTarget>,
    storage: Storage,
    core_tx: mpsc::UnboundedSender<CoreEvent>,
    breakers: CircuitBreakerRegistry,
    engine_activity: Arc<SyncSharedActivity>,
    open_item_sites: Arc<RwLock<Vec<SiteSyncTarget>>>,
}

impl SyncEngineWorker {
    fn resolve_target_client(
        &self,
        site_id: Option<&str>,
        what: &str,
    ) -> Result<AtlassianClient, String> {
        if self.targets.len() > 1 {
            refresh_target(&self.targets, site_id, what).map(|t| t.client.clone())
        } else if let Some(first) = self.targets.first() {
            if let Some(err) = refresh_names_other_site(&first.client, site_id) {
                return Err(err);
            }
            Ok(first.client.clone())
        } else {
            Err(format!("No sites configured to sync {what}"))
        }
    }

    fn finish_resource_sync(
        &mut self,
        target_site_id: &str,
        endpoint: SyncEndpoint,
        result: anyhow::Result<String>,
        failure_prefix: &str,
    ) {
        match result {
            Ok(summary) => {
                self.breakers.record_success_site(target_site_id, endpoint);
                self.breakers.clear_degraded_for_site(target_site_id);
                let _ = self.core_tx.send(CoreEvent::SyncFinished { summary });
            }
            Err(err) => {
                let (kind, _) = self.breakers.record_failure_site(
                    target_site_id,
                    endpoint,
                    &err,
                    Instant::now(),
                );
                if kind.is_quiet_transient() {
                    self.breakers.mark_degraded_for_site(target_site_id);
                    let _ = self.core_tx.send(CoreEvent::SyncFinished {
                        summary: POLL_RETRY_SUMMARY.to_string(),
                    });
                } else {
                    let _ = self
                        .core_tx
                        .send(CoreEvent::SyncError(format!("{failure_prefix}: {err:#}")));
                }
            }
        }
    }

    async fn handle_refresh_all(&mut self) {
        self.breakers.reset_all();
        let _ = self.core_tx.send(CoreEvent::SyncStarted);
        if self.targets.len() > 1 {
            let outcome = run_multi_site_sync(
                &self.targets,
                &self.storage,
                &mut self.breakers,
                DEFAULT_MULTI_SITE_CONCURRENCY,
                Some(&self.core_tx),
            )
            .await;
            emit_multi_site_sync_events(&self.core_tx, outcome, false);
        } else if let Some(first) = self.targets.first() {
            let outcome = run_full_sync(
                &first.client,
                &self.storage,
                Some(&self.core_tx),
                &mut self.breakers,
            )
            .await;
            emit_full_sync_events(&self.core_tx, outcome, &mut self.breakers, false);
        } else {
            let _ = self.core_tx.send(CoreEvent::SyncFinished {
                summary: "No sites configured to sync".to_string(),
            });
        }
    }

    async fn handle_refresh_site(&mut self, site_id: String) {
        if self.targets.len() > 1 {
            let target_key = site_id.trim();
            let matched = self.targets.iter().find(|t| {
                t.site_id.eq_ignore_ascii_case(target_key)
                    || t.site_name.eq_ignore_ascii_case(target_key)
            });
            let Some(target) = matched.cloned() else {
                let _ = self.core_tx.send(CoreEvent::SyncError(format!(
                    "Unknown site '{site_id}' for sync refresh"
                )));
                return;
            };
            self.breakers.reset_site(&target.site_id);
            let _ = self.core_tx.send(CoreEvent::SyncStarted);
            let outcome = run_multi_site_sync(
                std::slice::from_ref(&target),
                &self.storage,
                &mut self.breakers,
                1,
                Some(&self.core_tx),
            )
            .await;
            emit_multi_site_sync_events(&self.core_tx, outcome, false);
        } else if let Some(first) = self.targets.first() {
            self.breakers.reset_all();
            let _ = self.core_tx.send(CoreEvent::SyncStarted);
            let outcome = run_full_sync(
                &first.client,
                &self.storage,
                Some(&self.core_tx),
                &mut self.breakers,
            )
            .await;
            emit_full_sync_events(&self.core_tx, outcome, &mut self.breakers, false);
        } else {
            let _ = self.core_tx.send(CoreEvent::SyncFinished {
                summary: "No sites configured to sync".to_string(),
            });
        }
    }

    /// Returns SQLite page cache grown by a full sync to the OS (never on periodic ticks).
    fn spawn_shrink_memory(&self) {
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.shrink_memory());
    }

    async fn handle_command(&mut self, cmd: SyncCommand) -> bool {
        match cmd {
            SyncCommand::Shutdown => return false,
            SyncCommand::NotifyUserActivity => {
                self.engine_activity.record_activity(Instant::now());
            }
            SyncCommand::UpdateTargets(new_targets) => {
                self.targets = new_targets;
                if let Ok(mut guard) = self.open_item_sites.write() {
                    *guard = self.targets.clone();
                }
            }
            SyncCommand::WatchOpenItem { .. } | SyncCommand::CheckOpenItemNow { .. } => {}
            SyncCommand::RefreshAll => {
                self.handle_refresh_all().await;
                self.spawn_shrink_memory();
            }
            SyncCommand::RefreshSite { site_id } => {
                self.handle_refresh_site(site_id).await;
                self.spawn_shrink_memory();
            }
            SyncCommand::RefreshBoard {
                board_id,
                sprint_id,
                site_id,
            } => {
                let target_client = match self.resolve_target_client(site_id.as_deref(), "board") {
                    Ok(c) => c,
                    Err(err) => {
                        let _ = self.core_tx.send(CoreEvent::SyncError(err));
                        return true;
                    }
                };
                let target_site_id = target_client.site_id().to_string();
                self.breakers
                    .reset_site_endpoint(&target_site_id, SyncEndpoint::JiraAgileBoards);
                let _ = self.core_tx.send(CoreEvent::SyncStarted);
                let res = sync_board(
                    &target_client,
                    &self.storage,
                    board_id,
                    sprint_id,
                    Some(&self.core_tx),
                )
                .await
                .map(|_| format!("Synced board #{board_id}"));
                self.finish_resource_sync(
                    &target_site_id,
                    SyncEndpoint::JiraAgileBoards,
                    res,
                    &format!("Failed to sync board #{board_id}"),
                );
            }
            SyncCommand::RefreshProjectIssues {
                project_key,
                site_id,
            } => {
                let target_client =
                    match self.resolve_target_client(site_id.as_deref(), "project issues") {
                        Ok(c) => c,
                        Err(err) => {
                            let _ = self.core_tx.send(CoreEvent::SyncError(err));
                            return true;
                        }
                    };
                let target_site_id = target_client.site_id().to_string();
                self.breakers
                    .reset_site_endpoint(&target_site_id, SyncEndpoint::JiraIssues);
                let _ = self.core_tx.send(CoreEvent::SyncStarted);
                let res = sync_project_issues(
                    &target_client,
                    &self.storage,
                    &project_key,
                    Some(&self.core_tx),
                )
                .await
                .map(|count| format!("Synced {count} issues for project {project_key}"));
                self.finish_resource_sync(
                    &target_site_id,
                    SyncEndpoint::JiraIssues,
                    res,
                    &format!("Failed to sync issues for project {project_key}"),
                );
            }
            SyncCommand::RefreshSpace { space_key, site_id } => {
                let target_client = match self.resolve_target_client(site_id.as_deref(), "space") {
                    Ok(c) => c,
                    Err(err) => {
                        let _ = self.core_tx.send(CoreEvent::SyncError(err));
                        return true;
                    }
                };
                let target_site_id = target_client.site_id().to_string();
                self.breakers
                    .reset_site_endpoint(&target_site_id, SyncEndpoint::ConfluencePages);
                let _ = self.core_tx.send(CoreEvent::SyncStarted);
                let res = sync_space_pages(
                    &target_client,
                    &self.storage,
                    &space_key,
                    Some(&self.core_tx),
                )
                .await
                .map(|count| format!("Synced {count} pages for space {space_key}"));
                self.finish_resource_sync(
                    &target_site_id,
                    SyncEndpoint::ConfluencePages,
                    res,
                    &format!("Failed to sync space {space_key}"),
                );
            }
        }
        true
    }

    async fn handle_tick(&mut self) {
        let now = Instant::now();
        if self.targets.len() > 1 {
            let outcome = run_multi_site_sync(
                &self.targets,
                &self.storage,
                &mut self.breakers,
                DEFAULT_MULTI_SITE_CONCURRENCY,
                Some(&self.core_tx),
            )
            .await;
            let total_attempted: usize = outcome.per_site.iter().map(|r| r.attempted_steps).sum();
            if total_attempted == 0 {
                return;
            }
            emit_multi_site_sync_events(&self.core_tx, outcome, true);
        } else if let Some(first) = self.targets.first() {
            if self.breakers.is_auth_paused_for_site(&first.site_id, now) {
                return;
            }
            let outcome = run_full_sync(
                &first.client,
                &self.storage,
                Some(&self.core_tx),
                &mut self.breakers,
            )
            .await;
            if outcome.attempted_steps == 0 {
                // All endpoints are currently in cooldown; stay quiet until cooldown expires.
                return;
            }
            emit_full_sync_events(&self.core_tx, outcome, &mut self.breakers, true);
        }
    }
}

pub fn spawn_sync_engine(
    config: AppConfig,
    client: AtlassianClient,
    storage: Storage,
    core_tx: mpsc::UnboundedSender<CoreEvent>,
) -> SyncController {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let activity = Arc::new(SyncSharedActivity::new());
    let breakers = CircuitBreakerRegistry::new();
    let initial_targets = vec![SiteSyncTarget {
        site_id: client.site_id().to_string(),
        site_name: String::new(),
        client,
    }];
    let open_item_sites = Arc::new(RwLock::new(initial_targets.clone()));
    let open_item_tx = spawn_open_item_lane(
        Arc::clone(&open_item_sites),
        breakers.clone(),
        core_tx.clone(),
    );

    let mut worker = SyncEngineWorker {
        targets: initial_targets,
        storage,
        core_tx,
        breakers,
        engine_activity: Arc::clone(&activity),
        open_item_sites: Arc::clone(&open_item_sites),
    };

    tokio::spawn(async move {
        let secs = config.sync_interval_secs.max(5);
        let period = Duration::from_secs(secs);
        let mut ticker = interval_at(TokioInstant::now() + period, period);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                maybe_cmd = rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        break;
                    };
                    if !worker.handle_command(cmd).await {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    worker.handle_tick().await;
                }
            }
        }
    });

    SyncController {
        tx,
        open_item_tx: Some(open_item_tx),
        open_item_sites: Some(open_item_sites),
        activity,
    }
}

fn emit_full_sync_events(
    core_tx: &mpsc::UnboundedSender<CoreEvent>,
    outcome: FullSyncOutcome,
    breakers: &mut CircuitBreakerRegistry,
    quiet_background: bool,
) {
    if outcome.succeeded_steps > 0 {
        breakers.clear_degraded();
        let _ = core_tx.send(CoreEvent::SyncFinished {
            summary: outcome.summary,
        });
        return;
    }

    if let Some(err) = outcome.first_error {
        let kind = outcome
            .first_error_kind
            .unwrap_or_else(|| classify_sync_error(&err));
        if quiet_background || kind.is_quiet_transient() {
            if breakers.mark_degraded() || !quiet_background {
                let _ = core_tx.send(CoreEvent::SyncFinished {
                    summary: POLL_RETRY_SUMMARY.to_string(),
                });
            }
        } else {
            let _ = core_tx.send(CoreEvent::SyncError(format!("Sync failed: {err:#}")));
        }
    } else if !quiet_background {
        let _ = core_tx.send(CoreEvent::SyncFinished {
            summary: outcome.summary,
        });
    }
}
