use anyhow::Result;
use tokio::sync::mpsc;

use crate::{
    atlassian::{
        collect::{SYNC_BOARD_ISSUE_CAP, SYNC_PROJECT_ISSUE_CAP, SYNC_ROOT_PAGE_CAP},
        AtlassianClient,
    },
    models::{BoardSummary, Collected, CoreEvent, IssueSummary, PageSummary, SprintSummary},
    storage::Storage,
};

use super::full_sync::run_db;

pub(super) async fn sync_board(
    client: &AtlassianClient,
    storage: &Storage,
    board_id: i64,
    sprint_id: Option<i64>,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
) -> Result<(Option<SprintSummary>, usize)> {
    let site_id = client.site_id();
    let (cols_res, details_res) = tokio::join!(
        client.get_board_columns(board_id),
        sync_board_details_for_site(site_id, client, storage, board_id, sprint_id, core_tx),
    );
    if let Ok(cols) = cols_res {
        let sid = site_id.to_string();
        if let Ok(Some(boards)) = run_db(storage, move |st| {
            let mut boards = st.list_boards_for_site(&sid, None).unwrap_or_default();
            if let Some(b) = boards.iter_mut().find(|b| b.id == board_id) {
                cols.apply(b);
                st.upsert_boards_for_site(&sid, std::slice::from_ref(b))?;
                Ok(Some(boards))
            } else {
                Ok(None)
            }
        })
        .await
        {
            if let Some(tx) = core_tx {
                let _ = tx.send(CoreEvent::BoardsUpdated {
                    site_id: site_id.to_string(),
                    items: boards,
                });
            }
        }
    } else if let (Err(err), Some(tx)) = (cols_res, core_tx) {
        let _ = tx.send(CoreEvent::SyncError(format!("{err:#}")));
    }
    details_res
}

pub(super) async fn sync_board_details_for_site(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
    board_id: i64,
    explicit_sprint_id: Option<i64>,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
) -> Result<(Option<SprintSummary>, usize)> {
    let (sprints, target_sprint_id, collected) = if let Some(sid) = explicit_sprint_id {
        let (sprints_res, collected_res) = tokio::join!(
            client.list_board_sprints(board_id),
            client.list_all_board_issues(board_id, Some(sid), SYNC_BOARD_ISSUE_CAP),
        );
        let sprints = sprints_res.unwrap_or_default();
        if !sprints.is_empty() {
            let site_owned = site_id.to_string();
            let to_store = sprints.clone();
            run_db(storage, move |st| {
                st.upsert_sprints_for_site(&site_owned, &to_store)
            })
            .await?;
        }
        (sprints, Some(sid), collected_res?)
    } else {
        let sprints = client
            .list_board_sprints(board_id)
            .await
            .unwrap_or_default();
        if !sprints.is_empty() {
            let site_owned = site_id.to_string();
            let to_store = sprints.clone();
            run_db(storage, move |st| {
                st.upsert_sprints_for_site(&site_owned, &to_store)
            })
            .await?;
        }
        let target_sprint_id = sprints
            .iter()
            .find(|s| s.state.eq_ignore_ascii_case("active"))
            .map(|s| s.id);
        let collected = client
            .list_all_board_issues(board_id, target_sprint_id, SYNC_BOARD_ISSUE_CAP)
            .await?;
        (sprints, target_sprint_id, collected)
    };

    let active_sprint =
        target_sprint_id.and_then(|sid| sprints.iter().find(|s| s.id == sid).cloned());

    let collected = {
        let site_owned = site_id.to_string();
        run_db(storage, move |st| {
            store_board_issues_for_site(&st, &site_owned, board_id, target_sprint_id, &collected)?;
            Ok(collected)
        })
        .await?
    };
    let issues: Vec<IssueSummary> = collected.items;
    let count = issues.len();

    if let Some(tx) = core_tx {
        let _ = tx.send(CoreEvent::BoardIssuesUpdated {
            site_id: site_id.to_string(),
            board_id,
            sprint: active_sprint.clone(),
            issues,
        });
    }
    Ok((active_sprint, count))
}

pub(super) async fn sync_project_issues(
    client: &AtlassianClient,
    storage: &Storage,
    project_key: &str,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
) -> Result<usize> {
    let jql = format!("project = \"{project_key}\" ORDER BY updated DESC");
    let issues = client
        .search_all_issues_jql(&jql, SYNC_PROJECT_ISSUE_CAP)
        .await?
        .items;
    let count = issues.len();
    let sid = client.site_id().to_string();
    let issues = run_db(storage, move |st| {
        st.upsert_issues_for_site(&sid, &issues)?;
        Ok(issues)
    })
    .await?;
    if let Some(tx) = core_tx {
        let _ = tx.send(CoreEvent::IssuesUpdated {
            site_id: client.site_id().to_string(),
            issues,
        });
    }
    Ok(count)
}

/// Caches a walked board (or sprint) listing. The prune runs only when the walk was complete:
/// every page was read and the server said there is no more.
pub fn store_board_issues_for_site(
    storage: &Storage,
    site_id: &str,
    board_id: i64,
    sprint_id: Option<i64>,
    collected: &Collected<IssueSummary>,
) -> Result<()> {
    storage.upsert_board_issues_for_site(site_id, board_id, sprint_id, &collected.items)?;
    if collected.complete {
        let keep: Vec<String> = collected.items.iter().map(|i| i.key.clone()).collect();
        storage.prune_board_issues_for_site(site_id, board_id, sprint_id, &keep)?;
    }
    Ok(())
}

/// Caches a walked root-page listing of a space; prunes only when the walk was complete.
pub fn store_space_root_pages_for_site(
    storage: &Storage,
    site_id: &str,
    space_key: &str,
    collected: &Collected<PageSummary>,
) -> Result<()> {
    storage.upsert_authoritative_pages_for_site(site_id, &collected.items)?;
    if collected.complete {
        let keep: Vec<String> = collected.items.iter().map(|p| p.id.clone()).collect();
        storage.prune_space_root_pages_for_site(site_id, space_key, &keep)?;
    }
    Ok(())
}

/// Caches a walked child-page listing of one parent; prunes only when the walk was complete.
pub fn store_child_pages_for_site(
    storage: &Storage,
    site_id: &str,
    parent_id: &str,
    collected: &Collected<PageSummary>,
) -> Result<()> {
    storage.upsert_pages_for_site(site_id, &collected.items)?;
    if collected.complete {
        let keep: Vec<String> = collected.items.iter().map(|p| p.id.clone()).collect();
        storage.prune_child_pages_for_site(site_id, parent_id, &keep)?;
        if collected.items.is_empty() {
            storage.set_page_has_no_children_for_site(site_id, parent_id)?;
        }
    }
    Ok(())
}

pub(crate) async fn load_board_for_site(
    client: &AtlassianClient,
    storage: &Storage,
    site_id: &str,
    board: &mut BoardSummary,
    sprint_id: Option<i64>,
) -> Result<(Vec<SprintSummary>, Vec<IssueSummary>)> {
    let id = board.id;
    let columns = async {
        if board.columns.is_empty() || board.columns_fallback {
            client.get_board_columns(id).await?.apply(board);
            let _ = storage.upsert_boards_for_site(site_id, std::slice::from_ref(board));
        }
        anyhow::Ok(())
    };
    let sprints = client.list_board_sprints(id);
    let load = |sid| load_board_issues_for_site(client, storage, site_id, id, sid);
    let (sprints, issues) = if sprint_id.is_some() {
        let (cols, sprints, issues) = tokio::join!(columns, sprints, load(sprint_id));
        cols?;
        (sprints.unwrap_or_default(), issues)
    } else {
        let (cols, sprints) = tokio::join!(columns, sprints);
        cols?;
        let sprints = sprints.unwrap_or_default();
        let active = sprints
            .iter()
            .find(|s| s.state.eq_ignore_ascii_case("active"))
            .map(|s| s.id);
        (sprints, load(active).await)
    };
    let _ = storage.upsert_sprints_for_site(site_id, &sprints);
    Ok((sprints, issues?))
}

/// Fetches every issue of a board (or one sprint) and caches it. A cache write failure does
/// not hide the fetched issues from the caller.
pub async fn load_board_issues_for_site(
    client: &AtlassianClient,
    storage: &Storage,
    site_id: &str,
    board_id: i64,
    sprint_id: Option<i64>,
) -> Result<Vec<IssueSummary>> {
    let collected = client
        .list_all_board_issues(board_id, sprint_id, SYNC_BOARD_ISSUE_CAP)
        .await?;
    let sid = site_id.to_string();
    let collected = match run_db(storage, move |st| {
        let _ = store_board_issues_for_site(&st, &sid, board_id, sprint_id, &collected);
        Ok(collected)
    })
    .await
    {
        Ok(c) => c,
        Err(_) => return Ok(Vec::new()),
    };
    Ok(collected.items)
}

/// Fetches every root page of a space and caches it.
pub async fn load_space_root_pages_for_site(
    client: &AtlassianClient,
    storage: &Storage,
    site_id: &str,
    space_key: &str,
) -> Result<Vec<PageSummary>> {
    let collected = client
        .list_all_space_root_pages(space_key, SYNC_ROOT_PAGE_CAP)
        .await?;
    let sid = site_id.to_string();
    let sk = space_key.to_string();
    let collected = match run_db(storage, move |st| {
        let _ = store_space_root_pages_for_site(&st, &sid, &sk, &collected);
        Ok(collected)
    })
    .await
    {
        Ok(c) => c,
        Err(_) => return Ok(Vec::new()),
    };
    Ok(collected.items)
}

/// Fetches every direct child of a page and caches it.
pub async fn load_child_pages_for_site(
    client: &AtlassianClient,
    storage: &Storage,
    site_id: &str,
    parent_id: &str,
) -> Result<Vec<PageSummary>> {
    let collected = client
        .list_all_child_pages(parent_id, SYNC_ROOT_PAGE_CAP)
        .await?;
    let sid = site_id.to_string();
    let pid = parent_id.to_string();
    let collected = match run_db(storage, move |st| {
        let _ = store_child_pages_for_site(&st, &sid, &pid, &collected);
        Ok(collected)
    })
    .await
    {
        Ok(c) => c,
        Err(_) => return Ok(Vec::new()),
    };
    Ok(collected.items)
}

pub(super) async fn sync_space_pages(
    client: &AtlassianClient,
    storage: &Storage,
    space_key: &str,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
) -> Result<usize> {
    sync_space_pages_for_site(client.site_id(), client, storage, space_key, core_tx).await
}

pub(super) async fn sync_space_pages_for_site(
    site_id: &str,
    client: &AtlassianClient,
    storage: &Storage,
    space_key: &str,
    core_tx: Option<&mpsc::UnboundedSender<CoreEvent>>,
) -> Result<usize> {
    let collected = client
        .list_all_space_root_pages(space_key, SYNC_ROOT_PAGE_CAP)
        .await?;
    let sid = site_id.to_string();
    let sk = space_key.to_string();
    let collected = run_db(storage, move |st| {
        store_space_root_pages_for_site(&st, &sid, &sk, &collected)?;
        Ok(collected)
    })
    .await?;
    let pages = collected.items;
    let count = pages.len();
    if let Some(tx) = core_tx {
        let _ = tx.send(CoreEvent::SpacePagesUpdated {
            site_id: site_id.to_string(),
            space_key: space_key.to_string(),
            pages,
        });
    }
    Ok(count)
}
