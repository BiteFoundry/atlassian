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

pub fn spawn_sync_engine(
    config: AppConfig,
    client: AtlassianClient,
    storage: Storage,
    core_tx: mpsc::UnboundedSender<CoreEvent>,
) -> SyncController {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let activity = Arc::new(SyncSharedActivity::new());
    let engine_activity = Arc::clone(&activity);
    let mut breakers = CircuitBreakerRegistry::new();
    let initial_targets = vec![SiteSyncTarget {
        site_id: client.site_id().to_string(),
        site_name: String::new(),
        client: client.clone(),
    }];
    let open_item_sites = Arc::new(RwLock::new(initial_targets.clone()));
    let open_item_tx = spawn_open_item_lane(
        Arc::clone(&open_item_sites),
        breakers.clone(),
        core_tx.clone(),
    );
    let loop_open_item_sites = Arc::clone(&open_item_sites);

    tokio::spawn(async move {
        let mut targets = initial_targets;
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
                    match cmd {
                        SyncCommand::Shutdown => break,
                        SyncCommand::NotifyUserActivity => {
                            engine_activity.record_activity(Instant::now());
                        }
                        SyncCommand::UpdateTargets(new_targets) => {
                            targets = new_targets;
                            if let Ok(mut guard) = loop_open_item_sites.write() {
                                *guard = targets.clone();
                            }
                        }
                        SyncCommand::WatchOpenItem { .. } | SyncCommand::CheckOpenItemNow { .. } => {}
                        SyncCommand::RefreshAll => {
                            breakers.reset_all();
                            let _ = core_tx.send(CoreEvent::SyncStarted);
                            if targets.len() > 1 {
                                let outcome = run_multi_site_sync(
                                    &targets,
                                    &storage,
                                    &mut breakers,
                                    DEFAULT_MULTI_SITE_CONCURRENCY,
                                    Some(&core_tx),
                                )
                                .await;
                                emit_multi_site_sync_events(&core_tx, outcome, false);
                            } else if let Some(first) = targets.first() {
                                let outcome = run_full_sync(&first.client, &storage, Some(&core_tx), &mut breakers).await;
                                emit_full_sync_events(&core_tx, outcome, &mut breakers, false);
                            } else {
                                let _ = core_tx.send(CoreEvent::SyncFinished {
                                    summary: "No sites configured to sync".to_string(),
                                });
                            }
                        }
                        SyncCommand::RefreshSite { site_id } => {
                            if targets.len() > 1 {
                                let target_key = site_id.trim();
                                let matched = targets.iter().find(|t| {
                                    t.site_id.eq_ignore_ascii_case(target_key)
                                        || t.site_name.eq_ignore_ascii_case(target_key)
                                });
                                let Some(target) = matched else {
                                    let _ = core_tx.send(CoreEvent::SyncError(format!(
                                        "Unknown site '{site_id}' for sync refresh"
                                    )));
                                    continue;
                                };
                                breakers.reset_site(&target.site_id);
                                let _ = core_tx.send(CoreEvent::SyncStarted);
                                let outcome = run_multi_site_sync(
                                    std::slice::from_ref(target),
                                    &storage,
                                    &mut breakers,
                                    1,
                                    Some(&core_tx),
                                )
                                .await;
                                emit_multi_site_sync_events(&core_tx, outcome, false);
                            } else if let Some(first) = targets.first() {
                                breakers.reset_all();
                                let _ = core_tx.send(CoreEvent::SyncStarted);
                                let outcome = run_full_sync(&first.client, &storage, Some(&core_tx), &mut breakers).await;
                                emit_full_sync_events(&core_tx, outcome, &mut breakers, false);
                            } else {
                                let _ = core_tx.send(CoreEvent::SyncFinished {
                                    summary: "No sites configured to sync".to_string(),
                                });
                            }
                        }
                        SyncCommand::RefreshBoard { board_id, sprint_id, site_id } => {
                            let target_client = if targets.len() > 1 {
                                match refresh_target(&targets, site_id.as_deref(), "board") {
                                    Ok(t) => t.client.clone(),
                                    Err(err) => {
                                        let _ = core_tx.send(CoreEvent::SyncError(err));
                                        continue;
                                    }
                                }
                            } else if let Some(first) = targets.first() {
                                if let Some(err) = refresh_names_other_site(&first.client, site_id.as_deref()) {
                                    let _ = core_tx.send(CoreEvent::SyncError(err));
                                    continue;
                                }
                                first.client.clone()
                            } else {
                                let _ = core_tx.send(CoreEvent::SyncError("No sites configured to sync board".to_string()));
                                continue;
                            };
                            let target_site_id = target_client.site_id().to_string();
                            breakers.reset_site_endpoint(&target_site_id, SyncEndpoint::JiraAgileBoards);
                            let _ = core_tx.send(CoreEvent::SyncStarted);
                            match sync_board(&target_client, &storage, board_id, sprint_id, Some(&core_tx)).await {
                                Ok(_) => {
                                    breakers.record_success_site(&target_site_id, SyncEndpoint::JiraAgileBoards);
                                    breakers.clear_degraded_for_site(&target_site_id);
                                    let _ = core_tx.send(CoreEvent::SyncFinished {
                                        summary: format!("Synced board #{board_id}"),
                                    });
                                }
                                Err(err) => {
                                    let (kind, _) = breakers.record_failure_site(
                                        &target_site_id,
                                        SyncEndpoint::JiraAgileBoards,
                                        &err,
                                        Instant::now(),
                                    );
                                    if kind.is_quiet_transient() {
                                        breakers.mark_degraded_for_site(&target_site_id);
                                        let _ = core_tx.send(CoreEvent::SyncFinished {
                                            summary: POLL_RETRY_SUMMARY.to_string(),
                                        });
                                    } else {
                                        let _ = core_tx.send(CoreEvent::SyncError(format!(
                                            "Failed to sync board #{board_id}: {err:#}"
                                        )));
                                    }
                                }
                            }
                        }
                        SyncCommand::RefreshProjectIssues { project_key, site_id } => {
                            let target_client = if targets.len() > 1 {
                                match refresh_target(&targets, site_id.as_deref(), "project issues") {
                                    Ok(t) => t.client.clone(),
                                    Err(err) => {
                                        let _ = core_tx.send(CoreEvent::SyncError(err));
                                        continue;
                                    }
                                }
                            } else if let Some(first) = targets.first() {
                                if let Some(err) = refresh_names_other_site(&first.client, site_id.as_deref()) {
                                    let _ = core_tx.send(CoreEvent::SyncError(err));
                                    continue;
                                }
                                first.client.clone()
                            } else {
                                let _ = core_tx.send(CoreEvent::SyncError("No sites configured to sync project issues".to_string()));
                                continue;
                            };
                            let target_site_id = target_client.site_id().to_string();
                            breakers.reset_site_endpoint(&target_site_id, SyncEndpoint::JiraIssues);
                            let _ = core_tx.send(CoreEvent::SyncStarted);
                            match sync_project_issues(&target_client, &storage, &project_key, Some(&core_tx)).await {
                                Ok(count) => {
                                    breakers.record_success_site(&target_site_id, SyncEndpoint::JiraIssues);
                                    breakers.clear_degraded_for_site(&target_site_id);
                                    let _ = core_tx.send(CoreEvent::SyncFinished {
                                        summary: format!(
                                            "Synced {count} issues for project {project_key}"
                                        ),
                                    });
                                }
                                Err(err) => {
                                    let (kind, _) = breakers.record_failure_site(
                                        &target_site_id,
                                        SyncEndpoint::JiraIssues,
                                        &err,
                                        Instant::now(),
                                    );
                                    if kind.is_quiet_transient() {
                                        breakers.mark_degraded_for_site(&target_site_id);
                                        let _ = core_tx.send(CoreEvent::SyncFinished {
                                            summary: POLL_RETRY_SUMMARY.to_string(),
                                        });
                                    } else {
                                        let _ = core_tx.send(CoreEvent::SyncError(format!(
                                            "Failed to sync issues for project {project_key}: {err:#}"
                                        )));
                                    }
                                }
                            }
                        }
                        SyncCommand::RefreshSpace { space_key, site_id } => {
                            let target_client = if targets.len() > 1 {
                                match refresh_target(&targets, site_id.as_deref(), "space") {
                                    Ok(t) => t.client.clone(),
                                    Err(err) => {
                                        let _ = core_tx.send(CoreEvent::SyncError(err));
                                        continue;
                                    }
                                }
                            } else if let Some(first) = targets.first() {
                                if let Some(err) = refresh_names_other_site(&first.client, site_id.as_deref()) {
                                    let _ = core_tx.send(CoreEvent::SyncError(err));
                                    continue;
                                }
                                first.client.clone()
                            } else {
                                let _ = core_tx.send(CoreEvent::SyncError("No sites configured to sync space".to_string()));
                                continue;
                            };
                            let target_site_id = target_client.site_id().to_string();
                            breakers.reset_site_endpoint(&target_site_id, SyncEndpoint::ConfluencePages);
                            let _ = core_tx.send(CoreEvent::SyncStarted);
                            match sync_space_pages(&target_client, &storage, &space_key, Some(&core_tx)).await {
                                Ok(count) => {
                                    breakers.record_success_site(&target_site_id, SyncEndpoint::ConfluencePages);
                                    breakers.clear_degraded_for_site(&target_site_id);
                                    let _ = core_tx.send(CoreEvent::SyncFinished {
                                        summary: format!(
                                            "Synced {count} pages for space {space_key}"
                                        ),
                                    });
                                }
                                Err(err) => {
                                    let (kind, _) = breakers.record_failure_site(
                                        &target_site_id,
                                        SyncEndpoint::ConfluencePages,
                                        &err,
                                        Instant::now(),
                                    );
                                    if kind.is_quiet_transient() {
                                        breakers.mark_degraded_for_site(&target_site_id);
                                        let _ = core_tx.send(CoreEvent::SyncFinished {
                                            summary: POLL_RETRY_SUMMARY.to_string(),
                                        });
                                    } else {
                                        let _ = core_tx.send(CoreEvent::SyncError(format!(
                                            "Failed to sync space {space_key}: {err:#}"
                                        )));
                                    }
                                }
                            }
                        }
                    }
                }
                _ = ticker.tick() => {
                    let now = Instant::now();
                    if targets.len() > 1 {
                        let outcome = run_multi_site_sync(
                            &targets,
                            &storage,
                            &mut breakers,
                            DEFAULT_MULTI_SITE_CONCURRENCY,
                            Some(&core_tx),
                        )
                        .await;
                        let total_attempted: usize =
                            outcome.per_site.iter().map(|r| r.attempted_steps).sum();
                        if total_attempted == 0 {
                            continue;
                        }
                        emit_multi_site_sync_events(&core_tx, outcome, true);
                    } else if let Some(first) = targets.first() {
                        if breakers.is_auth_paused_for_site(&first.site_id, now) {
                            continue;
                        }
                        let outcome = run_full_sync(&first.client, &storage, Some(&core_tx), &mut breakers).await;
                        if outcome.attempted_steps == 0 {
                            // All endpoints are currently in cooldown; stay quiet until cooldown expires.
                            continue;
                        }
                        emit_full_sync_events(&core_tx, outcome, &mut breakers, true);
                    }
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
