//! Atlassian daemon host runner, [`DaemonBackend`] implementation, lag recovery, and bootstrap.

use std::sync::{Arc, Mutex};

use anyhow::{bail, Result};
use bitefoundry_runtime::daemon::{
    now_rfc3339, DaemonBackend, DaemonBindOutcome, DaemonHost, DaemonHostConfig, DaemonPaths,
    DaemonStatus as RuntimeDaemonStatus, SyncStatusSnapshot,
};
use serde_json::json;
use tokio::sync::mpsc;

use crate::{
    atlassian::{AtlassianClient, SiteClientPool},
    config::AppConfig,
    models::CoreEvent,
    storage::Storage,
    sync::{self, SyncCommand, SyncController},
};

use super::{
    daemon_paths_for_config, ipc_config, DaemonSiteStatus, WireCoreEvent, WireSiteList,
    POLL_RETRY_SUMMARY,
};

struct AtlassianDaemonBackend {
    storage: Storage,
    sync_ctrl: SyncController,
    site_url: String,
    sites: Arc<Mutex<Vec<DaemonSiteStatus>>>,
}

impl DaemonBackend<SyncCommand, (), WireCoreEvent> for AtlassianDaemonBackend {
    fn on_command(&self, cmd: SyncCommand) -> std::result::Result<(), String> {
        match cmd {
            SyncCommand::Shutdown | SyncCommand::UpdateTargets(_) => Ok(()),
            SyncCommand::RefreshSite { ref site_id } if site_id.trim().is_empty() => {
                Err("site_id must not be empty".into())
            }
            other => {
                self.sync_ctrl.request(other);
                Ok(())
            }
        }
    }

    fn apply_event_to_status(&self, ev: &WireCoreEvent, status: &mut SyncStatusSnapshot) {
        match ev {
            WireCoreEvent::SyncStarted => {
                status.sync_busy = true;
            }
            WireCoreEvent::SyncFinished { summary } => {
                status.sync_busy = false;
                status.sync_summary = summary.clone();
                if summary != POLL_RETRY_SUMMARY {
                    status.last_sync_at = Some(now_rfc3339());
                    status.last_error = None;
                }
            }
            WireCoreEvent::ProjectsUpdated(..)
            | WireCoreEvent::BoardsUpdated(..)
            | WireCoreEvent::BoardIssuesUpdated { .. }
            | WireCoreEvent::IssuesUpdated { .. }
            | WireCoreEvent::SpacesUpdated(..)
            | WireCoreEvent::SpacePagesUpdated { .. }
            | WireCoreEvent::OpenIssueRevision { .. }
            | WireCoreEvent::OpenPageRevision { .. } => {
                status.last_sync_at = Some(now_rfc3339());
                status.last_error = None;
            }
            WireCoreEvent::SyncError(err) => {
                status.sync_busy = false;
                status.last_error = Some(err.clone());
            }
        }
    }

    fn populate_status_extra(&self, status: &mut RuntimeDaemonStatus) {
        let sites = self
            .sites
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        status.extra = json!({
            "site_url": self.site_url,
            "sites": sites,
        });
    }

    fn on_client_attached(
        &self,
        _client_id: u64,
        _status: &RuntimeDaemonStatus,
    ) -> Vec<WireCoreEvent> {
        self.sync_ctrl.notify_activity();
        Vec::new()
    }

    fn on_client_detached(&self, _client_id: u64, remaining_clients: usize) {
        if remaining_clients == 0 {
            let storage = self.storage.clone();
            tokio::task::spawn_blocking(move || storage.shrink_memory());
        }
    }

    fn on_subscriber_lagged(&self, _skipped: u64) -> Vec<WireCoreEvent> {
        build_lag_recovery_events(&self.storage)
    }

    fn on_shutdown(&self) {
        self.sync_ctrl.request(SyncCommand::Shutdown);
    }
}

fn apply_site_results(
    sites_lock: &Arc<Mutex<Vec<DaemonSiteStatus>>>,
    results: &[sync::SiteSyncResult],
) {
    let mut sites = sites_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = now_rfc3339();
    for res in results {
        if let Some(existing) = sites
            .iter_mut()
            .find(|s| s.site_id.eq_ignore_ascii_case(&res.site_id))
        {
            if !res.site_name.trim().is_empty() {
                existing.name = res.site_name.clone();
            }
            if !res.site_url.trim().is_empty() {
                existing.site_url = res.site_url.clone();
            }
            if res.succeeded {
                existing.last_sync_at = Some(now.clone());
                existing.last_error = None;
            } else if let Some(ref err) = res.error {
                existing.last_error = Some(err.clone());
            }
            existing.circuit_open = res.circuit_open;
        } else {
            sites.push(DaemonSiteStatus {
                site_id: res.site_id.clone(),
                name: res.site_name.clone(),
                site_url: res.site_url.clone(),
                last_sync_at: if res.succeeded {
                    Some(now.clone())
                } else {
                    None
                },
                last_error: if res.succeeded {
                    None
                } else {
                    res.error.clone()
                },
                circuit_open: res.circuit_open,
            });
        }
    }
}

fn build_lag_recovery_events(storage: &Storage) -> Vec<WireCoreEvent> {
    let mut out = Vec::new();
    if let Ok(projects) = storage.list_projects_all_sites() {
        for (site_id, items) in group_rows_by_site(projects) {
            out.push(WireCoreEvent::ProjectsUpdated(WireSiteList::scoped(
                site_id, items,
            )));
        }
    }
    if let Ok(boards) = storage.list_boards_all_sites(None) {
        for (site_id, items) in group_rows_by_site(boards) {
            out.push(WireCoreEvent::BoardsUpdated(WireSiteList::scoped(
                site_id, items,
            )));
        }
    }
    if let Ok(spaces) = storage.list_spaces_all_sites() {
        for (site_id, items) in group_rows_by_site(spaces) {
            out.push(WireCoreEvent::SpacesUpdated(WireSiteList::scoped(
                site_id, items,
            )));
        }
    }
    out
}

/// Groups `(site_id, row)` pairs by site, keeping first-seen site order and row order.
pub(super) fn group_rows_by_site<T>(rows: Vec<(String, T)>) -> Vec<(String, Vec<T>)> {
    let mut out: Vec<(String, Vec<T>)> = Vec::new();
    for (site_id, row) in rows {
        match out.iter_mut().find(|(sid, _)| *sid == site_id) {
            Some((_, items)) => items.push(row),
            None => out.push((site_id, vec![row])),
        }
    }
    out
}

/// What `daemon run` serves, decided from the configured sites.
pub(crate) enum DaemonMode {
    /// One logged-in site: the single-site engine with that site's pool client
    /// (which keeps its `cloud_id` and per-product credentials).
    Single(Box<AtlassianClient>),
    /// Two or more logged-in sites: the multi-site engine.
    Multi(Vec<sync::SiteSyncTarget>),
    NotLoggedIn,
}

pub(crate) fn plan_daemon_mode(pool: &SiteClientPool) -> DaemonMode {
    let mut targets: Vec<sync::SiteSyncTarget> = sync::sync_targets(pool)
        .into_iter()
        .filter(|t| t.client.auth().is_logged_in())
        .collect();
    match targets.len() {
        0 => DaemonMode::NotLoggedIn,
        1 => DaemonMode::Single(Box::new(targets.remove(0).client)),
        _ => DaemonMode::Multi(targets),
    }
}

/// Runs the background sync daemon in the foreground until a `Shutdown` RPC or Ctrl+C arrives.
pub async fn run_daemon_foreground(cfg: AppConfig) -> Result<()> {
    let pool = SiteClientPool::from_config(&cfg)?;
    let mode = plan_daemon_mode(&pool);
    if matches!(mode, DaemonMode::NotLoggedIn) {
        bail!("Not logged in. Run 'atlassian login' or 'confluence login' first.");
    }

    let db_path = crate::config::cache_db_path(&cfg.profile);
    let storage = Storage::open(&db_path)?;
    let paths = daemon_paths_for_config(&cfg);

    match mode {
        DaemonMode::Single(client) => {
            run_daemon_inner(cfg, paths, *client, storage, true, true).await
        }
        DaemonMode::Multi(targets) => {
            run_daemon_multi_site_inner(
                cfg,
                paths,
                targets,
                storage,
                sync::DEFAULT_MULTI_SITE_CONCURRENCY,
                true,
            )
            .await
        }
        DaemonMode::NotLoggedIn => unreachable!("handled above"),
    }
}

async fn run_daemon_inner(
    cfg: AppConfig,
    paths: DaemonPaths,
    client: AtlassianClient,
    storage: Storage,
    run_bootstrap: bool,
    enable_signals: bool,
) -> Result<()> {
    let (engine_event_tx, engine_event_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let sync_ctrl = sync::spawn_sync_engine(
        cfg.clone(),
        client.clone(),
        storage.clone(),
        engine_event_tx.clone(),
    );

    if run_bootstrap {
        let boot_client = client;
        let boot_storage = storage.clone();
        let boot_tx = engine_event_tx.clone();
        tokio::spawn(async move {
            run_initial_bootstrap(boot_client, boot_storage, boot_tx).await;
        });
    }

    run_daemon_with_engine(
        paths,
        cfg.profile,
        cfg.site_url,
        storage,
        sync_ctrl,
        engine_event_rx,
        enable_signals,
    )
    .await
}

async fn run_initial_bootstrap(
    client: AtlassianClient,
    storage: Storage,
    event_tx: mpsc::UnboundedSender<CoreEvent>,
) {
    let _ = event_tx.send(CoreEvent::SyncStarted);
    match sync::bootstrap_workspace(&client, &storage).await {
        Ok(summary) => {
            let site_id = client.site_id().to_string();
            let st_proj = storage.clone();
            let sid_proj = site_id.clone();
            if let Ok(Ok(projects)) =
                tokio::task::spawn_blocking(move || st_proj.list_projects_for_site(&sid_proj)).await
            {
                let _ = event_tx.send(CoreEvent::ProjectsUpdated {
                    site_id: site_id.clone(),
                    items: projects,
                });
            }
            let st_boards = storage.clone();
            let sid_boards = site_id.clone();
            if let Ok(Ok(boards)) = tokio::task::spawn_blocking(move || {
                st_boards.list_boards_for_site(&sid_boards, None)
            })
            .await
            {
                let _ = event_tx.send(CoreEvent::BoardsUpdated {
                    site_id: site_id.clone(),
                    items: boards,
                });
            }
            let st_spaces = storage.clone();
            let sid_spaces = site_id.clone();
            if let Ok(Ok(spaces)) =
                tokio::task::spawn_blocking(move || st_spaces.list_spaces_for_site(&sid_spaces))
                    .await
            {
                let _ = event_tx.send(CoreEvent::SpacesUpdated {
                    site_id: site_id.clone(),
                    items: spaces,
                });
            }
            let _ = event_tx.send(CoreEvent::SyncFinished { summary });
        }
        Err(_) => {
            let _ = event_tx.send(CoreEvent::SyncFinished {
                summary: POLL_RETRY_SUMMARY.to_string(),
            });
        }
    }
}

async fn run_daemon_multi_site_inner(
    cfg: AppConfig,
    paths: DaemonPaths,
    targets: Vec<sync::SiteSyncTarget>,
    storage: Storage,
    max_concurrency: usize,
    enable_signals: bool,
) -> Result<()> {
    let initial_sites: Vec<DaemonSiteStatus> = targets
        .iter()
        .map(|t| DaemonSiteStatus {
            site_id: t.site_id.clone(),
            name: t.site_name.clone(),
            site_url: t.client.site_url().to_string(),
            last_sync_at: None,
            last_error: None,
            circuit_open: false,
        })
        .collect();

    let (engine_event_tx, engine_event_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let (site_results_tx, site_results_rx) = mpsc::unbounded_channel::<Vec<sync::SiteSyncResult>>();
    let sync_ctrl = sync::spawn_multi_site_sync_engine_with_status(
        cfg.clone(),
        targets,
        storage.clone(),
        max_concurrency,
        engine_event_tx,
        Some(site_results_tx),
    );

    run_daemon_with_engine_and_sites(
        paths,
        cfg.profile,
        cfg.site_url,
        storage,
        sync_ctrl,
        engine_event_rx,
        initial_sites,
        Some(site_results_rx),
        enable_signals,
    )
    .await
}

pub(super) async fn run_daemon_with_engine(
    paths: DaemonPaths,
    profile: String,
    site_url: String,
    storage: Storage,
    sync_ctrl: SyncController,
    engine_event_rx: mpsc::UnboundedReceiver<CoreEvent>,
    enable_signals: bool,
) -> Result<()> {
    run_daemon_with_engine_and_sites(
        paths,
        profile,
        site_url,
        storage,
        sync_ctrl,
        engine_event_rx,
        Vec::new(),
        None,
        enable_signals,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_daemon_with_engine_and_sites(
    paths: DaemonPaths,
    profile: String,
    site_url: String,
    storage: Storage,
    sync_ctrl: SyncController,
    mut engine_event_rx: mpsc::UnboundedReceiver<CoreEvent>,
    initial_sites: Vec<DaemonSiteStatus>,
    mut site_results_rx: Option<mpsc::UnboundedReceiver<Vec<sync::SiteSyncResult>>>,
    enable_signals: bool,
) -> Result<()> {
    let sites = Arc::new(Mutex::new(initial_sites));
    let backend = AtlassianDaemonBackend {
        storage,
        sync_ctrl: sync_ctrl.clone(),
        site_url: site_url.clone(),
        sites: Arc::clone(&sites),
    };
    let host_cfg = DaemonHostConfig::new(paths, ipc_config(), env!("CARGO_PKG_VERSION"))
        .with_scope(Some(profile))
        .with_runtime_extra(json!({ "site_url": site_url }))
        .with_signals(enable_signals);

    let host =
        match DaemonHost::<SyncCommand, (), WireCoreEvent, _>::try_bind(host_cfg, backend).await? {
            DaemonBindOutcome::Bound(host) => *host,
            DaemonBindOutcome::AlreadyRunning(_) => {
                sync_ctrl.request(SyncCommand::Shutdown);
                return Ok(());
            }
        };

    let host_handle = host.handle();
    let fanout_sites = Arc::clone(&sites);
    let fanout_handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                maybe_ev = engine_event_rx.recv() => {
                    match maybe_ev {
                        Some(ev) => host_handle.publish_event(ev.into()),
                        None => break,
                    }
                }
                maybe_sites = async {
                    if let Some(ref mut rx) = site_results_rx {
                        rx.recv().await
                    } else {
                        std::future::pending::<Option<Vec<sync::SiteSyncResult>>>().await
                    }
                }, if site_results_rx.is_some() => {
                    match maybe_sites {
                        Some(results) => apply_site_results(&fanout_sites, &results),
                        None => {
                            site_results_rx = None;
                        }
                    }
                }
            }
        }
    });

    let res = host.serve().await;
    fanout_handle.abort();
    res
}
