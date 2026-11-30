//! Lightweight single-instance background sync daemon for Atlassian (`atlassian daemon` / `confluence daemon`).
//!
//! Thin wrapper backed by `bitefoundry_runtime::daemon` (`DaemonHost`, `DaemonClient`,
//! `DaemonStatus`, `DaemonRuntimeInfo`, `ensure_daemon_started_at`, `stop_daemon_at`,
//! `try_connect_tui_at`).

mod host;
#[cfg(test)]
mod tests;

use anyhow::Result;
use bitefoundry_runtime::daemon::{
    self as rt, DaemonPaths, DaemonStartConfig, DaemonStatus as RuntimeDaemonStatus,
    IpcTransportConfig, ScopeMatchPolicy, TuiConnectOptions,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

pub use host::run_daemon_foreground;
#[cfg(test)]
use host::{
    group_rows_by_site, plan_daemon_mode, run_daemon_with_engine, run_daemon_with_engine_and_sites,
    DaemonMode,
};

use crate::{
    auth::AuthManager,
    config::AppConfig,
    models::{
        BoardSummary, CoreEvent, IssueSummary, PageSummary, ProjectSummary, SpaceSummary,
        SprintSummary,
    },
    sync::{SyncCommand, SyncController, POLL_RETRY_SUMMARY},
};

fn ipc_config() -> IpcTransportConfig {
    IpcTransportConfig::new("atlassian-cli", "atlassian-daemon.sock")
}

fn daemon_paths_for_config(cfg: &AppConfig) -> DaemonPaths {
    let profile = if cfg.profile.trim().is_empty() {
        "default"
    } else {
        cfg.profile.trim()
    };
    DaemonPaths::prefixed(crate::config::data_dir(profile), "atlassian")
}

/// Per-site synchronization status reported inside [`DaemonStatus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DaemonSiteStatus {
    pub site_id: String,
    pub name: String,
    pub site_url: String,
    pub last_sync_at: Option<String>,
    pub last_error: Option<String>,
    pub circuit_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DaemonStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub version: Option<String>,
    pub transport: Option<String>,
    pub endpoint: Option<String>,
    pub profile: Option<String>,
    pub site_url: Option<String>,
    pub uptime_secs: Option<u64>,
    pub attached_clients: usize,
    pub sync_busy: bool,
    pub sync_summary: String,
    pub last_sync_at: Option<String>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub sites: Vec<DaemonSiteStatus>,
}

fn from_runtime_status(rt: RuntimeDaemonStatus) -> DaemonStatus {
    let site_url = rt
        .extra
        .get("site_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let sites = rt
        .extra
        .get("sites")
        .and_then(|v| serde_json::from_value::<Vec<DaemonSiteStatus>>(v.clone()).ok())
        .unwrap_or_default();
    DaemonStatus {
        running: rt.running,
        pid: rt.pid,
        version: rt.version,
        transport: rt.transport,
        endpoint: rt.endpoint,
        profile: rt.scope,
        site_url,
        uptime_secs: rt.uptime_secs,
        attached_clients: rt.attached_clients,
        sync_busy: rt.sync_busy,
        sync_summary: rt.sync_summary,
        last_sync_at: rt.last_sync_at,
        last_error: rt.last_error,
        sites,
    }
}

/// Handle returned when a TUI client attaches to a live background sync daemon.
pub struct TuiDaemonConnection {
    pub sync_ctrl: SyncController,
    pub events_rx: mpsc::UnboundedReceiver<CoreEvent>,
    pub status: DaemonStatus,
}

/// Serde-serializable wire representation of `CoreEvent` so IPC framing requires no edits to `models.rs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", content = "payload", rename_all = "snake_case")]
enum WireCoreEvent {
    SyncStarted,
    SyncFinished {
        summary: String,
    },
    ProjectsUpdated(WireSiteList<ProjectSummary>),
    BoardsUpdated(WireSiteList<BoardSummary>),
    BoardIssuesUpdated {
        #[serde(default)]
        site_id: String,
        board_id: i64,
        sprint: Option<SprintSummary>,
        issues: Vec<IssueSummary>,
    },
    IssuesUpdated {
        #[serde(default)]
        site_id: String,
        issues: Vec<IssueSummary>,
    },
    SpacesUpdated(WireSiteList<SpaceSummary>),
    SpacePagesUpdated {
        #[serde(default)]
        site_id: String,
        space_key: String,
        pages: Vec<PageSummary>,
    },
    OpenIssueRevision {
        #[serde(default)]
        site_id: String,
        summary: Box<IssueSummary>,
    },
    OpenPageRevision {
        #[serde(default)]
        site_id: String,
        summary: PageSummary,
    },
    SyncError(String),
}

/// Site-scoped list payload of `projects_updated` / `boards_updated` / `spaces_updated`.
///
/// Written as `{"site_id": .., "items": [..]}`. A daemon older than 0.8.1 wrote a bare array;
/// that shape still parses, with an empty site id that the TUI resolves to its effective site.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum WireSiteList<T> {
    Scoped {
        #[serde(default)]
        site_id: String,
        items: Vec<T>,
    },
    Legacy(Vec<T>),
}

impl<T> WireSiteList<T> {
    fn scoped(site_id: String, items: Vec<T>) -> Self {
        Self::Scoped { site_id, items }
    }

    fn into_parts(self) -> (String, Vec<T>) {
        match self {
            Self::Scoped { site_id, items } => (site_id, items),
            Self::Legacy(items) => (String::new(), items),
        }
    }
}

impl From<CoreEvent> for WireCoreEvent {
    fn from(ev: CoreEvent) -> Self {
        match ev {
            CoreEvent::SyncStarted => Self::SyncStarted,
            CoreEvent::SyncFinished { summary } => Self::SyncFinished { summary },
            CoreEvent::ProjectsUpdated { site_id, items } => {
                Self::ProjectsUpdated(WireSiteList::scoped(site_id, items))
            }
            CoreEvent::BoardsUpdated { site_id, items } => {
                Self::BoardsUpdated(WireSiteList::scoped(site_id, items))
            }
            CoreEvent::BoardIssuesUpdated {
                site_id,
                board_id,
                sprint,
                issues,
            } => Self::BoardIssuesUpdated {
                site_id,
                board_id,
                sprint,
                issues,
            },
            CoreEvent::IssuesUpdated { site_id, issues } => Self::IssuesUpdated { site_id, issues },
            CoreEvent::SpacesUpdated { site_id, items } => {
                Self::SpacesUpdated(WireSiteList::scoped(site_id, items))
            }
            CoreEvent::SpacePagesUpdated {
                site_id,
                space_key,
                pages,
            } => Self::SpacePagesUpdated {
                site_id,
                space_key,
                pages,
            },
            CoreEvent::OpenIssueRevision { site_id, summary } => {
                Self::OpenIssueRevision { site_id, summary }
            }
            CoreEvent::OpenPageRevision { site_id, summary } => {
                Self::OpenPageRevision { site_id, summary }
            }
            CoreEvent::SyncError(err) => Self::SyncError(err),
        }
    }
}

impl From<WireCoreEvent> for CoreEvent {
    fn from(wire: WireCoreEvent) -> Self {
        match wire {
            WireCoreEvent::SyncStarted => Self::SyncStarted,
            WireCoreEvent::SyncFinished { summary } => Self::SyncFinished { summary },
            WireCoreEvent::ProjectsUpdated(v) => {
                let (site_id, items) = v.into_parts();
                Self::ProjectsUpdated { site_id, items }
            }
            WireCoreEvent::BoardsUpdated(v) => {
                let (site_id, items) = v.into_parts();
                Self::BoardsUpdated { site_id, items }
            }
            WireCoreEvent::BoardIssuesUpdated {
                site_id,
                board_id,
                sprint,
                issues,
            } => Self::BoardIssuesUpdated {
                site_id,
                board_id,
                sprint,
                issues,
            },
            WireCoreEvent::IssuesUpdated { site_id, issues } => {
                Self::IssuesUpdated { site_id, issues }
            }
            WireCoreEvent::SpacesUpdated(v) => {
                let (site_id, items) = v.into_parts();
                Self::SpacesUpdated { site_id, items }
            }
            WireCoreEvent::SpacePagesUpdated {
                site_id,
                space_key,
                pages,
            } => Self::SpacePagesUpdated {
                site_id,
                space_key,
                pages,
            },
            WireCoreEvent::OpenIssueRevision { site_id, summary } => {
                Self::OpenIssueRevision { site_id, summary }
            }
            WireCoreEvent::OpenPageRevision { site_id, summary } => {
                Self::OpenPageRevision { site_id, summary }
            }
            WireCoreEvent::SyncError(err) => Self::SyncError(err),
        }
    }
}

#[cfg(test)]
fn is_daemon_alive_fast_at(paths: &DaemonPaths, expected_profile: &str) -> bool {
    rt::is_daemon_alive_fast_at(
        paths,
        &ipc_config(),
        Some(env!("CARGO_PKG_VERSION")),
        Some(expected_profile),
        ScopeMatchPolicy::Permissive,
    )
}

/// Queries live daemon status over IPC (cleaning up stale state files if unreachable).
pub async fn status(cfg: &AppConfig) -> Result<DaemonStatus> {
    query_daemon_status(cfg).await
}

/// Alias matching sibling CLIs (`teams` / `outlook`).
pub async fn query_daemon_status(cfg: &AppConfig) -> Result<DaemonStatus> {
    query_daemon_status_at(&daemon_paths_for_config(cfg)).await
}

async fn query_daemon_status_at(paths: &DaemonPaths) -> Result<DaemonStatus> {
    Ok(from_runtime_status(
        rt::query_daemon_status_at(paths, &ipc_config()).await?,
    ))
}

/// Ensures the background daemon process is running, spawning `<current_exe> daemon run` detached if needed.
pub async fn start(cfg: &AppConfig) -> Result<DaemonStatus> {
    ensure_daemon_started(cfg).await
}

/// Alias matching sibling CLIs (`teams` / `outlook`).
pub async fn ensure_daemon_started(cfg: &AppConfig) -> Result<DaemonStatus> {
    ensure_daemon_started_at(cfg, &daemon_paths_for_config(cfg)).await
}

async fn ensure_daemon_started_at(cfg: &AppConfig, paths: &DaemonPaths) -> Result<DaemonStatus> {
    let start_cfg = DaemonStartConfig::new().with_expected_version(env!("CARGO_PKG_VERSION"));
    let profile = cfg.profile.clone();
    let status = rt::ensure_daemon_started_with_exit_handler(
        paths,
        &ipc_config(),
        &start_cfg,
        move |_exit| async move {
            let auth = AuthManager::new(&profile);
            if !auth.is_logged_in() {
                Some("Not logged in. Run 'atlassian login' or 'confluence login' first.".into())
            } else {
                None
            }
        },
    )
    .await?;
    Ok(from_runtime_status(status))
}

/// Gracefully stops the running background daemon over IPC, if running.
pub async fn stop(cfg: &AppConfig) -> Result<bool> {
    stop_daemon(cfg).await
}

/// Alias matching sibling CLIs (`teams` / `outlook`).
pub async fn stop_daemon(cfg: &AppConfig) -> Result<bool> {
    stop_daemon_at(&daemon_paths_for_config(cfg)).await
}

async fn stop_daemon_at(paths: &DaemonPaths) -> Result<bool> {
    rt::stop_daemon_at(paths, &ipc_config()).await
}

/// Restarts the background daemon cleanly (stops existing instance if running, then starts a fresh one).
pub async fn restart(cfg: &AppConfig) -> Result<DaemonStatus> {
    let _ = stop(cfg).await?;
    start(cfg).await
}

/// Alias matching sibling CLIs (`teams` / `outlook`).
pub async fn nudge_daemon(cfg: &AppConfig, cmd: Option<SyncCommand>) -> Result<bool> {
    nudge_daemon_at(&daemon_paths_for_config(cfg), cmd).await
}

async fn nudge_daemon_at(paths: &DaemonPaths, cmd: Option<SyncCommand>) -> Result<bool> {
    rt::nudge_daemon_at::<SyncCommand, ()>(paths, &ipc_config(), cmd, None).await
}

/// Attaches a TUI client to a live background daemon, returning a forwarding `SyncController`
/// and a live `CoreEvent` stream.
pub async fn attach(cfg: &AppConfig) -> Option<TuiDaemonConnection> {
    try_connect_tui(cfg).await
}

/// Alias matching sibling CLIs (`teams` / `outlook`).
pub async fn try_connect_tui(cfg: &AppConfig) -> Option<TuiDaemonConnection> {
    try_connect_tui_at(cfg, &daemon_paths_for_config(cfg)).await
}

async fn try_connect_tui_at(cfg: &AppConfig, paths: &DaemonPaths) -> Option<TuiDaemonConnection> {
    let opts = TuiConnectOptions::new()
        .with_version(env!("CARGO_PKG_VERSION"))
        .with_scope(Some(&cfg.profile))
        .with_scope_policy(ScopeMatchPolicy::Permissive);
    let client =
        rt::try_connect_tui_at::<SyncCommand, (), WireCoreEvent>(paths, &ipc_config(), &opts)
            .await?;
    let channels = client.into_channels((), |cmd| {
        // Never shut down the shared background daemon when an attached TUI client exits.
        // `UpdateTargets` is an in-process sync controller command, never sent over IPC.
        !matches!(cmd, SyncCommand::Shutdown | SyncCommand::UpdateTargets(_))
    });

    let status = from_runtime_status(channels.status);
    let sync_ctrl = SyncController::from_channels(channels.cmd_tx);
    let (events_tx, events_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let mut wire_rx = channels.events_rx;
    let keep_focus = channels.focus_tx;

    tokio::spawn(async move {
        let _focus_guard = keep_focus;
        loop {
            tokio::select! {
                _ = events_tx.closed() => break,
                maybe_ev = wire_rx.recv() => {
                    match maybe_ev {
                        Some(wire_ev) => {
                            if events_tx.send(wire_ev.into()).is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    });

    Some(TuiDaemonConnection {
        sync_ctrl,
        events_rx,
        status,
    })
}
