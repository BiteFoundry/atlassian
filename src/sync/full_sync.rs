use std::time::Instant;

use anyhow::Result;
use tokio::sync::mpsc;

use crate::{
    atlassian::{collect::SYNC_MY_ISSUE_CAP, AtlassianClient},
    config::AppConfig,
    models::{BoardSummary, CoreEvent, SpaceSummary},
    storage::Storage,
};

use super::{
    circuit_breaker::{CircuitBreakerRegistry, SyncEndpoint, SyncErrorKind},
    resources::{sync_board_details_for_site, sync_space_pages_for_site},
};

pub(super) struct FullSyncOutcome {
    pub(super) summary: String,
    pub(super) project_count: usize,
    pub(super) board_count: usize,
    pub(super) issue_count: usize,
    pub(super) space_count: usize,
    pub(super) attempted_steps: usize,
    pub(super) succeeded_steps: usize,
    pub(super) skipped_steps: usize,
    pub(super) first_error: Option<anyhow::Error>,
    pub(super) first_error_kind: Option<SyncErrorKind>,
}

pub(super) async fn run_db<F, T>(storage: &Storage, f: F) -> Result<T>
where
    F: FnOnce(Storage) -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    let storage = storage.clone();
    tokio::task::spawn_blocking(move || f(storage))
        .await
        .map_err(|e| anyhow::anyhow!("SQLite blocking task panicked: {e}"))?
}

pub(super) async fn run_full_sync(
    client: &AtlassianClient,
    storage: &Storage,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
    breakers: &mut CircuitBreakerRegistry,
) -> FullSyncOutcome {
    run_full_sync_for_site(client.site_id(), client, storage, core_tx, breakers).await
}

pub(super) async fn run_full_sync_for_site(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
    breakers: &mut CircuitBreakerRegistry,
) -> FullSyncOutcome {
    let mut project_count = 0usize;
    let mut board_count = 0usize;
    let mut issue_count = 0usize;
    let mut space_count = 0usize;
    let mut attempted_steps = 0usize;
    let mut succeeded_steps = 0usize;
    let mut skipped_steps = 0usize;
    let mut first_error: Option<anyhow::Error> = None;
    let mut first_error_kind: Option<SyncErrorKind> = None;

    let mut record_err = |err: anyhow::Error, kind: SyncErrorKind| {
        if first_error.is_none() {
            first_error = Some(err);
            first_error_kind = Some(kind);
        }
    };

    let now = Instant::now();
    let allow_projects = breakers.should_allow_site(site_id, SyncEndpoint::JiraProjects, now);
    let allow_boards = breakers.should_allow_site(site_id, SyncEndpoint::JiraAgileBoards, now);
    let allow_issues = breakers.should_allow_site(site_id, SyncEndpoint::JiraIssues, now);
    let allow_spaces = breakers.should_allow_site(site_id, SyncEndpoint::ConfluenceSpaces, now);
    let allow_pages =
        allow_spaces && breakers.should_allow_site(site_id, SyncEndpoint::ConfluencePages, now);

    // Run all 4 independent domains concurrently (Jira projects, Jira Agile boards + default board,
    // my open Jira issues, and Confluence spaces + default space root pages), then fold metrics
    // and circuit-breaker updates in deterministic order.
    let projects_fut = Box::pin(async {
        if !allow_projects {
            return None;
        }
        Some(match client.list_projects().await {
            Ok(projects) => {
                let count = projects.len();
                let sid = site_id.to_string();
                let want_stored = core_tx.is_some();
                let storage_err = match run_db(storage, move |st| {
                    st.upsert_projects_for_site(&sid, &projects)?;
                    if want_stored {
                        Ok(Some(st.list_projects_for_site(&sid).unwrap_or(projects)))
                    } else {
                        Ok(None)
                    }
                })
                .await
                {
                    Ok(stored_opt) => {
                        if let (Some(tx), Some(stored)) = (core_tx, stored_opt) {
                            let _ = tx.send(CoreEvent::ProjectsUpdated {
                                site_id: site_id.to_string(),
                                items: stored,
                            });
                        }
                        None
                    }
                    Err(err) => Some(err),
                };
                Ok((count, storage_err))
            }
            Err(err) => Err(err),
        })
    });

    let boards_fut = Box::pin(async {
        if !allow_boards {
            return None;
        }
        Some(match client.list_boards(None).await {
            Ok(mut boards) => {
                let count = boards.len();
                let mut board_issues = 0usize;
                let storage_err = {
                    let sid = site_id.to_string();
                    let to_store = boards.clone();
                    run_db(storage, move |st| {
                        st.upsert_boards_for_site(&sid, &to_store)
                    })
                    .await
                    .err()
                };
                if let Some(target_board) = select_default_board(&boards, client.config()) {
                    let board_id = target_board.id;
                    let (cols_res, details_res) = tokio::join!(
                        Box::pin(client.get_board_columns(board_id)),
                        Box::pin(sync_board_details_for_site(
                            site_id, client, storage, board_id, None, core_tx,
                        )),
                    );
                    if let Ok(cols) = cols_res {
                        if let Some(b) = boards.iter_mut().find(|b| b.id == board_id) {
                            b.columns = cols;
                        }
                        let sid = site_id.to_string();
                        let to_store = boards.clone();
                        let _ = run_db(storage, move |st| {
                            st.upsert_boards_for_site(&sid, &to_store)
                        })
                        .await;
                    }
                    if let Ok((_, fetched_count)) = details_res {
                        board_issues += fetched_count;
                    }
                }
                if let Some(tx) = core_tx {
                    let _ = tx.send(CoreEvent::BoardsUpdated {
                        site_id: site_id.to_string(),
                        items: boards,
                    });
                }
                Ok((count, board_issues, storage_err))
            }
            Err(err) => Err(err),
        })
    });

    let issues_fut = Box::pin(async {
        if !allow_issues {
            return None;
        }
        Some(
            match client
                .search_all_issues_jql(AtlassianClient::my_open_issues_jql(), SYNC_MY_ISSUE_CAP)
                .await
            {
                Ok(collected) => {
                    let fetched = collected.items.len();
                    let sid = site_id.to_string();
                    let items = collected.items;
                    let storage_err = match run_db(storage, move |st| {
                        st.upsert_issues_for_site(&sid, &items)?;
                        Ok(items)
                    })
                    .await
                    {
                        Ok(items) => {
                            if let Some(tx) = core_tx {
                                let _ = tx.send(CoreEvent::IssuesUpdated {
                                    site_id: site_id.to_string(),
                                    issues: items,
                                });
                            }
                            None
                        }
                        Err(err) => Some(err),
                    };
                    Ok((fetched, storage_err))
                }
                Err(err) => Err(err),
            },
        )
    });

    let spaces_fut = Box::pin(async {
        if !allow_spaces {
            return None;
        }
        // Every space, not the first 50: the space list has no prune, so a partial
        // listing would simply hide the rest.
        Some(
            match client
                .list_all_spaces_collected()
                .await
                .map(|all| all.items)
            {
                Ok(spaces) => {
                    let count = spaces.len();
                    let default_space_key =
                        select_default_space(&spaces, client.config()).map(|s| s.key.clone());
                    let sid = site_id.to_string();
                    let want_stored = core_tx.is_some();
                    let storage_err = match run_db(storage, move |st| {
                        st.upsert_spaces_for_site(&sid, &spaces)?;
                        if want_stored {
                            Ok(Some(st.list_spaces_for_site(&sid).unwrap_or(spaces)))
                        } else {
                            Ok(None)
                        }
                    })
                    .await
                    {
                        Ok(stored_opt) => {
                            if let (Some(tx), Some(stored)) = (core_tx, stored_opt) {
                                let _ = tx.send(CoreEvent::SpacesUpdated {
                                    site_id: site_id.to_string(),
                                    items: stored,
                                });
                            }
                            None
                        }
                        Err(err) => Some(err),
                    };
                    let pages_outcome = if let Some(space_key) = default_space_key {
                        if allow_pages {
                            Some(
                                sync_space_pages_for_site(
                                    site_id, client, storage, &space_key, core_tx,
                                )
                                .await
                                .map(|_| ()),
                            )
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    Ok((count, storage_err, pages_outcome))
                }
                Err(err) => Err(err),
            },
        )
    });

    let (projects_res, boards_res, issues_res, spaces_res) =
        tokio::join!(projects_fut, boards_fut, issues_fut, spaces_fut);

    // 1. Fold Jira projects
    match projects_res {
        Some(Ok((count, storage_err))) => {
            attempted_steps += 1;
            breakers.record_success_site(site_id, SyncEndpoint::JiraProjects);
            succeeded_steps += 1;
            project_count = count;
            if let Some(err) = storage_err {
                record_err(err, SyncErrorKind::Transient);
            }
        }
        Some(Err(err)) => {
            attempted_steps += 1;
            let (kind, _) = breakers.record_failure_site(
                site_id,
                SyncEndpoint::JiraProjects,
                &err,
                Instant::now(),
            );
            record_err(err, kind);
        }
        None => {
            skipped_steps += 1;
        }
    }

    // 2. Fold Jira Agile boards + default board
    match boards_res {
        Some(Ok((count, board_issues, storage_err))) => {
            attempted_steps += 1;
            breakers.record_success_site(site_id, SyncEndpoint::JiraAgileBoards);
            succeeded_steps += 1;
            board_count = count;
            issue_count += board_issues;
            if let Some(err) = storage_err {
                record_err(err, SyncErrorKind::Transient);
            }
        }
        Some(Err(err)) => {
            attempted_steps += 1;
            let (kind, _) = breakers.record_failure_site(
                site_id,
                SyncEndpoint::JiraAgileBoards,
                &err,
                Instant::now(),
            );
            record_err(err, kind);
        }
        None => {
            skipped_steps += 1;
        }
    }

    // 3. Fold My open Jira issues
    match issues_res {
        Some(Ok((fetched, storage_err))) => {
            attempted_steps += 1;
            breakers.record_success_site(site_id, SyncEndpoint::JiraIssues);
            succeeded_steps += 1;
            if fetched > issue_count {
                issue_count = fetched;
            }
            if let Some(err) = storage_err {
                record_err(err, SyncErrorKind::Transient);
            }
        }
        Some(Err(err)) => {
            attempted_steps += 1;
            let (kind, _) = breakers.record_failure_site(
                site_id,
                SyncEndpoint::JiraIssues,
                &err,
                Instant::now(),
            );
            record_err(err, kind);
        }
        None => {
            skipped_steps += 1;
        }
    }

    // 4. Fold Confluence spaces + default space root pages
    match spaces_res {
        Some(Ok((count, storage_err, pages_outcome))) => {
            attempted_steps += 1;
            breakers.record_success_site(site_id, SyncEndpoint::ConfluenceSpaces);
            succeeded_steps += 1;
            space_count = count;
            if let Some(err) = storage_err {
                record_err(err, SyncErrorKind::Transient);
            }
            if let Some(outcome) = pages_outcome {
                match outcome {
                    Ok(()) => {
                        breakers.record_success_site(site_id, SyncEndpoint::ConfluencePages);
                    }
                    Err(err) => {
                        breakers.record_failure_site(
                            site_id,
                            SyncEndpoint::ConfluencePages,
                            &err,
                            Instant::now(),
                        );
                    }
                }
            }
        }
        Some(Err(err)) => {
            attempted_steps += 1;
            let (kind, _) = breakers.record_failure_site(
                site_id,
                SyncEndpoint::ConfluenceSpaces,
                &err,
                Instant::now(),
            );
            record_err(err, kind);
        }
        None => {
            skipped_steps += 1;
        }
    }

    let synced_at = chrono::Utc::now().to_rfc3339();
    let err_note = if succeeded_steps == 0 {
        first_error.as_ref().map(|e| format!("{e:#}"))
    } else {
        None
    };
    {
        let sid = site_id.to_string();
        let synced_at_owned = synced_at;
        let err_note_owned = err_note;
        let _ = run_db(storage, move |st| {
            st.record_site_sync(&sid, &synced_at_owned, err_note_owned.as_deref())
        })
        .await;
    }

    let summary = format_sync_summary(project_count, board_count, issue_count, space_count);
    FullSyncOutcome {
        summary,
        project_count,
        board_count,
        issue_count,
        space_count,
        attempted_steps,
        succeeded_steps,
        skipped_steps,
        first_error,
        first_error_kind,
    }
}

pub(super) fn select_default_board<'a>(
    boards: &'a [BoardSummary],
    config: &AppConfig,
) -> Option<&'a BoardSummary> {
    if let Some(bid) = config.default_board_id {
        if let Some(b) = boards.iter().find(|b| b.id == bid) {
            return Some(b);
        }
    }
    if let Some(ref pk) = config.default_project {
        if let Some(b) = boards.iter().find(|b| {
            b.project_key
                .as_deref()
                .map(|k| k.eq_ignore_ascii_case(pk))
                .unwrap_or(false)
        }) {
            return Some(b);
        }
    }
    boards.first()
}

pub(super) fn select_default_space<'a>(
    spaces: &'a [SpaceSummary],
    config: &AppConfig,
) -> Option<&'a SpaceSummary> {
    if let Some(ref sk) = config.default_space_key {
        if let Some(s) = spaces.iter().find(|s| s.key.eq_ignore_ascii_case(sk)) {
            return Some(s);
        }
    }
    spaces.first()
}

pub(crate) fn format_sync_summary(
    projects: usize,
    boards: usize,
    issues: usize,
    spaces: usize,
) -> String {
    format!("Synced {projects} projects, {boards} boards, {issues} issues, {spaces} spaces")
}
