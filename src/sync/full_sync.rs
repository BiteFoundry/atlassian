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
    /// Errors of the steps that failed while others succeeded; empty when nothing succeeded.
    pub(super) warnings: Vec<String>,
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

#[derive(Default)]
struct FullSyncAccumulator {
    project_count: usize,
    board_count: usize,
    issue_count: usize,
    space_count: usize,
    attempted_steps: usize,
    succeeded_steps: usize,
    skipped_steps: usize,
    first_error: Option<anyhow::Error>,
    first_error_kind: Option<SyncErrorKind>,
    errors: Vec<String>,
}

impl FullSyncAccumulator {
    fn record_err(&mut self, err: anyhow::Error, kind: SyncErrorKind) {
        self.errors.push(format!("{err:#}"));
        if self.first_error.is_none() {
            self.first_error = Some(err);
            self.first_error_kind = Some(kind);
        }
    }

    fn fold_step_failure(
        &mut self,
        site_id: &str,
        endpoint: SyncEndpoint,
        err: anyhow::Error,
        breakers: &mut CircuitBreakerRegistry,
    ) {
        self.attempted_steps += 1;
        let (kind, _) = breakers.record_failure_site(site_id, endpoint, &err, Instant::now());
        self.record_err(err, kind);
    }

    fn fold_projects(
        &mut self,
        site_id: &str,
        res: Option<Result<(usize, Option<anyhow::Error>)>>,
        breakers: &mut CircuitBreakerRegistry,
    ) {
        match res {
            Some(Ok((count, storage_err))) => {
                self.attempted_steps += 1;
                breakers.record_success_site(site_id, SyncEndpoint::JiraProjects);
                self.succeeded_steps += 1;
                self.project_count = count;
                if let Some(err) = storage_err {
                    self.record_err(err, SyncErrorKind::Transient);
                }
            }
            Some(Err(err)) => {
                self.fold_step_failure(site_id, SyncEndpoint::JiraProjects, err, breakers);
            }
            None => self.skipped_steps += 1,
        }
    }

    fn fold_boards(
        &mut self,
        site_id: &str,
        res: Option<Result<(usize, usize, Option<anyhow::Error>)>>,
        breakers: &mut CircuitBreakerRegistry,
    ) {
        match res {
            Some(Ok((count, board_issues, storage_err))) => {
                self.attempted_steps += 1;
                breakers.record_success_site(site_id, SyncEndpoint::JiraAgileBoards);
                self.succeeded_steps += 1;
                self.board_count = count;
                self.issue_count += board_issues;
                if let Some(err) = storage_err {
                    self.record_err(err, SyncErrorKind::Transient);
                }
            }
            Some(Err(err)) => {
                self.fold_step_failure(site_id, SyncEndpoint::JiraAgileBoards, err, breakers);
            }
            None => self.skipped_steps += 1,
        }
    }

    fn fold_issues(
        &mut self,
        site_id: &str,
        res: Option<Result<(usize, Option<anyhow::Error>)>>,
        breakers: &mut CircuitBreakerRegistry,
    ) {
        match res {
            Some(Ok((fetched, storage_err))) => {
                self.attempted_steps += 1;
                breakers.record_success_site(site_id, SyncEndpoint::JiraIssues);
                self.succeeded_steps += 1;
                if fetched > self.issue_count {
                    self.issue_count = fetched;
                }
                if let Some(err) = storage_err {
                    self.record_err(err, SyncErrorKind::Transient);
                }
            }
            Some(Err(err)) => {
                self.fold_step_failure(site_id, SyncEndpoint::JiraIssues, err, breakers);
            }
            None => self.skipped_steps += 1,
        }
    }

    fn fold_spaces(
        &mut self,
        site_id: &str,
        res: Option<Result<SpacesStageOutput>>,
        breakers: &mut CircuitBreakerRegistry,
    ) {
        match res {
            Some(Ok(SpacesStageOutput {
                count,
                storage_err,
                pages_outcome,
            })) => {
                self.attempted_steps += 1;
                breakers.record_success_site(site_id, SyncEndpoint::ConfluenceSpaces);
                self.succeeded_steps += 1;
                self.space_count = count;
                if let Some(err) = storage_err {
                    self.record_err(err, SyncErrorKind::Transient);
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
                self.fold_step_failure(site_id, SyncEndpoint::ConfluenceSpaces, err, breakers);
            }
            None => self.skipped_steps += 1,
        }
    }

    fn into_outcome(self) -> FullSyncOutcome {
        let summary = format_sync_summary(
            self.project_count,
            self.board_count,
            self.issue_count,
            self.space_count,
        );
        FullSyncOutcome {
            summary,
            project_count: self.project_count,
            board_count: self.board_count,
            issue_count: self.issue_count,
            space_count: self.space_count,
            attempted_steps: self.attempted_steps,
            succeeded_steps: self.succeeded_steps,
            skipped_steps: self.skipped_steps,
            first_error: self.first_error,
            first_error_kind: self.first_error_kind,
            warnings: if self.succeeded_steps > 0 {
                self.errors
            } else {
                Vec::new()
            },
        }
    }
}

async fn sync_projects_stage(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
) -> Result<(usize, Option<anyhow::Error>)> {
    let projects = client.list_projects().await?;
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

async fn sync_boards_stage(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
) -> Result<(usize, usize, Option<anyhow::Error>)> {
    let mut boards = client.list_boards(None).await?;
    let count = boards.len();
    let mut board_issues = 0usize;
    let mut storage_err = {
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
                cols.apply(b);
            }
            let sid = site_id.to_string();
            let to_store = boards.clone();
            let _ = run_db(storage, move |st| {
                st.upsert_boards_for_site(&sid, &to_store)
            })
            .await;
        } else if let Err(err) = cols_res {
            storage_err = Some(match storage_err {
                Some(previous) => err.context(previous),
                None => err,
            });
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

async fn sync_issues_stage(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
) -> Result<(usize, Option<anyhow::Error>)> {
    let collected = client
        .search_all_issues_jql(AtlassianClient::my_open_issues_jql(), SYNC_MY_ISSUE_CAP)
        .await?;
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

struct SpacesStageOutput {
    count: usize,
    storage_err: Option<anyhow::Error>,
    pages_outcome: Option<Result<()>>,
}

async fn sync_spaces_stage(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
    allow_pages: bool,
) -> Result<SpacesStageOutput> {
    // Every space, not the first 50: the space list has no prune, so a partial
    // listing would simply hide the rest.
    let spaces = client
        .list_all_spaces_collected()
        .await
        .map(|all| all.items)?;
    let count = spaces.len();
    let default_space_key = select_default_space(&spaces, client.config()).map(|s| s.key.clone());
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
                sync_space_pages_for_site(site_id, client, storage, &space_key, core_tx)
                    .await
                    .map(|_| ()),
            )
        } else {
            None
        }
    } else {
        None
    };
    Ok(SpacesStageOutput {
        count,
        storage_err,
        pages_outcome,
    })
}

pub(super) async fn run_full_sync_for_site(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
    breakers: &mut CircuitBreakerRegistry,
) -> FullSyncOutcome {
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
        if allow_projects {
            Some(sync_projects_stage(site_id, client, storage, core_tx).await)
        } else {
            None
        }
    });
    let boards_fut = Box::pin(async {
        if allow_boards {
            Some(sync_boards_stage(site_id, client, storage, core_tx).await)
        } else {
            None
        }
    });
    let issues_fut = Box::pin(async {
        if allow_issues {
            Some(sync_issues_stage(site_id, client, storage, core_tx).await)
        } else {
            None
        }
    });
    let spaces_fut = Box::pin(async {
        if allow_spaces {
            Some(sync_spaces_stage(site_id, client, storage, core_tx, allow_pages).await)
        } else {
            None
        }
    });

    let (projects_res, boards_res, issues_res, spaces_res) =
        tokio::join!(projects_fut, boards_fut, issues_fut, spaces_fut);

    let mut acc = FullSyncAccumulator::default();
    acc.fold_projects(site_id, projects_res, breakers);
    acc.fold_boards(site_id, boards_res, breakers);
    acc.fold_issues(site_id, issues_res, breakers);
    acc.fold_spaces(site_id, spaces_res, breakers);

    let synced_at = chrono::Utc::now().to_rfc3339();
    let err_note = if acc.succeeded_steps == 0 {
        acc.first_error.as_ref().map(|e| format!("{e:#}"))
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

    acc.into_outcome()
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
