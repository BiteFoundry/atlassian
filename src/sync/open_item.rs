use std::{
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use tokio::{
    sync::{mpsc, watch},
    time::{interval_at, Instant as TokioInstant, MissedTickBehavior},
};

use crate::models::{CoreEvent, IssueSummary, OpenItemTarget, PageSummary};

use super::{
    circuit_breaker::{classify_sync_error, CircuitBreakerRegistry, SyncEndpoint, SyncErrorKind},
    controller::{OpenItemWatch, SiteSyncTarget},
    DEFAULT_SITE_ID, OPEN_ITEM_NOT_FOUND_SENTINEL, OPEN_ITEM_POLL_SECS,
};

pub(super) fn spawn_open_item_lane(
    sites: Arc<RwLock<Vec<SiteSyncTarget>>>,
    mut breakers: CircuitBreakerRegistry,
    core_tx: mpsc::UnboundedSender<CoreEvent>,
) -> watch::Sender<OpenItemWatch> {
    let (tx, mut rx) = watch::channel(OpenItemWatch::default());
    tokio::spawn(async move {
        let period = Duration::from_secs(OPEN_ITEM_POLL_SECS);
        let mut ticker = interval_at(TokioInstant::now() + period, period);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut current = OpenItemWatch::default();
        let mut check_now = false;

        'schedule: loop {
            if !check_now {
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() { break; }
                        let next = rx.borrow_and_update().clone();
                        if next.stopped { break; }
                        check_now = next.immediate && next.check_sequence != current.check_sequence;
                        if next.target != current.target || check_now {
                            ticker.reset();
                        }
                        current = next;
                    }
                    _ = ticker.tick() => check_now = true,
                }
            }
            if !check_now {
                continue;
            }
            check_now = false;
            let Some(target) = current.target.clone() else {
                continue;
            };
            let site_opt = sites
                .read()
                .ok()
                .and_then(|guard| find_site_target(&guard, target.site_id()).cloned());
            let Some(site) = site_opt else {
                continue;
            };

            let probe = run_open_item_revision_check(&target, &site, &mut breakers, &core_tx);
            tokio::pin!(probe);
            loop {
                tokio::select! {
                    biased;
                    changed = rx.changed() => {
                        if changed.is_err() { break 'schedule; }
                        let next = rx.borrow_and_update().clone();
                        if next.stopped { break 'schedule; }
                        let target_changed = next.target != current.target;
                        check_now = target_changed
                            && next.immediate
                            && next.check_sequence != current.check_sequence;
                        current = next;
                        if target_changed {
                            // Drop the old probe when the user leaves its target. Focus and
                            // timer requests for the current target share the in-flight probe.
                            ticker.reset();
                            continue 'schedule;
                        }
                    }
                    _ = &mut probe => {
                        ticker.reset();
                        continue 'schedule;
                    }
                }
            }
        }
    });
    tx
}

fn find_site_target<'a>(
    targets: &'a [SiteSyncTarget],
    site_id: &str,
) -> Option<&'a SiteSyncTarget> {
    let target = site_id.trim();
    targets
        .iter()
        .find(|t| t.site_id.eq_ignore_ascii_case(target))
        .or_else(|| {
            if (target.is_empty() || target.eq_ignore_ascii_case(DEFAULT_SITE_ID))
                && targets.len() == 1
            {
                targets.first()
            } else {
                None
            }
        })
}

pub(super) async fn run_open_item_revision_check(
    target: &OpenItemTarget,
    site: &SiteSyncTarget,
    breakers: &mut CircuitBreakerRegistry,
    core_tx: &mpsc::UnboundedSender<CoreEvent>,
) {
    let now = Instant::now();
    let client = &site.client;
    let breaker_site = &site.site_id;
    match target {
        OpenItemTarget::JiraIssue { site_id, key } => {
            if !breakers.should_allow_site(breaker_site, SyncEndpoint::JiraIssues, now) {
                return;
            }
            match client.get_issue_revision(key).await {
                Ok(summary) => {
                    breakers.record_success_site(breaker_site, SyncEndpoint::JiraIssues);
                    let _ = core_tx.send(CoreEvent::OpenIssueRevision {
                        site_id: site_id.clone(),
                        summary: Box::new(summary),
                    });
                }
                Err(err) => {
                    let kind = classify_sync_error(&err);
                    // A deleted/inaccessible single issue (404) should not trip the site-wide Jira breaker,
                    // but MUST notify the UI so the deleted issue is purged from cache/lists/reader.
                    if crate::atlassian::client::is_not_found_error(&err)
                        || kind == SyncErrorKind::NotFound404
                    {
                        let _ = core_tx.send(CoreEvent::OpenIssueRevision {
                            site_id: site_id.clone(),
                            summary: Box::new(IssueSummary {
                                id: OPEN_ITEM_NOT_FOUND_SENTINEL.to_string(),
                                key: key.clone(),
                                ..Default::default()
                            }),
                        });
                    } else {
                        breakers.record_failure_kind_site(
                            breaker_site,
                            SyncEndpoint::JiraIssues,
                            kind,
                            Instant::now(),
                        );
                    }
                }
            }
        }
        OpenItemTarget::ConfluencePage { site_id, page_id } => {
            if !breakers.should_allow_site(breaker_site, SyncEndpoint::ConfluencePages, now) {
                return;
            }
            match client.get_page_revision(page_id).await {
                Ok(summary) => {
                    breakers.record_success_site(breaker_site, SyncEndpoint::ConfluencePages);
                    let _ = core_tx.send(CoreEvent::OpenPageRevision {
                        site_id: site_id.clone(),
                        summary,
                    });
                }
                Err(err) => {
                    let kind = classify_sync_error(&err);
                    // A deleted/inaccessible single page (404) should not trip the site-wide Confluence breaker,
                    // but MUST notify the UI so the deleted page is purged from cache/tree/reader.
                    if crate::atlassian::client::is_not_found_error(&err)
                        || kind == SyncErrorKind::NotFound404
                    {
                        let _ = core_tx.send(CoreEvent::OpenPageRevision {
                            site_id: site_id.clone(),
                            summary: PageSummary {
                                id: page_id.clone(),
                                status: OPEN_ITEM_NOT_FOUND_SENTINEL.to_string(),
                                ..Default::default()
                            },
                        });
                    } else {
                        breakers.record_failure_kind_site(
                            breaker_site,
                            SyncEndpoint::ConfluencePages,
                            kind,
                            Instant::now(),
                        );
                    }
                }
            }
        }
    }
}
