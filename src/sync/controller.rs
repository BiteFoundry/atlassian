use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock,
    },
    time::Instant,
};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};

use crate::{atlassian::AtlassianClient, models::OpenItemTarget, storage::Storage};

use super::{circuit_breaker::CircuitBreakerRegistry, full_sync::run_full_sync_for_site};

pub(super) struct SyncSharedActivity {
    pub(super) epoch: Instant,
    pub(super) last_activity_ms: AtomicU64,
}

impl SyncSharedActivity {
    pub(super) fn new() -> Self {
        Self {
            epoch: Instant::now(),
            last_activity_ms: AtomicU64::new(0),
        }
    }

    pub(super) fn record_activity(&self, now: Instant) {
        let ms = now.saturating_duration_since(self.epoch).as_millis() as u64;
        self.last_activity_ms.store(ms, Ordering::Release);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyncCommand {
    RefreshAll,
    RefreshSite {
        site_id: String,
    },
    /// "site_id" names the site to refresh (multi-site engine); None means the first site.
    /// Absent on the wire from older clients, hence the serde default.
    RefreshBoard {
        board_id: i64,
        sprint_id: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        site_id: Option<String>,
    },
    RefreshProjectIssues {
        project_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        site_id: Option<String>,
    },
    RefreshSpace {
        space_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        site_id: Option<String>,
    },
    WatchOpenItem {
        target: Option<OpenItemTarget>,
    },
    CheckOpenItemNow {
        target: OpenItemTarget,
    },
    NotifyUserActivity,
    /// Dynamically replaces the active polling targets (in-process only; never sent over IPC).
    #[serde(skip)]
    UpdateTargets(Vec<SiteSyncTarget>),
    Shutdown,
}

/// Target descriptor for a single Atlassian site participating in federated multi-site sync.
#[derive(Clone)]
pub struct SiteSyncTarget {
    pub site_id: String,
    pub site_name: String,
    pub client: AtlassianClient,
}

impl std::fmt::Debug for SiteSyncTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiteSyncTarget")
            .field("site_id", &self.site_id)
            .field("site_name", &self.site_name)
            .field("site_url", &self.client.site_url())
            .finish()
    }
}

impl PartialEq for SiteSyncTarget {
    fn eq(&self, other: &Self) -> bool {
        self.site_id == other.site_id
            && self.site_name == other.site_name
            && self.client.site_url() == other.client.site_url()
    }
}

impl Eq for SiteSyncTarget {}

/// Per-site outcome emitted by `run_multi_site_sync`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteSyncResult {
    pub site_id: String,
    pub site_name: String,
    pub site_url: String,
    pub succeeded: bool,
    pub attempted_steps: usize,
    pub succeeded_steps: usize,
    pub skipped_steps: usize,
    pub projects: usize,
    pub boards: usize,
    pub issues: usize,
    pub spaces: usize,
    pub summary: String,
    pub error: Option<String>,
    pub circuit_open: bool,
    /// Errors of failed steps when other steps succeeded (`succeeded` stays true).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Aggregate outcome returned by `run_multi_site_sync`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiSiteSyncOutcome {
    pub total_sites: usize,
    pub succeeded_sites: usize,
    pub per_site: Vec<SiteSyncResult>,
    pub summary: String,
}

#[derive(Clone, Default)]
pub(super) struct OpenItemWatch {
    pub(super) target: Option<OpenItemTarget>,
    pub(super) immediate: bool,
    pub(super) check_sequence: u64,
    pub(super) stopped: bool,
}

#[derive(Clone)]
pub struct SyncController {
    pub(super) tx: mpsc::UnboundedSender<SyncCommand>,
    pub(super) open_item_tx: Option<watch::Sender<OpenItemWatch>>,
    pub(super) open_item_sites: Option<Arc<RwLock<Vec<SiteSyncTarget>>>>,
    pub(super) activity: Arc<SyncSharedActivity>,
}

impl SyncController {
    pub fn from_channels(tx: mpsc::UnboundedSender<SyncCommand>) -> Self {
        Self {
            tx,
            open_item_tx: None,
            open_item_sites: None,
            activity: Arc::new(SyncSharedActivity::new()),
        }
    }

    /// Dynamically updates the set of enabled sites polled by the background sync engine
    /// and the 5s open-item revision watcher.
    pub fn update_targets(&self, targets: Vec<SiteSyncTarget>) -> bool {
        if let Some(ref sites) = self.open_item_sites {
            if let Ok(mut guard) = sites.write() {
                *guard = targets.clone();
            }
        }
        self.request(SyncCommand::UpdateTargets(targets))
    }

    pub fn request(&self, cmd: SyncCommand) -> bool {
        if !matches!(cmd, SyncCommand::Shutdown) {
            self.activity.record_activity(Instant::now());
        }
        if let SyncCommand::UpdateTargets(ref targets) = cmd {
            if let Some(ref sites) = self.open_item_sites {
                if let Ok(mut guard) = sites.write() {
                    *guard = targets.clone();
                }
            }
        }
        if let Some(open_item_tx) = &self.open_item_tx {
            match cmd {
                SyncCommand::WatchOpenItem { target } => {
                    open_item_tx.send_if_modified(|current| {
                        if current.target == target {
                            return false;
                        }
                        current.target = target;
                        current.immediate = false;
                        true
                    });
                    return !open_item_tx.is_closed();
                }
                SyncCommand::CheckOpenItemNow { target } => {
                    open_item_tx.send_modify(|current| {
                        current.target = Some(target);
                        current.immediate = true;
                        current.check_sequence = current.check_sequence.wrapping_add(1);
                    });
                    return !open_item_tx.is_closed();
                }
                SyncCommand::Shutdown => open_item_tx.send_modify(|current| current.stopped = true),
                _ => {}
            }
        }
        self.tx.send(cmd).is_ok()
    }

    pub fn send(&self, cmd: SyncCommand) -> bool {
        self.request(cmd)
    }

    pub fn notify_activity(&self) {
        self.activity.record_activity(Instant::now());
        let _ = self.tx.send(SyncCommand::NotifyUserActivity);
    }
}

pub async fn bootstrap_workspace(client: &AtlassianClient, storage: &Storage) -> Result<String> {
    bootstrap_workspace_for_site(client.site_id(), client, storage).await
}

pub async fn bootstrap_workspace_for_site(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
) -> Result<String> {
    sync_site(site_id, client, storage)
        .await
        .map(|(summary, _)| summary)
}

/// Syncs one site like [`bootstrap_workspace_for_site`], also returning the errors of steps
/// that failed while others succeeded so callers can report a partial sync.
pub async fn sync_site(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
) -> Result<(String, Vec<String>)> {
    let mut breakers = CircuitBreakerRegistry::new();
    let outcome = run_full_sync_for_site(site_id, client, storage, None, &mut breakers).await;
    if outcome.succeeded_steps == 0 {
        if let Some(err) = outcome.first_error {
            return Err(err);
        }
    }
    Ok((outcome.summary, outcome.warnings))
}
