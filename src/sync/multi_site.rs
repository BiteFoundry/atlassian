use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use tokio::{
    sync::{mpsc, Mutex as AsyncMutex, Semaphore},
    time::{interval_at, Instant as TokioInstant, MissedTickBehavior},
};

use crate::{
    atlassian::{AtlassianClient, SiteClientPool},
    config::AppConfig,
    models::CoreEvent,
    storage::Storage,
};

use super::{
    circuit_breaker::{
        classify_sync_error, normalize_site_id, CircuitBreakerMap, CircuitBreakerRegistry,
        SyncEndpoint,
    },
    controller::{
        MultiSiteSyncOutcome, SiteSyncResult, SiteSyncTarget, SyncCommand, SyncController,
        SyncSharedActivity,
    },
    full_sync::run_full_sync_for_site,
    open_item::spawn_open_item_lane,
    resources::{sync_board, sync_project_issues, sync_space_pages},
    DEFAULT_MULTI_SITE_CONCURRENCY, POLL_RETRY_SUMMARY,
};

/// The target a site-scoped refresh goes to: the named site (case-insensitive), or the first
/// target when `site_id` is omitted.
pub(super) fn refresh_target<'a>(
    targets: &'a [SiteSyncTarget],
    site_id: Option<&str>,
    what: &str,
) -> std::result::Result<&'a SiteSyncTarget, String> {
    match site_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => targets
            .iter()
            .find(|t| t.site_id.eq_ignore_ascii_case(id))
            .ok_or_else(|| {
                let ids: Vec<&str> = targets.iter().map(|t| t.site_id.as_str()).collect();
                format!(
                    "Cannot sync {what}: unknown site '{id}' (syncing: {})",
                    ids.join(", ")
                )
            }),
        None => targets
            .first()
            .ok_or_else(|| format!("No sites configured to sync {what}")),
    }
}

/// The single-site engine refreshes only its own site; a refresh naming another site is
/// reported instead of silently refreshing the wrong one.
pub(super) fn refresh_names_other_site(
    client: &AtlassianClient,
    site_id: Option<&str>,
) -> Option<String> {
    let id = site_id.map(str::trim).filter(|s| !s.is_empty())?;
    (!id.eq_ignore_ascii_case(client.site_id())).then(|| {
        format!(
            "Cannot refresh site '{id}': this engine syncs only '{}'",
            client.site_id()
        )
    })
}

/// One sync target per enabled site of the pool, in configuration order. Shared by the TUI,
/// "serve", MCP and the daemon so they all sync the same sites.
pub fn sync_targets(pool: &SiteClientPool) -> Vec<SiteSyncTarget> {
    pool.enabled_clients()
        .into_iter()
        .map(|(site, client)| SiteSyncTarget {
            site_id: site.id.clone(),
            site_name: site.display_name().to_string(),
            client,
        })
        .collect()
}

/// and strict per-site circuit breaker & failure isolation.
pub async fn run_multi_site_sync(
    targets: &[SiteSyncTarget],
    storage: &Storage,
    breakers: &mut CircuitBreakerMap,
    max_concurrency: usize,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
) -> MultiSiteSyncOutcome {
    if targets.is_empty() {
        return MultiSiteSyncOutcome {
            total_sites: 0,
            succeeded_sites: 0,
            per_site: Vec::new(),
            summary: "No sites configured to sync".to_string(),
        };
    }

    let concurrency = if max_concurrency == 0 {
        DEFAULT_MULTI_SITE_CONCURRENCY
    } else {
        max_concurrency
    };
    let semaphore = Arc::new(Semaphore::new(concurrency));

    let mut site_locks = HashMap::new();
    for target in targets {
        site_locks
            .entry(normalize_site_id(&target.site_id))
            .or_insert_with(|| Arc::new(AsyncMutex::new(())));
    }

    let mut futs = Vec::with_capacity(targets.len());
    for target in targets {
        let site_id = normalize_site_id(&target.site_id);
        let site_name = if target.site_name.trim().is_empty() {
            site_id.clone()
        } else {
            target.site_name.clone()
        };
        let site_url = target.client.site_url().to_string();
        let sem = Arc::clone(&semaphore);
        let site_lock = Arc::clone(&site_locks[&site_id]);
        let mut site_breakers = breakers.clone();

        futs.push(async move {
            let _permit = sem.acquire_owned().await.expect("sync semaphore closed");
            let _site_guard = site_lock.lock().await;
            let outcome = run_full_sync_for_site(
                &site_id,
                &target.client,
                storage,
                core_tx,
                &mut site_breakers,
            )
            .await;

            let circuit_open = site_breakers.has_open_circuit_for_site(&site_id, Instant::now());
            let succeeded = outcome.succeeded_steps > 0;
            let error = if succeeded {
                None
            } else {
                outcome.first_error.as_ref().map(|e| format!("{e:#}"))
            };
            if succeeded {
                site_breakers.clear_degraded_for_site(&site_id);
            } else if outcome.first_error.is_some() {
                site_breakers.mark_degraded_for_site(&site_id);
            }

            SiteSyncResult {
                site_id,
                site_name,
                site_url,
                succeeded,
                attempted_steps: outcome.attempted_steps,
                succeeded_steps: outcome.succeeded_steps,
                skipped_steps: outcome.skipped_steps,
                projects: outcome.project_count,
                boards: outcome.board_count,
                issues: outcome.issue_count,
                spaces: outcome.space_count,
                summary: outcome.summary,
                error,
                circuit_open,
                warnings: outcome.warnings,
            }
        });
    }

    let per_site = futures_util::future::join_all(futs).await;

    let total_sites = per_site.len();
    let succeeded_sites = per_site.iter().filter(|r| r.succeeded).count();
    let total_projects: usize = per_site.iter().map(|r| r.projects).sum();
    let total_boards: usize = per_site.iter().map(|r| r.boards).sum();
    let total_issues: usize = per_site.iter().map(|r| r.issues).sum();
    let total_spaces: usize = per_site.iter().map(|r| r.spaces).sum();
    let summary = format!(
        "Synced {succeeded_sites}/{total_sites} sites ({total_projects} projects, {total_boards} boards, {total_issues} issues, {total_spaces} spaces)"
    );

    MultiSiteSyncOutcome {
        total_sites,
        succeeded_sites,
        per_site,
        summary,
    }
}

/// Spawns a federated multi-site background sync engine that polls all configured sites
/// concurrently with bounded parallelism and per-site circuit breaker isolation.
pub fn spawn_multi_site_sync_engine(
    config: AppConfig,
    targets: Vec<SiteSyncTarget>,
    storage: Storage,
    max_concurrency: usize,
    core_tx: mpsc::UnboundedSender<CoreEvent>,
) -> SyncController {
    spawn_multi_site_sync_engine_with_status(
        config,
        targets,
        storage,
        max_concurrency,
        core_tx,
        None,
    )
}

struct MultiSiteEngineWorker {
    targets: Vec<SiteSyncTarget>,
    storage: Storage,
    core_tx: mpsc::UnboundedSender<CoreEvent>,
    site_results_tx: Option<mpsc::UnboundedSender<Vec<SiteSyncResult>>>,
    breakers: CircuitBreakerRegistry,
    engine_activity: Arc<SyncSharedActivity>,
    open_item_sites: Arc<RwLock<Vec<SiteSyncTarget>>>,
    concurrency: usize,
}

impl MultiSiteEngineWorker {
    fn finish_resource_sync(
        &mut self,
        site_id: &str,
        endpoint: SyncEndpoint,
        result: anyhow::Result<String>,
        failure_prefix: &str,
    ) {
        match result {
            Ok(summary) => {
                self.breakers.record_success_site(site_id, endpoint);
                self.breakers.clear_degraded_for_site(site_id);
                let _ = self.core_tx.send(CoreEvent::SyncFinished { summary });
            }
            Err(err) => {
                let (kind, _) =
                    self.breakers
                        .record_failure_site(site_id, endpoint, &err, Instant::now());
                if kind.is_quiet_transient() {
                    self.breakers.mark_degraded_for_site(site_id);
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
        let outcome = run_multi_site_sync(
            &self.targets,
            &self.storage,
            &mut self.breakers,
            self.concurrency,
            Some(&self.core_tx),
        )
        .await;
        if let Some(ref results_tx) = self.site_results_tx {
            let _ = results_tx.send(outcome.per_site.clone());
        }
        emit_multi_site_sync_events(&self.core_tx, outcome, false);
    }

    async fn handle_refresh_site(&mut self, site_id: String) {
        let target_key = site_id.trim();
        let matched = self
            .targets
            .iter()
            .find(|t| {
                t.site_id.eq_ignore_ascii_case(target_key)
                    || t.site_name.eq_ignore_ascii_case(target_key)
            })
            .cloned();
        let Some(target) = matched else {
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
        if let Some(ref results_tx) = self.site_results_tx {
            let _ = results_tx.send(outcome.per_site.clone());
        }
        emit_multi_site_sync_events(&self.core_tx, outcome, false);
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
                let primary = match refresh_target(&self.targets, site_id.as_deref(), "board") {
                    Ok(target) => target.clone(),
                    Err(err) => {
                        let _ = self.core_tx.send(CoreEvent::SyncError(err));
                        return true;
                    }
                };
                self.breakers
                    .reset_site_endpoint(&primary.site_id, SyncEndpoint::JiraAgileBoards);
                let _ = self.core_tx.send(CoreEvent::SyncStarted);
                let res = sync_board(
                    &primary.client,
                    &self.storage,
                    board_id,
                    sprint_id,
                    Some(&self.core_tx),
                )
                .await
                .map(|_| format!("Synced board #{board_id}"));
                self.finish_resource_sync(
                    &primary.site_id,
                    SyncEndpoint::JiraAgileBoards,
                    res,
                    &format!("Failed to sync board #{board_id}"),
                );
            }
            SyncCommand::RefreshProjectIssues {
                project_key,
                site_id,
            } => {
                let primary =
                    match refresh_target(&self.targets, site_id.as_deref(), "project issues") {
                        Ok(target) => target.clone(),
                        Err(err) => {
                            let _ = self.core_tx.send(CoreEvent::SyncError(err));
                            return true;
                        }
                    };
                self.breakers
                    .reset_site_endpoint(&primary.site_id, SyncEndpoint::JiraIssues);
                let _ = self.core_tx.send(CoreEvent::SyncStarted);
                let res = sync_project_issues(
                    &primary.client,
                    &self.storage,
                    &project_key,
                    Some(&self.core_tx),
                )
                .await
                .map(|count| format!("Synced {count} issues for project {project_key}"));
                self.finish_resource_sync(
                    &primary.site_id,
                    SyncEndpoint::JiraIssues,
                    res,
                    &format!("Failed to sync issues for project {project_key}"),
                );
            }
            SyncCommand::RefreshSpace { space_key, site_id } => {
                let primary = match refresh_target(&self.targets, site_id.as_deref(), "space") {
                    Ok(target) => target.clone(),
                    Err(err) => {
                        let _ = self.core_tx.send(CoreEvent::SyncError(err));
                        return true;
                    }
                };
                self.breakers
                    .reset_site_endpoint(&primary.site_id, SyncEndpoint::ConfluencePages);
                let _ = self.core_tx.send(CoreEvent::SyncStarted);
                let res = sync_space_pages(
                    &primary.client,
                    &self.storage,
                    &space_key,
                    Some(&self.core_tx),
                )
                .await
                .map(|count| format!("Synced {count} pages for space {space_key}"));
                self.finish_resource_sync(
                    &primary.site_id,
                    SyncEndpoint::ConfluencePages,
                    res,
                    &format!("Failed to sync space {space_key}"),
                );
            }
        }
        true
    }

    async fn handle_tick(&mut self) {
        if self.targets.is_empty() {
            return;
        }
        let outcome = run_multi_site_sync(
            &self.targets,
            &self.storage,
            &mut self.breakers,
            self.concurrency,
            Some(&self.core_tx),
        )
        .await;
        if let Some(ref results_tx) = self.site_results_tx {
            let _ = results_tx.send(outcome.per_site.clone());
        }
        let total_attempted: usize = outcome.per_site.iter().map(|r| r.attempted_steps).sum();
        if total_attempted == 0 {
            return;
        }
        emit_multi_site_sync_events(&self.core_tx, outcome, true);
    }
}

/// Spawns a federated multi-site sync engine and optionally streams per-site sync outcomes
/// to `site_results_tx` (used by the background daemon to maintain `DaemonStatus.sites`).
pub fn spawn_multi_site_sync_engine_with_status(
    config: AppConfig,
    targets: Vec<SiteSyncTarget>,
    storage: Storage,
    max_concurrency: usize,
    core_tx: mpsc::UnboundedSender<CoreEvent>,
    site_results_tx: Option<mpsc::UnboundedSender<Vec<SiteSyncResult>>>,
) -> SyncController {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let activity = Arc::new(SyncSharedActivity::new());
    let breakers = CircuitBreakerRegistry::new();
    let open_item_sites = Arc::new(RwLock::new(targets.clone()));
    let open_item_tx = spawn_open_item_lane(
        Arc::clone(&open_item_sites),
        breakers.clone(),
        core_tx.clone(),
    );
    let concurrency = if max_concurrency == 0 {
        DEFAULT_MULTI_SITE_CONCURRENCY
    } else {
        max_concurrency
    };

    let mut worker = MultiSiteEngineWorker {
        targets,
        storage,
        core_tx,
        site_results_tx,
        breakers,
        engine_activity: Arc::clone(&activity),
        open_item_sites: Arc::clone(&open_item_sites),
        concurrency,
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

pub(super) fn emit_multi_site_sync_events(
    core_tx: &mpsc::UnboundedSender<CoreEvent>,
    outcome: MultiSiteSyncOutcome,
    quiet_background: bool,
) {
    if outcome.succeeded_sites > 0 {
        let _ = core_tx.send(CoreEvent::SyncFinished {
            summary: outcome.summary,
        });
        return;
    }

    let first_err = outcome
        .per_site
        .iter()
        .find_map(|r| r.error.as_ref().map(|e| (r.site_id.as_str(), e.as_str())));

    if let Some((site_id, err_msg)) = first_err {
        let kind = classify_sync_error(&anyhow::anyhow!("{err_msg}"));
        if quiet_background || kind.is_quiet_transient() {
            let _ = core_tx.send(CoreEvent::SyncFinished {
                summary: POLL_RETRY_SUMMARY.to_string(),
            });
        } else {
            let _ = core_tx.send(CoreEvent::SyncError(format!(
                "Sync failed for site '{site_id}': {err_msg}"
            )));
        }
    } else if !quiet_background {
        let _ = core_tx.send(CoreEvent::SyncFinished {
            summary: outcome.summary,
        });
    }
}
